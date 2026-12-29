//! Carrying out a platform switch: the one operation in this app that destroys user data.
//!
//! [`crate::core::switch`] decides; this performs. The split is deliberate — the rules that guard a
//! recursive delete are checked by `scripts/test-core` in a second, with no phone involved.
//!
//! The order matters, and is the reason this is not simply "delete, then install":
//!
//! 1. **Rename** the old rootfs out of the way ([`take_request`]). That is atomic and instant, so
//!    from the moment it returns, nothing believes the old install exists — even if the app is
//!    killed in the next millisecond. A delete in place could leave a half-emptied tree that still
//!    looks installed, which is far worse than either outcome.
//! 2. **Delete** it as a visible setup stage ([`remove_doomed`]), before the new rootfs is fetched.
//!    Doing it there gives the work a name on the progress page instead of a silent minutes-long
//!    hang at startup, and frees the storage the download is about to need.
//!
//! A delete interrupted at step 2 is finished by the same stage on the next start, because the
//! stage runs every time and the doomed directory is still there waiting.

use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::core::config::CONFIG_FILE;
use crate::core::platform::{self, Platform};
use crate::core::switch::{self, Decision};
use crate::core::tree;

/// Which bases have a rootfs on disk, read from the filesystem itself.
///
/// The filesystem is the only record that cannot drift: a marker can name a root that a failed
/// switch removed, and a preference can be stale. `usr` is the test for "really installed"
/// everywhere in this app, because PRoot's link2symlink store makes a bare directory listing
/// unreliable from the host side.
pub fn installed_bases(files_dir: &Path) -> Vec<&'static str> {
    platform::bases()
        .iter()
        .filter(|base| files_dir.join(base.root_dir).join("usr").is_dir())
        .map(|base| base.id)
        .collect()
}

/// The session a root's own config selects, if it has one. Each install keeps its own
/// `localdesktop.toml`, so the desktop a user last chose inside Fedora survives a trip through
/// Arch and back.
pub fn session_in_root(files_dir: &Path, base: &platform::Base) -> Option<&'static platform::Session> {
    let config = format!("{}{CONFIG_FILE}", files_dir.join(base.root_dir).to_string_lossy());
    let text = fs::read_to_string(config).ok()?;
    platform::session_from_guest_config(&text, base.id)
}

/// Whether the boot menu has a question to ask: two or more installs on disk, and the user has not
/// said to stop asking.
///
/// Mirrored in `BootChoiceActivity.needed`, which the settings process uses for the same decision.
/// Both read the filesystem rather than a record of what was installed, so a root that a failed
/// switch removed cannot keep a menu alive.
/// `chosen_now` says a request was already honoured during this start: the menu's question has an
/// answer, and asking again would raise it on the very restart that applies the choice.
pub fn boot_choice_pending(
    files_dir: &Path,
    choices: &crate::core::config::Choices,
    chosen_now: bool,
) -> bool {
    !chosen_now && !choices.boot_choice_skip && installed_bases(files_dir).len() >= 2
}

/// What a start learned from the switch request: whether one was there, and what it asked for.
///
/// These are two different facts and conflating them loops the boot menu. Choosing the install
/// that is already running is a perfectly good answer that changes nothing, so `platform` is
/// `None` while `answered` is true — and the menu must stay down on the strength of `answered`.
pub struct Taken {
    /// A request file was present and has been consumed, whatever it turned out to ask for.
    pub answered: bool,
    /// The platform to start instead of `active`, or `None` to keep `active`.
    pub platform: Option<Platform>,
}

/// Act on a pending switch request, if there is one, and return the platform to start with.
///
/// `active` is what [`platform::for_start`] resolved, i.e. what would run if no request existed.
pub fn take_request(files_dir: &Path, active: &Platform) -> Taken {
    let path = files_dir.join(switch::REQUEST_FILE);
    let Ok(request) = fs::read_to_string(&path) else {
        return Taken {
            answered: false,
            platform: None,
        };
    };
    let installed = installed_bases(files_dir);

    let decision = switch::decide(Some(&request), active, &installed);
    // The request is consumed whatever it says: a request that cannot be honoured must not be
    // retried on every start for ever.
    if let Err(error) = fs::remove_file(&path) {
        log::warn!("Could not remove {}: {error}", path.display());
    }

    // Answered either way. The boot menu must not ask again this start even when the choice was
    // the install already running: keying that on "something changed" put the menu in a loop,
    // because choosing the active install is a valid answer that changes nothing.
    let platform = match decision {
        Decision::Nothing => {
            log::info!("Switch request {:?} needs no change", request.trim());
            None
        }
        Decision::ChangeSession { to } => {
            let rootfs = files_dir.join(active.base.root_dir);
            let config_path = format!("{}{CONFIG_FILE}", rootfs.to_string_lossy());
            let config = fs::read_to_string(&config_path).unwrap_or_default();
            let command = to.launch.command();
            match switch::rewrite_launch(&config, command) {
                Some(updated) => match write_atomically(Path::new(&config_path), &updated) {
                    Ok(()) => log::info!("Switched the session to {} in {config_path}", to.name),
                    Err(error) => {
                        log::error!("Could not write {config_path}: {error}");
                        return Taken {
                            answered: true,
                            platform: None,
                        };
                    }
                },
                // Already this session, or no `launch` line to replace: writing the file would
                // drop the setting rather than change it.
                None => log::info!("{config_path} already selects {}, or has no launch", to.name),
            }
            // The rootfs stays; its packages are installed by the usual stage. Re-resolve so the
            // session's own settings (native touch, appearance target) come with it.
            platform::resolve(active.base.id, to.id)
        }
        // Already on disk: nothing is fetched and nothing is deleted. Its own config decides the
        // desktop, so the one chosen inside that install is the one that comes back.
        Decision::Activate { to } => {
            let session = session_in_root(files_dir, to.base).unwrap_or(to.session);
            log::info!("Starting the installed {} with {}", to.base.name, session.name);
            platform::resolve(to.base.id, session.id).or(Some(to))
        }
        // Alongside the existing install: the new rootfs goes in its own directory and the old one
        // is left exactly as it is.
        Decision::AddBase { to } => {
            log::info!(
                "Adding {} with {} beside the existing {}",
                to.base.name,
                to.session.name,
                active.base.name
            );
            Some(to)
        }
        Decision::ReplaceBase { delete, to } => {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|since| since.as_secs())
                .unwrap_or(0);
            let doomed = files_dir.join(switch::doomed_name(delete, nonce));
            let from = files_dir.join(delete);
            log::warn!(
                "Replacing {} with {} with {}: {} becomes {}",
                active.base.name,
                to.base.name,
                to.session.name,
                from.display(),
                doomed.display()
            );
            if let Err(error) = fs::rename(&from, &doomed) {
                // Nothing has been destroyed: keep running the install that is there.
                log::error!("Could not set aside {}: {error}", from.display());
                return Taken {
                    answered: true,
                    platform: None,
                };
            }
            // The marker describes a rootfs that is no longer in service. Remove it before
            // anything can read it again; the new install writes its own at the end of setup.
            let marker = files_dir.join(platform::MARKER_FILE);
            if marker.exists() {
                if let Err(error) = fs::remove_file(&marker) {
                    log::warn!("Could not remove {}: {error}", marker.display());
                }
            }
            Some(to)
        }
    };

    Taken {
        answered: true,
        platform,
    }
}

/// Whether any rootfs is waiting to be deleted.
///
/// Cheap, and asked before the deleting stage claims to have work: a setup stage that returns a
/// handle when it has nothing to do ends the start at "restart the app" instead of launching the
/// desktop (`proot::setup`, the `fully_installed` loop), so this must be exact.
pub fn any_doomed(files_dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(files_dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry
            .file_name()
            .to_str()
            .is_some_and(|name| switch::is_doomed(name) && entry.path().is_dir())
    })
}

/// Delete every rootfs that has been set aside, and report how many bytes went.
///
/// Only names [`switch::doomed_name`] produced are touched, so a bug elsewhere cannot route an
/// arbitrary path into a recursive delete.
pub fn remove_doomed(files_dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(files_dir) else {
        return 0;
    };
    let mut freed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !switch::is_doomed(name) {
            continue;
        }
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let size = size_of_tree(&path);
        log::info!("Deleting the previous install at {} ({size} bytes)", path.display());
        // `remove_tree`, not `remove_dir_all`: a rootfs contains directories the distribution
        // ships read-only (Fedora has sixteen), and their entries cannot be unlinked until the
        // directory itself is made writable. With the standard call a rootfs the user asked to
        // delete would stay on the phone, renamed but present.
        match tree::remove_tree(&path) {
            // Interrupted or partly refused: the next start's stage finishes the job, because the
            // directory is still named as doomed.
            Err(error) => log::warn!("Could not finish deleting {}: {error}", path.display()),
            Ok(()) => freed += size,
        }
    }
    freed
}

/// Rough size of a tree, for the log line. Errors are skipped: this must never be the reason a
/// delete does not happen.
fn size_of_tree(path: &Path) -> u64 {
    let mut total = 0;
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => total += size_of_tree(&entry.path()),
            // Symlinks are counted as nothing: PRoot's link2symlink store is full of them, and
            // following them here could walk out of the tree entirely.
            Ok(kind) if kind.is_file() => total += entry.metadata().map(|m| m.len()).unwrap_or(0),
            _ => {}
        }
    }
    total
}

/// Write by rename, so a reader never sees half a file.
fn write_atomically(path: &Path, contents: &str) -> std::io::Result<()> {
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, contents)?;
    fs::rename(&temporary, path)
}
