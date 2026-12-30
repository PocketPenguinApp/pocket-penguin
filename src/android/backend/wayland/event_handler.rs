use crate::android::{
    accessibility::{self, AppUserEvent},
    backend::wayland::{
        compositor::{
            discard_held_feedback_surface_tree, discard_next_feedback_surface_tree,
            send_frames_surface_tree, surface_scale, take_presentation_feedback_surface_tree,
            ClientState, State,
        },
        write_guest_output_state, CentralizedEvent, FrameClock, TouchMode,
        WaylandBackend, WaylandWatcher,
    },
    clipboard,
    external_display::PointerEvent,
    utils::application_context::get_application_context,
};
use smithay::backend::input::ButtonState;
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::surface::{
    render_elements_from_surface_tree, WaylandSurfaceRenderElement,
};
use smithay::backend::renderer::element::utils::RescaleRenderElement;
use smithay::backend::renderer::element::{render_elements, Id, Kind};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::utils::{draw_render_elements, CommitCounter};
use smithay::backend::renderer::{Color32F, Frame, Renderer};
use smithay::input::keyboard::FilterResult;
use smithay::input::pointer::{self, CursorImageStatus, CursorImageSurfaceData};
use smithay::input::touch;
use smithay::reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback;
use smithay::utils::{Physical, Point, Rectangle, Size, Transform, SERIAL_COUNTER};
use smithay::wayland::compositor::with_states;
use smithay::wayland::presentation::Refresh;
use smithay::wayland::shell::xdg::ToplevelSurface;
use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, Event, InputEvent, KeyboardKeyEvent, PointerAxisEvent,
        PointerButtonEvent,
    },
    output::{Mode, Scale},
};
use std::collections::HashSet;
use std::os::fd::AsFd;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use winit::event::TouchPhase;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};

/// Linux input event code for the left mouse button (`BTN_LEFT`).
const BTN_LEFT: u32 = 0x110;
/// Linux input event code for the right mouse button (`BTN_RIGHT`).
const BTN_RIGHT: u32 = 0x111;
/// Linux input event code for the middle mouse button (`BTN_MIDDLE`).
const BTN_MIDDLE: u32 = 0x112;
/// External display pixels the cursor moves per phone pixel the finger moves.
const TRACKPAD_SPEED: f64 = 1.5;
/// What the phone shows while it is a trackpad.
const TRACKPAD_COLOR: Color32F = Color32F::new(0.0, 0.0, 0.0, 1.0);
/// Pixels a wheel notch scrolls, as libinput reports for a mouse wheel.
const WHEEL_STEP: f64 = 15.0;

/// Physical pointer buttons currently held by Android.
///
/// Android's `button_state()` describes the state *after* an event. On some devices a button
/// release is therefore delivered with an empty mask and winit reports it as a left-button
/// release. Retaining the compositor-side state lets us reconcile that malformed release with
/// the one button that is actually held, preventing a permanent Wayland pointer grab.
static PRESSED_POINTER_BUTTONS: LazyLock<Mutex<HashSet<u32>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

/**
 * As we currently use Xwayland, there is only 1 surface
 */
fn get_surface(state: &State) -> Option<ToplevelSurface> {
    state
        .xdg_shell_state
        .toplevel_surfaces()
        .iter()
        .next()
        .cloned()
}

/// The pointer focus for window position `(x, y)`, with the position converted into that surface's
/// coordinate space (scale-aware surfaces work in logical units).
fn pointer_target(
    state: &State,
    x: f64,
    y: f64,
) -> Option<(
    smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    Point<f64, smithay::utils::Logical>,
)> {
    get_surface(state).map(|surface| {
        let scale = surface_scale(surface.wl_surface()).unwrap_or(1.0);
        (surface.wl_surface().clone(), (x / scale, y / scale).into())
    })
}

fn emit_pointer_motion(
    compositor: &mut crate::android::backend::wayland::Compositor,
    x: f64,
    y: f64,
    time: u32,
) {
    let pointer = compositor.pointer.clone();
    let state = &mut compositor.state;
    if let Some((surface, location)) = pointer_target(state, x, y) {
        let serial = SERIAL_COUNTER.next_serial();
        let focus = (surface, (0f64, 0f64).into());
        // In the surface's coordinates, as `location` is (scale-aware surfaces work in logical units).
        let delta = location - pointer.current_location();
        pointer.motion(
            state,
            Some(focus.clone()),
            &pointer::MotionEvent {
                location,
                serial,
                time,
            },
        );
        // In the same frame, so Xwayland moves its relative pointer device (see `State`).
        pointer.relative_motion(
            state,
            Some(focus),
            &pointer::RelativeMotionEvent {
                delta,
                delta_unaccel: delta,
                utime: time as u64 * 1000,
            },
        );
        pointer.frame(state);
    }
}

fn focus_keyboard(compositor: &mut crate::android::backend::wayland::Compositor) {
    let state = &mut compositor.state;
    if let Some(surface) = get_surface(state) {
        compositor.keyboard.set_focus(
            state,
            Some(surface.wl_surface().clone()),
            SERIAL_COUNTER.next_serial().into(),
        );
    }
}

fn emit_pointer_button(
    compositor: &mut crate::android::backend::wayland::Compositor,
    button: u32,
    state: ButtonState,
    time: u32,
) {
    let pointer = compositor.pointer.clone();
    let compositor_state = &mut compositor.state;
    pointer.button(
        compositor_state,
        &pointer::ButtonEvent {
            button,
            state,
            serial: SERIAL_COUNTER.next_serial(),
            time,
        },
    );
    pointer.frame(compositor_state);
}

/// Press a button. Also moves keyboard focus to the surface under the pointer.
fn emit_pointer_press(
    compositor: &mut crate::android::backend::wayland::Compositor,
    button: u32,
    time: u32,
) {
    focus_keyboard(compositor);
    emit_pointer_button(compositor, button, ButtonState::Pressed, time);
}

/// Release a button.
fn emit_pointer_release(
    compositor: &mut crate::android::backend::wayland::Compositor,
    button: u32,
    time: u32,
) {
    emit_pointer_button(compositor, button, ButtonState::Released, time);
}

/// Release every physical pointer button known to be held.
fn release_physical_pointer_buttons(
    compositor: &mut crate::android::backend::wayland::Compositor,
    time: u32,
) {
    let buttons = {
        let mut pressed = PRESSED_POINTER_BUTTONS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        pressed.drain().collect::<Vec<_>>()
    };

    for button in buttons {
        emit_pointer_button(compositor, button, ButtonState::Released, time);
    }
}

/// Reconcile an Android/winit button event with the compositor's known button state.
fn reconcile_pointer_button(button: u32, state: ButtonState) -> u32 {
    let mut pressed = PRESSED_POINTER_BUTTONS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    match state {
        ButtonState::Pressed => {
            pressed.insert(button);
            button
        }
        ButtonState::Released => {
            let resolved = if pressed.contains(&button) {
                button
            } else if pressed.len() == 1 {
                // Android reports an empty post-release mask on several devices. winit maps that
                // to BTN_LEFT, so use the sole held button as the real release target.
                *pressed.iter().next().expect("set length was checked")
            } else {
                button
            };
            pressed.remove(&resolved);
            resolved
        }
    }
}

/// End a finger scroll, so clients finish it (e.g. start a kinetic fling) instead of waiting.
fn emit_axis_stop(compositor: &mut crate::android::backend::wayland::Compositor, time: u32) {
    let pointer = compositor.pointer.clone();
    let state = &mut compositor.state;
    let frame = pointer::AxisFrame::new(time)
        .source(AxisSource::Finger)
        .stop(Axis::Horizontal)
        .stop(Axis::Vertical);
    pointer.axis(state, frame);
    pointer.frame(state);
}

/// Forward a touch to the session's surface as `wl_touch`, leaving gestures to the client.
fn emit_native_touch(
    compositor: &mut crate::android::backend::wayland::Compositor,
    phase: TouchPhase,
    id: u64,
    x: f64,
    y: f64,
    time: u32,
) {
    let touch = compositor.touch.clone();
    let state = &mut compositor.state;
    let slot = Some(id as u32).into();
    match phase {
        TouchPhase::Started => {
            let Some((surface, location)) = pointer_target(state, x, y) else {
                return;
            };
            // Typing goes where the finger last landed, as with a mouse click.
            compositor
                .keyboard
                .set_focus(state, Some(surface.clone()), SERIAL_COUNTER.next_serial());
            touch.down(
                state,
                Some((surface, (0f64, 0f64).into())),
                &touch::DownEvent {
                    slot,
                    location,
                    serial: SERIAL_COUNTER.next_serial(),
                    time,
                },
            );
        }
        TouchPhase::Moved => {
            let Some((surface, location)) = pointer_target(state, x, y) else {
                return;
            };
            touch.motion(
                state,
                Some((surface, (0f64, 0f64).into())),
                &touch::MotionEvent {
                    slot,
                    location,
                    time,
                },
            );
        }
        TouchPhase::Ended => touch.up(
            state,
            &touch::UpEvent {
                slot,
                serial: SERIAL_COUNTER.next_serial(),
                time,
            },
        ),
        TouchPhase::Cancelled => {
            touch.cancel(state);
            return;
        }
    }
    touch.frame(state);
}

/// A full tap: move to the location, then a press immediately followed by a release.
fn emit_pointer_click(
    compositor: &mut crate::android::backend::wayland::Compositor,
    button: u32,
    x: f64,
    y: f64,
    time: u32,
) {
    emit_pointer_motion(compositor, x, y, time);
    emit_pointer_press(compositor, button, time);
    emit_pointer_release(compositor, button, time);
}

/// How long until the finger that is down becomes a long press, if it still can.
fn long_press_remaining(backend: &WaylandBackend) -> Option<Duration> {
    if backend.touch_mode != TouchMode::Undecided || backend.touch_points.len() != 1 {
        return None;
    }
    let down_time = backend.touch_down_time?;
    let now = backend.clock.now().as_millis() as u64;
    let deadline = down_time + backend.long_press_timeout_ms;
    Some(Duration::from_millis(deadline.saturating_sub(now)))
}

/// Arm the long press once the finger has stayed put for `ViewConfiguration`'s timeout.
///
/// No button is sent here: moving afterwards starts a drag with the left button held, lifting
/// instead fires a right click. Called whenever the loop goes idle, which `idle` schedules for
/// the timeout.
fn poll_long_press(backend: &mut WaylandBackend) {
    if long_press_remaining(backend) != Some(Duration::ZERO) {
        return;
    }
    let Some(down_position) = backend.touch_down_position else {
        return;
    };
    let now = backend.clock.now().as_millis() as u64;

    backend.touch_mode = TouchMode::LongPress;
    if backend.is_trackpad() {
        return;
    }
    // Anchor the pointer where the finger landed, so a drag selects from there.
    emit_pointer_motion(
        &mut backend.compositor,
        down_position.x,
        down_position.y,
        now as u32,
    );
}

pub fn handle(event: CentralizedEvent, backend: &mut WaylandBackend, event_loop: &ActiveEventLoop) {
    match event {
        CentralizedEvent::CloseRequested => {
            event_loop.exit();
        }
        CentralizedEvent::Redraw => {
            if backend.is_trackpad() {
                paint_trackpad(backend);
            }
            // Requested by the OS (e.g. the surface was recreated), so draw even without damage.
            backend.compositor.state.render_pending = true;
            backend.rendered_since_vsync = false;
            schedule_frame(backend);
        }
        CentralizedEvent::NativeTouch {
            phase,
            id,
            location,
            time,
        } => emit_native_touch(
            &mut backend.compositor,
            phase,
            id,
            location.x,
            location.y,
            time as u32,
        ),
        CentralizedEvent::Input(event) => match event {
            InputEvent::Keyboard { event } => {
                let compositor = &mut backend.compositor;
                let state = &mut compositor.state;
                let serial = SERIAL_COUNTER.next_serial();
                let time = compositor.start_time.elapsed().as_millis() as u32;
                compositor.keyboard.input::<(), _>(
                    state,
                    event.key_code(),
                    event.state(),
                    serial,
                    time,
                    |_, _, _| {
                        //
                        FilterResult::Forward
                    },
                );
            }
            InputEvent::TouchDown { event } => {
                // Just move the cursor. Which button (if any) this gesture sends is only known
                // once the finger moves, lifts, or sits still long enough to be a long press.
                emit_pointer_motion(
                    &mut backend.compositor,
                    event.x(),
                    event.y(),
                    event.time_msec(),
                );
            }
            InputEvent::TouchMotion { event } => {
                let time = event.time_msec();

                // The centralizer only emits motion in Drag mode, and flips into it on the
                // first move after a long press — that transition is where the grab starts.
                if !backend.pointer_pressed {
                    emit_pointer_press(&mut backend.compositor, BTN_LEFT, time);
                    backend.pointer_pressed = true;
                }

                emit_pointer_motion(&mut backend.compositor, event.x(), event.y(), time);
            }
            InputEvent::TouchUp { event } => {
                let time = event.time_msec();

                if backend.pointer_pressed {
                    // End of a drag.
                    emit_pointer_motion(&mut backend.compositor, event.x, event.y, time);
                    emit_pointer_release(&mut backend.compositor, BTN_LEFT, time);
                    backend.pointer_pressed = false;
                } else {
                    match event.mode {
                        // A tap: left click where the finger lifted.
                        TouchMode::Undecided => emit_pointer_click(
                            &mut backend.compositor,
                            BTN_LEFT,
                            event.x,
                            event.y,
                            time,
                        ),
                        // Held still, then lifted without moving: a context menu, as on Android.
                        TouchMode::LongPress => emit_pointer_click(
                            &mut backend.compositor,
                            BTN_RIGHT,
                            event.x,
                            event.y,
                            time,
                        ),
                        // A scroll consumed the gesture; nothing to click, just end the scroll.
                        TouchMode::Scroll => emit_axis_stop(&mut backend.compositor, time),
                        TouchMode::Drag | TouchMode::Move => {}
                    }
                }
            }
            InputEvent::TouchCancel { event } => {
                if event.mode == TouchMode::Scroll {
                    emit_axis_stop(&mut backend.compositor, event.time() as u32);
                }
                if backend.pointer_pressed {
                    emit_pointer_release(&mut backend.compositor, BTN_LEFT, event.time() as u32);
                    backend.pointer_pressed = false;
                }
            }
            InputEvent::PointerMotionAbsolute { event, .. } => {
                emit_pointer_motion(
                    &mut backend.compositor,
                    event.x(),
                    event.y(),
                    event.time_msec(),
                );
            }
            InputEvent::PointerButton { event, .. } => {
                let state = event.state();
                let button = reconcile_pointer_button(event.button_code(), state);
                focus_keyboard(&mut backend.compositor);
                emit_pointer_button(&mut backend.compositor, button, state, event.time_msec());
            }
            InputEvent::PointerAxis { event } => {
                // A second finger can turn an in-progress drag into a scroll; drop the button
                // the drag was holding rather than scrolling with it down.
                if backend.pointer_pressed {
                    emit_pointer_release(&mut backend.compositor, BTN_LEFT, event.time_msec());
                    backend.pointer_pressed = false;
                }
                // Scroll distances are in window pixels; scale-aware surfaces expect logical units,
                // or content would outrun the finger.
                let scale = get_surface(&backend.compositor.state)
                    .and_then(|surface| surface_scale(surface.wl_surface()))
                    .unwrap_or(1.0);
                let horizontal_amount = event
                    .amount(Axis::Horizontal)
                    .map(|amount| amount / scale)
                    .unwrap_or_else(|| event.amount_v120(Axis::Horizontal).unwrap_or(0.0) / 120.);
                let vertical_amount = event
                    .amount(Axis::Vertical)
                    .map(|amount| amount / scale)
                    .unwrap_or_else(|| event.amount_v120(Axis::Vertical).unwrap_or(0.0) / 120.);
                let horizontal_amount_discrete = event.amount_v120(Axis::Horizontal);
                let vertical_amount_discrete = event.amount_v120(Axis::Vertical);

                {
                    let mut frame =
                        pointer::AxisFrame::new(event.time_msec()).source(event.source());
                    if horizontal_amount != 0.0 {
                        frame = frame.relative_direction(
                            Axis::Horizontal,
                            event.relative_direction(Axis::Horizontal),
                        );
                        frame = frame.value(Axis::Horizontal, horizontal_amount);
                        if let Some(discrete) = horizontal_amount_discrete {
                            frame = frame.v120(Axis::Horizontal, discrete as i32);
                        }
                    }
                    if vertical_amount != 0.0 {
                        frame = frame.relative_direction(
                            Axis::Vertical,
                            event.relative_direction(Axis::Vertical),
                        );
                        frame = frame.value(Axis::Vertical, vertical_amount);
                        if let Some(discrete) = vertical_amount_discrete {
                            frame = frame.v120(Axis::Vertical, discrete as i32);
                        }
                    }
                    if event.amount(Axis::Horizontal) == Some(0.0) {
                        frame = frame.stop(Axis::Horizontal);
                    }
                    if event.amount(Axis::Vertical) == Some(0.0) {
                        frame = frame.stop(Axis::Vertical);
                    }
                    let compositor = &mut backend.compositor;
                    let pointer = compositor.pointer.clone();
                    pointer.axis(&mut compositor.state, frame);
                    pointer.frame(&mut compositor.state);
                }
            }
            _ => {}
        },
        CentralizedEvent::TrackpadMotion { dx, dy, time } => {
            if backend.touch_mode == TouchMode::Drag && !backend.pointer_pressed {
                emit_pointer_press(&mut backend.compositor, BTN_LEFT, time as u32);
                backend.pointer_pressed = true;
            }
            let size = backend.compositor.state.size;
            let cursor = &mut backend.cursor_position;
            cursor.x = (cursor.x + dx * TRACKPAD_SPEED).clamp(0.0, (size.w - 1).max(0) as f64);
            cursor.y = (cursor.y + dy * TRACKPAD_SPEED).clamp(0.0, (size.h - 1).max(0) as f64);
            let cursor = backend.cursor_position;
            emit_pointer_motion(&mut backend.compositor, cursor.x, cursor.y, time as u32);
            backend.compositor.state.render_pending = true;
            schedule_frame(backend);
        }
        CentralizedEvent::TrackpadUp {
            mode,
            fingers,
            time,
        } => {
            let cursor = backend.cursor_position;
            if backend.pointer_pressed {
                emit_pointer_release(&mut backend.compositor, BTN_LEFT, time as u32);
                backend.pointer_pressed = false;
                return;
            }
            let button = match (mode, fingers) {
                (TouchMode::Undecided, 1) => BTN_LEFT,
                (TouchMode::Undecided, 2) | (TouchMode::LongPress, 1) => BTN_RIGHT,
                (TouchMode::Undecided, _) => BTN_MIDDLE,
                _ => return,
            };
            emit_pointer_click(
                &mut backend.compositor,
                button,
                cursor.x,
                cursor.y,
                time as u32,
            );
        }
        // The desktop is on the external display, so the phone's own window doesn't size it.
        CentralizedEvent::Resized { .. } if backend.is_trackpad() => paint_trackpad(backend),
        CentralizedEvent::Resized { size, .. } => resize_desktop(backend, size),
        CentralizedEvent::Focus(true) => clipboard::on_focus(backend.android_app.clone()),
        CentralizedEvent::Focus(false) => {
            let time = backend.compositor.start_time.elapsed().as_millis() as u32;

            // Android can interrupt a gesture without delivering its release/cancel event.
            // Unwind both synthesized touch drags and physical mouse grabs before the app is
            // backgrounded so input works immediately when focus returns.
            if backend.pointer_pressed {
                emit_pointer_release(&mut backend.compositor, BTN_LEFT, time);
                backend.pointer_pressed = false;
            }
            release_physical_pointer_buttons(&mut backend.compositor, time);
            backend.reset_touch_state();
            backend.key_counter = 0;
        }
        _ => (),
    }
}

/// Size the desktop to the phone's window, less what the Android keyboard covers of it. The
/// toplevels get it through [`State::set_host_geometry`], in logical units for the scale-aware ones.
fn resize_desktop(backend: &mut WaylandBackend, window: Size<i32, Physical>) {
    let size: Size<i32, Physical> = (window.w, (window.h - backend.keyboard_inset).max(1)).into();
    // Both sources of truth for the window's size, because they were found to disagree by a pixel
    // in each direction and the mode the guest renders into follows winit's answer.
    log::info!(
        "resize: winit says {}x{}, ndk says {:?}, keyboard inset {}, guest scale {} -> mode {}x{}",
        window.w,
        window.h,
        backend
            .graphic_renderer
            .as_ref()
            .and_then(|winit| winit.ndk_window_size()),
        backend.keyboard_inset,
        backend.guest_scale_factor,
        size.w,
        size.h
    );
    super::frame_stats::window_resized(
        size.w,
        size.h,
        (size.w, size.h) == (backend.compositor.state.size.w, backend.compositor.state.size.h),
    );

    // A resize to the size we already have is not a resize. Android delivers these (a fold, a
    // rotation that lands back, an inset that cancels out), and acting on one sends KWin a fresh
    // mode and a configure for every surface, which it answers by rebuilding its scene — a black
    // frame reaches the screen while it does, seen as a flash during use. The scale is part of the
    // comparison because the same size at a different scale is a real change.
    let unchanged = (size.w, size.h)
        == (
            backend.compositor.state.size.w,
            backend.compositor.state.size.h,
        )
        && backend.guest_scale_factor == backend.compositor.state.scale;
    if unchanged {
        return;
    }

    if let Some(output) = &backend.compositor.output {
        output.change_current_state(
            Some(Mode {
                size: size.into(),
                refresh: backend.refresh_millihz,
            }),
            Some(Transform::Normal),
            Some(Scale::Integer(1)),
            Some((0, 0).into()),
        );
    }

    let guest_scale = backend.guest_scale_factor.round().max(1.0) as i32;
    let touch_keyboard = !get_application_context().local_config.android_keyboard;
    write_guest_output_state(size.w, size.h, guest_scale, touch_keyboard);

    let guest_scale_factor = backend.guest_scale_factor;
    backend
        .compositor
        .state
        .set_host_geometry((size.w, size.h).into(), guest_scale_factor);

    backend.compositor.state.render_pending = true;
    schedule_frame(backend);
}

/// Frames presented since the current desktop session started, counted for the start markers below.
///
/// **Per session, not per process.** The markers are written at every session start, so a counter
/// that only ever counts up clears them once and never again: the second session of an app run then
/// finds a marker it has no way to clear and disables the very thing the marker guards. That is not
/// hypothetical — the first session to come up on the vendor-driver bridge worked, and the next one
/// refused with "the last start with the GPU bridge never drew a frame" while it was drawing
/// (2026-12-30). The tearing shim had the same hole, silently, for every session after the first.
static PRESENTED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Re-arms the start-marker clearing for a session that is about to begin. Called from
/// `start_session`, beside the code that writes the markers, so the two cannot drift apart.
pub fn rearm_start_markers() {
    PRESENTED.store(0, std::sync::atomic::Ordering::Relaxed);
}

/// Tells the guest that this session is genuinely drawing, by removing the marker its launcher
/// wrote before loading the frame-completion shim (see the no-GPU branch of
/// startplasmamobile-localdesktop). Finding the marker on the next start is what makes the launcher
/// skip the shim, so a start that wedges the session disables it automatically.
///
/// Presented frames are the signal because they are the one thing a wedged session cannot produce.
/// Clearing it on a timer, or on KWin merely being alive, was tried first and is wrong in both
/// directions: KWin stayed alive through the deadlock that blacked the screen, and the timer never
/// fired on a session that was working perfectly well.
fn clear_shim_marker_once() {
    use std::sync::atomic::Ordering;
    /// Enough presented frames to mean the desktop really came up, and low enough to be reached on
    /// a desktop that is merely sitting there. A settled Plasma session redraws only when something
    /// changes: measured on this phone at about 30 frames in the first two minutes and `0.0/s`
    /// thereafter, so thresholds of 240 and then 48 were both never reached, the marker stayed set,
    /// and the next start silently ran without the shim. A wedged session presents *zero* — the
    /// deadlock that blacked the screen logged `redraws=0.0/s` throughout and never reached this
    /// function at all — so separating "drew the desktop" from "wedged" needs a small number, not a
    /// large one. Raising it protects against nothing and reintroduces that bug.
    const FRAMES: u32 = 8;
    let seen = PRESENTED.fetch_add(1, Ordering::Relaxed);
    if seen != FRAMES {
        return;
    }
    // Follows the configured guest root, so it is still right for a base whose rootfs is not
    // `files/arch` (a nested `roots/<id>`), unlike a hard-coded path.
    let marker =
        std::path::Path::new(crate::core::config::guest_root()).join("etc/localdesktop/finish-shim-starting");
    // Logged whether or not the file was there: a silent "not found" is indistinguishable from this
    // function never running, and telling those two apart cost a device session.
    match std::fs::remove_file(&marker) {
        Ok(()) => log::info!(
            "frame completion: {FRAMES} frames presented, cleared {}",
            marker.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => log::info!(
            "frame completion: {FRAMES} frames presented, no marker at {} (shim not in use)",
            marker.display()
        ),
        Err(error) => log::warn!("frame completion: could not clear {}: {error}", marker.display()),
    }
    clear_vkbridge_marker();
}

/// Clears the Vulkan bridge's own start marker, on the same signal and for the same reason.
///
/// With the bridge selected it is the session's only Vulkan provider, so a vendor shader compiler
/// that aborts takes the whole session down rather than degrading — and "is there a device" is not
/// the question a probe can answer for that, because the abort can come an hour in. Presented
/// frames answer the question that matters: a session that drew is a session the bridge did not
/// wedge. If the marker is still there at the next start, `localdesktop-gpu-env.sh` skips the
/// bridge that time and the desktop returns on llvmpipe instead of looping on a driver that cannot
/// finish a frame.
fn clear_vkbridge_marker() {
    let marker = crate::android::vkbridge::starting_marker(crate::core::config::guest_root());
    match std::fs::remove_file(&marker) {
        Ok(()) => log::info!("vulkan bridge: the session drew, cleared {}", marker.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => log::warn!(
            "vulkan bridge: could not clear {}, so the next start will skip the bridge: {error}",
            marker.display()
        ),
    }
}

/// Report the frame as presented once it has been swapped; nested compositors (KWin) pace
/// their own rendering from this feedback.
fn report_presented(
    compositor: &mut super::Compositor,
    presentation_feedback: Vec<smithay::wayland::presentation::PresentationFeedbackCallback>,
) {
    compositor.frame_seq += 1;
    match &compositor.output {
        Some(output) => {
            let now = Duration::from(compositor.clock.now());
            let mode = output.current_mode().filter(|mode| mode.refresh > 0);
            let period = mode.map(|mode| Duration::from_secs_f64(1000.0 / mode.refresh as f64));
            // The time the display latched this frame, not the time we finished drawing it: a
            // client pacing on the latter re-derives a vblank that drifts by however long the
            // scene took, and KWin then commits off-cadence (DroidDeck issue #634 measured a
            // quarter of all present intervals off-cadence from exactly this). One refresh is the
            // sanity window — beyond that the tick is stale and our own clock is the better
            // answer.
            let presented_at = period
                .and_then(|period| super::frame_clock::last_vsync(now, period))
                .unwrap_or(now);
            compositor.last_presented_at = Some(presented_at);
            // The panel's own period, not a rate derived from how fast we are actually going.
            //
            // Reporting a slower interval was tried on 2026-12-29 and made things worse, twice:
            // KWin treats this value as a throttle rather than as advice, so a conservative report
            // makes it draw less often, which makes the next measurement slower, which lowers the
            // report again. Unclamped that took synctest from 25.6 to 7.9 fps; clamped at four
            // refreshes it still only reached 18.0 fps and moved the bulk of present gaps from
            // 25-50 ms into 50-100 ms. An adaptive frame rate has to come from somewhere that does
            // not feed back into itself — a user's setting, or Android's own
            // `ANativeWindow_setFrameRate` — not from this number. See ROADMAP.md.
            let refresh = period.map(Refresh::fixed).unwrap_or(Refresh::Unknown);
            for feedback in presentation_feedback {
                feedback.presented(
                    output,
                    presented_at,
                    refresh,
                    compositor.frame_seq,
                    wp_presentation_feedback::Kind::Vsync,
                );
            }
        }
        None => presentation_feedback
            .into_iter()
            .for_each(|feedback| feedback.discarded()),
    }
}
/// Show the phone's screen as a blank trackpad; `TrackpadControls` draws its outline on top.
pub fn paint_trackpad(backend: &mut WaylandBackend) {
    if let Some(winit) = backend.graphic_renderer.as_mut() {
        if let Err(error) = winit.paint_window(TRACKPAD_COLOR) {
            log::warn!("Failed to paint the trackpad: {error}");
        }
    }
}

/// The Android keyboard on the phone's screen now covers its bottom `inset` pixels: fit the
/// desktop above it, as Android apps do, so the text field being typed into stays in sight.
pub fn set_keyboard_inset(backend: &mut WaylandBackend, inset: i32) {
    if inset == backend.keyboard_inset {
        return;
    }
    backend.keyboard_inset = inset;
    if backend.is_trackpad() {
        return;
    }
    let window = match &backend.graphic_renderer {
        Some(winit) => winit.window_size(),
        None => return,
    };
    resize_desktop(backend, window);
}

/// A mouse on the external display, or one plugged into the phone: it moves the cursor, and its
/// buttons and wheel go straight to the desktop.
pub fn on_external_pointer(backend: &mut WaylandBackend, event: PointerEvent) {
    let time = event.time_ms as u32;
    let size = backend.compositor.state.size;
    let (x, y) = if event.relative {
        // Mouse counts, scaled up on monitors larger than 1080p so crossing them is no chore.
        let speed = (size.w as f64 / 1920.0).max(1.0);
        let cursor = backend.cursor_position;
        (cursor.x + event.x * speed, cursor.y + event.y * speed)
    } else {
        (event.x, event.y)
    };
    backend.cursor_position = (
        x.clamp(0.0, (size.w - 1).max(0) as f64),
        y.clamp(0.0, (size.h - 1).max(0) as f64),
    )
        .into();
    let cursor = backend.cursor_position;
    emit_pointer_motion(&mut backend.compositor, cursor.x, cursor.y, time);

    // `MotionEvent.BUTTON_PRIMARY`, `BUTTON_SECONDARY` and `BUTTON_TERTIARY`.
    for (mask, button) in [(1, BTN_LEFT), (2, BTN_RIGHT), (4, BTN_MIDDLE)] {
        let was = backend.external_buttons & mask != 0;
        let is = event.buttons & mask != 0;
        if is && !was {
            emit_pointer_press(&mut backend.compositor, button, time);
        } else if was && !is {
            emit_pointer_release(&mut backend.compositor, button, time);
        }
    }
    backend.external_buttons = event.buttons;

    if event.scroll_x != 0.0 || event.scroll_y != 0.0 {
        // Android scrolls up and left with positive values, Wayland down and right.
        let mut frame = pointer::AxisFrame::new(time).source(AxisSource::Wheel);
        if event.scroll_x != 0.0 {
            frame = frame
                .value(Axis::Horizontal, event.scroll_x * WHEEL_STEP)
                .v120(Axis::Horizontal, (event.scroll_x * 120.0) as i32);
        }
        if event.scroll_y != 0.0 {
            frame = frame
                .value(Axis::Vertical, -event.scroll_y * WHEEL_STEP)
                .v120(Axis::Vertical, (-event.scroll_y * 120.0) as i32);
        }
        let compositor = &mut backend.compositor;
        let pointer = compositor.pointer.clone();
        pointer.axis(&mut compositor.state, frame);
        pointer.frame(&mut compositor.state);
    }

    backend.compositor.state.render_pending = true;
    schedule_frame(backend);
}

/// Start waking up for client requests and display refreshes instead of polling every frame.
pub fn start_frame_loop(backend: &mut WaylandBackend, proxy: &EventLoopProxy<AppUserEvent>) {
    if backend.watcher.is_none() {
        let compositor = &mut backend.compositor;
        let fds = [
            compositor.display.backend().poll_fd().try_clone_to_owned(),
            compositor.listener.as_fd().try_clone_to_owned(),
        ]
        .into_iter()
        .collect::<Result<Vec<_>, _>>();
        match fds {
            Ok(fds) => backend.watcher = Some(WaylandWatcher::spawn(fds, proxy.clone())),
            Err(error) => log::error!("Failed to watch the Wayland sockets: {error}"),
        }
    }
    if backend.frame_clock.is_none() {
        backend.frame_clock = Some(FrameClock::new(proxy.clone(), backend.refresh_millihz));
    }
}

/// How often clients may draw while the window is hidden: slow enough to spare the battery, fast
/// enough that programs waiting on their next frame keep going.
const HIDDEN_FRAME_PERIOD: Duration = Duration::from_millis(100);

/// Accept new clients and handle their requests, then draw whatever they committed.
pub fn dispatch_clients(backend: &mut WaylandBackend) {
    let compositor = &mut backend.compositor;
    loop {
        match compositor.listener.accept() {
            Ok(Some(stream)) => match compositor
                .display
                .handle()
                .insert_client(stream, Arc::new(ClientState::default()))
            {
                Ok(client) => compositor.clients.push(client),
                Err(error) => log::error!("Failed to insert Wayland client: {error}"),
            },
            Ok(None) => break,
            Err(error) => {
                log::error!("Failed to accept Wayland client: {error}");
                break;
            }
        }
    }
    if let Err(error) = compositor.display.dispatch_clients(&mut compositor.state) {
        log::error!("Failed to dispatch Wayland clients: {error}");
    }
    if compositor.state.color_management_state.send_pending_information() {
        if let Err(error) = compositor.display.flush_clients() {
            log::warn!("Failed to flush Wayland clients: {error}");
        }
    }
    if let Some(watcher) = &backend.watcher {
        watcher.rearm();
    }
    // A client that committed a new frame may start the next one at once, before this one is
    // drawn (as the control's loop let it), but not more than once per display refresh (as
    // upstream #328's loop paces it): a slow producer, such as labwc drawing on the CPU, keeps its
    // own pace instead of losing up to a refresh each frame, and a fast one, such as KWin on the
    // GPU, runs at the display's rate rather than at our swaps'. Otherwise the next vsync releases.
    let period = Duration::from_secs_f64(1000.0 / backend.refresh_millihz.max(1000) as f64);
    let due = backend
        .callbacks_released_at
        .map_or(true, |at| at.elapsed() >= period);
    if backend.compositor.state.frame_pending && due && backend.graphic_renderer.is_some() {
        release_frame_callbacks(backend, super::frame_stats::Release::Commit);
    }
    schedule_frame(backend);
}

/// The window was hidden: nothing is drawn until it returns, and clients get [`HIDDEN_FRAME_PERIOD`]
/// pacing from here on.
pub fn window_hidden(backend: &mut WaylandBackend) {
    backend.graphic_renderer = None;
    backend.hdr_pass.forget();
    backend.compositor.state.hold_feedback = true;
    backend.gamepad.release_controller();
    // A client may already be waiting on a frame callback, with no commit to come.
    schedule_frame(backend);
}

/// The window is back, with a renderer again: clients paced on feedback go back to the display's rate.
pub fn window_shown(backend: &mut WaylandBackend) {
    let state = &mut backend.compositor.state;
    state.hold_feedback = false;
    for surface in state.xdg_shell_state.toplevel_surfaces() {
        discard_held_feedback_surface_tree(surface.wl_surface());
    }
}

/// Let the clients' surfaces start on their next frame.
fn release_frame_callbacks(backend: &mut WaylandBackend, why: super::frame_stats::Release) {
    let compositor = &mut backend.compositor;
    compositor.state.frame_pending = false;
    let time = compositor.start_time.elapsed().as_millis() as u32;
    for surface in compositor.state.xdg_shell_state.toplevel_surfaces() {
        send_frames_surface_tree(surface.wl_surface(), time);
    }
    // The cursor drawn on the external display animates on its own frame callbacks.
    if let CursorImageStatus::Surface(surface) = &compositor.state.cursor_image {
        send_frames_surface_tree(surface, time);
    }
    backend.callbacks_released_at = Some(Instant::now());
    // The guest's production time is measured from here to its next commit — its own work, which
    // is what an adaptive refresh rate must be based on (see `frame_rate`).
    super::frame_rate::note_release(Instant::now());
    super::frame_stats::callbacks_released(why);
}

/// The display is about to refresh: draw what arrived since the last frame and let clients
/// start on their next one.
pub fn on_vsync(backend: &mut WaylandBackend) {
    if let Some(clock) = backend.frame_clock.as_mut() {
        clock.ticked();
    }
    backend.rendered_since_vsync = false;
    if backend.graphic_renderer.is_none() {
        let mut more = false;
        for surface in backend.compositor.state.xdg_shell_state.toplevel_surfaces() {
            more |= discard_next_feedback_surface_tree(surface.wl_surface());
        }
        if backend.compositor.state.frame_pending {
            release_frame_callbacks(backend, super::frame_stats::Release::Vsync);
        }
        schedule_frame(backend);
        // With feedback held, a client may be waiting on it with no commit to come.
        if more {
            if let Some(clock) = backend.frame_clock.as_mut() {
                clock.request_after(HIDDEN_FRAME_PERIOD);
            }
        }
        return;
    }

    if backend.compositor.state.render_pending {
        render_frame(backend);
    }

    if backend.compositor.state.frame_pending {
        release_frame_callbacks(backend, super::frame_stats::Release::Vsync);
    }

    schedule_frame(backend);
}

/// Called when the event loop runs out of events: deliver what input produced and sleep until
/// the next thing that needs attention.
pub fn idle(backend: &mut WaylandBackend, event_loop: &ActiveEventLoop) {
    poll_long_press(backend);

    if let Some(deadline) = backend.frame_clock.as_ref().and_then(FrameClock::deadline) {
        if Instant::now() >= deadline {
            on_vsync(backend);
        }
    }

    if let Err(error) = backend.compositor.display.flush_clients() {
        log::warn!("Failed to flush Wayland clients: {error}");
    }

    let long_press = long_press_remaining(backend).map(|remaining| Instant::now() + remaining);
    let frame = backend.frame_clock.as_ref().and_then(FrameClock::deadline);
    event_loop.set_control_flow(match long_press.into_iter().chain(frame).min() {
        Some(deadline) => ControlFlow::WaitUntil(deadline),
        None => ControlFlow::Wait,
    });
}

/// Draw new content right away unless a frame already went out for this refresh, and keep
/// vsync ticking while anything is left for it.
fn schedule_frame(backend: &mut WaylandBackend) {
    // Hidden, nothing is drawn, but clients stay paced so their programs keep running.
    if backend.graphic_renderer.is_none() {
        if backend.compositor.state.frame_pending {
            if let Some(clock) = backend.frame_clock.as_mut() {
                clock.request_after(HIDDEN_FRAME_PERIOD);
            }
        }
        return;
    }
    if backend.compositor.state.render_pending && !backend.rendered_since_vsync {
        render_frame(backend);
    }

    let state = &backend.compositor.state;
    if state.render_pending || state.frame_pending {
        if let Some(clock) = backend.frame_clock.as_mut() {
            clock.request();
        }
    }
}

fn render_frame(backend: &mut WaylandBackend) {
    match render(backend) {
        Ok(()) => {
            // Keep drawing while the window's buffer is still being repainted after a resize,
            // even if nothing on the desktop changes.
            backend.compositor.state.render_pending =
                backend.graphic_renderer.as_ref().is_some_and(|winit| winit.window_paint_pending());
            backend.rendered_since_vsync = true;
        }
        Err(error) => {
            log::error!("Redraw failed; dropping renderer until next resume: {error}");
            accessibility::set_runtime_active(false);
            window_hidden(backend);
        }
    }
}

render_elements! {
    SurfaceElement<=GlesRenderer>;
    Surface=RescaleRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>,
    // The cursor on the external display, in output pixels.
    Cursor=WaylandSurfaceRenderElement<GlesRenderer>,
    Solid=SolidColorRenderElement,
}

fn render(backend: &mut WaylandBackend) -> Result<(), String> {
    let Some(winit) = backend.graphic_renderer.as_mut() else {
        return Ok(());
    };

    let started = Instant::now();
    let size = winit.output_size();
    let damage = Rectangle::from_size(size);
    let trackpad = winit.external_surface().is_some();
    let mut presentation_feedback = Vec::new();
    winit.ensure_hdr_target()?;
    // Colors (docs/color.md): ask clients for the screen's gamut (and HDR range in HDR mode),
    // and find the description the main surface's content is in (untagged = sRGB).
    let hdr = winit.hdr();
    let description = {
        use crate::core::color::{Description, NamedPrimaries};
        let wide = winit.wide_color() && super::color_management::enabled();
        let state = &mut backend.compositor.state;
        let preferred = match (hdr, backend.display_hdr) {
            (true, Some(caps)) => Description::hdr(NamedPrimaries::DisplayP3, &caps),
            _ => None,
        }
        .unwrap_or_else(|| {
            Description::sdr(if wide { NamedPrimaries::DisplayP3 } else { NamedPrimaries::Srgb })
        });
        state.color_management_state.set_preferred(preferred);
        let description = state
            .xdg_shell_state
            .toplevel_surfaces()
            .first()
            .and_then(|toplevel| super::color_management::tree_description(toplevel.wl_surface()));
        // HDR frames carry their dataspace in their own transactions (`HdrSwapchain`).
        winit.set_dataspace(if hdr {
            crate::core::color::dataspace::DISPLAY_P3
        } else if wide {
            crate::core::color::sdr_dataspace(description.as_deref())
        } else {
            crate::core::color::dataspace::UNKNOWN
        });
        if description != backend.content_description {
            match &description {
                Some(d) => log::info!(
                    "color: content now {:?} primaries, {:?}, {:.4}-{:.0} cd/m² (reference {:.0}), mastering {:?}",
                    d.named_primaries,
                    d.transfer,
                    d.luminances.min,
                    d.luminances.max,
                    d.luminances.reference,
                    d.mastering_luminance
                ),
                None => log::info!("color: content now untagged (sRGB)"),
            }
            backend.content_description = description.clone();
        }
        description
    };
    // HDR headroom: ask Android for what this frame's content reaches (KWin tags each frame
    // with it), so the screen only goes brighter while HDR is on screen. It also decides how the
    // frame is converted and tagged (`crate::core::color::HdrFrame`).
    let target = if hdr {
        let available = backend.display_hdr.and_then(|caps| caps.headroom()).unwrap_or(1.0);
        let needed = crate::core::color::Decode::needed_headroom(description.as_deref(), available);
        // Steps of 0.25: small changes in the content don't each change the screen's brightness.
        let headroom = (needed * 4.0).ceil() / 4.0;
        winit.set_hdr_headroom(headroom);
        crate::core::color::HdrFrame::for_headroom(headroom)
    } else {
        crate::core::color::HdrFrame::for_headroom(1.0)
    };
    {
        let renderer = winit.renderer();
        // HDR: what each surface is tagged with, by element id (see the HDR draw below).
        let mut surface_descriptions = std::collections::HashMap::new();
        // Elements are drawn front to back, so the cursor goes first.
        let mut elements = Vec::new();
        if trackpad {
            let position = backend.cursor_position.to_physical(1.0).to_i32_round();
            match &backend.compositor.state.cursor_image {
                CursorImageStatus::Surface(surface) => {
                    let hotspot = with_states(surface, |states| {
                        states
                            .data_map
                            .get::<CursorImageSurfaceData>()
                            .map(|data| data.lock().unwrap().hotspot)
                    })
                    .unwrap_or_default();
                    elements.extend(
                        render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<_>>(
                            renderer,
                            surface,
                            position - hotspot.to_physical(1),
                            1.0,
                            1.0,
                            Kind::Cursor,
                        )
                        .into_iter()
                        .map(SurfaceElement::Cursor),
                    );
                }
                // The client didn't provide an image; a small square at least shows where it is.
                CursorImageStatus::Named(_) => {
                    elements.push(SurfaceElement::Solid(SolidColorRenderElement::new(
                        Id::new(),
                        Rectangle::new(position, (8, 8).into()),
                        CommitCounter::default(),
                        Color32F::new(1.0, 1.0, 1.0, 1.0),
                        Kind::Cursor,
                    )));
                }
                CursorImageStatus::Hidden => {}
            }
        }
        for surface in backend.compositor.state.xdg_shell_state.toplevel_surfaces() {
            let surface = surface.wl_surface();
            if hdr {
                super::color_management::surface_descriptions(surface, &mut surface_descriptions);
            }
            // The scale passed here only positions subsurfaces; element sizes come from the
            // draw scale, so scale-aware surfaces are scaled up by wrapping each element.
            let scale = surface_scale(surface).unwrap_or(1.0);
            elements.extend(
                render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlesRenderer>>(
                    renderer,
                    surface,
                    (0, 0),
                    1.0,
                    1.0,
                    Kind::Unspecified,
                )
                .into_iter()
                .map(|element| {
                    SurfaceElement::Surface(RescaleRenderElement::from_element(
                        element,
                        (0, 0).into(),
                        scale,
                    ))
                }),
            );
        }
        let toplevels = backend.compositor.state.xdg_shell_state.toplevel_surfaces().len();
        if toplevels > 0 && !elements.iter().any(|e| matches!(e, SurfaceElement::Surface(_))) {
            super::frame_stats::empty_frame(toplevels);
        }
        let pad = backend.gamepad.elements(renderer, (size.w, size.h));


        let (renderer, mut framebuffer) = if hdr {
            match winit.bind_hdr()? {
                Some(bound) => bound,
                None => {
                    // Every HDR buffer is still on screen or queued: draw on the next tick.
                    backend.compositor.state.render_pending = true;
                    return Ok(());
                }
            }
        } else {
            winit
                .bind()
                .map_err(|error| format!("Failed to bind EGL surface: {error}"))?
        };
        // HDR: no extra pass. Each texture is converted to linear Display P3 light as it is
        // drawn, by swapping in the HDR shader (`hdr_pass`): the guest's surfaces with the
        // description they're tagged with, the cursor and the gamepad overlay as sRGB.
        let program = if hdr {
            Some(
                backend
                    .hdr_pass
                    .program(renderer)
                    .map_err(|error| format!("HDR shader: {error:?}"))?,
            )
        } else {
            None
        };
        let mut frame = renderer
            // GL rows run bottom-up: the window's surface flips them, an HDR buffer doesn't.
            .render(&mut framebuffer, size, if hdr { Transform::Normal } else { Transform::Flipped180 })
            .map_err(|error| format!("Failed to render frame: {error:?}"))?;
        frame
            .clear(Color32F::new(0.0, 0.0, 0.0, 1.0), &[damage])
            .map_err(|error| format!("Failed to clear frame: {error:?}"))?;
        match &program {
            Some(program) => {
                use crate::core::color::Decode;
                use super::hdr_pass::HdrPass;
                // Back to front: the guest's surfaces, then the cursor over them.
                let (surfaces, cursor): (Vec<_>, Vec<_>) =
                    elements.iter().partition(|e| matches!(e, SurfaceElement::Surface(_)));
                // Each surface is decoded with its own description: runs of neighbouring
                // surfaces that share one are drawn together, the backmost run first.
                // (Decoding all with the main surface's made KWin's untagged subsurface,
                // after a rotation, three times too bright.)
                let tag = |element: &&SurfaceElement| {
                    surface_descriptions.get(smithay::backend::renderer::element::Element::id(*element)).cloned().flatten()
                };
                let mut runs: Vec<(Option<std::sync::Arc<crate::core::color::Description>>, Vec<&SurfaceElement>)> = Vec::new();
                for element in &surfaces {
                    let description = tag(element);
                    match runs.last_mut() {
                        Some((run, members)) if *run == description => members.push(*element),
                        _ => runs.push((description, vec![*element])),
                    }
                }
                for (run_description, members) in runs.iter().rev() {
                    let decode = Decode::for_content(run_description.as_deref(), target.primaries);
                    frame.override_default_tex_program(program.clone(), HdrPass::uniforms(&decode, &target));
                    draw_render_elements(&mut frame, 1.0, members, &[damage])
                        .map_err(|error| format!("Failed to draw render elements: {error:?}"))?;
                }
                frame.override_default_tex_program(program.clone(), HdrPass::uniforms(&Decode::for_content(None, target.primaries), &target));
                if !cursor.is_empty() {
                    draw_render_elements(&mut frame, 1.0, &cursor, &[damage])
                        .map_err(|error| format!("Failed to draw the cursor: {error:?}"))?;
                }
            }
            None => {
                draw_render_elements(&mut frame, 1.0, &elements, &[damage])
                    .map_err(|error| format!("Failed to draw render elements: {error:?}"))?;
            }
        }
        if !pad.is_empty() {
            draw_render_elements::<GlesRenderer, _, _>(&mut frame, 1.0, &pad, &[damage])
                .map_err(|error| format!("Failed to draw the gamepad: {error:?}"))?;
        }
        frame.clear_tex_program_override();
        // We rely on the nested compositor to do the sync for us.
        let _ = frame
            .finish()
            .map_err(|error| format!("Failed to finish frame: {error:?}"))?;
    }

    let submitting = Instant::now();
    if hdr {
        winit.submit_hdr()?;
    } else {
        winit
            .submit(Some(&[damage]))
            .map_err(|error| format!("Failed to submit frame: {error}"))?;
    }
    super::frame_stats::redrawn(submitting - started, submitting.elapsed());
    clear_shim_marker_once();

    // Adaptive refresh (off unless `files/adaptive-refresh` exists): fold this frame's cost into
    // the estimate and, when it has moved enough, ask Android to run the panel at a rate this
    // stack can hold. The guest is still told the panel's real mode, so nothing feeds back on
    // itself — the mechanism that broke the first attempt.
    if super::frame_rate::enabled() {
        let produce = super::frame_rate::take_produce(started);
        super::frame_rate::note_frame(produce, submitting - started);
        if let Some(millihz) = super::frame_rate::target_millihz(backend.refresh_millihz) {
            winit.request_frame_rate(millihz);
        }
    }

    let compositor = &mut backend.compositor;
    for surface in compositor.state.xdg_shell_state.toplevel_surfaces() {
        take_presentation_feedback_surface_tree(surface.wl_surface(), &mut presentation_feedback);
    }

    // Report the frame as presented once it has been swapped; nested compositors (KWin) pace
    // their own rendering from this feedback, including the rate they aim at.
    report_presented(compositor, presentation_feedback);
    if let Err(error) = compositor.display.flush_clients() {
        log::warn!("Failed to flush Wayland clients: {error}");
    }

    Ok(())
}
