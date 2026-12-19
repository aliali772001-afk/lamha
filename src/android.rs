//! Small bridge to Android system calls (All files access).
use std::sync::OnceLock;

static HANDLES: OnceLock<(usize, usize)> = OnceLock::new();

/// Called once from `android_main` with the JavaVM and Activity pointers.
pub fn init(vm: usize, activity: usize) {
    let _ = HANDLES.set((vm, activity));
}

#[cfg(target_os = "android")]
fn with_env<R>(f: impl FnOnce(&mut jni::JNIEnv, &jni::objects::JObject) -> jni::errors::Result<R>) -> Option<R> {
    let (vm, act) = *HANDLES.get()?;
    // SAFETY: both pointers come from the running AndroidApp and stay valid while the activity lives.
    let vm = unsafe { jni::JavaVM::from_raw(vm as *mut _) }.ok()?;
    let mut env = vm.attach_current_thread().ok()?;
    let activity = unsafe { jni::objects::JObject::from_raw(act as *mut _) };
    f(&mut *env, &activity).ok()
}

/// True when the app may delete files anywhere (Android's "All files access").
pub fn is_manager() -> bool {
    #[cfg(target_os = "android")]
    {
        with_env(|env, _| {
            env.call_static_method("android/os/Environment", "isExternalStorageManager", "()Z", &[])?.z()
        })
        .unwrap_or(false)
    }
    #[cfg(not(target_os = "android"))]
    {
        true
    }
}

/// Opens the system screen where the user grants "All files access" to this app.
pub fn request_manager() {
    #[cfg(target_os = "android")]
    {
        use jni::objects::JValue;
        let _ = with_env(|env, activity| {
            let class = env.find_class("android/net/Uri")?;
            let text = env.new_string("package:com.lamha.gallery")?;
            let uri = env
                .call_static_method(class, "parse", "(Ljava/lang/String;)Landroid/net/Uri;", &[JValue::Object(&text)])?
                .l()?;
            let action = env.new_string("android.settings.MANAGE_APP_ALL_FILES_ACCESS_PERMISSION")?;
            let intent = env.new_object(
                "android/content/Intent",
                "(Ljava/lang/String;Landroid/net/Uri;)V",
                &[JValue::Object(&action), JValue::Object(&uri)],
            )?;
            env.call_method(activity, "startActivity", "(Landroid/content/Intent;)V", &[JValue::Object(&intent)])?;
            Ok(())
        });
    }
}
