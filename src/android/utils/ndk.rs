use jni::objects::{JObject, JString, JValue};
use jni::sys::{JNIInvokeInterface_, _jobject};
use jni::{JNIEnv, JavaVM};
use winit::platform::android::activity::AndroidApp;

/// Logical density baseline: 160 dpi is Android's 1x bucket.
const BASELINE_DPI: f64 = 160.0;

/// A higher-order function to run a provided JNI function within the JVM context.
pub fn run_in_jvm<F, T>(jni_function: F, android_app: AndroidApp) -> T
where
    F: FnOnce(&mut JNIEnv, &AndroidApp) -> T,
{
    // Set up JNI and gather the JavaVM
    let vm =
        unsafe { JavaVM::from_raw(android_app.vm_as_ptr() as *mut *const JNIInvokeInterface_) }
            .expect("Failed to get JavaVM");

    let mut env = vm.attach_current_thread().expect("Failed to attach thread");

    // Call the provided JNI function
    let res = jni_function(&mut env, &android_app);

    // Detach the current thread from the JVM
    unsafe { vm.detach_current_thread() };

    res
}

/// Screen density in dpi, read from `Resources.getDisplayMetrics()`.
///
/// Prefer this over winit's `scale_factor()`: that one comes from `AConfiguration`, which the
/// native-activity glue builds from the asset manager at `onCreate` while density is still unset,
/// so it reports the 160 dpi default until the first configuration change.
pub fn density_dpi(android_app: &AndroidApp) -> i32 {
    run_in_jvm(
        |env, app| {
            let activity = unsafe { JObject::from_raw(app.activity_as_ptr() as *mut _jobject) };
            let resources = env
                .call_method(
                    activity,
                    "getResources",
                    "()Landroid/content/res/Resources;",
                    &[],
                )
                .and_then(|it| it.l())
                .ok()?;
            let metrics = env
                .call_method(
                    resources,
                    "getDisplayMetrics",
                    "()Landroid/util/DisplayMetrics;",
                    &[],
                )
                .and_then(|it| it.l())
                .ok()?;
            env.get_field(&metrics, "densityDpi", "I")
                .and_then(|it| it.i())
                .ok()
        },
        android_app.clone(),
    )
    .unwrap_or(BASELINE_DPI as i32)
}

/// Guest UI scale factor derived from the device density, never below 1x.
pub fn scale_factor(android_app: &AndroidApp) -> f64 {
    (density_dpi(android_app) as f64 / BASELINE_DPI).max(1.0)
}

/// Refresh rate of the display the activity is on, in mHz (`Display.getRefreshRate()`).
pub fn refresh_rate_millihz(android_app: &AndroidApp) -> i32 {
    run_in_jvm(
        |env, app| {
            let activity = unsafe { JObject::from_raw(app.activity_as_ptr() as *mut _jobject) };
            let window_manager = env
                .call_method(
                    activity,
                    "getWindowManager",
                    "()Landroid/view/WindowManager;",
                    &[],
                )
                .and_then(|it| it.l())
                .ok()?;
            let display = env
                .call_method(
                    window_manager,
                    "getDefaultDisplay",
                    "()Landroid/view/Display;",
                    &[],
                )
                .and_then(|it| it.l())
                .ok()?;
            env.call_method(display, "getRefreshRate", "()F", &[])
                .and_then(|it| it.f())
                .ok()
        },
        android_app.clone(),
    )
    .filter(|hz| *hz >= 1.0)
    .map(|hz| (hz * 1000.0).round() as i32)
    .unwrap_or(60_000)
}

/// The DNS servers of Android's active network (`ConnectivityManager.getLinkProperties`, which
/// follows a VPN when one is up), as numeric addresses. Empty if there is no network or the
/// lookup fails.
pub fn dns_servers(android_app: &AndroidApp) -> Vec<String> {
    fn lookup(env: &mut JNIEnv, activity: &JObject) -> jni::errors::Result<Vec<String>> {
        let service = env.new_string("connectivity")?;
        let manager = env
            .call_method(
                activity,
                "getSystemService",
                "(Ljava/lang/String;)Ljava/lang/Object;",
                &[JValue::Object(&service)],
            )?
            .l()?;
        if manager.is_null() {
            return Ok(Vec::new());
        }
        let network = env
            .call_method(&manager, "getActiveNetwork", "()Landroid/net/Network;", &[])?
            .l()?;
        if network.is_null() {
            return Ok(Vec::new());
        }
        let properties = env
            .call_method(
                &manager,
                "getLinkProperties",
                "(Landroid/net/Network;)Landroid/net/LinkProperties;",
                &[JValue::Object(&network)],
            )?
            .l()?;
        if properties.is_null() {
            return Ok(Vec::new());
        }
        let list = env
            .call_method(&properties, "getDnsServers", "()Ljava/util/List;", &[])?
            .l()?;
        let count = env.call_method(&list, "size", "()I", &[])?.i()?;
        let mut servers = Vec::new();
        for i in 0..count {
            let address = env
                .call_method(&list, "get", "(I)Ljava/lang/Object;", &[JValue::Int(i)])?
                .l()?;
            let host = env
                .call_method(&address, "getHostAddress", "()Ljava/lang/String;", &[])?
                .l()?;
            servers.push(env.get_string(&JString::from(host))?.into());
        }
        Ok(servers)
    }

    run_in_jvm(
        |env, app| {
            let activity = unsafe { JObject::from_raw(app.activity_as_ptr() as *mut _jobject) };
            lookup(env, &activity).unwrap_or_else(|_| {
                let _ = env.exception_clear();
                Vec::new()
            })
        },
        android_app.clone(),
    )
}

/// How far a finger may travel before the gesture counts as a scroll rather than a tap
/// (`ViewConfiguration.getScaledTouchSlop()`, already in physical pixels).
pub fn touch_slop_px(android_app: &AndroidApp) -> f64 {
    run_in_jvm(
        |env, app| {
            let activity = unsafe { JObject::from_raw(app.activity_as_ptr() as *mut _jobject) };
            let config = env
                .call_static_method(
                    "android/view/ViewConfiguration",
                    "get",
                    "(Landroid/content/Context;)Landroid/view/ViewConfiguration;",
                    &[JValue::Object(&activity)],
                )
                .and_then(|it| it.l())
                .ok()?;
            env.call_method(config, "getScaledTouchSlop", "()I", &[])
                .and_then(|it| it.i())
                .ok()
        },
        android_app.clone(),
    )
    .map(|slop| slop as f64)
    .unwrap_or(24.0)
}

/// How long a finger must stay put to count as a long press
/// (`ViewConfiguration.getLongPressTimeout()`, 500 ms by default, tunable in accessibility
/// settings).
pub fn long_press_timeout_ms(android_app: &AndroidApp) -> u64 {
    run_in_jvm(
        |env, _| {
            env.call_static_method(
                "android/view/ViewConfiguration",
                "getLongPressTimeout",
                "()I",
                &[],
            )
            .and_then(|it| it.i())
            .ok()
        },
        android_app.clone(),
    )
    .map(|timeout| timeout.max(0) as u64)
    .unwrap_or(500)
}

/// An input device's USB vendor id (`InputDevice.getVendorId()`), or None if the device is gone.
pub fn input_device_vendor(android_app: &AndroidApp, device_id: i32) -> Option<i32> {
    run_in_jvm(
        |env, _| {
            let device = env
                .call_static_method(
                    "android/view/InputDevice",
                    "getDevice",
                    "(I)Landroid/view/InputDevice;",
                    &[JValue::Int(device_id)],
                )
                .and_then(|it| it.l())
                .ok()
                .filter(|device| !device.is_null())?;
            let vendor = env.call_method(device, "getVendorId", "()I", &[]).and_then(|it| it.i());
            if vendor.is_err() {
                let _ = env.exception_clear();
            }
            vendor.ok()
        },
        android_app.clone(),
    )
}

/// The screen's HDR capabilities (`Display.getHdrCapabilities`, and on Android 14+ the live
/// `getHdrSdrRatio`), as Android reports them for this device. `None` if the lookup fails.
pub fn hdr_capabilities(android_app: &AndroidApp) -> Option<crate::core::color::HdrCapabilities> {
    fn lookup(env: &mut JNIEnv, activity: &JObject) -> jni::errors::Result<crate::core::color::HdrCapabilities> {
        let window_manager = env
            .call_method(activity, "getWindowManager", "()Landroid/view/WindowManager;", &[])?
            .l()?;
        let display = env
            .call_method(&window_manager, "getDefaultDisplay", "()Landroid/view/Display;", &[])?
            .l()?;
        let caps = env
            .call_method(&display, "getHdrCapabilities", "()Landroid/view/Display$HdrCapabilities;", &[])?
            .l()?;
        let mut result = crate::core::color::HdrCapabilities::default();
        if !caps.is_null() {
            let types = env.call_method(&caps, "getSupportedHdrTypes", "()[I", &[])?.l()?;
            let types = jni::objects::JIntArray::from(types);
            let len = env.get_array_length(&types)? as usize;
            let mut values = vec![0; len];
            env.get_int_array_region(&types, 0, &mut values)?;
            // HDR_TYPE_DOLBY_VISION 1, HDR10 2, HLG 3, HDR10_PLUS 4: one bit each.
            result.hdr_types = values.iter().filter(|t| (1..32).contains(*t)).fold(0, |bits, t| bits | 1 << t);
            result.max_luminance = env.call_method(&caps, "getDesiredMaxLuminance", "()F", &[])?.f()? as f64;
            result.min_luminance = env.call_method(&caps, "getDesiredMinLuminance", "()F", &[])?.f()? as f64;
        }
        // Android 14+; older versions throw NoSuchMethodError, which leaves the ratio unknown.
        let available = env.call_method(&display, "isHdrSdrRatioAvailable", "()Z", &[]).and_then(|v| v.z());
        match available {
            Ok(true) => {
                result.hdr_sdr_ratio = Some(env.call_method(&display, "getHdrSdrRatio", "()F", &[])?.f()? as f64);
            }
            Ok(false) => {}
            Err(_) => {
                let _ = env.exception_clear();
            }
        }
        // Android 15+.
        match env.call_method(&display, "getHighestHdrSdrRatio", "()F", &[]).and_then(|v| v.f()) {
            Ok(ratio) => result.highest_hdr_sdr_ratio = Some(ratio as f64),
            Err(_) => {
                let _ = env.exception_clear();
            }
        }
        Ok(result)
    }
    run_in_jvm(
        |env, app| {
            let activity = unsafe { JObject::from_raw(app.activity_as_ptr() as *mut _jobject) };
            let result = lookup(env, &activity);
            if result.is_err() {
                let _ = env.exception_clear();
            }
            result.ok()
        },
        android_app.clone(),
    )
}

