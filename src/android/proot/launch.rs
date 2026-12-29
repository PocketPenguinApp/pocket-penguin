use super::process::GuestProcess;
use crate::android::accessibility::{event_loop_proxy, AppUserEvent};
use crate::android::utils::application_context::get_application_context;
use crate::core::config::{
    guest_root, Choices, CommandConfig, CHOICES_FILE, PIPEWIRE_GUEST_RUNTIME_DIR,
    PULSE_GUEST_SERVER, WAYLAND_SOCKET_NAME,
};
use std::fs;
use std::path::Path;
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

static LAUNCH_RUNNING: AtomicBool = AtomicBool::new(false);

const SESSION_LOG: &str = "/tmp/localdesktop-session.log";

/// A session that ends sooner than this is failing, not one that ran and got killed.
const EARLY_END: Duration = Duration::from_secs(30);

struct LaunchRunningGuard;

impl Drop for LaunchRunningGuard {
    fn drop(&mut self) {
        LAUNCH_RUNNING.store(false, Ordering::Release);
    }
}

pub fn launch() {
    if LAUNCH_RUNNING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        log::info!("Skipping launch because the desktop session is already running");
        return;
    }

    thread::spawn(move || {
        let guard = LaunchRunningGuard;

        // Clean up potential leftover files for display :1
        GuestProcess {
            command: "rm -f /tmp/.X1-lock".into(),
            user: None,
            log: None,
        }
        .run();
        GuestProcess {
            command: "rm -f /tmp/.X11-unix/X1".into(),
            user: None,
            log: None,
        }
        .run();

        let local_config = get_application_context().local_config;
        write_choices(&local_config.choices);
        let username = local_config.user.username;

        // Which desktop to start comes from the registry, not from the config's default. The
        // config's `launch` is a compiled-in default built from `DEFAULT_BASE` + `DEFAULT_SESSION`
        // — Arch with Xfce — so a fresh install that chose Plasma Mobile installed Plasma Mobile's
        // packages, recorded `arch plasma-mobile` in both markers, and then started Xfce anyway
        // (2026-12-28, a new phone; the first device hid it because its guest config carries an
        // explicit launch line from an older version). A user's own line still wins: that is the
        // documented rule, and `rewrite_launch` depends on it.
        let context = get_application_context();
        let defaults = CommandConfig::default();
        let launch = if local_config.command.launch == defaults.launch {
            context.platform.launch_command(
                PIPEWIRE_GUEST_RUNTIME_DIR,
                PULSE_GUEST_SERVER,
                WAYLAND_SOCKET_NAME,
            )
        } else {
            local_config.command.launch.clone()
        };
        log::info!(
            "Starting {} with {}",
            context.platform.base.name,
            context.platform.session.name
        );

        let started = Instant::now();
        // The session's output goes to a file in the guest, so a session that fails to start can
        // be diagnosed in any build (release builds don't log at trace level). The subshell keeps
        // any configured command valid, whatever it ends with.
        let output = GuestProcess {
            command: format!("(\n{}\n) >{SESSION_LOG} 2>&1", launch),
            user: Some(username),
            log: Some(Arc::new(|it| log::trace!("{}", it))),
        }
        .run();
        log::info!(
            "Desktop session ended ({}); its output is in {SESSION_LOG} in the guest",
            output.status
        );
        kill_leftovers();
        drop(guard);
        if let Some(proxy) = event_loop_proxy() {
            let _ = proxy.send_event(AppUserEvent::SessionEnded {
                early: started.elapsed() < EARLY_END,
            });
        }
    });
}

/// Hand the consent screen's answers to the guest's scripts (`localdesktop-update`,
/// `localdesktop-steam`, `localdesktop-fex-update`), replacing what an earlier start wrote.
fn write_choices(choices: &Choices) {
    let path = Path::new(guest_root()).join(CHOICES_FILE);
    let result = path
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(&path, choices.guest_file()));
    match result {
        Ok(()) => log::info!(
            "Choices: Linux updates {}, Steam {}",
            choices.linux_updates.as_setting(),
            if choices.steam { "allowed" } else { "off" }
        ),
        Err(error) => log::warn!("Failed to write {}: {error}", path.display()),
    }
}

/// Guest programs can outlive a killed session, orphaned and sometimes spinning. Everything under
/// this uid other than the app itself belongs to the session.
fn kill_leftovers() {
    let own_pid = std::process::id();
    let own_uid = unsafe { libc::getuid() };
    let Ok(entries) = fs::read_dir("/proc") else {
        return;
    };
    let mut killed = 0;
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|it| it.parse::<u32>().ok()) else {
            continue;
        };
        if pid != own_pid && entry.metadata().is_ok_and(|it| it.uid() == own_uid) {
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
            killed += 1;
        }
    }
    log::info!("Killed {killed} leftover guest processes");
}
