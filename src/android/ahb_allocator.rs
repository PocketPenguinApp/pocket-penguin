//! Graphics buffers allocated by the app, for guests that allocate through DRM.
//!
//! A compositor that composites with OpenGL needs to allocate its output buffers somewhere, and on
//! Android an unprivileged app can offer a guest almost nothing to allocate from: SELinux denies the
//! real DRM nodes (`/dev/dri/card0`, `renderD128`, both mode 0666 and both unreadable from an app),
//! and every dma-heap with them (`/dev/dma_heap` holds only vendor heaps such as `qcom,system`).
//! The KGSL device the app *can* open is not a DRM device, which is what `kgsl-drm-shim.c` papers
//! over — but a shim cannot conjure memory that the GPU driver will accept.
//!
//! Backing those allocations with a memfd was tried on 2026-12-28 and does not work: the buffer is
//! allocated and rendered into, the client submits it, and the vendor EGL then crashes inside its own
//! code when the compositor imports it (`Fatal signal 11 (SIGSEGV), fault addr 0xc` in
//! `/vendor/lib64/egl/libGLESv2_adreno.so`). It does not return an error, so nothing in this process
//! can catch it and fall back. A memfd is simply not a graphics buffer.
//!
//! What Android itself uses is gralloc, reachable from an app as `AHardwareBuffer`, and a gralloc
//! buffer carries a real dma-buf file descriptor that the vendor EGL imports natively — it is the
//! same kind of buffer the app's own swapchain uses (see `hdr_swapchain`). So the app allocates, and
//! the guest asks for buffers over a socket: the shim's `DRM_IOCTL_MODE_CREATE_DUMB` becomes an
//! `ALLOC` request here, the descriptor comes back over SCM_RIGHTS, Mesa renders into a mapping of
//! it, and the compositor imports it with the dma-buf path it already has — zero copies, and nothing
//! device-specific anywhere in the chain.
//!
//! DroidDeck reaches the same arrangement from the other direction: its compositor "imports layer
//! pool buffers as AHardwareBuffers" for the GPUs it bridges, keeping dma-buf for Qualcomm.

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::io::{Read, Write};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

/// `AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM`. Mesa's software driver renders 8-bit colour into these,
/// and the vendor EGL samples them without a conversion. 10-bit is deliberately not offered: it is
/// a third more bytes per frame on a path that is already CPU-bound, with nothing to show for it.
const FORMAT_R8G8B8A8_UNORM: u32 = 1;

/// CPU read and write "often" (a guest renders with the CPU here), plus GPU sampling and use as a
/// framebuffer, so the compositor can both texture from the buffer and let the GPU composite it.
const USAGE: u64 = 0x3 | 0x30 | 0x100 | 0x200;

const OP_ALLOC: u32 = 1;
const OP_FREE: u32 = 2;

const STATUS_OK: u32 = 0;
const STATUS_FAILED: u32 = 1;

#[repr(C)]
struct AHardwareBufferDesc {
    width: u32,
    height: u32,
    layers: u32,
    format: u32,
    usage: u64,
    stride: u32,
    rfu0: u32,
    rfu1: u64,
}

/// The header of a gralloc handle: `version`, then the counts, then `numFds` descriptors followed by
/// `numInts` integers. Only the first descriptor is wanted — for a gralloc buffer that is the
/// dma-buf the pixels live in.
#[repr(C)]
struct NativeHandle {
    version: c_int,
    num_fds: c_int,
    num_ints: c_int,
    // data[] follows
}

struct Api {
    allocate: unsafe extern "C" fn(*const AHardwareBufferDesc, *mut *mut c_void) -> c_int,
    release: unsafe extern "C" fn(*mut c_void),
    describe: unsafe extern "C" fn(*mut c_void, *mut AHardwareBufferDesc),
    native_handle: unsafe extern "C" fn(*mut c_void) -> *const NativeHandle,
}

unsafe fn open(name: &CStr) -> *mut c_void {
    let library = libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_NOLOAD);
    if library.is_null() {
        libc::dlopen(name.as_ptr(), libc::RTLD_NOW)
    } else {
        library
    }
}

fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let android = open(c"libandroid.so");
        let window = open(c"libnativewindow.so");
        if android.is_null() && window.is_null() {
            log::warn!("buffer allocator: no libandroid.so or libnativewindow.so");
            return None;
        }
        macro_rules! load {
            ($name:literal) => {{
                let mut symbol: *mut c_void = std::ptr::null_mut();
                for library in [window, android] {
                    if !library.is_null() && symbol.is_null() {
                        symbol = libc::dlsym(library, concat!($name, "\0").as_ptr().cast());
                    }
                }
                if symbol.is_null() {
                    log::warn!("buffer allocator: {} not available", $name);
                    return None;
                }
                std::mem::transmute(symbol)
            }};
        }
        Some(Api {
            allocate: load!("AHardwareBuffer_allocate"),
            release: load!("AHardwareBuffer_release"),
            describe: load!("AHardwareBuffer_describe"),
            native_handle: load!("AHardwareBuffer_getNativeHandle"),
        })
    })
    .as_ref()
}

/// A buffer the guest is using. Keeping the handle is what keeps the memory alive: the descriptor
/// the guest holds is a reference to the same pages, but dropping ours would release the gralloc
/// allocation underneath it.
struct Allocation {
    buffer: *mut c_void,
}

// The handle is only ever touched while the registry's mutex is held, and gralloc buffers are not
// bound to the thread that allocated them.
unsafe impl Send for Allocation {}

fn registry() -> &'static Mutex<HashMap<u32, Allocation>> {
    static REGISTRY: OnceLock<Mutex<HashMap<u32, Allocation>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Allocates one buffer and returns its descriptor, the row length in bytes, and its size.
fn allocate(width: u32, height: u32) -> Option<(c_int, u32, u32, u32)> {
    let api = api()?;
    let request = AHardwareBufferDesc {
        width,
        height,
        layers: 1,
        format: FORMAT_R8G8B8A8_UNORM,
        usage: USAGE,
        stride: 0,
        rfu0: 0,
        rfu1: 0,
    };
    let mut buffer = std::ptr::null_mut();
    let result = unsafe { (api.allocate)(&request, &mut buffer) };
    if result != 0 || buffer.is_null() {
        log::warn!("buffer allocator: {width}x{height} refused by gralloc ({result})");
        return None;
    }

    // gralloc reports the stride in pixels and may have rounded the width up for alignment.
    let mut actual = AHardwareBufferDesc {
        width: 0,
        height: 0,
        layers: 0,
        format: 0,
        usage: 0,
        stride: 0,
        rfu0: 0,
        rfu1: 0,
    };
    unsafe { (api.describe)(buffer, &mut actual) };
    let stride_bytes = actual.stride.max(width) * 4;
    let size = stride_bytes * height;

    let handle = unsafe { (api.native_handle)(buffer) };
    if handle.is_null() || unsafe { (*handle).num_fds } < 1 {
        log::warn!("buffer allocator: gralloc handle carries no descriptor");
        unsafe { (api.release)(buffer) };
        return None;
    }
    // The descriptors follow the header; the first is the dma-buf holding the pixels.
    let fd = unsafe { *(handle.cast::<u8>().add(std::mem::size_of::<NativeHandle>()).cast::<c_int>()) };
    if fd < 0 {
        log::warn!("buffer allocator: gralloc descriptor is invalid");
        unsafe { (api.release)(buffer) };
        return None;
    }

    static NEXT_ID: Mutex<u32> = Mutex::new(1);
    let id = {
        let mut next = NEXT_ID.lock().unwrap();
        let id = *next;
        *next = next.wrapping_add(1).max(1);
        id
    };
    registry().lock().unwrap().insert(id, Allocation { buffer });
    Some((fd, stride_bytes, size, id))
}

fn free(id: u32) {
    if let Some(allocation) = registry().lock().unwrap().remove(&id) {
        if let Some(api) = api() {
            unsafe { (api.release)(allocation.buffer) };
        }
    }
}

/// Sends a reply, with the buffer's descriptor attached when there is one.
fn reply(stream: &mut UnixStream, status: u32, stride: u32, size: u32, id: u32, fd: Option<c_int>) {
    let body = [status, stride, size, id];
    let Some(fd) = fd else {
        let _ = stream.write_all(bytemuck_cast(&body));
        return;
    };

    // SCM_RIGHTS: the descriptor travels beside the bytes, and the guest receives its own.
    let mut iov = libc::iovec {
        iov_base: body.as_ptr() as *mut c_void,
        iov_len: std::mem::size_of_val(&body),
    };
    let mut space = [0u8; 64];
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &mut iov;
    message.msg_iovlen = 1;
    message.msg_control = space.as_mut_ptr().cast();
    message.msg_controllen = unsafe { libc::CMSG_SPACE(std::mem::size_of::<c_int>() as u32) } as _;
    unsafe {
        let header = libc::CMSG_FIRSTHDR(&message);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<c_int>() as u32) as _;
        std::ptr::copy_nonoverlapping(&fd, libc::CMSG_DATA(header).cast::<c_int>(), 1);
        if libc::sendmsg(stream.as_raw_fd(), &message, 0) < 0 {
            log::warn!("buffer allocator: handing over a buffer failed");
        }
    }
}

fn bytemuck_cast(words: &[u32; 4]) -> &[u8] {
    // Four little-endian words; the shim reads them with the same layout.
    unsafe { std::slice::from_raw_parts(words.as_ptr().cast(), std::mem::size_of_val(words)) }
}

fn serve(mut stream: UnixStream) {
    let mut request = [0u8; 16];
    while stream.read_exact(&mut request).is_ok() {
        let word = |n: usize| u32::from_le_bytes(request[n * 4..n * 4 + 4].try_into().unwrap());
        match word(0) {
            OP_ALLOC => {
                let (width, height) = (word(1), word(2));
                // A guest asking for something absurd is a bug in the guest, not a reason to try.
                if width == 0 || height == 0 || width > 16384 || height > 16384 {
                    reply(&mut stream, STATUS_FAILED, 0, 0, 0, None);
                    continue;
                }
                match allocate(width, height) {
                    Some((fd, stride, size, id)) => {
                        reply(&mut stream, STATUS_OK, stride, size, id, Some(fd));
                    }
                    None => reply(&mut stream, STATUS_FAILED, 0, 0, 0, None),
                }
            }
            OP_FREE => {
                free(word(3));
                reply(&mut stream, STATUS_OK, 0, 0, 0, None);
            }
            other => {
                log::warn!("buffer allocator: unknown request {other}");
                reply(&mut stream, STATUS_FAILED, 0, 0, 0, None);
            }
        }
    }
}

/// Proves the whole chain in this process before a guest depends on it: allocate, find the
/// descriptor, map it, and write to it. A failure here is the difference between "gralloc will not
/// do this" and "the guest asked wrongly", which is otherwise only visible as a crash in the vendor
/// driver much later.
fn self_test() -> bool {
    let Some((fd, stride, size, id)) = allocate(64, 64) else {
        return false;
    };
    let mapped = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            size as usize,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd,
            0,
        )
    };
    let usable = if mapped == libc::MAP_FAILED {
        let error = std::io::Error::last_os_error();
        log::warn!("buffer allocator: a gralloc buffer could not be mapped ({error})");
        false
    } else {
        unsafe {
            std::ptr::write_bytes(mapped.cast::<u8>(), 0xff, size as usize);
            libc::munmap(mapped, size as usize);
        }
        log::info!("buffer allocator: ready (64x64 test buffer, stride {stride}, {size} bytes)");
        true
    };
    unsafe { libc::close(fd) };
    free(id);
    usable
}

/// Starts the allocator for this session. The socket lives in the directory the app and the guest
/// already share (the same one the Wayland sockets are in), so the guest reaches it at
/// `/tmp/localdesktop-buffers`.
pub fn start(guest_tmp: &Path) {
    let path = guest_tmp.join("localdesktop-buffers");
    if api().is_none() {
        log::warn!("buffer allocator: gralloc is unavailable, guests must render into wl_shm");
        return;
    }
    if !self_test() {
        log::warn!("buffer allocator: self-test failed, not offering the socket");
        return;
    }

    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(listener) => listener,
        Err(error) => {
            log::warn!("buffer allocator: cannot listen on {}: {error}", path.display());
            return;
        }
    };
    // The guest runs as root inside its own namespace but as this app's uid outside it, so the
    // socket needs no special permissions — only a path both sides can see.
    std::thread::Builder::new()
        .name("buffer-allocator".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::Builder::new()
                    .name("buffer-client".into())
                    .spawn(move || serve(stream))
                    .ok();
            }
        })
        .ok();
    log::info!("buffer allocator: listening for guest allocations");
}

/// Brackets CPU access to a buffer for the kernel, so the exporter's cache steps happen.
///
/// The buffers are allocated `CPU_WRITE_OFTEN`, which gralloc satisfies with **cached** memory, and
/// the guest writes into them through its own `mmap` of the dma-buf — llvmpipe renders with the CPU.
/// Nothing else in that path performs cache maintenance: the guest never calls
/// `AHardwareBuffer_lock`, and Mesa issues no `DMA_BUF_IOCTL_SYNC` because, as far as it knows,
/// these are DRM dumb buffers, which a real driver guarantees to be coherent. On this faked device
/// nobody makes that guarantee, so dirty lines can still be in cache when the GPU samples the
/// buffer — which showed up as frames torn across a horizontal line, part new content and part the
/// previous frame, worse the more the desktop was drawing (observed 2026-12-29 opening Brave).
///
/// Both halves are issued, in order: the kernel's contract is a `START` before the access and an
/// `END` after it, and an unpaired `END` is outside it. DroidDeck (GPL-3.0) follows the same rule
/// everywhere it touches a dma-buf with the CPU — `tools/linuxfs/preload/vdec.c` brackets every
/// frame copy, and its Xwayland quirk for the identical "compositor samples old rows" symptom
/// issues a `START`/`END` pair immediately before `wl_surface.commit`, noting that the transition
/// is what restores visibility and that this is a quirk of the exporter rather than a portable
/// dma-buf rule. `EINTR`/`EAGAIN` are retried for the same reason they do: the ioctl can be
/// interrupted, and a skipped flush is a torn frame.
fn dma_buf_sync(fd: std::os::fd::BorrowedFd<'_>, flags: u64) {
    use std::os::fd::AsRawFd;

    /// `_IOW('b', 0, struct dma_buf_sync)`, whose single member is a `__u64` of flags. Android's
    /// `ioctl` request argument is an `i32`, so the constant is typed to match rather than cast at
    /// the call.
    const DMA_BUF_IOCTL_SYNC: libc::c_int = 0x4008_6200u32 as libc::c_int;

    #[repr(C)]
    struct DmaBufSync {
        flags: u64,
    }

    let sync = DmaBufSync { flags };
    for _ in 0..8 {
        // SAFETY: `fd` is a borrowed dma-buf descriptor and `sync` outlives the call.
        let result = unsafe { libc::ioctl(fd.as_raw_fd(), DMA_BUF_IOCTL_SYNC, &sync) };
        if result == 0 {
            return;
        }
        // A kernel or exporter without the sync ioctl answers ENOTTY; there is nothing to retry.
        // Reported once, because a refusal here means the cache maintenance never happens and the
        // tearing fix is a no-op — a fact worth knowing rather than assuming it worked.
        let error = std::io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::EINTR) | Some(libc::EAGAIN) => continue,
            _ => {
                static FAILED: std::sync::Once = std::sync::Once::new();
                FAILED.call_once(|| {
                    log::warn!(
                        "buffer allocator: DMA_BUF_IOCTL_SYNC refused ({error}); the guest's CPU \
                         writes are not being flushed, so frames may tear"
                    );
                });
                return;
            }
        }
    }
}

/// Publishes the guest's CPU writes for a buffer, so whatever samples it next sees the frame that
/// was actually drawn. See [`dma_buf_sync`] for why this is needed.
pub fn flush_cpu_writes(fd: std::os::fd::BorrowedFd<'_>) {
    const DMA_BUF_SYNC_WRITE: u64 = 2;
    const DMA_BUF_SYNC_START: u64 = 0;
    const DMA_BUF_SYNC_END: u64 = 1 << 2;

    dma_buf_sync(fd, DMA_BUF_SYNC_START | DMA_BUF_SYNC_WRITE);
    dma_buf_sync(fd, DMA_BUF_SYNC_END | DMA_BUF_SYNC_WRITE);
}

/// Releases every buffer still held for a session that has ended.
pub fn reset() {
    let ids: Vec<u32> = registry().lock().unwrap().keys().copied().collect();
    for id in ids {
        free(id);
    }
}

const _: () = {
    // `c_char` is only used through `CStr` above; this keeps the import honest if that changes.
    let _ = std::mem::size_of::<c_char>();
};
