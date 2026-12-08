//! Puts the guest to sleep while the app is in the background and quiet, and wakes it when the
//! desktop is back in view (when is decided in `core::sleep`). Asleep, every guest program is paused
//! where it is: nothing closes, and nothing runs or draws until the desktop returns.
//!
//! How: every guest process is traced by proot (ptrace), so `SIGSTOP` to a guest process doesn't
//! hold: proot resumes it. Instead proot itself is stopped first, then every guest thread is sent
//! `SIGURG` (ignored by default). A traced thread that receives a signal stops and waits for its
//! tracer to handle it, and with proot stopped it waits until the guest wakes. Threads busy without
//! system calls proot traps (proot's seccomp filter passes most) stop too, which stopping proot
//! alone doesn't do. Waking is `SIGCONT` to proot, which then delivers the SIGURGs: nobody acts on
//! them, and, unlike `SIGSTOP`, no shell sees a job stop.

use crate::android::backend::pipewire_standalone_aaudio::audio_activity_file;
use crate::android::utils::ndk::run_in_jvm;
use crate::core::config::arch_fs_root;
use crate::core::sleep::{network_busy, sound_playing, Busy, Policy, CHECK_EVERY};
use jni::objects::JValue;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime};
use winit::platform::android::activity::AndroidApp;

struct State {
    policy: Policy,
    asleep: bool,
    /// The app's network counter at the last check, and when.
    traffic: Option<(u64, Instant)>,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();
static EPOCH: OnceLock<Instant> = OnceLock::new();

fn now() -> Duration {
    EPOCH.get_or_init(Instant::now).elapsed()
}

/// Starts the checks once, with the delay from the settings (`None`: never sleep).
pub fn start(android_app: AndroidApp, delay: Option<Duration>) {
    if STATE
        .set(Mutex::new(State {
            policy: Policy::new(delay),
            asleep: false,
            traffic: None,
        }))
        .is_err()
    {
        return;
    }
    log::info!("Guest sleep in the background: {delay:?}");
    thread::spawn(move || loop {
        thread::sleep(CHECK_EVERY);
        check(&android_app);
    });
}

/// The desktop went out of view (the app's window, with no external display showing it).
pub fn hidden() {
    if let Some(state) = STATE.get() {
        let mut state = state.lock().unwrap();
        state.policy.hidden(now());
        state.traffic = None;
    }
}

/// The desktop is back in view: wake the guest before anything is drawn.
pub fn shown() {
    if let Some(state) = STATE.get() {
        let mut state = state.lock().unwrap();
        state.policy.shown();
        if state.asleep {
            let started = Instant::now();
            wake();
            state.asleep = false;
            log::info!("Guest awake in {:?}", started.elapsed());
        }
    }
}

fn check(android_app: &AndroidApp) {
    let Some(state) = STATE.get() else { return };
    let mut state = state.lock().unwrap();
    if state.asleep || !state.policy.watching() {
        return;
    }
    let bytes = traffic_bytes(android_app);
    let network = match (state.traffic, bytes) {
        (Some((before, at)), Some(after)) => network_busy(before, after, at.elapsed()),
        _ => false,
    };
    state.traffic = bytes.map(|it| (it, Instant::now()));
    let busy = Busy {
        sound: sound_playing(sound_age()),
        network,
        updating: Path::new(arch_fs_root()).join("var/lib/pacman/db.lck").exists(),
    };
    if state.policy.check(now(), busy) {
        let threads = sleep();
        state.asleep = true;
        log::info!("Guest asleep: {threads} threads paused");
    }
}

/// How long ago the sound sink last heard audible sound, or `None` if it never has.
fn sound_age() -> Option<Duration> {
    let modified = fs::metadata(audio_activity_file()).ok()?.modified().ok()?;
    Some(SystemTime::now().duration_since(modified).unwrap_or_default())
}

/// The app's network traffic so far, both ways: the guest's is the app's (one Android uid).
fn traffic_bytes(android_app: &AndroidApp) -> Option<u64> {
    let uid = unsafe { libc::getuid() } as i32;
    run_in_jvm(
        |env, _| {
            let mut total = 0u64;
            for method in ["getUidRxBytes", "getUidTxBytes"] {
                let value = env
                    .call_static_method("android/net/TrafficStats", method, "(I)J", &[JValue::Int(uid)])
                    .and_then(|it| it.j());
                match value {
                    // TrafficStats.UNSUPPORTED is -1.
                    Ok(bytes) if bytes >= 0 => total += bytes as u64,
                    _ => {
                        let _ = env.exception_clear();
                        return None;
                    }
                }
            }
            Some(total)
        },
        android_app.clone(),
    )
}

/// This app's processes (same uid) other than itself.
fn own_processes() -> Vec<i32> {
    let own_pid = std::process::id() as i32;
    let own_uid = unsafe { libc::getuid() };
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse::<i32>().ok()?;
            (pid != own_pid && entry.metadata().ok()?.uid() == own_uid).then_some(pid)
        })
        .collect()
}

fn proots(processes: &[i32]) -> Vec<i32> {
    processes
        .iter()
        .copied()
        .filter(|pid| {
            fs::read_link(format!("/proc/{pid}/exe"))
                .is_ok_and(|exe| exe.to_string_lossy().ends_with("/libproot.so"))
        })
        .collect()
}

fn tracer(pid: i32) -> Option<i32> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status
        .lines()
        .find_map(|line| line.strip_prefix("TracerPid:"))?
        .trim()
        .parse()
        .ok()
}

fn stopped(pid: i32) -> bool {
    // The state follows the command name in parentheses, which may hold spaces.
    fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| stat.rsplit_once(") ").map(|(_, rest)| rest.starts_with('T')))
        .unwrap_or(true)
}

/// Pauses the guest; returns how many threads were paused.
fn sleep() -> usize {
    let processes = own_processes();
    let proots = proots(&processes);
    for &proot in &proots {
        unsafe { libc::kill(proot, libc::SIGSTOP) };
    }
    // A tracee's signal must arrive after proot has stopped, or proot handles it at once.
    let deadline = Instant::now() + Duration::from_millis(500);
    while proots.iter().any(|&pid| !stopped(pid)) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    let mut threads = 0;
    for &pid in &processes {
        if !tracer(pid).is_some_and(|tracer| proots.contains(&tracer)) {
            continue;
        }
        let Ok(tasks) = fs::read_dir(format!("/proc/{pid}/task")) else {
            continue;
        };
        for task in tasks.flatten() {
            let Some(tid) = task.file_name().to_str().and_then(|it| it.parse::<i32>().ok()) else {
                continue;
            };
            if unsafe { libc::syscall(libc::SYS_tgkill, pid, tid, libc::SIGURG) } == 0 {
                threads += 1;
            }
        }
    }
    threads
}

fn wake() {
    for proot in proots(&own_processes()) {
        unsafe { libc::kill(proot, libc::SIGCONT) };
    }
}
