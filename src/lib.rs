pub mod core {
    pub mod color;
    pub mod config;
    pub mod guest_tidy;
    pub mod linux_parts;
    pub mod packages;
    pub mod platform;
    pub mod restart;
    pub mod sleep;
    pub mod switch;
    pub mod tree;
}

#[cfg(target_os = "android")]
pub mod android {
    pub mod accessibility;
    pub mod ahb_allocator;
    pub mod clipboard;
    pub mod external_display;
    pub mod hdr_swapchain;

    pub mod main;
    pub mod app {
        pub mod build;
        pub mod controller_motion;
        pub mod controller_slots;
        pub mod guest_sleep;
        pub mod run;
        pub mod session_service;
    }
    pub mod backend {
        pub mod pipewire_standalone_aaudio;
        pub mod wayland;
        pub mod webview;
    }
    pub mod proot {
        pub mod launch;
        pub mod process;
        pub mod parts;
        pub mod setup;
        pub mod switch;
    }
    pub mod utils {
        pub mod application_context;
        pub mod fullscreen_immersive;
        pub mod ndk;
        pub mod consent;
        pub mod settings;
        pub mod webview;
    }
    pub mod vkbridge;
}
