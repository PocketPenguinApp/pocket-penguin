//! Changing which Linux is installed, which may mean deleting the one that is there.
//!
//! The settings and the desktop run in different processes, so the request to switch is a **file**
//! under the app's files directory, written by a rename — a SharedPreference is cached per process,
//! and a stale read here would delete a multi-gigabyte rootfs on out-of-date information.
//!
//! Nothing in this module touches the filesystem: it decides, and `android::proot::switch` carries
//! the decision out. Keeping it that way is what lets `scripts/test-core` check the rules that
//! guard a destructive operation without a phone.

use crate::core::platform::{self, Platform};

/// The pending request, in the app's files directory. One line, `"<base> <session> [keep|replace]"`.
///
/// Close to [`platform::MARKER_FILE`]'s format but **not** the same: the marker is exactly two words
/// and `platform::parse_marker` rejects a third on purpose, so a request is read by [`parse`] here
/// and never by the marker's parser. Keep it that way — the marker says what is installed, while a
/// request says what to do, and reading one as the other is how a stale file becomes an instruction.
pub const REQUEST_FILE: &str = "switch-request";

/// A directory of this shape is a rootfs that has been taken out of service and is being deleted.
/// It is renamed into this name first — an instant, atomic step — so an interrupted delete can
/// never leave a half-emptied tree that still looks like an install.
pub const DOOMED_PREFIX: &str = ".deleting-";

/// Whether the install being left behind is kept or deleted.
///
/// A request with no mode word, or an unreadable one, means **keep**: destroying several gigabytes
/// of someone's work is only ever done on an explicit instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Keep the current install. Both stay on disk and the picker chooses between them.
    Keep,
    /// Delete the current install once the new one is on its way in.
    Replace,
}

/// What a request amounts to, given what is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// No request, or it asks for what is already running.
    Nothing,
    /// The same distribution, a different desktop. The rootfs stays: the other desktop's packages
    /// are installed into it and the session changes. Nothing is deleted.
    ChangeSession { to: &'static platform::Session },
    /// A distribution that is **already installed**: make it the active one. No download, no
    /// deletion, no setup beyond what the stages decide they still owe it.
    Activate { to: Platform },
    /// A distribution that is not installed yet, alongside the one that is. Nothing is deleted;
    /// the new rootfs is fetched into its own directory.
    AddBase { to: Platform },
    /// Replace the current install: it is deleted, and `to` becomes active (fetched first if it is
    /// not already on disk). The only operation in this app that destroys user data.
    ReplaceBase {
        /// The rootfs directory to delete, relative to the app's files directory.
        delete: &'static str,
        to: Platform,
    },
}

/// Decide what a switch request means.
///
/// `active` is the platform in use, as [`platform::for_start`] resolved it. `installed` lists the
/// base ids that have a rootfs on disk — the caller reads that from the filesystem rather than from
/// any record, because the filesystem is the only thing that cannot drift.
pub fn decide(request: Option<&str>, active: &Platform, installed: &[&str]) -> Decision {
    let Some((base_id, session_id, mode)) = request.and_then(parse) else {
        return Decision::Nothing;
    };
    // An unknown id is not a reason to delete or fetch anything: a downgrade can leave a request
    // naming a platform this version has never heard of.
    let (Some(base), Some(session)) = (platform::base(&base_id), platform::session(&session_id))
    else {
        return Decision::Nothing;
    };
    // A pair the registry does not offer (no package set) must not reach an install either.
    if platform::package_set(base.id, session.id).is_none() {
        return Decision::Nothing;
    }
    let active_installed = installed.contains(&active.base.id);
    // Nothing installed at all: this is a first install, not a switch, and `platform::for_start`
    // already honours the choice through `chosen`. Acting here would fetch or delete needlessly.
    if installed.is_empty() {
        return Decision::Nothing;
    }

    if base.id == active.base.id {
        // Same distribution: at most a change of desktop.
        return if session.id == active.session.id {
            Decision::Nothing
        } else {
            Decision::ChangeSession { to: session }
        };
    }

    let Some(to) = platform::resolve(base.id, session.id) else {
        return Decision::Nothing;
    };
    let target_installed = installed.contains(&base.id);

    match mode {
        // Keep what is there. Either the target is already on disk, and this is just a change of
        // which one starts, or it has to be fetched into its own directory.
        Mode::Keep if target_installed => Decision::Activate { to },
        Mode::Keep => Decision::AddBase { to },
        // Delete the current install. With nothing installed there is nothing to delete, and
        // `for_start` already honours the choice through `chosen`.
        Mode::Replace if !active_installed => Decision::Nothing,
        Mode::Replace => Decision::ReplaceBase { delete: active.base.root_dir, to },
    }
}

/// The ids and the mode in a request file, ignoring anything else in it.
pub fn parse(text: &str) -> Option<(String, String, Mode)> {
    let line = text.lines().next()?.trim();
    let mut parts = line.split_whitespace();
    let base = parts.next()?.to_string();
    let session = parts.next()?.to_string();
    // Anything other than the word "replace" keeps the current install, including nothing at all.
    let mode = match parts.next() {
        Some("replace") => Mode::Replace,
        _ => Mode::Keep,
    };
    if base.is_empty() || session.is_empty() {
        return None;
    }
    Some((base, session, mode))
}

/// What to write to ask for a platform.
pub fn request_line(base_id: &str, session_id: &str, mode: Mode) -> String {
    let mode = match mode {
        Mode::Keep => "keep",
        Mode::Replace => "replace",
    };
    format!("{base_id} {session_id} {mode}\n")
}

/// The name a rootfs is renamed to before it is deleted. `nonce` keeps two interrupted attempts
/// from colliding, so a failed delete can never block the next switch.
pub fn doomed_name(root_dir: &str, nonce: u64) -> String {
    // `root_dir` may carry a directory separator ("roots/fedora"); only its last component names
    // the directory being renamed.
    let leaf = root_dir.rsplit('/').next().unwrap_or(root_dir);
    format!("{DOOMED_PREFIX}{leaf}-{nonce}")
}

/// Whether a directory name is one of ours awaiting deletion. Checked before every removal, so a
/// bug elsewhere cannot hand an arbitrary path to a recursive delete.
pub fn is_doomed(name: &str) -> bool {
    name.starts_with(DOOMED_PREFIX) && name.len() > DOOMED_PREFIX.len()
}

/// Point the guest's own config at a different session, keeping everything else in the file.
///
/// Changing the desktop on an installed rootfs has to go through this file, because its `launch`
/// value outranks every other record of the session — that is the documented way to switch, and a
/// marker that disagreed with it would be ignored (`platform::session_from_guest_config`). Returns
/// `None` when the file already names this session, so nothing is rewritten needlessly.
///
/// Only the active `launch` line is touched. The commented-out alternative the app ships below it
/// is left alone: it documents how to go back by hand.
pub fn rewrite_launch(config: &str, command: &str) -> Option<String> {
    let mut changed = false;
    let mut already = false;
    let mut out = String::with_capacity(config.len() + command.len());
    for line in config.lines() {
        let trimmed = line.trim_start();
        let is_launch = trimmed.starts_with("launch") && !trimmed.starts_with('#') && {
            // `launch = "…"`, not `launcher = …`: the key must end where the value begins.
            let rest = trimmed["launch".len()..].trim_start();
            rest.starts_with('=')
        };
        if is_launch && !changed {
            if trimmed.contains(command) {
                already = true;
            }
            let indent = &line[..line.len() - trimmed.len()];
            out.push_str(indent);
            out.push_str(&format!("launch = \"{command}\""));
            changed = true;
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    if already || !changed {
        // Nothing to do, or no `launch` to replace — in which case the caller must not write a
        // file that would silently drop the setting.
        return None;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed(base: &str, session: &str) -> Platform {
        platform::resolve(base, session).expect("test platform must be in the registry")
    }

    #[test]
    fn no_request_changes_nothing() {
        let now = installed("arch", "xfce");
        assert_eq!(decide(None, &now, &["arch"]), Decision::Nothing);
        assert_eq!(decide(Some(""), &now, &["arch"]), Decision::Nothing);
        assert_eq!(decide(Some("\n"), &now, &["arch"]), Decision::Nothing);
    }

    #[test]
    fn asking_for_what_is_installed_changes_nothing() {
        let now = installed("arch", "xfce");
        assert_eq!(decide(Some("arch xfce"), &now, &["arch"]), Decision::Nothing);
        assert_eq!(decide(Some("arch xfce replace"), &now, &["arch"]), Decision::Nothing);
    }

    /// The default: both installs stay on disk and the new one is fetched beside the old.
    #[test]
    fn keeping_both_adds_a_base_and_deletes_nothing() {
        let now = installed("arch", "xfce");
        match decide(Some("fedora xfce keep"), &now, &["arch"]) {
            Decision::AddBase { to } => {
                assert_eq!(to.base.id, "fedora");
                assert_ne!(to.base.root_dir, now.base.root_dir, "roots must not collide");
            }
            other => panic!("expected an addition, got {other:?}"),
        }
    }

    /// A distribution already on disk is switched to, not fetched again — this is the instant
    /// "boot the other one" case the picker exists for.
    #[test]
    fn an_installed_base_is_activated_not_refetched() {
        let now = installed("arch", "xfce");
        match decide(Some("fedora xfce keep"), &now, &["arch", "fedora"]) {
            Decision::Activate { to } => assert_eq!(to.base.id, "fedora"),
            other => panic!("expected an activation, got {other:?}"),
        }
    }

    /// The case that must never go wrong: only an explicit "replace" deletes the old rootfs, and
    /// it names the directory it is deleting.
    #[test]
    fn replacing_deletes_the_old_rootfs() {
        let now = installed("arch", "xfce");
        match decide(Some("fedora xfce replace"), &now, &["arch"]) {
            Decision::ReplaceBase { delete, to } => {
                assert_eq!(delete, now.base.root_dir, "must delete the active root");
                assert_eq!(to.base.id, "fedora");
            }
            other => panic!("expected a replacement, got {other:?}"),
        }
        // Replacing while the target is also installed deletes the old one and activates the
        // other, rather than fetching anything.
        match decide(Some("fedora xfce replace"), &now, &["arch", "fedora"]) {
            Decision::ReplaceBase { delete, .. } => assert_eq!(delete, now.base.root_dir),
            other => panic!("expected a replacement, got {other:?}"),
        }
    }

    /// Anything but the literal word "replace" keeps the install. A truncated or garbled mode must
    /// never be read as permission to delete.
    #[test]
    fn only_the_word_replace_deletes_anything() {
        let now = installed("arch", "xfce");
        for request in [
            "fedora xfce",
            "fedora xfce keep",
            "fedora xfce repla",
            "fedora xfce REPLACE",
            "fedora xfce replace-later",
            "fedora xfce \u{0}",
        ] {
            assert!(
                !matches!(decide(Some(request), &now, &["arch"]), Decision::ReplaceBase { .. }),
                "{request:?} must not delete anything"
            );
        }
    }

    /// Changing the desktop on the same distribution keeps the rootfs: the packages are added to
    /// it. Nothing may be deleted for this.
    #[test]
    fn a_different_desktop_keeps_the_rootfs() {
        let now = installed("arch", "xfce");
        assert_eq!(
            decide(Some("arch plasma-mobile"), &now, &["arch"]),
            Decision::ChangeSession { to: platform::session("plasma-mobile").unwrap() }
        );
    }

    /// A request left by a newer version, or corrupted, must not delete or fetch anything.
    #[test]
    fn an_unknown_platform_does_nothing() {
        let now = installed("arch", "xfce");
        for request in [
            "nixos xfce replace",
            "arch sway replace",
            "fedora",
            "",
            "   ",
            "arch",
            "\u{0}\u{0}",
        ] {
            assert_eq!(decide(Some(request), &now, &["arch"]), Decision::Nothing, "{request:?}");
        }
    }

    /// A pair with no package set is not installable, however valid each half is.
    #[test]
    fn an_unoffered_pair_does_nothing() {
        let now = installed("arch", "xfce");
        // Steam exists as a session, but only Arch has a set for it.
        if platform::package_set("fedora", "steam").is_none() {
            assert_eq!(decide(Some("fedora steam replace"), &now, &["arch"]), Decision::Nothing);
        }
    }

    /// Before the first install there is nothing to switch between, and `for_start` already
    /// honours the choice — acting here would fetch or delete needlessly.
    #[test]
    fn with_nothing_installed_a_switch_is_just_a_choice() {
        let now = installed("arch", "xfce");
        assert_eq!(decide(Some("fedora xfce keep"), &now, &[]), Decision::Nothing);
        assert_eq!(decide(Some("fedora xfce replace"), &now, &[]), Decision::Nothing);
    }

    #[test]
    fn a_request_is_two_words_and_an_optional_mode() {
        assert_eq!(parse("fedora xfce\n"), Some(("fedora".into(), "xfce".into(), Mode::Keep)));
        assert_eq!(
            parse("  fedora   xfce  replace \nignored\n"),
            Some(("fedora".into(), "xfce".into(), Mode::Replace))
        );
        assert_eq!(parse("fedora"), None);
        assert_eq!(parse(""), None);
        // What `request_line` writes must be what `parse` reads, both ways round.
        for mode in [Mode::Keep, Mode::Replace] {
            let line = request_line("fedora", "plasma-mobile", mode);
            assert_eq!(parse(&line), Some(("fedora".into(), "plasma-mobile".into(), mode)));
            // The marker parser must NOT accept it: a marker is exactly two words, and a request
            // carrying a mode is a different thing that happens to look similar.
            assert!(
                platform::parse_marker(&line).is_none(),
                "a request must not be readable as a marker: {line:?}"
            );
        }
    }

    /// Only doomed directories are deletable, and the rewrite must survive the real file.
    #[test]
    fn the_launch_line_is_rewritten_in_place() {
        // The shape the app actually ships: an active line and a commented alternative.
        let config = "[command]\n\
                      launch = \"/usr/local/bin/startplasmamobile-localdesktop\"\n\
                      # To go back to Xfce, use this instead:\n\
                      # launch = \"/usr/local/bin/startxfce4-localdesktop\"\n\
                      \n\
                      [input]\n\
                      native_touch = true\n";
        let out = rewrite_launch(config, "/usr/local/bin/startxfce4-localdesktop")
            .expect("a different session must rewrite the file");
        assert!(out.contains("launch = \"/usr/local/bin/startxfce4-localdesktop\"\n"));
        // The commented hint and every other setting survive.
        assert!(out.contains("# To go back to Xfce, use this instead:"));
        assert!(out.contains("native_touch = true"));
        assert!(out.contains("[input]"));
        // Exactly one active launch line is left, or the parser would read the file twice over.
        let active = out.lines().filter(|l| l.trim_start().starts_with("launch")).count();
        assert_eq!(active, 1, "{out}");
        // And the result is what the session parser reads back.
        assert_eq!(
            platform::session_from_guest_config(&out, "arch").map(|s| s.id),
            Some("xfce")
        );
    }

    #[test]
    fn rewriting_to_the_same_session_changes_nothing() {
        let config = "[command]\nlaunch = \"/usr/local/bin/startxfce4-localdesktop\"\n";
        assert_eq!(rewrite_launch(config, "/usr/local/bin/startxfce4-localdesktop"), None);
    }

    /// With no `launch` to replace, writing the file would silently drop the setting instead of
    /// changing it, so the caller is told to leave it alone.
    #[test]
    fn a_config_without_a_launch_is_not_rewritten() {
        assert_eq!(rewrite_launch("[input]\nnative_touch = true\n", "/bin/x"), None);
        assert_eq!(rewrite_launch("", "/bin/x"), None);
        // A commented-out launch is not a setting: rewriting it would resurrect it.
        assert_eq!(rewrite_launch("# launch = \"/old\"\n", "/bin/x"), None);
        // `launcher` is a different key and must not be mistaken for this one.
        assert_eq!(rewrite_launch("launcher = \"/old\"\n", "/bin/x"), None);
    }

    /// Only names this module produced may be handed to a recursive delete.
    #[test]
    fn only_doomed_directories_are_deletable() {
        assert!(is_doomed(&doomed_name("roots/fedora", 7)));
        assert!(is_doomed(&doomed_name("arch", 1)));
        assert!(!is_doomed("arch"));
        assert!(!is_doomed("roots"));
        assert!(!is_doomed(""));
        assert!(!is_doomed(DOOMED_PREFIX), "the bare prefix names no directory");
        // The leaf, never the path: renaming happens inside the parent directory.
        assert_eq!(doomed_name("roots/fedora", 7), ".deleting-fedora-7");
        assert_eq!(doomed_name("arch", 42), ".deleting-arch-42");
        // Two interrupted attempts must not collide.
        assert_ne!(doomed_name("arch", 1), doomed_name("arch", 2));
    }
}
