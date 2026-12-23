//! Brings up the consent screen (`ConsentActivity`, src/android/java) while the user hasn't
//! answered it: nothing is downloaded before that (`proot::setup`). It runs in the settings
//! process and restarts the app with the answers.
//!
//! [`open_activity`] serves the boot menu the same way, which is the only other screen the desktop
//! process raises by itself.

use jni::objects::{JObject, JValue};
use jni::sys::jobject;
use jni::JNIEnv;
use winit::platform::android::activity::AndroidApp;

pub fn open(env: &mut JNIEnv, android_app: &AndroidApp) {
    open_activity(env, android_app, "io.github.localdesktop.ConsentActivity");
}

/// The boot menu: which installed Linux to start, when there is more than one
/// (`BootChoiceActivity`). It writes an ordinary switch request and the next start acts on it.
pub fn open_boot_choice(env: &mut JNIEnv, android_app: &AndroidApp) {
    open_activity(env, android_app, "io.github.localdesktop.BootChoiceActivity");
}

fn open_activity(env: &mut JNIEnv, android_app: &AndroidApp, class_name: &str) {
    let activity = unsafe { JObject::from_raw(android_app.activity_as_ptr() as jobject) };
    let result = (|| -> jni::errors::Result<()> {
        let loader = env
            .call_method(&activity, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?
            .l()?;
        let name = env.new_string(class_name)?;
        let class = env
            .call_method(
                &loader,
                "loadClass",
                "(Ljava/lang/String;)Ljava/lang/Class;",
                &[(&name).into()],
            )?
            .l()?;
        let intent = env.new_object(
            "android/content/Intent",
            "(Landroid/content/Context;Ljava/lang/Class;)V",
            &[(&activity).into(), JValue::Object(&class)],
        )?;
        env.call_method(
            &activity,
            "startActivity",
            "(Landroid/content/Intent;)V",
            &[(&intent).into()],
        )?;
        Ok(())
    })();
    if let Err(error) = result {
        log::error!("Failed to open {class_name}: {error}");
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
}
