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
    /// A switch request was honoured during this start, so the boot menu has its answer already
    /// and must not ask again — otherwise choosing an install would raise the menu once more on
    /// the restart that applies the choice, for ever.
    pub platform_chosen_now: bool,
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
        let installed = Self::platform_for_start(&data_dir, &local_config.choices);
        // A switch the user confirmed in the settings: sets the old rootfs aside (atomically, so
        // an interrupted switch cannot leave a half-deleted install looking installed) and returns
        // what to start with instead. The deleting itself is a setup stage, where it has a name on
        // the progress page and runs before the new rootfs needs the space.
        let taken = crate::android::proot::switch::take_request(&data_dir, &installed);
        // "A choice was made", not "the choice changed something": picking the install that is
        // already running is a valid answer, and treating it as no answer loops the boot menu.
        let platform_chosen_now = taken.answered;
        let platform = taken.platform.unwrap_or(installed);
        init_guest_root(&data_dir, platform.base.root_dir);
        // What the consent screen and the settings render their pickers from. Written at every
        // start, before anything is installed, so the UI always matches this app version's
        // registry rather than a copy of it kept in Java (`platform::catalogue_json`).
        let catalogue = data_dir.join("platforms.json");
        // What each install is actually running, read from its own guest config — so the picker
        // can offer Fedora's desktop while Arch is the one running, which is the whole point of
        // holding two installs.
        let installed_pairs: Vec<(&'static str, &'static str)> =
            crate::android::proot::switch::installed_bases(&data_dir)
                .into_iter()
                .filter_map(|base_id| {
                    // `installed_bases` answers with ids; `session_in_root` needs the registry
                    // entry, and a base that is installed is always in the registry.
                    let base = platform::base(base_id)?;
                    let session = crate::android::proot::switch::session_in_root(&data_dir, base)
                        .map(|session| session.id)
                        .unwrap_or("");
                    Some((base.id, session))
                })
                .collect();
        if let Err(error) = fs::write(&catalogue, platform::catalogue_json(&installed_pairs)) {
            log::warn!("Failed to write {}: {error}", catalogue.display());
        }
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
                platform_chosen_now,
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
    /// With several installs on disk, the config that decides the session is **the active root's
    /// own** — the marker names which that is. Reading Arch's config while Fedora is active would
    /// hand Fedora the desktop someone chose inside Arch. The pre-registry rootfs is still looked
    /// for at the historical `files/arch`, which is the case the marker cannot describe.
    fn platform_for_start(data_dir: &Path, choices: &crate::core::config::Choices) -> platform::Platform {
        let marker = fs::read_to_string(data_dir.join(platform::MARKER_FILE)).ok();
        let marked_root = marker
            .as_deref()
            .and_then(platform::parse_marker)
            .map(|platform| platform.base.root_dir);
        let root = data_dir.join(marked_root.unwrap_or(LEGACY_ARCH_ROOT_DIR));
        let guest_config = root
            .join("usr")
            .is_dir()
            .then(|| {
                fs::read_to_string(format!("{}{}", root.to_string_lossy(), CONFIG_FILE))
                    // Installed, but with no config of its own: the Xfce default.
                    .unwrap_or_default()
            });
        // What the consent screen chose, used only when nothing is installed yet.
        let chosen = (!choices.base.is_empty() && !choices.session.is_empty())
            .then(|| (choices.base.as_str(), choices.session.as_str()));
        platform::for_start(marker.as_deref(), guest_config.as_deref(), chosen)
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
