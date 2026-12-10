//! Brings up the consent screen (`ConsentActivity`, src/android/java) while the user hasn't
//! answered it: nothing is downloaded before that (`proot::setup`). It runs in the settings
//! process and restarts the app with the answers.

use jni::objects::{JObject, JValue};
use jni::sys::jobject;
use jni::JNIEnv;
use winit::platform::android::activity::AndroidApp;

pub fn open(env: &mut JNIEnv, android_app: &AndroidApp) {
    let activity = unsafe { JObject::from_raw(android_app.activity_as_ptr() as jobject) };
    let result = (|| -> jni::errors::Result<()> {
        let loader = env
            .call_method(&activity, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?
            .l()?;
        let name = env.new_string("io.github.localdesktop.ConsentActivity")?;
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
        log::error!("Failed to open the consent screen: {error}");
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
}
