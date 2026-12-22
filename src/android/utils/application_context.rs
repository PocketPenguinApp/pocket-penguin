use crate::{
    android::utils::{ndk::run_in_jvm, settings},
    core::config::{apply_guest_config, guest_root, init_guest_root, LocalConfig, CONFIG_FILE},
    core::platform,
};
use jni::{
    objects::{JObject, JString},
    JNIEnv, JavaVM,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use winit::platform::android::activity::AndroidApp;

/// Where an install made before platforms existed keeps its rootfs, which is also Arch's
/// `root_dir` and must stay so (see `core::config::init_guest_root`).
const LEGACY_ARCH_ROOT_DIR: &str = "arch";

#[derive(Debug, Clone)]
pub struct ApplicationContext {
    pub cache_dir: PathBuf,
    pub data_dir: PathBuf,
    pub native_library_dir: PathBuf,
    pub local_config: LocalConfig,
    /// The distribution and desktop this start runs (`core::platform`).
    pub platform: platform::Platform,
    pub permission_all_files_access: bool,
}

impl ApplicationContext {
    pub fn build(android_app: &AndroidApp) {
        let vm = unsafe { JavaVM::from_raw(android_app.vm_as_ptr() as *mut _) }
            .expect("Failed to get JavaVM");
        let mut env = vm
            .attach_current_thread()
            .expect("Failed to attach current thread");

        let activity = unsafe { JObject::from_raw(android_app.activity_as_ptr() as *mut _) };

        let cache_dir = Self::get_path(&mut env, &activity, "getCacheDir");
        let data_dir = Self::get_path(&mut env, &activity, "getFilesDir");
        let native_library_dir = Self::get_native_library_dir(&mut env, &activity);
        // The settings page in App info. Read before the guest root exists, because which rootfs
        // that is depends on the platform, and the platform can depend on what was chosen here.
        let mut local_config = settings::load(&mut env, &activity);
        let platform = Self::platform_for_start(&data_dir);
        init_guest_root(&data_dir, platform.base.root_dir);
        log::info!(
            "Platform: {} with {} ({}), guest root {}",
            platform.base.name,
            platform.session.name,
            platform.identity().label,
            guest_root()
        );
        // libxkbcommon is built with the owner's (user 0) guest FS paths, point it at this user's
        std::env::set_var(
            "XKB_CONFIG_ROOT",
            format!("{}/usr/share/X11/xkb", guest_root()),
        );
        std::env::set_var(
            "XLOCALEDIR",
            format!("{}/usr/share/X11/locale", guest_root()),
        );
        // The guest's own file over the settings (a guest installer, such as the Plasma Mobile
        // one, chooses the session there).
        apply_guest_config(&mut local_config, format!("{}{}", guest_root(), CONFIG_FILE));
        let permission_all_files_access = Self::is_all_files_access_granted(android_app);

        {
            let mut context = APPLICATION_CONTEXT
                .write()
                .expect("Failed to write application context");
            *context = Some(ApplicationContext {
                cache_dir,
                data_dir,
                native_library_dir,
                local_config,
                platform,
                permission_all_files_access,
            });
            log::info!(
                "ApplicationContext initialized: {:?}",
                context.as_ref().unwrap()
            );
        }
    }

    /// Which platform this start runs (`core::platform::for_start`). Both files it reads are in
    /// the app's own storage, and both may be absent: the marker before a platform-aware version
    /// has installed anything, the guest config before Linux is installed at all.
    ///
    /// The pre-registry rootfs is looked for at the historical `files/arch`, not at the current
    /// platform's directory — that is the point: this is what decides which directory to use.
    fn platform_for_start(data_dir: &Path) -> platform::Platform {
        let marker = fs::read_to_string(data_dir.join(platform::MARKER_FILE)).ok();
        let legacy_root = data_dir.join(LEGACY_ARCH_ROOT_DIR);
        let legacy_guest_config = legacy_root
            .join("usr")
            .is_dir()
            .then(|| {
                fs::read_to_string(format!("{}{}", legacy_root.to_string_lossy(), CONFIG_FILE))
                    // Installed, but with no config of its own: the Xfce default.
                    .unwrap_or_default()
            });
        platform::for_start(marker.as_deref(), legacy_guest_config.as_deref(), None)
    }

    fn get_path(env: &mut JNIEnv, activity: &JObject, method: &str) -> PathBuf {
        let path_obj = env
            .call_method(activity, method, "()Ljava/io/File;", &[])
            .expect("Failed to call method")
            .l()
            .expect("Failed to get path object");
        let path_str = env
            .call_method(path_obj, "getAbsolutePath", "()Ljava/lang/String;", &[])
            .expect("Failed to get absolute path")
            .l()
            .expect("Failed to get path string");
        let path: String = env
            .get_string(&JString::from(path_str))
            .expect("Failed to convert path to string")
            .into();
        PathBuf::from(path)
    }

    fn get_native_library_dir(env: &mut JNIEnv, activity: &JObject) -> PathBuf {
        let app_info = env
            .call_method(
                activity,
                "getApplicationInfo",
                "()Landroid/content/pm/ApplicationInfo;",
                &[],
            )
            .expect("Failed to get application info")
            .l()
            .expect("Failed to get application info object");
        let native_library_dir = env
            .get_field(app_info, "nativeLibraryDir", "Ljava/lang/String;")
            .expect("Failed to get native library dir field")
            .l()
            .expect("Failed to get native library dir object");
        let path: String = env
            .get_string(&JString::from(native_library_dir))
            .expect("Failed to convert native library dir to string")
            .into();
        PathBuf::from(path)
    }

    fn is_all_files_access_granted(android_app: &AndroidApp) -> bool {
        // To determine whether your app has been granted the MANAGE_EXTERNAL_STORAGE permission, call Environment.isExternalStorageManager().
        // Source: https://developer.android.com/training/data-storage/manage-all-files
        run_in_jvm(
            |env, _| {
                env.call_static_method(
                    "android/os/Environment",
                    "isExternalStorageManager",
                    "()Z",
                    &[],
                )
                .and_then(|value| value.z())
                .unwrap_or(false)
            },
            android_app.clone(),
        )
    }
}

static APPLICATION_CONTEXT: RwLock<Option<ApplicationContext>> = RwLock::new(None);
pub fn get_application_context() -> ApplicationContext {
    return APPLICATION_CONTEXT
        .read()
        .expect("Failed to read application context")
        .clone()
        .expect("ApplicationContext is not initialized. Please make sure `ApplicationContext::build(&android_app);` is called in `android_main`.");
}
