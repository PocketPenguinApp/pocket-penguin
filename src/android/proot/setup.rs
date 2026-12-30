use super::process::GuestProcess;
use super::switch;
use crate::{
    android::{
        app::build::PolarBearBackend,
        backend::{
            wayland::{Compositor, TouchMode, WaylandBackend},
            webview::{ErrorVariant, WebviewBackend},
        },
        utils::application_context::get_application_context,
        utils::ndk::{
            density_dpi, dns_servers, long_press_timeout_ms, refresh_rate_millihz, scale_factor,
            touch_slop_px,
        },
    },
    core::{
        config::{
            guest_root, CommandConfig, DOCS_HOME_URL, PIPEWIRE_GUEST_RUNTIME_DIR,
            PULSE_GUEST_SERVER,
        },
        guest_tidy,
        packages::PackageKind,
        platform::{self, AppliesTo},
        tree,
    },
};
use pathdiff::diff_paths;
use sha2::{Digest, Sha256};
use smithay::utils::Clock;
use std::{
    ffi::CString,
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    os::unix::fs::{symlink, PermissionsExt},
    path::{Path, PathBuf},
    process,
    sync::{
        mpsc::{self, Sender},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{SystemTime, UNIX_EPOCH},
};
use tar::Archive;
use winit::platform::android::activity::AndroidApp;
use xz2::read::XzDecoder;

#[derive(Debug)]
pub enum SetupMessage {
    Progress(String),
    Error(String),
}

pub struct SetupOptions {
    pub android_app: AndroidApp,
    pub mpsc_sender: Sender<SetupMessage>,
}

/// Setup is a process that should be done **only once** when the user installed the app.
/// The setup process consists of several stages.
/// Each stage is a function that takes the `SetupOptions` and returns a `StageOutput`.
type SetupStage = Box<dyn Fn(&SetupOptions) -> StageOutput + Send>;

/// Each stage should indicate whether the associated task is done previously or not.
/// Thus, it should return a finished status if the task is done, so that the setup process can move on to the next stage.
/// Otherwise, it should return a `JoinHandle`, so that the setup process can wait for the task to finish, but not block the main thread so that the setup progress can be reported to the user.
///
/// For coding agents: READ THIS BEFORE ADDING WORK HERE.
/// - Heavy/long work belongs inside the spawned thread of a returned `Some(JoinHandle)`, so it runs once at install and surfaces as setup progress.
/// - Simple/light tasks or important settings that must be run every launch (e.g. the Firefox config) can be done inline on the `None` path.
type StageOutput = Option<JoinHandle<()>>;

/// Older versions held these back with `IgnorePkg`. That turned every `pacman -Syu` into a
/// partial upgrade, which fails as soon as Arch updates a library they depend on, so the
/// hold is now removed on every start.
const PIPEWIRE_LEGACY_LOCK_PACKAGES: &[&str] = &[
    "libpipewire",
    "pipewire",
    "pipewire-alsa",
    "pipewire-audio",
    "pipewire-jack",
    "pipewire-pulse",
    "pipewire-v4l2",
    "pipewire-zeroconf",
    "gst-plugin-pipewire",
    "wireplumber",
];

fn setup_arch_fs(options: &SetupOptions) -> StageOutput {
    let context = get_application_context();
    let base = context.platform.base;
    let temp_file = context.data_dir.join(base.rootfs_archive_file);
    let fs_root = Path::new(guest_root());
    let extracted_dir = context.data_dir.join(base.rootfs_top_dir);
    let mpsc_sender = options.mpsc_sender.clone();
    let rootfs_url = base.rootfs_url;
    let base_name = base.name;
    // Moved into the extract thread, which records the stamp once the tree is in place.
    let base_id = base.id;

    // Every later stage writes into this tree from the host side — Firefox's profile, the bwrap
    // shim, the session launcher, the overlay — as the uid that owns it. A directory the
    // distribution ships without its owner-write bit refuses those writes (Fedora ships sixteen,
    // `/root` and `/usr/bin` among them), which panicked the Firefox stage on the first Fedora
    // start. Relax them once per install, stamped on the host side so the tree is not re-walked at
    // every start and so the guest keeps no stray marker of ours.
    //
    // This repairs an install that is already on the phone. A *fresh* install has no tree yet when
    // this runs, so the same repair is applied again inside the extract thread below, right after
    // the rename puts the tree in place — without that, the first start of a new base installs
    // every package and then dies on the first host-side write.
    let writable_stamp = context.data_dir.join(format!(".writable-{}", base.id));
    if fs_root.exists() && !writable_stamp.exists() {
        match tree::permit_owner_writes(fs_root) {
            Ok(changed) => {
                if changed > 0 {
                    log::info!("Made {changed} guest directories writable by the app");
                }
                if let Err(error) = fs::write(&writable_stamp, base.id) {
                    log::warn!("Could not record the writable stamp: {error}");
                }
            }
            // Worth a line, not a stop: the stage that needs a directory will say which one.
            Err(error) => log::warn!("Could not relax the guest's directory modes: {error}"),
        }
    }

    // Only run if the fs_root is missing or empty
    // TODO: Setup integration test to make sure on clean install, the fs_root is either non existent or empty
    let need_setup = fs_root.read_dir().map_or(true, |mut d| d.next().is_none());
    if need_setup {
        return Some(thread::spawn(move || {
            // Download if the archive doesn't exist
            loop {
                if !temp_file.exists() {
                    mpsc_sender
                        .send(SetupMessage::Progress(format!(
                            "Downloading {base_name}..."
                        )))
                        .expect("Failed to send log message");

                    let response = reqwest::blocking::get(rootfs_url)
                        .expect("Failed to download the Linux filesystem");

                    let total_size = response.content_length().unwrap_or(0);
                    let mut file = File::create(&temp_file)
                        .expect("Failed to create the temporary file for the Linux filesystem");

                    let mut downloaded = 0u64;
                    let mut buffer = [0u8; 8192];
                    let mut reader = response;
                    let mut last_percent = 0;

                    loop {
                        let n = reader
                            .read(&mut buffer)
                            .expect("Failed to read from response");
                        if n == 0 {
                            break;
                        }
                        file.write_all(&buffer[..n])
                            .expect("Failed to write to file");
                        downloaded += n as u64;
                        if total_size > 0 {
                            let percent = (downloaded * 100 / total_size).min(100) as u8;
                            if percent != last_percent {
                                let downloaded_mb = downloaded as f64 / 1024.0 / 1024.0;
                                let total_mb = total_size as f64 / 1024.0 / 1024.0;
                                mpsc_sender
                                    .send(SetupMessage::Progress(format!(
                                        "Downloading {}... {}% ({:.2} MB / {:.2} MB)",
                                        base_name, percent, downloaded_mb, total_mb
                                    )))
                                    .unwrap_or(());
                                last_percent = percent;
                            }
                        }
                    }
                }

                mpsc_sender
                    .send(SetupMessage::Progress(
                        "Extracting the Linux filesystem...".to_string(),
                    ))
                    .expect("Failed to send log message");

                // Ensure the extracted directory is clean. `remove_dir_all` is not enough:
                // a distribution ships directories without write permission (Fedora has sixteen),
                // and the entries inside one of those cannot be unlinked, so the removal fails part
                // way and the extract that follows hits EEXIST on the first symlink it meets.
                if let Err(e) = tree::remove_tree(&extracted_dir) {
                    // Extracting into a dirty tree fails identically every time, so say so instead
                    // of looping on it.
                    mpsc_sender
                        .send(SetupMessage::Error(format!(
                            "Could not clear {}: {}",
                            extracted_dir.display(),
                            e
                        )))
                        .unwrap_or(());
                    return;
                }

                // Extract tar file directly to the final destination
                let tar_file =
                    File::open(&temp_file).expect("Failed to open the downloaded Linux filesystem");
                let tar = XzDecoder::new(tar_file);
                let mut archive = Archive::new(tar);

                // Try to extract, if it fails, remove temp file and restart download
                if let Err(e) = archive.unpack(context.data_dir.clone()) {
                    // Clean up the failed extraction
                    let _ = tree::remove_tree(&extracted_dir);
                    let _ = fs::remove_file(&temp_file);

                    mpsc_sender
                        .send(SetupMessage::Error(format!(
                            "Failed to extract the Linux filesystem: {}. Restarting download...",
                            e
                        )))
                        .unwrap_or(());

                    // Continue the outer loop to retry the download
                    continue;
                }

                // If we get here, extraction was successful
                break;
            }

            // Move the extracted files to the final destination. Create the parent first: Arch's
            // root is `files/arch`, whose parent always exists, but every base added since lives at
            // `roots/<id>` and nothing else creates `roots/`. Without this the extract succeeds and
            // the rename fails with ENOENT, which is what happened on the first Fedora install.
            if let Some(parent) = fs_root.parent() {
                fs::create_dir_all(parent)
                    .expect("Failed to create the parent directory of the guest root");
            }
            fs::rename(&extracted_dir, fs_root)
                .expect("Failed to rename extracted files to final destination");

            // Now that the tree exists, relax the directory modes the distribution shipped. This
            // has to happen here rather than at the top of the stage: on a fresh install the rootfs
            // does not exist when the stage begins, so a check there is skipped entirely and every
            // later host-side write still meets a read-only directory. That is exactly how the
            // first Fedora install died — dnf reported `Complete!` and the Firefox stage then
            // panicked with PermissionDenied on `/usr/lib/firefox`, because Fedora ships
            // /usr/bin, /usr/lib, /usr/lib64 and /root as 0555 where Arch ships 0755.
            match tree::permit_owner_writes(fs_root) {
                Ok(changed) => {
                    if changed > 0 {
                        log::info!("Made {changed} guest directories writable by the app");
                    }
                    if let Err(error) = fs::write(&writable_stamp, base_id) {
                        log::warn!("Could not record the writable stamp: {error}");
                    }
                }
                // Worth a line, not a stop: the stage that needs a directory will say which one.
                Err(error) => log::warn!("Could not relax the guest's directory modes: {error}"),
            }

            // Clean up the temporary file
            fs::remove_file(&temp_file).expect("Failed to remove temporary file");
        }));
    }
    None
}

fn simulate_linux_sysdata_stage(options: &SetupOptions) -> StageOutput {
    let fs_root = Path::new(guest_root());
    let mpsc_sender = options.mpsc_sender.clone();

    if !fs_root.join("proc/.version").exists() {
        return Some(thread::spawn(move || {
            mpsc_sender
                .send(SetupMessage::Progress(
                    "Simulating Linux system data...".to_string(),
                ))
                .expect(&format!("Failed to send log message"));

            // Create necessary directories - don't fail if they already exist
            let _ = fs::create_dir_all(fs_root.join("proc"));
            let _ = fs::create_dir_all(fs_root.join("sys"));
            let _ = fs::create_dir_all(fs_root.join("sys/.empty"));

            // Set permissions - only try to set permissions if we're on Unix and have the capability
            #[cfg(unix)]
            {
                // Try to set permissions, but don't fail if we can't
                let _ =
                    fs::set_permissions(fs_root.join("proc"), fs::Permissions::from_mode(0o700));
                let _ = fs::set_permissions(fs_root.join("sys"), fs::Permissions::from_mode(0o700));
                let _ = fs::set_permissions(
                    fs_root.join("sys/.empty"),
                    fs::Permissions::from_mode(0o700),
                );
            }

            // Create fake proc files
            let proc_files = [
                    ("proc/.loadavg", "0.12 0.07 0.02 2/165 765\n"),
                    ("proc/.stat", "cpu  1957 0 2877 93280 262 342 254 87 0 0\ncpu0 31 0 226 12027 82 10 4 9 0 0\n"),
                    ("proc/.uptime", "124.08 932.80\n"),
                    ("proc/.version", "Linux version 6.2.1 (proot@termux) (gcc (GCC) 12.2.1 20230201, GNU ld (GNU Binutils) 2.40) #1 SMP PREEMPT_DYNAMIC Wed, 01 Mar 2023 00:00:00 +0000\n"),
                    ("proc/.vmstat", "nr_free_pages 1743136\nnr_zone_inactive_anon 179281\nnr_zone_active_anon 7183\n"),
                    ("proc/.sysctl_entry_cap_last_cap", "40\n"),
                    ("proc/.sysctl_inotify_max_user_watches", "4096\n"),
                ];

            for (path, content) in proc_files {
                let _ = fs::write(fs_root.join(path), content)
                    .expect(&format!("Permission denied while writing to {}", path));
            }
        }));
    }
    None
}

/// Step 0. Finish a switch: delete any rootfs that was set aside for deletion.
///
/// Runs before the new rootfs is fetched, so the storage is free when the download needs it, and
/// runs on every start, which is what finishes a delete that was interrupted — the directory keeps
/// its doomed name until it is gone.
///
/// **Returns `None` when there is nothing set aside, which is almost always.** A stage that hands
/// back a handle is a stage with work: the loop below passes the rest of setup to a worker thread
/// and ends that start with "restart the app" rather than launching the desktop. Claiming work on
/// every start therefore stops the desktop ever starting again — it did, on the device, before this
/// check existed.
fn remove_previous_install(_: &SetupOptions) -> StageOutput {
    let files_dir = get_application_context().data_dir.clone();
    if !switch::any_doomed(&files_dir) {
        return None;
    }
    Some(thread::spawn(move || {
        let freed = switch::remove_doomed(&files_dir);
        if freed > 0 {
            log::info!("Freed {} MiB from the previous install", freed / (1024 * 1024));
        }
    }))
}

fn setup_machine_id(_: &SetupOptions) -> StageOutput {
    let fs_root = Path::new(guest_root());
    let machine_id = fs_root.join("etc/machine-id");

    let existing = fs::read_to_string(&machine_id).unwrap_or_default();
    if !is_valid_machine_id(&existing) {
        if let Some(parent) = machine_id.parent() {
            fs::create_dir_all(parent).expect("Failed to create /etc for machine-id");
        }

        let _ = fs::set_permissions(&machine_id, fs::Permissions::from_mode(0o644));
        fs::write(&machine_id, format!("{}\n", generate_machine_id()))
            .expect("Failed to write machine-id");
        let _ = fs::set_permissions(&machine_id, fs::Permissions::from_mode(0o444));
        log::info!("Seeded guest /etc/machine-id");
    }

    let dbus_dir = fs_root.join("var/lib/dbus");
    fs::create_dir_all(&dbus_dir).expect("Failed to create /var/lib/dbus");
    let dbus_machine_id = dbus_dir.join("machine-id");
    match fs::symlink_metadata(&dbus_machine_id) {
        Ok(_) => {}
        Err(err) if err.kind() == ErrorKind::NotFound => {
            symlink("/etc/machine-id", &dbus_machine_id)
                .expect("Failed to symlink /var/lib/dbus/machine-id");
        }
        Err(err) => panic!("Failed to inspect /var/lib/dbus/machine-id: {}", err),
    }

    None
}

fn is_valid_machine_id(value: &str) -> bool {
    let value = value.trim();
    value.len() == 32
        && value.chars().all(|c| c.is_ascii_hexdigit())
        && value.chars().any(|c| c != '0')
}

fn generate_machine_id() -> String {
    if let Ok(uuid) = fs::read_to_string("/proc/sys/kernel/random/uuid") {
        let id = uuid.trim().replace('-', "").to_ascii_lowercase();
        if is_valid_machine_id(&id) {
            return id;
        }
    }

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    format!("{:016x}{:016x}", nanos as u64, process::id() as u64)
}

fn install_dependencies(options: &SetupOptions) -> StageOutput {
    let SetupOptions {
        mpsc_sender,
        android_app: _,
    } = options;

    let context = get_application_context();
    let CommandConfig {
        check,
        install,
        launch: _,
    } = context.local_config.command;

    // The registry knows which package manager this base has; the config does not. Its `check` and
    // `install` are compiled-in pacman defaults, so a Fedora install would run `pacman -Syu` inside
    // Fedora and fail. A user who has written their own commands into the guest's
    // `localdesktop.toml` still wins, which is why this compares against the defaults rather than
    // ignoring the config outright. For Arch the two are identical by invariant test
    // (`xfce_install_command_is_unchanged`), so nothing changes there.
    let defaults = crate::core::config::CommandConfig::default();
    let platform = context.platform;
    let check = if check == defaults.check {
        platform.check_command()
    } else {
        check
    };
    let install = if install == defaults.install {
        platform.install_command()
    } else {
        install
    };

    // The closure takes `check`; the error message needs it too, so keep a copy.
    let queried = check.clone();
    let installed = move || {
        GuestProcess {
            command: check.clone(),
            user: None,
            log: None,
        }
        .run()
        .status
        .success()
    };

    if installed() {
        return None;
    }

    release_pipewire_package_lock();

    let mpsc_sender = mpsc_sender.clone();
    let packages = get_application_context().platform.base.packages;
    return Some(thread::spawn(move || {
        const MAX_INSTALL_ATTEMPTS: usize = 10;

        // Install dependencies until `check` succeeds.
        for attempt in 1..=MAX_INSTALL_ATTEMPTS {
            // Android kills the whole app, package manager and all, so a lock file can be left
            // behind with no holder. pacman's is a plain file and deleting it is the documented
            // recovery; dpkg's and rpm's are held with flock, where the file's presence means a
            // live holder and removing it would corrupt a real transaction.
            if packages.stale_lock_is_removable() {
                let output = GuestProcess {
                    command: format!("rm -f /{}", packages.busy_lock()),
                    user: None,
                    log: None,
                }
                .run();
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            let sender = mpsc_sender.clone();
            let install_result = GuestProcess {
                command: install.clone(),
                user: None,
                log: Some(Arc::new(move |it| {
                    sender
                        .send(SetupMessage::Progress(it))
                        .expect("Failed to send log message");
                })),
            }
            .run();
            let last_install_succeeded = install_result.status.success();

            if installed() {
                return;
            }
            mpsc_sender
                .send(SetupMessage::Progress(format!(
                    "Retrying installation... (attempt {}/{})",
                    attempt, MAX_INSTALL_ATTEMPTS
                )))
                .expect("Failed to send dependency install progress");

            if attempt == MAX_INSTALL_ATTEMPTS {
                // Two very different failures end up here, and blaming the network for both sends
                // whoever reads it to the wrong place. If the package manager exited cleanly and
                // the check still fails, the packages are installed and the check is wrong — a
                // name the package manager accepts but the query does not, such as Fedora's
                // `Thunar` against `rpm -q thunar`.
                let error_message = if last_install_succeeded {
                    format!(
                        "The desktop packages installed, but this platform's check command still \
                         reports them missing after {} attempts, so one of the names it queries is \
                         wrong: {}",
                        MAX_INSTALL_ATTEMPTS, queried
                    )
                } else {
                    format!(
                        "Failed to install desktop dependencies after {} attempts. Please check your net connection and try restarting the app.",
                        MAX_INSTALL_ATTEMPTS
                    )
                };
                mpsc_sender
                    .send(SetupMessage::Error(error_message.clone()))
                    .unwrap_or(());
                panic!("{}", error_message);
            }
        }
    }));
}

fn release_pipewire_package_lock() {
    let pacman_conf = Path::new(guest_root()).join("etc/pacman.conf");
    let content = match fs::read_to_string(&pacman_conf) {
        Ok(content) => content,
        Err(error) => {
            log::warn!(
                "Skipping PipeWire pacman unlock; failed to read {}: {error}",
                pacman_conf.display()
            );
            return;
        }
    };

    let updated = remove_pacman_ignore_pkg(&content, PIPEWIRE_LEGACY_LOCK_PACKAGES);
    if updated != content {
        match fs::write(&pacman_conf, updated) {
            Ok(()) => log::info!("Removed the old guest PipeWire package hold from pacman.conf"),
            Err(error) => log::warn!("Failed to remove the PipeWire package hold: {error}"),
        }
    }
}

fn setup_pipewire_package_lock(_: &SetupOptions) -> StageOutput {
    release_pipewire_package_lock();
    None
}

/// pacman runs `systemd-sysusers` when a package adds a system user, and the way it rewrites
/// `/etc/passwd` and `/etc/group` leaves PRoot's recorded mode at 600. A normal user then can't
/// read them: `whoami` fails, and so do pacman and makepkg. This hook puts the mode back after
/// every transaction.
const ACCOUNT_FILES_HOOK: &str = "[Trigger]
Type = Package
Operation = Install
Operation = Upgrade
Operation = Remove
Target = *

[Action]
Description = Keeping /etc/passwd and /etc/group readable for normal users...
When = PostTransaction
Exec = /usr/bin/chmod 644 /etc/passwd /etc/group
";

fn setup_account_files(_: &SetupOptions) -> StageOutput {
    let hooks_dir = Path::new(guest_root()).join("etc/pacman.d/hooks");
    let hook = hooks_dir.join("zz-localdesktop-account-files.hook");
    if fs::read_to_string(&hook).is_ok_and(|current| current == ACCOUNT_FILES_HOOK) {
        return None;
    }

    if let Err(error) =
        fs::create_dir_all(&hooks_dir).and_then(|_| fs::write(&hook, ACCOUNT_FILES_HOOK))
    {
        log::warn!("Failed to install the account files pacman hook: {error}");
        return None;
    }
    // Fix installs where pacman already ran it.
    GuestProcess {
        command: "chmod 644 /etc/passwd /etc/group".into(),
        user: None,
        log: None,
    }
    .run();
    log::info!("Installed the account files pacman hook");
    None
}

/// Whether to forward real `wl_touch` events instead of emulating a mouse.
///
/// The session decides, because this is a property of the desktop rather than of the phone: KDE
/// Plasma Mobile drags, flicks and handles edge swipes itself and needs real touches, while Xfce
/// expects a pointer. `Session::native_touch` in the registry holds that, and it is the authority
/// here — reading only the config meant a base whose root has no `localdesktop.toml` (every root a
/// platform switch creates) silently fell back to mouse emulation, which presents as an app drawer
/// that will not open and gestures that do nothing. Arch escaped it only because its config has
/// been carrying `[input] native_touch = true` by hand since before the registry existed.
///
/// An explicit setting still wins, in either the app's settings or the guest's own config: a value
/// that differs from the built-in default was put there by someone on purpose.
fn native_touch() -> bool {
    let configured = get_application_context().local_config.input.native_touch;
    if configured != crate::core::config::InputConfig::default().native_touch {
        return configured;
    }
    get_application_context().platform.session.native_touch
}

fn setup_firefox_config(_: &SetupOptions) -> StageOutput {
    // Create the Firefox root directory if it doesn't exist
    let firefox_root = format!("{}/usr/lib/firefox", guest_root());
    let _ = fs::create_dir_all(&firefox_root).expect("Failed to create Firefox root directory");

    // Create the defaults/pref directory
    let pref_dir = format!("{}/defaults/pref", firefox_root);
    let _ = fs::create_dir_all(&pref_dir).expect("Failed to create Firefox pref directory");

    // Create autoconfig.js in defaults/pref
    let autoconfig_js = r#"pref("general.config.filename", "localdesktop.cfg");
pref("general.config.obscure_value", 0);
pref("general.config.sandbox_enabled", false);
"#;

    let _ = fs::write(format!("{}/autoconfig.js", pref_dir), autoconfig_js)
        .expect("Failed to write Firefox autoconfig.js");

    // Create localdesktop.cfg in the Firefox root directory
    let firefox_cfg = r#"// Auto updated by Local Desktop on each startup, do not edit manually
defaultPref("media.cubeb.sandbox", false);
defaultPref("security.sandbox.content.level", 0);
defaultPref("media.allow-audio-non-utility", true);
defaultPref("media.rdd-process.enabled", false);

try {
  var { SandboxUtils } = ChromeUtils.importESModule("resource://gre/modules/SandboxUtils.sys.mjs");
  SandboxUtils.maybeWarnAboutDisabledContentSandbox = () => {};
  SandboxUtils.observeContentSandboxPref = () => {};
} catch (_) {}
"#; // It is required that the first line of this file is a comment, even if you have nothing to comment. Docs: https://support.mozilla.org/en-US/kb/customizing-firefox-using-autoconfig

    let _ = fs::write(format!("{}/localdesktop.cfg", firefox_root), firefox_cfg)
        .expect("Failed to write Firefox configuration");

    None
}

#[derive(Debug)]
enum KvLine {
    Entry {
        key: String,
        value: String,
        prefix: String,
        delimiter: char,
    },
    Other(String),
}

fn parse_kv_lines(content: &str, delimiter: char) -> Vec<KvLine> {
    content
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
                return KvLine::Other(line.to_string());
            }
            if let Some((left, right)) = line.split_once(delimiter) {
                let key = left.trim().to_string();
                if key.is_empty() {
                    return KvLine::Other(line.to_string());
                }
                let prefix_len = line.len() - trimmed.len();
                let prefix = line[..prefix_len].to_string();
                let value = right.trim().to_string();
                KvLine::Entry {
                    key,
                    value,
                    prefix,
                    delimiter,
                }
            } else {
                KvLine::Other(line.to_string())
            }
        })
        .collect()
}

fn set_kv_value(lines: &mut Vec<KvLine>, key: &str, value: &str, delimiter: char) {
    let mut updated = false;
    for line in lines.iter_mut() {
        if let KvLine::Entry {
            key: entry_key,
            value: entry_value,
            ..
        } = line
        {
            if entry_key == key {
                *entry_value = value.to_string();
                updated = true;
            }
        }
    }
    if !updated {
        lines.push(KvLine::Entry {
            key: key.to_string(),
            value: value.to_string(),
            prefix: String::new(),
            delimiter,
        });
    }
}

fn render_kv_lines(lines: &[KvLine]) -> String {
    let mut out: Vec<String> = Vec::new();
    for line in lines {
        match line {
            KvLine::Entry {
                key,
                value,
                prefix,
                delimiter,
            } => out.push(format!("{}{}{} {}", prefix, key, delimiter, value)),
            KvLine::Other(raw) => out.push(raw.to_string()),
        }
    }
    let mut content = out.join("\n");
    content.push('\n');
    content
}

fn upsert_kv_file(path: &Path, delimiter: char, updates: &[(&str, String)]) {
    let content = fs::read_to_string(path).unwrap_or_default();
    let mut lines = parse_kv_lines(&content, delimiter);
    for (key, value) in updates {
        set_kv_value(&mut lines, key, value, delimiter);
    }
    let content = render_kv_lines(&lines);
    fs::write(path, content).expect("Failed to write key/value file");
}

fn remove_pacman_ignore_pkg(content: &str, packages: &[&str]) -> String {
    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();

    let Some(options_start) = lines.iter().position(|line| line.trim() == "[options]") else {
        let mut out = lines.join("\n");
        out.push('\n');
        return out;
    };

    let options_end = lines
        .iter()
        .enumerate()
        .skip(options_start + 1)
        .find(|(_, line)| {
            let trimmed = line.trim();
            trimmed.starts_with('[') && trimmed.ends_with(']')
        })
        .map(|(index, _)| index)
        .unwrap_or(lines.len());

    for line in lines.iter_mut().take(options_end).skip(options_start + 1) {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') {
            continue;
        }

        let Some((key, existing)) = trimmed.split_once('=') else {
            continue;
        };
        if key.trim() != "IgnorePkg" {
            continue;
        }

        let remaining = existing
            .split_whitespace()
            .filter(|value| !packages.iter().any(|package| package == value))
            .collect::<Vec<_>>()
            .join(" ");
        *line = if remaining.is_empty() {
            "IgnorePkg   =".to_string()
        } else {
            format!("IgnorePkg   = {remaining}")
        };
    }

    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn setup_fake_bwrap(_: &SetupOptions) -> StageOutput {
    let fs_root = Path::new(guest_root());
    let wrapper_path = fs_root.join("usr/local/bin/bwrap");

    // bwrap (Bubblewrap) requires Linux user namespaces (CLONE_NEWUSER) which are
    // blocked by Android SELinux. We replace it with a shim that strips all
    // namespace/sandbox flags and directly exec's the target binary.
    // This unblocks glycin-svg (used by Onboard) which sandbox-loads SVG files via bwrap.
    let wrapper = r#"#!/bin/sh
# bwrap shim for proot/Android: namespaces are unavailable, exec directly.
# Strips all bwrap sandbox/namespace/bind flags, then exec's the target binary.
while [ $# -gt 0 ]; do
    case "$1" in
        # Three-argument flags (flag + src/key + dest/value)
        --ro-bind|--bind|--dev-bind|--bind-try|--ro-bind-try|--dev-bind-try|\
        --file|--bind-data|--ro-bind-data|--symlink|\
        --setenv|--chmod) shift 3 ;;
        # Two-argument flags (flag + single arg)
        --tmpfs|--proc|--dir|\
        --unsetenv|--perms|--cap-add|--cap-drop|\
        --seccomp|--add-seccomp-fd|--info-fd|--json-status-fd|\
        --block-fd|--userns-block-fd|--userns|--userns2|\
        --pidns|--chdir|--dev|--mqueue) shift 2 ;;
        # Zero-argument flags
        --unshare-all|--unshare-user|--unshare-user-try|--unshare-pid|\
        --unshare-ipc|--unshare-net|--unshare-uts|--unshare-cgroup|\
        --unshare-cgroup-try|--share-net|--remount-ro|\
        --as-pid-1|--die-with-parent|--new-session|--clearenv) shift ;;
        --) shift; break ;;
        *) break ;;
    esac
done
exec "$@"
"#;

    let _ = fs::create_dir_all(
        wrapper_path
            .parent()
            .expect("Failed to read bwrap wrapper parent directory"),
    );
    fs::write(&wrapper_path, wrapper).expect("Failed to write bwrap wrapper");
    fs::set_permissions(&wrapper_path, fs::Permissions::from_mode(0o755))
        .expect("Failed to mark bwrap wrapper executable");

    None
}

fn setup_chromium_no_sandbox(_: &SetupOptions) -> StageOutput {
    let fs_root = Path::new(guest_root());

    // Chromium's sandbox needs CLONE_NEWUSER, which Android SELinux blocks, so every
    // Chromium/Electron app has to be started with --no-sandbox. Electron apps pick that up
    // from ELECTRON_DISABLE_SANDBOX (exported by startxfce4-localdesktop), but Chromium itself
    // only takes the flag, and its desktop entry hardcodes an absolute path that a
    // /usr/local/bin wrapper cannot intercept. So shadow the affected application entries in
    // the user's own XDG directory, re-running every session to catch newly installed apps.
    write_executable(
        &fs_root.join("usr/local/bin/localdesktop-no-sandbox-entries"),
        r#"#!/bin/sh
target_dir="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
mkdir -p "$target_dir" || exit 0

for src in /usr/share/applications/*.desktop /usr/local/share/applications/*.desktop; do
    [ -f "$src" ] || continue

    prog=$(sed -n 's/^Exec=//p' "$src" | head -n1 | awk '{print $1}')
    [ -n "$prog" ] || continue
    case "$prog" in
        /*) bin="$prog" ;;
        *) bin=$(command -v "$prog" 2>/dev/null) || continue ;;
    esac
    bin=$(readlink -f "$bin" 2>/dev/null)
    [ -n "$bin" ] || continue

    # Every Chromium/Electron build ships the setuid sandbox helper next to its binary,
    # or one level up when the launcher lives in a bin/ subdirectory.
    dir=$(dirname "$bin")
    [ -e "$dir/chrome-sandbox" ] || [ -e "$dir/../chrome-sandbox" ] || continue

    dst="$target_dir/$(basename "$src")"
    # Leave alone anything the user wrote themselves.
    if [ -e "$dst" ] && ! grep -q '^X-LocalDesktop-NoSandbox=' "$dst"; then
        continue
    fi

    awk '
        /^\[Desktop Entry\]/ && !seen { print; print "X-LocalDesktop-NoSandbox=true"; seen = 1; next }
        /^Exec=/ && !/--no-sandbox/ { sub(/^Exec=[^ ]+/, "& --no-sandbox") }
        { print }
    ' "$src" > "$dst"
done
"#,
    );

    // Same flag for terminal launches, following the /usr/local/bin PATH-priority pattern.
    // --disable-gpu-memory-buffer-video-frames: see BRAVE_FLAGS in startplasmamobile-localdesktop
    // (green video frames from Chromium's software-video frame pool).
    write_executable(
        &fs_root.join("usr/local/bin/chromium"),
        r#"#!/bin/sh
[ -x /usr/bin/chromium ] || { echo "chromium is not installed" >&2; exit 127; }
exec /usr/bin/chromium --no-sandbox --disable-gpu-memory-buffer-video-frames "$@"
"#,
    );

    None
}

fn setup_onboard_signal_fix(_: &SetupOptions) -> StageOutput {
    let fs_root = Path::new(guest_root());
    let wrapper_path = fs_root.join("usr/local/bin/onboard");

    // proot intercepts fstat() on socket fds and follows /proc/self/fd/N which points
    // to "socket:[inode]" — not a real path. Python 3.14's signal.set_wakeup_fd()
    // calls fstat(fd) to validate the wakeup socket, which fails with ENOENT under proot.
    // We install a wrapper at /usr/local/bin/onboard (higher PATH priority than /usr/sbin)
    // that monkey-patches signal.set_wakeup_fd to swallow OSError before launching the
    // real Onboard binary.
    let wrapper = r#"#!/usr/bin/python3
# Onboard wrapper for proot/Android: patches signal.set_wakeup_fd to handle
# OSError (ENOENT) caused by proot's fstat translation on socket file descriptors.
import signal as _signal
_orig_swf = _signal.set_wakeup_fd
def _safe_swf(fd, **kwargs):
    try:
        return _orig_swf(fd, **kwargs)
    except OSError:
        return -1
_signal.set_wakeup_fd = _safe_swf

import runpy, sys
sys.argv[0] = '/usr/sbin/onboard'
runpy.run_path('/usr/sbin/onboard', run_name='__main__')
"#;

    let _ = fs::create_dir_all(
        wrapper_path
            .parent()
            .expect("Failed to read onboard wrapper parent directory"),
    );
    fs::write(&wrapper_path, wrapper).expect("Failed to write onboard wrapper");
    fs::set_permissions(&wrapper_path, fs::Permissions::from_mode(0o755))
        .expect("Failed to mark onboard wrapper executable");

    None
}

fn chroot_home_dir(fs_root: &Path, username: &str) -> PathBuf {
    if username == "root" {
        fs_root.join("root")
    } else {
        fs_root.join(format!("home/{username}"))
    }
}

fn write_executable(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(path, contents).expect("Failed to write executable script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .expect("Failed to mark executable script");
}

/// Map Android density to a whole-number UI scale factor (same baseline as the old LXQt setup).
fn android_ui_scale(density_dpi: i32) -> i32 {
    ((density_dpi as f32) / 160.0 * 1.1).max(1.0).round() as i32
}

/// GSettings defaults for the guest, in `/usr/share/glib-2.0/schemas`.
const GSCHEMA_OVERRIDE: &str = "90_localdesktop.gschema.override";

fn setup_xfce_wayland(options: &SetupOptions) -> StageOutput {
    let fs_root = Path::new(guest_root());
    let username = get_application_context().local_config.user.username;
    let home_dir = chroot_home_dir(fs_root, &username);
    let labwc_dir = home_dir.join(".config/xfce4/labwc");

    let ui_scale = android_ui_scale(density_dpi(&options.android_app));
    // Xft uses 96 as the default logical DPI; multiply by scale for HiDPI fonts.
    let xft_dpi = ui_scale * 96;

    // Still useful for Xwayland clients started by labwc.
    let xresources_path = home_dir.join(".Xresources");
    let _ = fs::create_dir_all(
        xresources_path
            .parent()
            .expect("Failed to read Xresources parent directory"),
    );
    upsert_kv_file(&xresources_path, ':', &[("Xft.dpi", xft_dpi.to_string())]);

    // xfconf is read when xfce4-session starts; agent toggles must exist before launch
    // (https://docs.xfce.org/xfce/xfce4-session/advanced — SSH and GPG Agents).
    let xfconf_dir = home_dir.join(".config/xfce4/xfconf/xfce-perchannel-xml");
    let _ = fs::create_dir_all(&xfconf_dir);
    fs::write(
        xfconf_dir.join("xfce4-session.xml"),
        r#"<?xml version="1.0" encoding="UTF-8"?>

<channel name="xfce4-session" version="1.0">
  <property name="startup" type="empty">
    <property name="ssh-agent" type="empty">
      <property name="enabled" type="bool" value="false"/>
    </property>
    <property name="gpg-agent" type="empty">
      <property name="enabled" type="bool" value="false"/>
    </property>
  </property>
</channel>
"#,
    )
    .expect("Failed to write xfce4-session xfconf defaults");
    fs::write(
        xfconf_dir.join("xsettings.xml"),
        &format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>

<channel name="xsettings" version="1.0">
  <property name="Xft" type="empty">
    <property name="DPI" type="int" value="{xft_dpi}"/>
  </property>
</channel>
"#
        ),
    )
    .expect("Failed to write xsettings xfconf defaults");

    // https://docs.xfce.org/xfce/getting-started — `startxfce4 --wayland` starts the
    // session manager, panel, compositor (labwc), and desktop manager.
    write_executable(
        &fs_root.join("usr/local/bin/startxfce4-localdesktop"),
        &format!(
            r#"#!/bin/sh
# Pick up our GSettings defaults (see {GSCHEMA_OVERRIDE}) until a pacman hook recompiles them.
schemas=/usr/share/glib-2.0/schemas
[ "$schemas/{GSCHEMA_OVERRIDE}" -nt "$schemas/gschemas.compiled" ] && glib-compile-schemas "$schemas"
export PIPEWIRE_RUNTIME_DIR={PIPEWIRE_GUEST_RUNTIME_DIR}
export PULSE_SERVER={PULSE_GUEST_SERVER}
: "${{XDG_RUNTIME_DIR:={PIPEWIRE_GUEST_RUNTIME_DIR}}}"
export XDG_RUNTIME_DIR
# Electron adds --no-sandbox when this is set; Android has no user namespaces for it to use.
export ELECTRON_DISABLE_SANDBOX=1
# GPU rendering through the app's render node (see /usr/local/lib/localdesktop-gpu-env.sh): labwc
# composites on the GPU, as KWin does in the Plasma Mobile session, and apps render on Zink.
if [ -r /usr/local/lib/localdesktop-gpu-env.sh ]; then
    . /usr/local/lib/localdesktop-gpu-env.sh
    export LD_PRELOAD="${{LD_PRELOAD:+$LD_PRELOAD }}${{LOCALDESKTOP_GPU_PRELOAD# }}"
fi
exec startxfce4 --wayland "$@"
"#
        ),
    );

    // Runs from ~/.config/autostart once xfsettingsd is up; reinforces pre-seeded /Xft/DPI and
    // refreshes the --no-sandbox application entries for anything installed since last session.
    write_executable(
        &fs_root.join("usr/local/bin/localdesktop-xfce-session-init"),
        &format!(
            r#"#!/bin/sh
for _ in $(seq 1 50); do
    xfconf-query -c xsettings -lv >/dev/null 2>&1 && break
    sleep 0.1
done

xfconf-query -c xsettings -p /Xft/DPI -n -t int -s {xft_dpi} 2>/dev/null || \
xfconf-query -c xsettings -p /Xft/DPI -t int -s {xft_dpi}

# labwc gives keyboard focus to a top-layer panel each time it maps, and an auto-hiding dock maps
# again whenever a window moves over or away from it, taking focus from the window being typed in.
xfconf-query -c xfce4-panel -p /panels/panel-2/autohide-behavior -s 0 2>/dev/null

/usr/local/bin/localdesktop-no-sandbox-entries
/usr/local/bin/localdesktop-fonts &
/usr/local/bin/localdesktop-notify-bridge &
/usr/local/bin/localdesktop-update daemon &
/usr/local/bin/localdesktop-appearance watch xfce &

# Xfce opens links through its own preferred browser, not mimeapps.list, and ships Firefox as the
# default. Brave may be installed later, so check each session; an existing file is the user's choice.
helpers="${{XDG_CONFIG_HOME:-$HOME/.config}}/xfce4/helpers.rc"
if [ ! -e "$helpers" ] && command -v brave-origin-nightly >/dev/null; then
    mkdir -p "$(dirname "$helpers")"
    echo WebBrowser=brave-origin-nightly > "$helpers"
fi
"#
        ),
    );

    // Squeekboard notices when a text field gets focus, through labwc's input-method protocol, and
    // types itself or has the Android keyboard type instead (see `localdesktop-keyboard-relay`).
    let _ = fs::write(
        fs_root
            .join("usr/share/glib-2.0/schemas")
            .join(GSCHEMA_OVERRIDE),
        "[org.gnome.desktop.a11y.applications]\nscreen-keyboard-enabled=true\n",
    );
    // For apps that don't report focused text fields (X11 apps, for one).
    write_executable(
        &fs_root.join("usr/local/bin/localdesktop-keyboard"),
        r#"#!/bin/sh
LOCALDESKTOP_TOUCH_KEYBOARD=1
. /tmp/localdesktop-output 2>/dev/null
if [ "$LOCALDESKTOP_TOUCH_KEYBOARD" = 0 ]; then
    touch /tmp/localdesktop-keyboard
    exit
fi
osk() { gdbus call --session --dest sm.puri.OSK0 --object-path /sm/puri/OSK0 "$@"; }
case "$(osk --method org.freedesktop.DBus.Properties.Get sm.puri.OSK0 Visible 2>/dev/null)" in
    *true*) osk --method sm.puri.OSK0.SetVisible false >/dev/null ;;
    *) osk --method sm.puri.OSK0.SetVisible true >/dev/null ;;
esac
"#,
    );
    let applications_dir = fs_root.join("usr/local/share/applications");
    let _ = fs::create_dir_all(&applications_dir);
    let _ = fs::write(
        applications_dir.join("localdesktop-keyboard.desktop"),
        r#"[Desktop Entry]
Type=Application
Name=On-screen keyboard
Comment=Show the on-screen keyboard
Exec=/usr/local/bin/localdesktop-keyboard
Icon=input-keyboard
Terminal=false
Categories=Utility;Accessibility;
"#,
    );

    let desktop_dir = home_dir.join("Desktop");
    let _ = fs::create_dir_all(&desktop_dir);

    // Desktop items are seeded create-if-missing (the run-once mechanism described
    // on `StageOutput`): write only when absent, so we never clobber the user's
    // edits or re-create on every launch. Deleting an item re-seeds it next launch,
    // same as the rest of the managed environment.
    let online_docs = desktop_dir.join("localdesktop-online-docs.desktop");
    if !online_docs.exists() {
        let _ = fs::write(
            &online_docs,
            format!(
                r#"[Desktop Entry]
Version=1.0
Type=Application
Name=Local Desktop - Online Docs
Comment=Open the Local Desktop documentation website
Exec=xdg-open {DOCS_HOME_URL}
Icon=help-browser
Terminal=false
StartupNotify=true
"#
            ),
        );
    }
    // Remove the launcher's former name so existing installs pick up the rename.
    let _ = fs::remove_file(desktop_dir.join("localdesktop-documentation.desktop"));

    // Open PDFs (e.g. the manual below) in Evince instead of Firefox. Create-if-missing
    // so we don't stomp a user's own default-app choices.
    let mimeapps = home_dir.join(".config/mimeapps.list");
    if !mimeapps.exists() {
        let _ = fs::write(
            &mimeapps,
            "[Default Applications]\napplication/pdf=org.gnome.Evince.desktop\n",
        );
    }

    let autostart_dir = home_dir.join(".config/autostart");
    let _ = fs::create_dir_all(&autostart_dir);

    fs::write(
        autostart_dir.join("localdesktop-xfce-session-init.desktop"),
        r#"[Desktop Entry]
Version=1.0
Type=Application
Name=Local Desktop Xfce Session Init
Comment=Apply HiDPI font scaling and refresh sandbox-free application entries
Exec=/usr/local/bin/localdesktop-xfce-session-init
Terminal=false
OnlyShowIn=XFCE;
X-GNOME-Autostart-enabled=true
"#,
    )
    .expect("Failed to write Xfce session init autostart entry");

    fs::write(
        autostart_dir.join("localdesktop-squeekboard.desktop"),
        r#"[Desktop Entry]
Version=1.0
Type=Application
Name=On-screen keyboard
Comment=Show a keyboard when a text field gets focus
Exec=squeekboard
Terminal=false
OnlyShowIn=XFCE;
X-GNOME-Autostart-enabled=true
"#,
    )
    .expect("Failed to write Squeekboard autostart entry");

    // xfce4-power-manager expects host power interfaces that proot cannot provide.
    fs::write(
        autostart_dir.join("xfce4-power-manager.desktop"),
        r#"[Desktop Entry]
Type=Application
Name=Power Manager
Hidden=true
OnlyShowIn=XFCE;
"#,
    )
    .expect("Failed to disable xfce4-power-manager autostart");

    let _ = fs::remove_file(autostart_dir.join("localdesktop-xfce-scale.desktop"));
    let _ = fs::remove_file(autostart_dir.join("localdesktop-wlroots-output.desktop"));
    let _ = fs::remove_file(fs_root.join("usr/local/bin/localdesktop-xfce-scale"));

    // labwc runs wlr-randr from its autostart script once the compositor owns the output
    // (labwc-config.5). Xfce stores labwc config under ~/.config/xfce4/labwc/.
    //
    // Host geometry is written to /tmp/localdesktop-output by the Android compositor before
    // launch; the script waits for that file instead of applying a hardcoded fallback mode.
    write_executable(
        &fs_root.join("usr/local/bin/localdesktop-wlroots-output"),
        &format!(
            r#"#!/bin/sh
# Keep labwc's wlroots output aligned with the Android host window.
state_file="/tmp/localdesktop-output"
lock_file="/tmp/localdesktop-wlroots-output.pid"
fallback_scale="{ui_scale}"

if [ -r "$lock_file" ]; then
    old_pid=$(cat "$lock_file" 2>/dev/null)
    if [ -n "$old_pid" ] && kill -0 "$old_pid" 2>/dev/null; then
        exit 0
    fi
fi
echo "$$" > "$lock_file"
trap 'rm -f "$lock_file"' EXIT INT TERM

first_output() {{
    wlr-randr 2>/dev/null | awk 'NF > 0 && $1 !~ /^Modes:/ && $1 !~ /^Current:/ && $1 !~ /^Position:/ && $1 !~ /^Transform:/ && $1 !~ /^Scale:/ {{ print $1; exit }}'
}}

read_output_state() {{
    target_mode=""
    target_scale="$fallback_scale"
    if [ -r "$state_file" ]; then
        . "$state_file"
        target_mode="${{LOCALDESKTOP_OUTPUT_MODE:-}}"
        target_scale="${{LOCALDESKTOP_OUTPUT_SCALE:-$target_scale}}"
    fi
    case "$target_mode" in
        *x*) ;;
        *) return 1 ;;
    esac
    case "$target_scale" in
        ''|*[!0-9]*) target_scale="$fallback_scale" ;;
    esac
}}

apply_output() {{
    output="$1"
    wlr-randr --output "$output" --custom-mode "${{target_mode}}@60Hz" --scale "$target_scale" >/dev/null 2>&1 && return 0
    wlr-randr --output "$output" --custom-mode "$target_mode" --scale "$target_scale" >/dev/null 2>&1 && return 0
    wlr-randr --output "$output" --mode "$target_mode" --scale "$target_scale" >/dev/null 2>&1 && return 0
    wlr-randr --output "$output" --scale "$target_scale" >/dev/null 2>&1 && return 0
    return 1
}}

last_config=""
while true; do
    if ! read_output_state; then
        sleep 0.2
        continue
    fi
    output=$(first_output)
    if [ -n "$output" ]; then
        config="$output $target_mode $target_scale"
        if [ "$config" != "$last_config" ] && apply_output "$output"; then
            last_config="$config"
        fi
    fi
    sleep 1
done
"#
        ),
    );

    let _ = fs::create_dir_all(&labwc_dir);
    // Nested on our compositor: reuse the parent wl_output mode when possible (labwc-config.5).
    fs::write(
        labwc_dir.join("rc.xml"),
        r#"<?xml version="1.0"?>
<labwc_config>
  <core>
    <reuseOutputMode>yes</reuseOutputMode>
  </core>
</labwc_config>
"#,
    )
    .expect("Failed to write labwc rc.xml defaults");
    // Unless it is to type (see `write_guest_output_state`), Squeekboard only tells when a text
    // field gets focus: put it away and have the app open the Android keyboard instead.
    write_executable(
        &fs_root.join("usr/local/bin/localdesktop-keyboard-relay"),
        r#"#!/bin/sh
state_file=/tmp/localdesktop-output
request_file=/tmp/localdesktop-keyboard
osk() { gdbus call --session --dest sm.puri.OSK0 --object-path /sm/puri/OSK0 "$@"; }
while true; do
    gdbus monitor --session --dest sm.puri.OSK0 --object-path /sm/puri/OSK0 | while read -r line; do
        case "$line" in
            *"'Visible': <true>"*) ;;
            *) continue ;;
        esac
        LOCALDESKTOP_TOUCH_KEYBOARD=1
        . "$state_file" 2>/dev/null
        [ "$LOCALDESKTOP_TOUCH_KEYBOARD" = 0 ] || continue
        osk --method sm.puri.OSK0.SetVisible false >/dev/null
        touch "$request_file"
    done
    sleep 1
done
"#,
    );
    // labwc doesn't pass its clipboard on to our compositor, so share it with the app through
    // a FIFO and a file instead (see `src/android/clipboard.rs`). Text and images; passwords that
    // a password manager marks as sensitive stay in Linux.
    write_executable(
        &fs_root.join("usr/local/bin/localdesktop-clipboard"),
        r#"#!/bin/sh
dir=/tmp/localdesktop-clipboard
lock_file=/tmp/localdesktop-clipboard.pid

command -v wl-copy >/dev/null 2>&1 && command -v wl-paste >/dev/null 2>&1 || exit 0
if [ -r "$lock_file" ]; then
    old_pid=$(cat "$lock_file" 2>/dev/null)
    if [ -n "$old_pid" ] && kill -0 "$old_pid" 2>/dev/null; then
        exit 0
    fi
fi
echo "$$" > "$lock_file"

# Always a new FIFO: the app sees it appear, and sends what was copied on Android meanwhile.
mkdir -p "$dir"
rm -f "$dir/in" "$dir/in.mime" "$dir/out" "$dir/out.mime"
mkfifo "$dir/in"

# Linux to Android: the app reacts when a new selection is renamed to "out".
# Watch text and images separately so wl-paste sees both text and image-only selections.
for mime in image/png image/jpeg image/webp; do
    while true; do
        wl-paste --type "$mime" --watch sh -c '
            [ "${CLIPBOARD_STATE:-data}" = data ] || exit 0
            cat > "$0/out.tmp" || exit 0
            [ -s "$0/out.tmp" ] || { rm -f "$0/out.tmp"; exit 0; }
            printf "%s\n" "$1" > "$0/out.mime"
            mv -f "$0/out.tmp" "$0/out"' "$dir" "$mime"
        sleep 1
    done &
done
while true; do
    wl-paste --no-newline --type text --watch sh -c '
        [ "${CLIPBOARD_STATE:-data}" = data ] || exit 0
        types=$(wl-paste --list-types 2>/dev/null) || exit 0
        for img in image/png image/jpeg image/webp; do
            case "
$types
" in
                *"
$img
"*) exit 0 ;;
            esac
        done
        cat > "$0/out.tmp" || exit 0
        [ -s "$0/out.tmp" ] || { rm -f "$0/out.tmp"; exit 0; }
        printf "text/plain;charset=utf-8\n" > "$0/out.mime"
        mv -f "$0/out.tmp" "$0/out"' "$dir"
    sleep 1
done &

# Android to Linux: blocks, without using the CPU, until the app writes what was copied.
while true; do
    exec 3< "$dir/in" || { sleep 1; continue; }
    mime=$(cat "$dir/in.mime" 2>/dev/null)
    [ -n "$mime" ] || mime="text/plain;charset=utf-8"
    wl-copy --type "$mime" <&3 || sleep 1
    exec 3<&-
done
"#,
    );
    write_executable(
        &labwc_dir.join("autostart"),
        r#"#!/bin/sh
/usr/local/bin/localdesktop-wlroots-output >/tmp/localdesktop-wlroots-output.log 2>&1 &
/usr/local/bin/localdesktop-keyboard-relay >/tmp/localdesktop-keyboard-relay.log 2>&1 &
/usr/local/bin/localdesktop-clipboard >/tmp/localdesktop-clipboard.log 2>&1 &
"#,
    );

    // Arch wiki: lock prevents startxfce4 from overwriting custom labwc environment.
    // https://wiki.archlinux.org/title/Xfce#Using_labwc_custom_keymaps
    fs::write(
        labwc_dir.join("environment"),
        "XDG_SESSION_TYPE=wayland\nXDG_CURRENT_DESKTOP=XFCE\n",
    )
    .expect("Failed to write labwc environment file");
    fs::write(labwc_dir.join("lock"), "").expect("Failed to write labwc environment lock file");

    let _ = fs::remove_file(home_dir.join(".config/labwc/autostart"));

    None
}
fn fix_xkb_symlink(options: &SetupOptions) -> StageOutput {
    let fs_root = Path::new(guest_root());
    let xkb_path = fs_root.join("usr/share/X11/xkb");
    let mpsc_sender = options.mpsc_sender.clone();

    if let Ok(meta) = fs::symlink_metadata(&xkb_path) {
        if meta.file_type().is_symlink() {
            if let Ok(target) = fs::read_link(&xkb_path) {
                if target.is_absolute() {
                    log::info!(
                        "Absolute symlink target detected: {} -> {}. This is a problem because libxkbcommon is loaded in NDK, whose / is not Arch FS root!",
                        xkb_path.display(),
                        target.display()
                    );
                    // Compute the relative path from /usr/share/X11/xkb to /usr/share/xkeyboard-config-2
                    // Both are inside the chroot, so strip the fs_root prefix
                    let xkb_inside = Path::new("/usr/share/X11/xkb");
                    let target_inside = Path::new("/usr/share/xkeyboard-config-2");
                    let rel_target = diff_paths(target_inside, xkb_inside.parent().unwrap())
                        .unwrap_or_else(|| target_inside.to_path_buf());
                    log::info!(
                        "Fixing with new relative symlink: {} -> {}",
                        xkb_path.display(),
                        rel_target.display()
                    );
                    // Remove the old symlink
                    let _ = fs::remove_file(&xkb_path);
                    // Create the new relative symlink
                    if let Err(e) = symlink(&rel_target, &xkb_path) {
                        mpsc_sender
                            .send(SetupMessage::Error(format!(
                                "Failed to create relative symlink for xkb: {}",
                                e
                            )))
                            .unwrap_or(());
                    }
                }
            }
        }
    }
    None
}

/// Guest files that ship with the app: `guest/` in the repo, packed by guest/build-overlay.sh.
const GUEST_OVERLAY_ASSET: &str = "guest-overlay.tar";
/// Resolvers for when Android reports none: IPv6 first, because on 2026-10-23 the carrier
/// refused IPv4 connections to these public resolvers.
const FALLBACK_DNS_SERVERS: &[&str] = &["2606:4700:4700::1111", "2001:4860:4860::8888", "1.1.1.1"];
/// Which overlay is installed, so a start can tell an update from an ordinary one without
/// comparing every file first (`setup_guest_overlay`).
const OVERLAY_STAMP: &str = "etc/localdesktop/overlay.sha256";

/// Installs the guest files shipped in the APK on every start. Files under `managed/` are
/// rewritten whenever they differ, so app updates reach them; files under `seed/` are written
/// only when missing, so user edits stick. Then the Linux parts the user's choices include (GPU
/// driver and shims; Steam's) are downloaded if this version pins others (`parts`), and
/// /etc/resolv.conf follows Android's DNS servers.
///
/// The overlay is applied at **every** start, so a managed guest file that was edited or deleted
/// comes back — several stages rely on that. What changes with the work ahead of it is *where* it
/// runs: when the shipped overlay is the one already installed and no part is missing, that is a
/// cheap no-op walk and it stays on the main thread; when the APK was just updated, or a part has
/// to be downloaded, the work goes to a thread so `setup` shows the progress page (bar and live
/// log) instead of leaving the user at a black screen. That was the bug: this stage did minutes of
/// extraction and downloading inline and returned `None`, which is exactly what the comment on
/// `StageOutput` warns against.
fn setup_guest_overlay(options: &SetupOptions) -> StageOutput {
    let fs_root = PathBuf::from(guest_root());
    let overlay = match read_asset(&options.android_app, GUEST_OVERLAY_ASSET) {
        Ok(overlay) => overlay,
        Err(error) => {
            log::error!("Failed to read the guest overlay: {error}");
            write_resolv_conf(&fs_root, &dns_servers(&options.android_app));
            return None;
        }
    };
    let digest: String = Sha256::digest(&overlay)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let stamp = fs_root.join(OVERLAY_STAMP);
    let same_overlay = fs::read_to_string(&stamp).is_ok_and(|installed| installed.trim() == digest);
    let choices = get_application_context().local_config.choices.clone();
    let parts_pending = super::parts::pending(&fs_root, &choices);
    let servers = dns_servers(&options.android_app);

    if same_overlay && parts_pending.is_empty() {
        apply_guest_overlay(&fs_root, &overlay, &digest);
        write_resolv_conf(&fs_root, &servers);
        super::parts::install(&fs_root, &choices);
        return None;
    }

    let sender = options.mpsc_sender.clone();
    Some(thread::spawn(move || {
        sender
            .send(SetupMessage::Progress(
                "Installing the Linux files that came with this update".to_string(),
            ))
            .unwrap_or(());
        apply_guest_overlay(&fs_root, &overlay, &digest);
        write_resolv_conf(&fs_root, &servers);
        for name in &parts_pending {
            sender
                .send(SetupMessage::Progress(format!("Downloading {name}")))
                .unwrap_or(());
        }
        super::parts::install(&fs_root, &choices);
    }))
}

/// Applies the overlay and records which one it was, so the next start can tell whether the work
/// ahead of it is a no-op walk or an update's worth of extraction.
fn apply_guest_overlay(fs_root: &Path, overlay: &[u8], digest: &str) {
    match install_guest_overlay(fs_root, overlay) {
        Ok(()) => {
            if let Some(parent) = fs_root.join(OVERLAY_STAMP).parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Err(error) = fs::write(fs_root.join(OVERLAY_STAMP), digest) {
                log::error!("Guest overlay: stamp not written: {error}");
            }
        }
        Err(error) => log::error!("Failed to install the guest overlay: {error}"),
    }
}

fn read_asset(android_app: &AndroidApp, name: &str) -> std::io::Result<Vec<u8>> {
    let c_name = CString::new(name).map_err(std::io::Error::other)?;
    let mut asset = android_app.asset_manager().open(&c_name).ok_or_else(|| {
        std::io::Error::new(ErrorKind::NotFound, format!("missing Android asset {name}"))
    })?;
    let mut bytes = Vec::with_capacity(asset.length());
    asset.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn install_guest_overlay(fs_root: &Path, overlay: &[u8]) -> std::io::Result<()> {
    // For testing edited guest files on the device: leave the managed ones alone.
    let keep_managed = fs_root.join("etc/localdesktop/dev-keep-managed").exists();
    if keep_managed {
        log::warn!("Guest overlay: /etc/localdesktop/dev-keep-managed exists, managed files left as they are");
    }
    let mut written = 0;
    for entry in Archive::new(overlay).entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let (managed, relative) = if let Ok(relative) = path.strip_prefix("managed") {
            (true, relative)
        } else if let Ok(relative) = path.strip_prefix("seed") {
            (false, relative)
        } else {
            continue;
        };
        if relative.as_os_str().is_empty() {
            continue;
        }
        let dest = fs_root.join(relative);
        if entry.header().entry_type().is_dir() {
            fs::create_dir_all(&dest)?;
            continue;
        }
        if (managed && keep_managed) || (!managed && dest.symlink_metadata().is_ok()) {
            continue;
        }
        let mode = entry.header().mode()?;
        let mut content = Vec::new();
        entry.read_to_end(&mut content)?;
        if managed && fs::read(&dest).is_ok_and(|old| old == content) {
            fs::set_permissions(&dest, fs::Permissions::from_mode(mode))?;
            continue;
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        // Write beside and rename, so a running program keeps its old copy of a replaced
        // shim or script instead of seeing a half-written file.
        let staging = dest.with_file_name(format!(
            ".{}.localdesktop-new",
            dest.file_name().unwrap_or_default().to_string_lossy()
        ));
        fs::write(&staging, &content)?;
        fs::set_permissions(&staging, fs::Permissions::from_mode(mode))?;
        fs::rename(&staging, &dest)?;
        written += 1;
    }
    log::info!("Guest overlay: {written} files written");
    Ok(())
}

/// The guest uses glibc's resolver, which knows nothing of Android's (netd), so it gets the
/// active network's servers written out; glibc reads at most three, and notices a new file on its
/// next lookup. Called at every start and when the servers change (see `SessionService`).
pub fn write_resolv_conf(fs_root: &Path, android_servers: &[String]) {
    if fs_root.join("etc/localdesktop/keep-resolv-conf").exists() {
        return;
    }
    let (source, servers): (&str, Vec<&str>) = if android_servers.is_empty() {
        ("built-in fallback", FALLBACK_DNS_SERVERS.to_vec())
    } else {
        ("Android's", android_servers.iter().map(String::as_str).collect())
    };
    let mut content = format!(
        "# Written by Local Desktop from {source} DNS servers, at every start and when they change.\n\
         # To manage this file yourself, create /etc/localdesktop/keep-resolv-conf.\n"
    );
    for server in servers.iter().take(3) {
        content.push_str(&format!("nameserver {server}\n"));
    }
    content.push_str("options timeout:2 attempts:2\n");
    let path = fs_root.join("etc/resolv.conf");
    if fs::read_to_string(&path).is_ok_and(|old| old == content) {
        return;
    }
    // Replaced in one step: guest programs can be reading it at any moment now.
    let staging = path.with_extension("conf.new");
    match fs::write(&staging, &content).and_then(|()| fs::rename(&staging, &path)) {
        Ok(()) => log::info!("Wrote /etc/resolv.conf from {source} DNS servers: {servers:?}"),
        Err(error) => log::error!("Failed to write {}: {error}", path.display()),
    }
}

/// Removes proot's temporary directories (`proot-<pid>-*`, `prootshm-<pid>-*` in PROOT_TMP_DIR,
/// the app's files directory) that outlived their proot: proot deletes them on exit, but not when
/// it is killed, as happens to every proot when Android stops the app, so they piled up by the
/// dozen. At app start no proot of this app is running yet; a directory is kept only if its pid
/// still belongs to a proot.
fn remove_stale_proot_tmp_dirs() {
    let data_dir = &get_application_context().data_dir;
    let Ok(entries) = fs::read_dir(data_dir) else {
        return;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(rest) = name
            .strip_prefix("proot-")
            .or_else(|| name.strip_prefix("prootshm-"))
        else {
            continue;
        };
        let Some(pid) = rest.split('-').next().filter(|pid| pid.parse::<u32>().is_ok()) else {
            continue;
        };
        if !is_proot(pid) && fs::remove_dir_all(entry.path()).is_ok() {
            removed += 1;
        }
    }
    if removed > 0 {
        log::info!("Removed {removed} stale proot temporary directories");
    }
}

/// Whether a proot of this app is running: `pid`'s command line names the app's libproot.
fn is_proot(pid: &str) -> bool {
    fs::read(format!("/proc/{pid}/cmdline"))
        .is_ok_and(|cmdline| String::from_utf8_lossy(&cmdline).contains("libproot"))
}

/// Empties the guest's /tmp (also its /dev/shm, bound to it) at app start, as a restart empties
/// /tmp on any Linux. Here it lives on disk and was never emptied, so programs' leftovers piled up
/// (Steam's shared memory, hundreds of MB). Nothing in it is meant to outlive a session: the app
/// writes its own files there (output size, sockets) after this. Skipped if a proot of this app
/// survived from an earlier start, whose programs may still use their files.
fn clear_guest_tmp() {
    let surviving = fs::read_dir("/proc").map_or(false, |entries| {
        entries.flatten().any(|entry| is_proot(&entry.file_name().to_string_lossy()))
    });
    if surviving {
        log::info!("Keeping the guest's /tmp: a proot from an earlier start is still running");
        return;
    }
    let removed = guest_tidy::empty_dir(&Path::new(guest_root()).join("tmp"));
    if removed > 0 {
        log::info!("Emptied the guest's /tmp ({removed} entries)");
    }
    create_x11_socket_dir();
}

/// Recreates `/tmp/.X11-unix`, which every X11 program in the guest depends on.
///
/// KWin (and wlroots) require this directory to exist already and will not create it: on an
/// ordinary Linux systemd-tmpfiles makes it at boot, and nothing in the guest plays that part. So
/// emptying /tmp above takes it away and the session comes up with no X11 socket at all, logging
/// only `kwin_xwl: /tmp/.X11-unix does not exist. Please check your installation` followed by
/// `Failed to establish X11 socket`. Xwayland then never starts and `DISPLAY` stays empty, so every
/// X11-only program fails to open a display — which reached the user as Steam crashing the instant
/// it opened (`XOpenDisplay failed`, `SDL_Init failed: No available video device`), with nothing to
/// suggest the cause was the session rather than Steam.
///
/// Mode 1777 with the sticky bit, as on any Linux: the guest's programs run as different uids under
/// PRoot and all of them need to bind or connect here.
fn create_x11_socket_dir() {
    let dir = Path::new(guest_root()).join("tmp/.X11-unix");
    if let Err(error) = fs::create_dir_all(&dir) {
        log::warn!("Could not create the guest's /tmp/.X11-unix, X11 programs will not run: {error}");
        return;
    }
    if let Err(error) = fs::set_permissions(&dir, fs::Permissions::from_mode(0o1777)) {
        log::warn!("Could not make the guest's /tmp/.X11-unix world-writable: {error}");
    }
}

/// Stamp of the one-time removal of PRoot's meta files.
const PROOT_META_STAMP: &str = "etc/localdesktop/proot-meta-removed";

/// Before pacman runs: removes the `.proot-meta-file.*` files older PRoot builds left next to
/// files (once; see `guest_tidy::remove_proot_meta_files`), then any empty entry in pacman's
/// installed-package database, which they caused (every start; cheap).
fn tidy_guest_files(options: &SetupOptions) -> StageOutput {
    let fs_root = Path::new(guest_root());
    let local_db = fs_root.join("var/lib/pacman/local");
    let stamp = fs_root.join(PROOT_META_STAMP);
    if stamp.exists() {
        repair_pacman_db(&local_db);
        return None;
    }
    let sender = options.mpsc_sender.clone();
    Some(thread::spawn(move || {
        sender
            .send(SetupMessage::Progress(
                "Tidying up Linux files (only this once)...".to_string(),
            ))
            .unwrap_or(());
        let fs_root = Path::new(guest_root());
        let started = std::time::Instant::now();
        let removed = guest_tidy::remove_proot_meta_files(fs_root);
        log::info!(
            "Removed {removed} old PRoot meta files in {} ms",
            started.elapsed().as_millis()
        );
        repair_pacman_db(&local_db);
        let stamp = fs_root.join(PROOT_META_STAMP);
        if let Some(parent) = stamp.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Err(error) = fs::write(&stamp, "") {
            log::warn!("Failed to write {}: {error}", stamp.display());
        }
    }))
}

fn repair_pacman_db(local_db: &Path) {
    let removed = guest_tidy::remove_empty_pacman_entries(local_db);
    if !removed.is_empty() {
        log::info!("Removed empty pacman database entries: {}", removed.join(", "));
    }
}

/// Record which platform is installed, for the next start and for the guest's own scripts.
///
/// Last on purpose: every earlier stage has to have got through for the rootfs to be real, and a
/// marker written before that would make a half-installed platform look finished. It also runs on
/// a start where nothing else had anything to do, which is how an install made before platforms
/// existed gets its marker — `for_start` recognises such an install anyway, so the file only
/// confirms what was already decided.
fn record_platform(_: &SetupOptions) -> StageOutput {
    let context = get_application_context();
    let platform = &context.platform;
    let marker = platform.marker();
    let host = context.data_dir.join(platform::MARKER_FILE);
    let guest = Path::new(guest_root()).join(platform::GUEST_MARKER_FILE);
    for path in [&host, &guest] {
        // Only when it changed: this stage runs at every start.
        if fs::read_to_string(path).is_ok_and(|current| current == marker) {
            continue;
        }
        let written = path
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| fs::write(path, &marker));
        match written {
            Ok(()) => log::info!("Recorded the platform in {}", path.display()),
            Err(error) => log::warn!("Failed to write {}: {error}", path.display()),
        }
    }
    None
}

pub fn setup(android_app: AndroidApp) -> PolarBearBackend {
    remove_stale_proot_tmp_dirs();
    clear_guest_tmp();
    let (sender, receiver) = mpsc::channel();
    let progress = Arc::new(Mutex::new(0));

    if GuestProcess::is_supported(&android_app) {
        sender
            .send(SetupMessage::Progress(
                "✅ Your device is supported!".to_string(),
            ))
            .unwrap_or(());
    } else {
        log::info!("PRoot support check failed, showing Device Unsupported page");
        return PolarBearBackend::WebView(WebviewBackend {
            socket_port: 0,
            progress,
            error: ErrorVariant::Unsupported,
        });
    }

    // Nothing is downloaded before the user has answered the consent screen, which the page
    // brings up (`run.rs`, `consent::open`); answering restarts the app.
    if !get_application_context().local_config.choices.answered {
        log::info!("Waiting for the user's choices before setting anything up");
        sender
            .send(SetupMessage::Progress(
                "Waiting for your choices: what Pocket Penguin may download".to_string(),
            ))
            .unwrap_or(());
        return PolarBearBackend::WebView(WebviewBackend::build(receiver, progress));
    }

    // With two or more Linux installs on disk, which one starts is the user's to choose
    // (`BootChoiceActivity`, raised by `run.rs`). Wait on the same page the consent screen uses:
    // starting one install while the user is picking another would download and launch work that
    // the choice then throws away.
    {
        let context = get_application_context();
        if switch::boot_choice_pending(
            &context.data_dir,
            &context.local_config.choices,
            context.platform_chosen_now,
        ) {
            log::info!("Waiting for the user to choose which Linux to start");
            sender
                .send(SetupMessage::Progress(
                    "Waiting for your choice: which Linux to start".to_string(),
                ))
                .unwrap_or(());
            return PolarBearBackend::WebView(WebviewBackend::build(receiver, progress));
        }
    }

    let options = SetupOptions {
        android_app: android_app.clone(),
        mpsc_sender: sender.clone(),
    };

    // Which stages this platform runs. A stage that touches one package manager's own files says
    // so here (`AppliesTo`), so it simply isn't in the list on a base that has no such files, and
    // the progress the user sees counts only what will actually run.
    //
    // setup_xfce_wayland is deliberately *not* limited to the Xfce session: the Plasma Mobile
    // script falls back to Xfce when KWin dies within 30 s, so those files have to exist whichever
    // session is chosen (see startplasmamobile-localdesktop).
    let platform = get_application_context().platform;
    let all: Vec<(&'static str, AppliesTo, SetupStage)> = vec![
        ("previous install", AppliesTo::AnyGuest, Box::new(remove_previous_install)), // Step 0. Delete a rootfs a switch set aside
        ("guest filesystem", AppliesTo::AnyGuest, Box::new(setup_arch_fs)), // Step 1. Extract the rootfs
        ("tidy guest files", AppliesTo::Packages(PackageKind::Pacman), Box::new(tidy_guest_files)), // Step 1b. PRoot meta files and empty pacman entries
        ("linux system data", AppliesTo::AnyGuest, Box::new(simulate_linux_sysdata_stage)), // Step 2. Simulate Linux system data
        ("desktop packages", AppliesTo::AnyGuest, Box::new(install_dependencies)), // Step 3. Install dependencies
        ("machine id", AppliesTo::AnyGuest, Box::new(setup_machine_id)), // Step 4. Seed /etc/machine-id for D-Bus clients
        ("pipewire package hold", AppliesTo::Packages(PackageKind::Pacman), Box::new(setup_pipewire_package_lock)), // Step 5. Remove the old PipeWire hold, so a full upgrade works
        ("account files", AppliesTo::Packages(PackageKind::Pacman), Box::new(setup_account_files)), // Step 6. libalpm hook keeping /etc/passwd and /etc/group readable
        ("firefox config", AppliesTo::AnyGuest, Box::new(setup_firefox_config)), // Step 7. Setup Firefox config
        ("bwrap shim", AppliesTo::AnyGuest, Box::new(setup_fake_bwrap)), // Step 8. Android has no user namespaces
        ("chromium sandbox", AppliesTo::AnyGuest, Box::new(setup_chromium_no_sandbox)), // Step 9. Launchable without a terminal
        ("onboard signal fix", AppliesTo::AnyGuest, Box::new(setup_onboard_signal_fix)), // Step 10. Survive proot fstat/signal.set_wakeup_fd failure
        ("xfce session", AppliesTo::AnyGuest, Box::new(setup_xfce_wayland)), // Step 11. Xfce Wayland launch and HiDPI scaling, also Plasma Mobile's fallback
        ("xkb symlink", AppliesTo::AnyGuest, Box::new(fix_xkb_symlink)), // Step 12. Fix xkb symlink
        ("guest overlay", AppliesTo::AnyGuest, Box::new(setup_guest_overlay)), // Step 13. Shipped guest files, DNS, and the Linux parts
        ("platform marker", AppliesTo::AnyGuest, Box::new(record_platform)), // Step 14. Record what is installed
    ];
    let mut names = Vec::new();
    let mut stages: Vec<SetupStage> = Vec::new();
    for (name, requires, run) in all {
        if requires.applies(&platform) {
            names.push(name);
            stages.push(run);
        }
    }
    log::info!(
        "Setup stages for {} with {}: {}",
        platform.base.name,
        platform.session.name,
        names.join(", ")
    );

    let handle_stage_error = |e: Box<dyn std::any::Any + Send>, sender: &Sender<SetupMessage>| {
        let error_msg = if let Some(e) = e.downcast_ref::<String>() {
            format!("Stage execution failed: {}", e)
        } else if let Some(e) = e.downcast_ref::<&str>() {
            format!("Stage execution failed: {}", e)
        } else {
            "Stage execution failed: Unknown error".to_string()
        };
        sender
            .send(SetupMessage::Error(error_msg.clone()))
            .unwrap_or(());
    };

    let fully_installed = 'outer: loop {
        for (i, stage) in stages.iter().enumerate() {
            if let Some(handle) = stage(&options) {
                let progress_clone = progress.clone();
                let sender_clone = sender.clone();
                thread::spawn(move || {
                    let progress = progress_clone;
                    let progress_value = ((i) as u16 * 100 / stages.len() as u16) as u16;
                    *progress.lock().unwrap() = progress_value;

                    // Wait for the current stage to finish
                    if let Err(e) = handle.join() {
                        handle_stage_error(e, &sender_clone);
                        return;
                    }

                    // Process the remaining stages in the same loop
                    for (j, next_stage) in stages.iter().enumerate().skip(i + 1) {
                        let progress_value = ((j) as u16 * 100 / stages.len() as u16) as u16;
                        *progress.lock().unwrap() = progress_value;
                        if let Some(next_handle) = next_stage(&options) {
                            if let Err(e) = next_handle.join() {
                                handle_stage_error(e, &sender_clone);
                                return;
                            }

                            // Increment progress and send it
                            let next_progress_value =
                                ((j + 1) as u16 * 100 / stages.len() as u16) as u16;
                            *progress.lock().unwrap() = next_progress_value;
                        }
                    }

                    // All stages are done, we need to replace the WebviewBackend with the WaylandBackend
                    // Or, easier, just restart the whole app
                    *progress.lock().unwrap() = 100;
                    sender_clone
                        .send(SetupMessage::Progress(
                            "Installation finished, please restart the app".to_string(),
                        ))
                        .expect("Failed to send installation finished message");
                });

                // Setup is still running in the background, but we need to return control
                // so that the main thread can continue to report progress to the user
                break 'outer false;
            }
        }

        // All stages were done previously, no need to wait for anything
        break 'outer true;
    };

    if fully_installed {
        PolarBearBackend::Wayland(WaylandBackend {
            compositor: Compositor::build().expect("Failed to build compositor"),
            display_hdr: crate::android::utils::ndk::hdr_capabilities(&android_app),
            hdr_pass: Default::default(),
            content_description: None,
            graphic_renderer: None,
            clock: Clock::new(),
            key_counter: 0,
            guest_scale_factor: scale_factor(&android_app),
            refresh_millihz: refresh_rate_millihz(&android_app),
            touch_points: std::collections::HashMap::new(),
            scroll_centroid: None,
            touch_mode: TouchMode::Undecided,
            touch_down_position: None,
            touch_down_time: None,
            touch_slop_px: touch_slop_px(&android_app),
            long_press_timeout_ms: long_press_timeout_ms(&android_app),
            pointer_pressed: false,
            native_touch: native_touch(),
            gamepad: crate::android::backend::wayland::Gamepad::new(),
            watcher: None,
            frame_clock: None,
            rendered_since_vsync: false,
            callbacks_released_at: None,
            touch_fingers: 0,
            cursor_position: (0.0, 0.0).into(),
            external_buttons: 0,
            keyboard_inset: 0,
            android_app,
        })
    } else {
        PolarBearBackend::WebView(WebviewBackend::build(receiver, progress))
    }
}
