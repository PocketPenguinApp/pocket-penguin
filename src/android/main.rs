use crate::{
    android::{
        accessibility::{register_event_loop_proxy, AppUserEvent},
        app::build::PolarBearApp,
        external_display,
        utils::{
            application_context::ApplicationContext,
            fullscreen_immersive::{enable_fullscreen_immersive_mode, keep_screen_on},
            ndk::run_in_jvm,
        },
    },
};
use winit::{
    event_loop::{ControlFlow, EventLoop},
    platform::android::{activity::AndroidApp, EventLoopBuilderExtAndroid},
};

#[no_mangle]
fn android_main(android_app: AndroidApp) {
    std::env::set_var("RUST_BACKTRACE", "full");
    // Logs stay on the device (logcat): the app reports nothing anywhere.
    #[cfg(debug_assertions)] // Enable verbose logging in debug builds
    let log_level = log::LevelFilter::Trace;
    #[cfg(not(debug_assertions))]
    let log_level = log::LevelFilter::Info;
    android_logger::init_once(android_logger::Config::default().with_max_level(log_level));

    ApplicationContext::build(&android_app);

    run_in_jvm(enable_fullscreen_immersive_mode, android_app.clone());
    run_in_jvm(keep_screen_on, android_app.clone());

    let event_loop = EventLoop::<AppUserEvent>::with_user_event()
        .with_android_app(android_app.clone())
        .build()
        .expect("Failed to create event loop");
    register_event_loop_proxy(event_loop.create_proxy());
    external_display::register_event_loop_proxy(event_loop.create_proxy());

    // ControlFlow::Poll continuously runs the event loop, even if the OS hasn't
    // dispatched any events. This is ideal for games and similar applications.
    // event_loop.set_control_flow(ControlFlow::Poll);

    // ControlFlow::Wait pauses the event loop if no events are available to process.
    // This is ideal for non-game applications that only update in response to user
    // input, and uses significantly less power/CPU time than ControlFlow::Poll.
    event_loop.set_control_flow(ControlFlow::Wait);

    // Phase 1: Setup
    let mut app = PolarBearApp::build(android_app, event_loop.create_proxy());

    // Phase 2: Run
    event_loop.run_app(&mut app).expect("Failed to run app");
    // The window is gone for good, and the foreground service would keep a process with no
    // compositor alive under the session.
    std::process::exit(0);
}
