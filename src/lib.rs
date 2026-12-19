mod android;
mod arabic;
mod gallery;
mod video;
pub use gallery::{setup_fonts, LamhaApp};
use eframe::egui;

#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    use winit::platform::android::EventLoopBuilderExtAndroid;

    std::panic::set_hook(Box::new(|info| video::log(&format!("panic: {info}"))));
    android::init(app.vm_as_ptr() as usize, app.activity_as_ptr() as usize);
    let _ = request_storage_permissions(&app);

    let data_dir = app.internal_data_path();

    let options = eframe::NativeOptions {
        event_loop_builder: Some(Box::new(move |builder| {
            builder.with_android_app(app);
        })),
        ..Default::default()
    };
    let _ = eframe::run_native(
        "Lamha",
        options,
        Box::new(|cc| {
            setup_fonts(&cc.egui_ctx);
            Ok(Box::new(LamhaApp::new(data_dir)))
        }),
    );
}

/// Asks the user for media access; without it the file explorer is empty.
#[cfg(target_os = "android")]
fn request_storage_permissions(
    app: &winit::platform::android::activity::AndroidApp,
) -> jni::errors::Result<()> {
    use jni::objects::{JObject, JValue};

    // SAFETY: both pointers come from the running AndroidApp and stay valid here.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) }?;
    let mut env = vm.attach_current_thread()?;
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };

    let sdk = env
        .get_static_field("android/os/Build$VERSION", "SDK_INT", "I")?
        .i()?;
    let names: &[&str] = if sdk >= 33 {
        &[
            "android.permission.READ_MEDIA_IMAGES",
            "android.permission.READ_MEDIA_VIDEO",
        ]
    } else {
        &["android.permission.READ_EXTERNAL_STORAGE"]
    };

    let empty = env.new_string("")?;
    let array = env.new_object_array(names.len() as i32, "java/lang/String", &empty)?;
    for (i, name) in names.iter().enumerate() {
        let value = env.new_string(name)?;
        env.set_object_array_element(&array, i as i32, &value)?;
    }
    env.call_method(
        &activity,
        "requestPermissions",
        "([Ljava/lang/String;I)V",
        &[JValue::Object(&array), JValue::Int(1)],
    )?;
    Ok(())
}

