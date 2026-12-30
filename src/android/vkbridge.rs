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
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use crate::android::utils::application_context::get_application_context;

/// The server this app started, kept so the next session start can stop and reap it.
///
/// `start` runs again at every session start, not only at app start, and a `Child` that is simply
/// dropped is never waited on — so each restart left a defunct `[libvkbridge_ser]` behind and
/// another server running against a socket path that had been unlinked out from under it
/// (2026-12-30: three servers, two of them zombies, after a few restarts).
static SERVER: Mutex<Option<Child>> = Mutex::new(None);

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
    // Stop and reap the one from the previous session before binding the same path again.
    if let Ok(mut held) = SERVER.lock() {
        if let Some(mut previous) = held.take() {
            let _ = previous.kill();
            match previous.wait() {
                Ok(status) => log::info!("vulkan bridge: stopped the previous server ({status})"),
                Err(error) => log::warn!("vulkan bridge: could not reap the previous server: {error}"),
            }
        }
    }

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
        // Names and flags both, and taken from server_main.c rather than guessed: the server reads
        // VKBRIDGE_SOCKET, VKBRIDGE_CACHE_DIR and VKBRIDGE_SERVER_LOG, and accepts --socket,
        // --cache-dir and --log. Inventing "VKBRIDGE_CACHE" and "VKBRIDGE_LOG" cost a device session:
        // the server then has no cache directory, so <cache dir>/env — the only way to set its knobs
        // without a rebuild — is never read, and every experiment through it silently does nothing
        // while looking like a result (2026-12-30).
        .arg("--socket")
        .arg(&socket)
        .arg("--cache-dir")
        .arg(&cache)
        .arg("--log")
        .arg(&log_file)
        .env("VKBRIDGE_SOCKET", &socket)
        .env("VKBRIDGE_CACHE_DIR", &cache)
        .env("VKBRIDGE_SERVER_LOG", &log_file)
        // Tell the server to treat this driver as unable to export dma-bufs, which is what makes
        // KWin able to draw at all. The chain, from server_emu.c:
        //
        //     if (!can_export && can_import)  emu |= VKB_EMU_DMABUF_EXPORT;
        //     if (!drmmod && (emu & VKB_EMU_DMABUF_EXPORT) && !(emu & VKB_EMU_DMABUF_AHB) && ...)
        //         emu |= VKB_EMU_DRM_MOD_LINEAR;
        //
        // Zink needs VK_EXT_image_drm_format_modifier to hand out an fd for an image it did not
        // make exportable — every window pixmap Xwayland passes on, and the buffers a browser makes
        // through GBM. No Android vendor driver implements that extension; it describes DRM
        // tilings, and these drivers have no DRM. The bridge can answer it itself with the LINEAR
        // modifier only, but only on top of its export emulation — and a driver that exports
        // dma-bufs natively, as this Adreno does, never arms that. The result is no modifiers,
        // `zink: could not create swapchain`, and a session that runs and presents nothing.
        //
        // So the export is emulated deliberately, on pages from the dma-heap. Measured on this
        // phone: the desktop went from presenting nothing to 17 fps while swiping (llvmpipe managed
        // 3.1-3.5), KWin left the top of `top` entirely, and the bridge's own stall accounting fell
        // from 9.3 s blocked in a 10 s window to 0.9 s in 13.6 s.
        //
        // Safe as a default *here* because this app only reaches the bridge on a GPU no open driver
        // supports, which on Android means a vendor driver, which means no modifier extension. It
        // costs an emulated export on a driver that had a real one, which is the price of the
        // extension. `<cache dir>/env` still overrides it for a tester, since the file is consulted
        // before the environment.
        .env("VKBRIDGE_FAKE_MISSING", "dmabufexport")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            log::warn!("vulkan bridge: {SERVER_LIB} did not start: {error}");
            return false;
        }
    };
    let pid = child.id();

    let bound = wait_for_socket(&socket, &mut child);
    // Held either way: a server that never bound is still a live process to stop and reap at the
    // next session start, and dropping the handle here is what leaked the zombies.
    if let Ok(mut held) = SERVER.lock() {
        *held = Some(child);
    }

    if bound {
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
fn wait_for_socket(socket: &Path, child: &mut std::process::Child) -> bool {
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
/// **Written by the guest, not by this app.** `localdesktop-gpu-env.sh` creates it at the moment it
/// selects the bridge and consumes it when it finds one already there, exactly as the launcher does
/// for the frame-completion shim. Writing it here instead — before the session starts, when the
/// bridge is merely *available* — meant the guest found a marker meant for the session it was about
/// to start and refused the bridge every single time (2026-12-30).
///
/// This app's only part is removing it once frames have reached the screen
/// ([`crate::android::backend::wayland::event_handler`]): a vendor driver that aborts in a shader
/// compile takes the whole session down, since with the bridge chosen it is the session's only
/// Vulkan provider, and presented frames are the one signal such a session cannot produce.
pub const STARTING_MARKER: &str = "etc/localdesktop/vkbridge-starting";

/// The marker's absolute path, for the frame loop to clear.
pub fn starting_marker(guest_root: &str) -> PathBuf {
    Path::new(guest_root).join(STARTING_MARKER)
}
