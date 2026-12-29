//! Implementation of backend traits for types provided by `winit`
//!
//! This module provides the appropriate implementations of the backend
//! interfaces for running a compositor as a Wayland or X11 client using [`winit`].
//!
//! ## Usage
//!
//! The backend is initialized using one of the [`init`], [`init_from_attributes`] or
//! [`init_from_attributes_with_gl_attr`] functions, depending on the amount of control
//! you want on the initialization of the backend. These functions will provide you
//! with two objects:
//!
//! - a [`WinitGraphicsBackend`], which can give you an implementation of a [`Renderer`]
//!   (or even [`GlesRenderer`]) through its `renderer` method in addition to further
//!   functionality to access and manage the created winit-window.
//! - a [`WinitEventLoop`], which dispatches some [`WinitEvent`] from the host graphics server.
//!
//! The other types in this module are the instances of the associated types of these
//! two traits for the winit backend.

use crate::android::external_display::ExternalSurface;
use crate::android::hdr_swapchain::HdrSwapchain;
use khronos_egl::DynamicInstance;
use smithay::backend::egl::display::PixelFormat;
use smithay::{
    backend::{
        egl::{
            context::{GlAttributes, PixelFormatRequirements},
            display::EGLDisplay,
            native::EGLNativeSurface,
            EGLContext, EGLSurface, Error as EGLError,
        },
        renderer::{
            gles::{GlesError, GlesRenderer},
            Bind, Color32F, Frame, Renderer,
        },
        SwapBuffersError,
    },
    utils::{Physical, Rectangle, Size, Transform},
};
use std::ffi::c_void;
use std::sync::Arc;
use winit::event_loop::ActiveEventLoop;
use winit::raw_window_handle::{AndroidNdkWindowHandle, HasWindowHandle, RawWindowHandle};
use winit::window::{Window as WinitWindow, WindowAttributes};

#[derive(Clone, Copy, Debug)]
struct ContextCandidate {
    label: &'static str,
    attributes: GlAttributes,
    pixel_format: PixelFormatRequirements,
}

fn create_egl_context(display: &EGLDisplay, hdr: bool) -> Result<EGLContext, String> {
    // HDR: a 16-bit float window, where values above 1.0 are brighter than SDR white. Like the
    // 10-bit configs, Adreno marks float configs EGL_SLOW_CONFIG though the GPU renders them.
    let float_candidate = ContextCandidate {
        label: "OpenGL ES 3.0 with 16-bit float (HDR) surface",
        attributes: GlAttributes {
            version: (3, 0),
            profile: None,
            debug: cfg!(debug_assertions),
            vsync: false,
        },
        pixel_format: PixelFormatRequirements {
            hardware_accelerated: None,
            ..PixelFormatRequirements::_10f_bit()
        },
    };
    let candidates = [
        ContextCandidate {
            label: "OpenGL ES 3.0 with 10-bit surface",
            attributes: GlAttributes {
                version: (3, 0),
                profile: None,
                debug: cfg!(debug_assertions),
                vsync: false,
            },
            // Not `hardware_accelerated`: Adreno drivers mark every 10-bit and float config
            // EGL_SLOW_CONFIG, though the GPU renders them; frame_stats shows the cost.
            pixel_format: PixelFormatRequirements {
                hardware_accelerated: None,
                ..PixelFormatRequirements::_10_bit()
            },
        },
        ContextCandidate {
            label: "OpenGL ES 3.0 with 8-bit hardware-accelerated surface",
            attributes: GlAttributes {
                version: (3, 0),
                profile: None,
                debug: cfg!(debug_assertions),
                vsync: false,
            },
            pixel_format: PixelFormatRequirements::_8_bit(),
        },
        ContextCandidate {
            label: "OpenGL ES 3.0 with 8-bit emulator-friendly surface",
            attributes: GlAttributes {
                version: (3, 0),
                profile: None,
                debug: cfg!(debug_assertions),
                vsync: false,
            },
            pixel_format: PixelFormatRequirements {
                hardware_accelerated: None,
                color_bits: Some(24),
                float_color_buffer: false,
                alpha_bits: Some(8),
                depth_bits: Some(24),
                stencil_bits: Some(8),
                multisampling: None,
            },
        },
        ContextCandidate {
            label: "OpenGL ES 2.0 with 8-bit emulator-friendly surface",
            attributes: GlAttributes {
                version: (2, 0),
                profile: None,
                debug: cfg!(debug_assertions),
                vsync: false,
            },
            pixel_format: PixelFormatRequirements {
                hardware_accelerated: None,
                color_bits: Some(24),
                float_color_buffer: false,
                alpha_bits: Some(8),
                depth_bits: Some(24),
                stencil_bits: Some(8),
                multisampling: None,
            },
        },
    ];
    let candidates = hdr.then_some(float_candidate).into_iter().chain(candidates);
    let mut errors = Vec::new();

    for candidate in candidates {
        match EGLContext::new_with_config(display, candidate.attributes, candidate.pixel_format) {
            Ok(context) => {
                if !errors.is_empty() {
                    log::warn!(
                        "Using EGL fallback after {} failed attempt(s): {}",
                        errors.len(),
                        candidate.label
                    );
                }
                return Ok(context);
            }
            Err(error) => {
                log::warn!("Failed EGL candidate '{}': {}", candidate.label, error);
                errors.push(format!("{}: {}", candidate.label, error));
            }
        }
    }

    Err(format!(
        "Failed to create EGLContext. Tried: {}",
        errors.join(" | ")
    ))
}

pub struct AndroidNativeSurface {
    handle: AndroidNdkWindowHandle,
}

unsafe impl Send for AndroidNativeSurface {}

unsafe impl EGLNativeSurface for AndroidNativeSurface {
    unsafe fn create(
        &self,
        display: &Arc<smithay::backend::egl::display::EGLDisplayHandle>,
        config_id: smithay::backend::egl::ffi::egl::types::EGLConfig,
    ) -> Result<*const std::os::raw::c_void, smithay::backend::egl::EGLError> {
        let surface = smithay::backend::egl::ffi::egl::CreateWindowSurface(
            display.handle,
            config_id,
            self.handle.a_native_window.as_ptr(),
            std::ptr::null(),
        );
        if surface.is_null() {
            return Err(smithay::backend::egl::EGLError::BadSurface);
        }
        Ok(surface)
    }
}

fn create_egl_display(
    _handle: AndroidNdkWindowHandle,
) -> Result<EGLDisplay, Box<dyn std::error::Error>> {
    // Load the EGL library
    let lib = unsafe { libloading::Library::new("libEGL.so") }?;
    let egl = unsafe { DynamicInstance::<khronos_egl::EGL1_4>::load_required_from(lib) }?;

    // Get the display
    let display = unsafe { egl.get_display(khronos_egl::DEFAULT_DISPLAY) }
        .expect("Failed to get EGL display");

    // Initialize the display
    let (_major, _minor) = egl.initialize(display)?;

    // Choose an EGL configuration
    let config_attribs = [khronos_egl::NONE];
    let config = egl
        .choose_first_config(display, &config_attribs)
        .expect("Failed to choose EGL config")
        .expect("No suitable EGL config found");

    // Create the EGLDisplay from raw pointers
    let egl_display = unsafe {
        EGLDisplay::from_raw(
            display.as_ptr() as *mut c_void,
            config.as_ptr() as *mut c_void,
        )
    }
    .expect("Failed to create EGL display");

    Ok(egl_display)
}

/// Create a new [`WinitGraphicsBackend`], which implements the [`Renderer`]
/// trait, from a given [`WindowAttributes`] struct, as well as given
/// [`GlAttributes`] for further customization of the rendering pipeline and a
/// corresponding [`WinitEventLoop`].
/// `hdr`: try for a float window first (the screen can show HDR and it's wanted).
pub fn bind(event_loop: &ActiveEventLoop, hdr: bool) -> Result<WinitGraphicsBackend<GlesRenderer>, String> {
    #[allow(deprecated)]
    let window = Arc::new(
        event_loop
            .create_window(WindowAttributes::default())
            .map_err(|error| format!("Failed to create window: {error}"))?,
    );

    let handle = window
        .window_handle()
        .map(|handle| handle.as_raw())
        .map_err(|error| format!("Failed to get window handle: {error}"))?;
    let (display, context, surface, pixel_format) = match handle {
        RawWindowHandle::AndroidNdk(handle) => {
            let display = create_egl_display(handle)
                .map_err(|error| format!("Failed to create EGLDisplay: {error:?}"))?;

            let context = create_egl_context(&display, hdr)?;
            let pixel_format = context
                .pixel_format()
                .ok_or_else(|| "EGL context did not expose a pixel format".to_string())?;

            let surface = create_window_surface(&display, pixel_format, &context, handle)?;

            let _ = context.unbind();
            (display, context, surface, pixel_format)
        }
        platform => return Err(format!("Unsupported platform: {:?}", platform)),
    };

    // KWin's buffers are textured in place (smithay patch, `GlesRenderer::import_dmabuf_shared`);
    // `run-as <package> touch files/dmabuf-copy` before the app starts keeps the CPU copies
    // instead, for A/B measurements.
    if crate::android::utils::application_context::get_application_context()
        .data_dir
        .join("dmabuf-copy")
        .exists()
    {
        smithay::backend::renderer::gles::DISABLE_SHARED_DMABUF_IMPORT
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
    let renderer = unsafe { GlesRenderer::new(context) }
        .map_err(|error| format!("Failed to create GLES Renderer: {error}"))?;
    let damage_tracking = display.supports_damage();
    let wide_color = display
        .extensions()
        .iter()
        .any(|ext| ext == "EGL_EXT_gl_colorspace_display_p3_passthrough" || ext == "EGL_EXT_gl_colorspace_display_p3");
    let hdr = wide_color && pixel_format.color_bits >= 48;
    log::info!(
        "Display: {} color, {}-bit{} window",
        if wide_color { "wide (Display P3)" } else { "sRGB" },
        pixel_format.color_bits / 3,
        if hdr { " float (HDR)" } else { "" }
    );

    Ok(WinitGraphicsBackend {
        window: window.clone(),
        _display: display,
        egl_surface: Some(surface),
        damage_tracking,
        bind_size: None,
        pixel_format,
        external: None,
        wide_color,
        hdr,
        hdr_swapchain: None,
        hdr_texture: None,
        hdr_headroom: 1.0,
        window_painted: None,
        dataspace: None,
        renderer,
    })
}

fn create_window_surface(
    display: &EGLDisplay,
    pixel_format: PixelFormat,
    context: &EGLContext,
    handle: AndroidNdkWindowHandle,
) -> Result<EGLSurface, String> {
    unsafe {
        EGLSurface::new(
            display,
            pixel_format,
            context.config_id(),
            AndroidNativeSurface { handle },
        )
    }
    .map_err(|error| format!("Failed to create EGLSurface: {error}"))
}

/// Errors thrown by the `winit` backends
#[derive(Debug)]
pub enum Error {
    /// Failed to initialize an event loop.
    EventLoopCreation(winit::error::EventLoopError),
    /// Failed to initialize a window.
    WindowCreation(winit::error::OsError),
    /// Surface creation error.
    Surface(Box<dyn std::error::Error>),
    /// Context creation is not supported on the current window system
    NotSupported,
    /// EGL error.
    Egl(EGLError),
    /// Renderer initialization failed.
    RendererCreationError(GlesError),
}

/// Window with an active EGL Context created by `winit`.
#[derive(Debug)]
pub struct WinitGraphicsBackend<R> {
    renderer: R,
    // The display isn't used past this point but must be kept alive.
    _display: EGLDisplay,
    /// The phone's own window; gone while the app is in the background.
    egl_surface: Option<EGLSurface>,
    window: Arc<WinitWindow>,
    damage_tracking: bool,
    bind_size: Option<Size<i32, Physical>>,
    pixel_format: PixelFormat,
    /// Drawn to instead of `window` while an external monitor is connected.
    external: Option<ExternalTarget>,
    /// The phone's screen shows Display P3: Android's EGL only offers the Display P3
    /// colorspaces when SurfaceFlinger reports a wide-color display.
    wide_color: bool,
    /// HDR mode is wanted and possible: frames are drawn as HDR (`hdr_pass`) to `hdr_swapchain`.
    hdr: bool,
    /// HDR mode's target: float buffers on a layer of the app's own over the window
    /// (`HdrSwapchain`). The window itself keeps one black buffer (for its touch area).
    hdr_swapchain: Option<HdrSwapchain>,
    /// HDR mode: the window surface's size when its black buffer was last painted, how many
    /// times in a row it was painted at that size, and whether the last paint's buffer had that
    /// size. Android clips the HDR layer to that buffer, so it is painted again whenever the
    /// surface's size changes, until a buffer of the new size has gone out: after a rotation EGL
    /// can go on handing out buffers of the old shape for a few frames. A buffer of the old shape
    /// left the layer clipped to a square of the screen (the rest black), or all of it black.
    window_painted: Option<((i32, i32), u8, bool)>,
    /// The HDR buffer bound for the frame being drawn.
    hdr_texture: Option<smithay::backend::renderer::gles::GlesTexture>,
    /// The HDR headroom sent with each HDR frame (1 = SDR).
    hdr_headroom: f64,
    /// The dataspace set on the current target's buffers, to skip redundant calls.
    dataspace: Option<i32>,
}

/// How many times in a row the window's black buffer is painted after its size changes: at
/// least `MIN` (enough to use up a buffer EGL took at the old size), and on, up to `MAX`
/// (a second at 60 Hz), until one of the new size has gone out.
const WINDOW_PAINTS_MIN: u8 = 3;
const WINDOW_PAINTS_MAX: u8 = 60;

/// The size of the buffers a window's surface hands out now (`ANativeWindow_getWidth`/`Height`,
/// API 9, in libandroid). `None` if Android won't say.
fn native_window_size(window: *mut c_void) -> Option<(i32, i32)> {
    type GetSize = unsafe extern "C" fn(*mut c_void) -> i32;
    static FUNCTIONS: std::sync::OnceLock<Option<(GetSize, GetSize)>> = std::sync::OnceLock::new();
    let (width, height) = (*FUNCTIONS.get_or_init(|| unsafe {
        let library = libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW);
        if library.is_null() {
            return None;
        }
        let width = libc::dlsym(library, c"ANativeWindow_getWidth".as_ptr());
        let height = libc::dlsym(library, c"ANativeWindow_getHeight".as_ptr());
        if width.is_null() || height.is_null() {
            return None;
        }
        Some((
            std::mem::transmute::<*mut c_void, GetSize>(width),
            std::mem::transmute::<*mut c_void, GetSize>(height),
        ))
    }))?;
    let size = unsafe { (width(window), height(window)) };
    (size.0 > 0 && size.1 > 0).then_some(size)
}

/// `ANativeWindow_setFrameRateWithChangeStrategy` (API 31, in libnativewindow): asks Android to run
/// the display at a rate this stack can actually hold, so the panel's own variable refresh follows
/// the load instead of the guest missing every 120 Hz deadline.
///
/// `FIXED_SOURCE` says the content has one natural rate (as video does), which is what lets the
/// platform pick a matching mode rather than treating the value as a hint. The seamless-only
/// strategy is deliberate: a mode change that is not seamless shows as a visible blink, and this
/// phone already had a black-frame flash to answer for.
///
/// Looked up at run time, so older Android versions simply keep the panel's default behaviour.
fn set_frame_rate(window: *mut c_void, millihz: i32) -> bool {
    type SetFrameRate = unsafe extern "C" fn(*mut c_void, f32, i8, i8) -> i32;
    static FUNCTION: std::sync::OnceLock<Option<SetFrameRate>> = std::sync::OnceLock::new();
    let function = FUNCTION.get_or_init(|| unsafe {
        let library = libc::dlopen(c"libnativewindow.so".as_ptr(), libc::RTLD_NOW | libc::RTLD_NOLOAD);
        let library = if library.is_null() {
            libc::dlopen(c"libnativewindow.so".as_ptr(), libc::RTLD_NOW)
        } else {
            library
        };
        if library.is_null() {
            log::warn!("libnativewindow.so not found: the panel keeps its own refresh rate");
            return None;
        }
        let symbol = libc::dlsym(library, c"ANativeWindow_setFrameRateWithChangeStrategy".as_ptr());
        if symbol.is_null() {
            log::warn!("ANativeWindow_setFrameRateWithChangeStrategy not found: no adaptive refresh");
            return None;
        }
        Some(std::mem::transmute::<*mut c_void, SetFrameRate>(symbol))
    });
    let Some(function) = function else {
        return false;
    };

    const COMPATIBILITY_FIXED_SOURCE: i8 = 1;
    const CHANGE_ONLY_IF_SEAMLESS: i8 = 0;
    // SAFETY: `window` is the live ANativeWindow this backend draws into.
    let result = unsafe {
        function(
            window,
            millihz as f32 / 1000.0,
            COMPATIBILITY_FIXED_SOURCE,
            CHANGE_ONLY_IF_SEAMLESS,
        )
    };
    if result != 0 {
        log::warn!("ANativeWindow_setFrameRateWithChangeStrategy failed: {result}");
    }
    result == 0
}

/// `ANativeWindow_setBuffersDataSpace` (API 28, in libnativewindow): the color space of the
/// buffers queued to a window from now on. Looked up at run time, so older Android versions
/// just keep untagged (sRGB) buffers.
fn set_buffers_dataspace(window: *mut c_void, dataspace: i32) -> Option<i32> {
    type SetDataSpace = unsafe extern "C" fn(*mut c_void, i32) -> i32;
    static FUNCTION: std::sync::OnceLock<Option<SetDataSpace>> = std::sync::OnceLock::new();
    let function = FUNCTION.get_or_init(|| unsafe {
        let library = libc::dlopen(c"libnativewindow.so".as_ptr(), libc::RTLD_NOW | libc::RTLD_NOLOAD);
        let library = if library.is_null() {
            libc::dlopen(c"libnativewindow.so".as_ptr(), libc::RTLD_NOW)
        } else {
            library
        };
        if library.is_null() {
            log::warn!("libnativewindow.so not found: windows stay sRGB");
            return None;
        }
        let symbol = libc::dlsym(library, c"ANativeWindow_setBuffersDataSpace".as_ptr());
        if symbol.is_null() {
            log::warn!("ANativeWindow_setBuffersDataSpace not found: windows stay sRGB");
            return None;
        }
        Some(std::mem::transmute::<*mut c_void, SetDataSpace>(symbol))
    });
    function.map(|f| unsafe { f(window, dataspace) })
}

#[derive(Debug)]
struct ExternalTarget {
    egl_surface: EGLSurface,
    bind_size: Option<Size<i32, Physical>>,
    // Declared last: the EGL surface must go before the native window it was created on.
    surface: Arc<ExternalSurface>,
}

impl WinitGraphicsBackend<GlesRenderer> {
    /// Asks Android to run the panel at `millihz`, so its variable refresh follows what this stack
    /// can produce. Only the phone's own window is asked: an external display has its own rate, and
    /// nothing has been measured about pacing one.
    pub fn request_frame_rate(&self, millihz: i32) -> bool {
        if self.external.is_some() {
            return false;
        }
        match self.window.window_handle().map(|handle| handle.as_raw()) {
            Ok(RawWindowHandle::AndroidNdk(handle)) => {
                set_frame_rate(handle.a_native_window.as_ptr(), millihz)
            }
            _ => false,
        }
    }

    /// Draw to `surface` from now on, until `detach_external`.
    pub fn attach_external(&mut self, surface: Arc<ExternalSurface>) -> Result<(), String> {
        // A native window takes one EGL surface at a time.
        self.external = None;
        let handle = AndroidNdkWindowHandle::new(surface.native_window());
        let egl_surface = unsafe {
            EGLSurface::new(
                &self._display,
                self.pixel_format,
                self.renderer.egl_context().config_id(),
                AndroidNativeSurface { handle },
            )
        }
        .map_err(|error| {
            format!("Failed to create EGLSurface for the external display: {error}")
        })?;
        self.external = Some(ExternalTarget {
            egl_surface,
            bind_size: None,
            surface,
        });
        self.dataspace = None;
        Ok(())
    }

    pub fn detach_external(&mut self) {
        self.external = None;
        self.dataspace = None;
    }

    /// Whether the current target shows more than sRGB. External displays count as sRGB:
    /// Android tells apps nothing about a presentation display's gamut.
    pub fn wide_color(&self) -> bool {
        self.wide_color && self.external.is_none()
    }

    /// Frames on the current target go through the HDR pass. External displays stay SDR.
    pub fn hdr(&self) -> bool {
        self.hdr && self.external.is_none() && self.hdr_swapchain.is_some()
    }

    /// HDR mode: draw to an `HdrSwapchain` the size of the window, (re)made as needed. If
    /// Android won't give one, HDR is off from here on and the window is drawn to as before.
    pub fn ensure_hdr_target(&mut self) -> Result<(), String> {
        if !self.hdr || self.external.is_some() || self.egl_surface.is_none() {
            // Whatever the window shows meanwhile, paint it again when HDR frames go back to it.
            self.window_painted = None;
            return Ok(());
        }
        let size = self.window_size();
        let window = match self.window.window_handle().map(|handle| handle.as_raw()) {
            Ok(RawWindowHandle::AndroidNdk(handle)) => handle.a_native_window,
            _ => return Err("No native window for the HDR layer".into()),
        };
        // Android takes the window's touch area from the buffer on its own surface, and clips
        // the HDR layer to it: keep a black one (under the HDR layer) at the surface's size.
        let surface_size = native_window_size(window.as_ptr());
        let chain_fits =
            self.hdr_swapchain.as_ref().is_some_and(|chain| (chain.width, chain.height) == (size.w, size.h));
        // Without a size from Android, paint when the layer is (re)made, as before.
        let (paints, fits) = match (surface_size, self.window_painted) {
            (Some(now), Some((painted, count, fits))) if now == painted => (count, fits),
            _ => (0, false),
        };
        let repaint = match surface_size {
            Some(_) => paints < WINDOW_PAINTS_MIN || (!fits && paints < WINDOW_PAINTS_MAX),
            None => !chain_fits,
        };
        if repaint {
            let drawn = self.paint_window(Color32F::new(0.0, 0.0, 0.0, 1.0))?;
            let fits = surface_size.is_some() && drawn == surface_size;
            if self.window_painted.is_some() && (paints == 0 || !fits) {
                log::info!("HDR: window surface {surface_size:?}, painted a buffer of {drawn:?} under the layer");
            }
            if !fits && paints + 1 == WINDOW_PAINTS_MAX {
                log::warn!("HDR: the window's buffers stay {drawn:?}, not {surface_size:?}");
            }
            self.window_painted = surface_size.map(|size| (size, paints + 1, fits));
        }
        if chain_fits {
            return Ok(());
        }
        self.hdr_swapchain = None;
        self.hdr_texture = None;
        match HdrSwapchain::new(window, size.w, size.h, &self._display, &mut self.renderer) {
            Ok(chain) => {
                self.hdr_swapchain = Some(chain);
                Ok(())
            }
            Err(error) => {
                log::warn!("No HDR layer ({error}): HDR is off");
                self.hdr = false;
                self.dataspace = None;
                Ok(())
            }
        }
    }

    /// HDR mode: the window's black buffer still has to be painted again (`window_painted`).
    pub fn window_paint_pending(&self) -> bool {
        matches!(self.window_painted, Some((_, count, fits))
            if count < WINDOW_PAINTS_MIN || (!fits && count < WINDOW_PAINTS_MAX))
    }

    /// HDR mode: let the screen go `ratio` × SDR white (1 = SDR) from the next frame on.
    pub fn set_hdr_headroom(&mut self, ratio: f64) {
        if self.hdr_swapchain.is_some() && (ratio - self.hdr_headroom).abs() > 0.01 {
            log::info!("HDR headroom {ratio}");
        }
        self.hdr_headroom = ratio;
    }

    /// HDR mode: bind the next HDR buffer. `None`: none is free yet; skip this frame.
    pub fn bind_hdr(&mut self) -> Result<Option<(&mut GlesRenderer, smithay::backend::renderer::gles::GlesTarget<'_>)>, String> {
        let Some(chain) = self.hdr_swapchain.as_mut() else {
            return Err("no HDR layer".into());
        };
        let Some(texture) = chain.next_texture() else {
            return Ok(None);
        };
        let texture = self.hdr_texture.insert(texture);
        let framebuffer = self
            .renderer
            .bind(texture)
            .map_err(|error| format!("Failed to bind the HDR buffer: {error:?}"))?;
        Ok(Some((&mut self.renderer, framebuffer)))
    }

    /// HDR mode: show the frame drawn after `bind_hdr`.
    pub fn submit_hdr(&mut self) -> Result<(), String> {
        let Some(chain) = self.hdr_swapchain.as_mut() else {
            return Ok(());
        };
        self.window.pre_present_notify();
        chain.present(
            &self._display,
            &mut self.renderer,
            crate::core::color::HdrFrame::for_headroom(self.hdr_headroom).dataspace,
            self.hdr_headroom as f32,
        )
    }

    /// Tag the buffers queued from now on with an Android dataspace (`crate::core::color::dataspace`).
    pub fn set_dataspace(&mut self, dataspace: i32) {
        if self.dataspace == Some(dataspace) {
            return;
        }
        let window = match &self.external {
            Some(target) => target.surface.native_window().as_ptr(),
            None if self.egl_surface.is_some() => match self.window.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::AndroidNdk(handle)) => handle.a_native_window.as_ptr(),
                _ => return,
            },
            None => return,
        };
        let Some(result) = set_buffers_dataspace(window, dataspace) else {
            self.dataspace = Some(dataspace);
            return;
        };
        if result == 0 {
            log::info!("Window dataspace: {dataspace:#x}");
            self.dataspace = Some(dataspace);
        } else {
            log::warn!("ANativeWindow_setBuffersDataSpace({dataspace:#x}) failed: {result}");
            self.dataspace = Some(dataspace); // don't retry every frame
        }
    }

    /// Let go of the phone's window as the app goes to the background, but keep drawing to the
    /// external monitor.
    pub fn suspend_window(&mut self) {
        self.hdr_texture = None;
        self.hdr_swapchain = None;
        self.egl_surface = None;
        self.dataspace = None;
        self.bind_size = None;
        self.window_painted = None;
    }

    pub fn window_visible(&self) -> bool {
        self.egl_surface.is_some()
    }

    /// Draw to the phone's window again once the app is back, if it had been let go.
    pub fn resume_window(&mut self) -> Result<(), String> {
        if self.egl_surface.is_some() {
            return Ok(());
        }
        let handle = match self.window.window_handle().map(|handle| handle.as_raw()) {
            Ok(RawWindowHandle::AndroidNdk(handle)) => handle,
            Ok(platform) => return Err(format!("Unsupported platform: {platform:?}")),
            Err(error) => return Err(format!("Failed to get window handle: {error}")),
        };
        let surface = create_window_surface(
            &self._display,
            self.pixel_format,
            self.renderer.egl_context(),
            handle,
        )?;
        self.egl_surface = Some(surface);
        self.dataspace = None;
        Ok(())
    }

    /// Fill the phone's own window with one color, for when it serves as a trackpad.
    /// Fill the window with `color`. Returns the size of the buffer that was filled, as EGL
    /// reports it (`None` without a window or an answer).
    pub fn paint_window(&mut self, color: Color32F) -> Result<Option<(i32, i32)>, String> {
        let size = self.window_size();
        let Some(egl_surface) = self.egl_surface.as_mut() else {
            return Ok(None);
        };
        if Some(size) != self.bind_size {
            egl_surface.resize(size.w, size.h, 0, 0);
            self.bind_size = Some(size);
        }
        {
            let mut framebuffer = self
                .renderer
                .bind(egl_surface)
                .map_err(|error| format!("Failed to bind the window: {error}"))?;
            let mut frame = self
                .renderer
                .render(&mut framebuffer, size, Transform::Normal)
                .map_err(|error| format!("Failed to render the window: {error:?}"))?;
            frame
                .clear(color, &[Rectangle::from_size(size)])
                .map_err(|error| format!("Failed to clear the window: {error:?}"))?;
            let _ = frame
                .finish()
                .map_err(|error| format!("Failed to finish the window: {error:?}"))?;
        }
        let drawn = egl_surface.get_size().map(|size| (size.w, size.h));
        egl_surface
            .swap_buffers(None)
            .map_err(|error| format!("Failed to submit the window: {error}"))?;
        Ok(drawn)
    }
}

impl<R> WinitGraphicsBackend<R>
where
    R: Bind<EGLSurface>,
    SwapBuffersError: From<R::Error>,
{
    /// Window size of the underlying window
    pub fn window_size(&self) -> Size<i32, Physical> {
        let (w, h): (i32, i32) = self.window.inner_size().into();
        (w, h).into()
    }

    /// What the NDK says the window is, for comparison with winit's `inner_size`.
    ///
    /// These disagreed on the test phone — winit reported 2773x1271 while SurfaceFlinger showed
    /// the layer as 2772x1272 — and the mode advertised to the guest follows winit, so the guest
    /// was told to render a pixel wider and a pixel shorter than the window it is filling.
    pub fn ndk_window_size(&self) -> Option<(i32, i32)> {
        match self.window.window_handle().map(|handle| handle.as_raw()) {
            Ok(RawWindowHandle::AndroidNdk(handle)) => {
                native_window_size(handle.a_native_window.as_ptr())
            }
            _ => None,
        }
    }

    /// The external monitor being drawn to, if any.
    pub fn external_surface(&self) -> Option<&Arc<ExternalSurface>> {
        self.external.as_ref().map(|target| &target.surface)
    }

    /// Size of what is drawn to: the external monitor if there is one, otherwise the window.
    pub fn output_size(&self) -> Size<i32, Physical> {
        match &self.external {
            Some(target) => (target.surface.width, target.surface.height).into(),
            None => self.window_size(),
        }
    }

    /// Scale factor of the underlying window.
    pub fn scale_factor(&self) -> f64 {
        self.window.scale_factor()
    }

    /// Reference to the underlying window
    pub fn window(&self) -> &WinitWindow {
        &self.window
    }

    /// Access the underlying renderer
    pub fn renderer(&mut self) -> &mut R {
        &mut self.renderer
    }

    /// Raw handle of the EGL display the renderer runs on.
    pub fn egl_display(&self) -> smithay::backend::egl::ffi::egl::types::EGLDisplay {
        self._display.get_display_handle().handle
    }

    /// Bind the underlying window to the underlying renderer.
    pub fn bind(&mut self) -> Result<(&mut R, R::Framebuffer<'_>), SwapBuffersError> {
        // NOTE: we must resize before making the current context current, otherwise the back
        // buffer will be latched. Some nvidia drivers may not like it, but a lot of wayland
        // software does the order that way due to mesa latching back buffer on each
        // `make_current`.
        let output_size = self.output_size();
        let (egl_surface, bind_size) = match (&mut self.external, &mut self.egl_surface) {
            (Some(target), _) => (&mut target.egl_surface, &mut target.bind_size),
            (None, Some(egl_surface)) => (egl_surface, &mut self.bind_size),
            (None, None) => {
                return Err(SwapBuffersError::TemporaryFailure(
                    "the app is in the background".into(),
                ))
            }
        };
        if Some(output_size) != *bind_size {
            egl_surface.resize(output_size.w, output_size.h, 0, 0);
        }
        *bind_size = Some(output_size);

        let fb = self.renderer.bind(egl_surface)?;

        Ok((&mut self.renderer, fb))
    }

    /// Retrieve the buffer age of the current backbuffer of the window.
    ///
    /// This will only return a meaningful value, if this `WinitGraphicsBackend`
    /// is currently bound (by previously calling [`WinitGraphicsBackend::bind`]).
    ///
    /// Otherwise and on error this function returns `None`.
    /// If you are using this value actively e.g. for damage-tracking you should
    /// likely interpret an error just as if "0" was returned.
    pub fn buffer_age(&self) -> Option<usize> {
        if self.damage_tracking {
            let egl_surface = match &self.external {
                Some(target) => &target.egl_surface,
                None => self.egl_surface.as_ref()?,
            };
            egl_surface.buffer_age().map(|x| x as usize)
        } else {
            Some(0)
        }
    }

    /// Submits the back buffer to the window by swapping, requires the window to be previously
    /// bound (see [`WinitGraphicsBackend::bind`]).
    pub fn submit(
        &mut self,
        damage: Option<&[Rectangle<i32, Physical>]>,
    ) -> Result<(), SwapBuffersError> {
        let (egl_surface, bind_size) = match (&self.external, &self.egl_surface) {
            (Some(target), _) => (&target.egl_surface, target.bind_size),
            (None, Some(egl_surface)) => (egl_surface, self.bind_size),
            (None, None) => {
                return Err(SwapBuffersError::TemporaryFailure(
                    "the app is in the background".into(),
                ))
            }
        };
        let mut damage = match damage {
            Some(damage) if self.damage_tracking && !damage.is_empty() => {
                let bind_size = bind_size.expect("submitting without ever binding the renderer.");
                let damage = damage
                    .iter()
                    .map(|rect| {
                        Rectangle::new(
                            (rect.loc.x, bind_size.h - rect.loc.y - rect.size.h).into(),
                            rect.size,
                        )
                    })
                    .collect::<Vec<_>>();
                Some(damage)
            }
            _ => None,
        };

        // Request frame callback.
        self.window.pre_present_notify();
        egl_surface.swap_buffers(damage.as_deref_mut())?;
        Ok(())
    }
}
