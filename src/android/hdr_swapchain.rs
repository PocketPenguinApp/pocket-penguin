//! HDR mode's target: a layer of the app's own on top of the activity's window, fed with
//! 16-bit float buffers the app allocates itself and hands to SurfaceFlinger in transactions
//! (`ASurfaceControl` / `ASurfaceTransaction`, `AHardwareBuffer`).
//!
//! Why not the window's own surface: Android lets the screen go brighter than SDR white for a
//! layer only when that layer's buffers come with an HDR/SDR ratio
//! (`ASurfaceTransaction_setExtendedRangeBrightness`). For a window that ratio is set by
//! Android's UI renderer, which never draws a NativeActivity's window; and a `Surface` made
//! from a `SurfaceControl` puts its buffers on an inner layer the ratio doesn't reach. Handing
//! over the buffers ourselves puts buffer, dataspace and ratio in one transaction.
//! See docs/color.md.
//!
//! All functions are looked up at run time: Android 10 (API 29) for the layer and
//! transactions, 14 (API 34) for the ratio. Without them there is no HDR mode.

use std::{
    ffi::{c_char, c_int, c_void, CStr},
    os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd},
    ptr::NonNull,
    sync::{Arc, Condvar, Mutex, OnceLock},
    time::Duration,
};

use smithay::backend::egl::{fence::EGLFence, EGLDisplay};
use smithay::backend::renderer::gles::{ffi, GlesRenderer, GlesTexture};

const AHARDWAREBUFFER_FORMAT_R16G16B16A16_FLOAT: u32 = 0x16;
const AHARDWAREBUFFER_USAGE_GPU_SAMPLED_IMAGE: u64 = 1 << 8;
const AHARDWAREBUFFER_USAGE_GPU_FRAMEBUFFER: u64 = 1 << 9;
const AHARDWAREBUFFER_USAGE_COMPOSER_OVERLAY: u64 = 1 << 11;
const EGL_NATIVE_BUFFER_ANDROID: u32 = 0x3140;
const EGL_IMAGE_PRESERVED_KHR: i32 = 0x30D2;
const EGL_TRUE: i32 = 1;
const EGL_NONE: i32 = 0x3038;
const ASURFACE_TRANSACTION_VISIBILITY_SHOW: i8 = 1;
const ASURFACE_TRANSACTION_TRANSPARENCY_TRANSLUCENT: i8 = 1;
const ASURFACE_TRANSACTION_TRANSPARENCY_OPAQUE: i8 = 2;
/// Buffers in flight: one on screen, one queued, one being drawn.
const BUFFERS: usize = 3;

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

type OnComplete = unsafe extern "C" fn(*mut c_void, *mut c_void);

struct Api {
    create_from_window: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    control_release: unsafe extern "C" fn(*mut c_void),
    transaction_create: unsafe extern "C" fn() -> *mut c_void,
    transaction_delete: unsafe extern "C" fn(*mut c_void),
    transaction_apply: unsafe extern "C" fn(*mut c_void),
    set_on_complete: unsafe extern "C" fn(*mut c_void, *mut c_void, OnComplete),
    previous_release_fence: unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int,
    set_buffer: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, c_int),
    set_visibility: unsafe extern "C" fn(*mut c_void, *mut c_void, i8),
    set_z_order: unsafe extern "C" fn(*mut c_void, *mut c_void, i32),
    set_transparency: unsafe extern "C" fn(*mut c_void, *mut c_void, i8),
    set_dataspace: unsafe extern "C" fn(*mut c_void, *mut c_void, i32),
    reparent: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void),
    set_extended_range_brightness: unsafe extern "C" fn(*mut c_void, *mut c_void, f32, f32),
    buffer_allocate: unsafe extern "C" fn(*const AHardwareBufferDesc, *mut *mut c_void) -> c_int,
    buffer_release: unsafe extern "C" fn(*mut c_void),
    native_client_buffer: unsafe extern "C" fn(*const c_void) -> *mut c_void,
    create_image: unsafe extern "C" fn(*mut c_void, *mut c_void, u32, *mut c_void, *const i32) -> *mut c_void,
    destroy_image: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32,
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
        let egl = open(c"libEGL.so");
        if android.is_null() || window.is_null() || egl.is_null() {
            log::warn!("HDR: system libraries not found");
            return None;
        }
        macro_rules! load {
            ($library:expr, $name:literal) => {{
                let symbol = libc::dlsym($library, concat!($name, "\0").as_ptr().cast());
                if symbol.is_null() {
                    log::info!("HDR: {} not available", $name);
                    return None;
                }
                std::mem::transmute::<*mut c_void, _>(symbol)
            }};
        }
        Some(Api {
            create_from_window: load!(android, "ASurfaceControl_createFromWindow"),
            control_release: load!(android, "ASurfaceControl_release"),
            transaction_create: load!(android, "ASurfaceTransaction_create"),
            transaction_delete: load!(android, "ASurfaceTransaction_delete"),
            transaction_apply: load!(android, "ASurfaceTransaction_apply"),
            set_on_complete: load!(android, "ASurfaceTransaction_setOnComplete"),
            previous_release_fence: load!(android, "ASurfaceTransactionStats_getPreviousReleaseFenceFd"),
            set_buffer: load!(android, "ASurfaceTransaction_setBuffer"),
            set_visibility: load!(android, "ASurfaceTransaction_setVisibility"),
            set_z_order: load!(android, "ASurfaceTransaction_setZOrder"),
            set_transparency: load!(android, "ASurfaceTransaction_setBufferTransparency"),
            set_dataspace: load!(android, "ASurfaceTransaction_setBufferDataSpace"),
            reparent: load!(android, "ASurfaceTransaction_reparent"),
            set_extended_range_brightness: load!(android, "ASurfaceTransaction_setExtendedRangeBrightness"),
            buffer_allocate: load!(window, "AHardwareBuffer_allocate"),
            buffer_release: load!(window, "AHardwareBuffer_release"),
            native_client_buffer: load!(egl, "eglGetNativeClientBufferANDROID"),
            create_image: load!(egl, "eglCreateImageKHR"),
            destroy_image: load!(egl, "eglDestroyImageKHR"),
        })
    })
    .as_ref()
}

/// Whether this Android has everything HDR mode needs.
pub fn available() -> bool {
    api().is_some()
}

/// What the transactions' completion callbacks share with the renderer.
struct Shared {
    control: NonNull<c_void>,
    state: Mutex<Slots>,
    released: Condvar,
}

unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

impl Drop for Shared {
    // The last transaction callback (or the swapchain, whichever ends last) lets go of the layer.
    fn drop(&mut self) {
        if let Some(api) = api() {
            unsafe { (api.control_release)(self.control.as_ptr()) };
        }
    }
}

#[derive(Default)]
struct Slots {
    /// Per buffer: free to draw into, and the fence to wait for before drawing.
    free: [bool; BUFFERS],
    fence: [Option<OwnedFd>; BUFFERS],
    /// The buffer on screen (or about to be): freed by the next transaction's callback.
    shown: Option<usize>,
}

/// One transaction's callback context.
struct Pending {
    shared: Arc<Shared>,
    /// The buffer this transaction replaces on screen.
    replaced: Option<usize>,
}

unsafe extern "C" fn on_complete(context: *mut c_void, stats: *mut c_void) {
    let pending = Box::from_raw(context as *mut Pending);
    let Some(replaced) = pending.replaced else { return };
    let fence = match api() {
        Some(api) => (api.previous_release_fence)(stats, pending.shared.control.as_ptr()),
        None => -1,
    };
    let mut slots = pending.shared.state.lock().unwrap();
    slots.fence[replaced] = (fence >= 0).then(|| OwnedFd::from_raw_fd(fence));
    slots.free[replaced] = true;
    pending.shared.released.notify_all();
}

struct Buffer {
    hardware_buffer: NonNull<c_void>,
    image: NonNull<c_void>,
    texture: GlesTexture,
}

pub struct HdrSwapchain {
    shared: Arc<Shared>,
    buffers: Vec<Buffer>,
    egl_display: *mut c_void,
    pub width: i32,
    pub height: i32,
    /// The buffer handed out by `next_texture`, until `present`.
    drawing: Option<usize>,
    /// The HDR/SDR ratio sent last, and the layer's z-order (see `present`).
    headroom: f32,
    z_order: i32,
}

impl std::fmt::Debug for HdrSwapchain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "HdrSwapchain({}x{})", self.width, self.height)
    }
}

impl HdrSwapchain {
    /// A layer over `window` (an `ANativeWindow`) with `BUFFERS` float buffers of its size.
    pub fn new(
        window: NonNull<c_void>,
        width: i32,
        height: i32,
        egl_display: &EGLDisplay,
        renderer: &mut GlesRenderer,
    ) -> Result<Self, String> {
        let api = api().ok_or("HDR needs Android 14")?;
        let egl_display = egl_display.get_display_handle().handle as *mut c_void;
        let control = unsafe { (api.create_from_window)(window.as_ptr(), c"Pocket Penguin HDR".as_ptr()) };
        let control = NonNull::new(control).ok_or("ASurfaceControl_createFromWindow failed")?;
        let shared = Arc::new(Shared {
            control,
            state: Mutex::new(Slots { free: [true; BUFFERS], ..Default::default() }),
            released: Condvar::new(),
        });
        let mut swapchain = HdrSwapchain {
            shared,
            buffers: Vec::with_capacity(BUFFERS),
            egl_display,
            width,
            height,
            drawing: None,
            headroom: 1.0,
            z_order: 1,
        };
        for _ in 0..BUFFERS {
            let buffer = swapchain.allocate(api, renderer)?;
            swapchain.buffers.push(buffer);
        }
        unsafe {
            let transaction = (api.transaction_create)();
            (api.set_z_order)(transaction, control.as_ptr(), 1);
            (api.set_visibility)(transaction, control.as_ptr(), ASURFACE_TRANSACTION_VISIBILITY_SHOW);
            (api.set_transparency)(transaction, control.as_ptr(), ASURFACE_TRANSACTION_TRANSPARENCY_OPAQUE);
            (api.transaction_apply)(transaction);
            (api.transaction_delete)(transaction);
        }
        log::info!("HDR layer: {BUFFERS} float buffers of {width}x{height}");
        Ok(swapchain)
    }

    fn allocate(&self, api: &Api, renderer: &mut GlesRenderer) -> Result<Buffer, String> {
        let description = AHardwareBufferDesc {
            width: self.width as u32,
            height: self.height as u32,
            layers: 1,
            format: AHARDWAREBUFFER_FORMAT_R16G16B16A16_FLOAT,
            usage: AHARDWAREBUFFER_USAGE_GPU_SAMPLED_IMAGE
                | AHARDWAREBUFFER_USAGE_GPU_FRAMEBUFFER
                | AHARDWAREBUFFER_USAGE_COMPOSER_OVERLAY,
            stride: 0,
            rfu0: 0,
            rfu1: 0,
        };
        let mut raw = std::ptr::null_mut();
        let result = unsafe { (api.buffer_allocate)(&description, &mut raw) };
        let hardware_buffer = NonNull::new(raw).ok_or(format!("AHardwareBuffer_allocate failed: {result}"))?;
        let attributes = [EGL_IMAGE_PRESERVED_KHR, EGL_TRUE, EGL_NONE];
        let image = unsafe {
            let client_buffer = (api.native_client_buffer)(hardware_buffer.as_ptr());
            (api.create_image)(
                self.egl_display,
                std::ptr::null_mut(),
                EGL_NATIVE_BUFFER_ANDROID,
                client_buffer,
                attributes.as_ptr(),
            )
        };
        let Some(image) = NonNull::new(image) else {
            unsafe { (api.buffer_release)(hardware_buffer.as_ptr()) };
            return Err("eglCreateImageKHR failed for the HDR buffer".into());
        };
        let texture = renderer
            .with_context(|gl| unsafe {
                let mut texture = 0;
                gl.GenTextures(1, &mut texture);
                gl.BindTexture(ffi::TEXTURE_2D, texture);
                gl.EGLImageTargetTexture2DOES(ffi::TEXTURE_2D, image.as_ptr());
                gl.BindTexture(ffi::TEXTURE_2D, 0);
                texture
            })
            .map_err(|error| format!("HDR texture: {error:?}"))?;
        let texture = unsafe {
            GlesTexture::from_raw(renderer, Some(ffi::RGBA16F), true, texture, (self.width, self.height).into())
        };
        Ok(Buffer { hardware_buffer, image, texture })
    }

    /// The texture to draw the next frame into; `None` if every buffer is still in use after a
    /// short wait (the frame is then skipped).
    pub fn next_texture(&mut self) -> Option<GlesTexture> {
        if let Some(index) = self.drawing {
            return Some(self.buffers[index].texture.clone());
        }
        let (index, fence) = {
            let slots = self.shared.state.lock().unwrap();
            let (mut slots, _) = self
                .shared
                .released
                .wait_timeout_while(slots, Duration::from_millis(50), |slots| !slots.free.contains(&true))
                .unwrap();
            let index = slots.free.iter().position(|free| *free)?;
            slots.free[index] = false;
            (index, slots.fence[index].take())
        };
        // SurfaceFlinger may still be reading it: wait for its release fence.
        if let Some(fence) = fence {
            let mut poll = libc::pollfd { fd: fence.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            unsafe { libc::poll(&mut poll, 1, 100) };
        }
        self.drawing = Some(index);
        Some(self.buffers[index].texture.clone())
    }

    /// Show the buffer drawn into, tagged `dataspace`, with the screen allowed to go
    /// `headroom` × SDR white for it (1 = SDR).
    pub fn present(
        &mut self,
        egl_display: &EGLDisplay,
        renderer: &mut GlesRenderer,
        dataspace: i32,
        headroom: f32,
    ) -> Result<(), String> {
        let api = api().ok_or("HDR needs Android 14")?;
        let Some(index) = self.drawing.take() else {
            return Ok(());
        };
        // The GPU may still be drawing: SurfaceFlinger waits for this fence before reading.
        let fence = EGLFence::create(egl_display).ok();
        let _ = renderer.with_context(|gl| unsafe { gl.Flush() });
        let fence = match fence.and_then(|fence| fence.export().ok()) {
            Some(fd) => fd.into_raw_fd(),
            None => {
                let _ = renderer.with_context(|gl| unsafe { gl.Finish() });
                -1
            }
        };
        let control = self.shared.control.as_ptr();
        let replaced = {
            let mut slots = self.shared.state.lock().unwrap();
            slots.shown.replace(index)
        };
        let pending = Box::into_raw(Box::new(Pending { shared: self.shared.clone(), replaced }));
        unsafe {
            let transaction = (api.transaction_create)();
            (api.set_buffer)(transaction, control, self.buffers[index].hardware_buffer.as_ptr(), fence);
            (api.set_dataspace)(transaction, control, dataspace);
            (api.set_extended_range_brightness)(transaction, control, headroom, headroom);
            // SurfaceFlinger re-evaluates which layers are HDR (and so whether the screen may
            // brighten) only on visibility or visible-region changes; a new dataspace or ratio
            // alone doesn't count, and a full-screen layer has neither. Changing the layer's
            // opaque flag does: it is translucent while HDR and opaque otherwise. Every pixel
            // drawn is opaque, so it looks the same either way. The z-order moves too (no
            // siblings: no visible change).
            if headroom != self.headroom {
                let hdr = headroom > 1.0;
                if hdr != (self.headroom > 1.0) {
                    (api.set_transparency)(
                        transaction,
                        control,
                        if hdr { ASURFACE_TRANSACTION_TRANSPARENCY_TRANSLUCENT } else { ASURFACE_TRANSACTION_TRANSPARENCY_OPAQUE },
                    );
                }
                self.headroom = headroom;
                self.z_order = 3 - self.z_order;
                (api.set_z_order)(transaction, control, self.z_order);
            }
            (api.set_on_complete)(transaction, pending.cast(), on_complete);
            (api.transaction_apply)(transaction);
            (api.transaction_delete)(transaction);
        }
        Ok(())
    }
}

impl Drop for HdrSwapchain {
    fn drop(&mut self) {
        let Some(api) = api() else { return };
        unsafe {
            // Take the layer off the window now; it's released once its last callback ran.
            let transaction = (api.transaction_create)();
            (api.reparent)(transaction, self.shared.control.as_ptr(), std::ptr::null_mut());
            (api.transaction_apply)(transaction);
            (api.transaction_delete)(transaction);
            for buffer in self.buffers.drain(..) {
                drop(buffer.texture);
                (api.destroy_image)(self.egl_display, buffer.image.as_ptr());
                (api.buffer_release)(buffer.hardware_buffer.as_ptr());
            }
        }
    }
}
