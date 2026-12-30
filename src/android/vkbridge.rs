//! The Android half of the vendor-driver Vulkan bridge (MaliBridge's server).
//!
//! This phone's Adreno 850 has no open driver: no released Mesa carries a device entry for it
//! (`chip_id` 44051431, `gpu_id` 6870), support exists only as unmerged Qualcomm MR 45384, and
//! Arch's own `vulkan-freedreno` finds no GPU at all. So the desktop renders on llvmpipe, where
//! compositing Plasma costs all eight CPU cores and Steam's Big Picture manages ~3 fps.
//!
//! The driver that does support this GPU is already on the phone — the one Android renders with.
//! MaliBridge reaches it: the guest gets a Vulkan ICD that marshals every call onto a Unix socket,
//! and this server replays them on the Android Vulkan loader. Despite the name it is not
//! Mali-specific (upstream restricts it to Mali only by policy, because an Adreno normally has a
//! working Turnip and the bridge would then be the slower path).
//!
//! **Out of process on purpose.** Upstream also builds the server as a JNI library to run inside
//! the app, which gets the app's own updatable driver rather than the plain `/vendor` one, and
//! gates that behind an `inapp` file beside the socket because "a driver crash in-process takes the
//! app down". A vendor shader compiler that aborts must not take the desktop with it, so this never
//! writes that file: the server runs as its own process, and the guest's `localdesktop-gpu-env.sh`
//! falls back to llvmpipe when the socket is missing.
//!
//! Nothing here forces the bridge on. The server is absent from the APK unless it was built with
//! `VKBRIDGE_IN_APK=1`, and this module says so once and returns, which is exactly the behaviour
//! before Stage 2.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::android::utils::application_context::get_application_context;

/// The server, named like a library because the native library directory is the one place Android
/// lets an app execute a file from.
const SERVER_LIB: &str = "libvkbridge_server.so";

/// Bound in the directory the app and the guest already share (the Wayland sockets live there), so
/// the guest reaches it at `/tmp/vkbridge.sock` with no binding of its own. The ICD is told this
/// path by `localdesktop-gpu-env.sh`.
const SOCKET_NAME: &str = "vkbridge.sock";

/// How long to wait for the server to bind before giving up on it for this session. Binding is a
/// socket call on a thread the server starts immediately; a second is generous.
const BIND_TIMEOUT: Duration = Duration::from_secs(2);

/// The guest path of the socket, for the guest-side scripts.
pub const GUEST_SOCKET_PATH: &str = "/tmp/vkbridge.sock";

/// Starts the bridge server for this session, if it is bundled. Returns whether it is serving, so
/// the caller can decide what to tell the guest.
pub fn start(guest_tmp: &Path) -> bool {
    let ctx = get_application_context();
    let server = ctx.native_library_dir.join(SERVER_LIB);
    if !server.exists() {
        log::info!(
            "vulkan bridge: disabled; bundle {SERVER_LIB} in nativeLibraryDir (build with \
             VKBRIDGE_IN_APK=1) to enable"
        );
        return false;
    }

    let socket = guest_tmp.join(SOCKET_NAME);
    // A socket file left by a killed server is never connectable, and the server will not bind over
    // it. Removing it is safe: this runs before any session of this start exists.
    let _ = fs::remove_file(&socket);
    // Never leave the in-process opt-in behind, whatever an earlier build or a hand test wrote.
    let _ = fs::remove_file(guest_tmp.join("inapp"));

    let state = ctx.data_dir.join("vkbridge");
    let cache = state.join("cache");
    if let Err(error) = fs::create_dir_all(&cache) {
        log::warn!("vulkan bridge: cannot make its cache directory: {error}");
        return false;
    }

    let log_file = state.join("server.log");
    let mut command = Command::new(&server);
    command
        .env("VKBRIDGE_SOCKET", &socket)
        .env("VKBRIDGE_CACHE", &cache)
        .env("VKBRIDGE_LOG", &log_file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            log::warn!("vulkan bridge: {SERVER_LIB} did not start: {error}");
            return false;
        }
    };
    let pid = child.id();

    if wait_for_socket(&socket, child) {
        log::info!(
            "vulkan bridge: serving at {GUEST_SOCKET_PATH} (pid {pid}); the guest reaches the \
             phone's own Vulkan driver through it"
        );
        true
    } else {
        log::warn!(
            "vulkan bridge: {SERVER_LIB} started (pid {pid}) but never bound {}; the session stays \
             on llvmpipe. Its own log: {}",
            socket.display(),
            log_file.display()
        );
        false
    }
}

/// Waits for the server to bind, giving up early if it exits first — a vendor driver that refuses
/// to load takes the server with it, and waiting the full timeout for a dead process only delays
/// the session's fall back to llvmpipe.
fn wait_for_socket(socket: &Path, mut child: std::process::Child) -> bool {
    let deadline = Instant::now() + BIND_TIMEOUT;
    while Instant::now() < deadline {
        if socket.exists() {
            return true;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                log::warn!("vulkan bridge: its server exited before binding ({status})");
                return false;
            }
            Ok(None) => {}
            Err(error) => {
                log::warn!("vulkan bridge: cannot watch its server: {error}");
                return false;
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
    false
}

/// Where the guest records that a start with the bridge is in progress, relative to the guest root.
///
/// The file is written before the session starts and removed once frames are actually reaching the
/// screen ([`crate::android::backend::wayland::event_handler`]). Finding it at the next start means
/// the last session that selected the bridge never drew anything — a vendor driver that aborts in a
/// shader compile takes the whole session down, since with the bridge chosen it is the session's
/// only Vulkan provider — so `localdesktop-gpu-env.sh` skips the bridge that time and the desktop
/// comes back on llvmpipe instead of looping. The same guard, for the same reason, as the frame
/// completion shim's.
pub const STARTING_MARKER: &str = "etc/localdesktop/vkbridge-starting";

/// Writes the marker named by [`STARTING_MARKER`]; call once the bridge is known to be serving and
/// before the session starts.
pub fn mark_starting(guest_root: &Path) {
    let marker = guest_root.join(STARTING_MARKER);
    if let Some(parent) = marker.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Err(error) = fs::write(&marker, b"") {
        log::warn!(
            "vulkan bridge: cannot write {}, so a session it wedges would retry it: {error}",
            marker.display()
        );
    }
}

/// The marker's absolute path, for the frame loop to clear.
pub fn starting_marker(guest_root: &str) -> PathBuf {
    Path::new(guest_root).join(STARTING_MARKER)
}
