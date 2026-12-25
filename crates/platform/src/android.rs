//! JNI bridge to the small Kotlin helper in the Android app project.

use jni::objects::{JObject, JString, JValue};
use jni::JavaVM;

fn with_bridge<T>(
    task: impl FnOnce(&mut jni::JNIEnv<'_>, &JObject<'_>) -> Result<T, String>,
) -> Result<T, String> {
    let context = ndk_context::android_context();
    let vm = unsafe { JavaVM::from_raw(context.vm().cast()) }
        .map_err(|error| format!("Android JNI VM unavailable: {error}"))?;
    let mut env = vm
        .attach_current_thread()
        .map_err(|error| format!("Android JNI attach failed: {error}"))?;
    let app_context = unsafe { JObject::from_raw(context.context().cast()) };
    task(&mut env, &app_context)
}

fn class<'a>(env: &mut jni::JNIEnv<'a>) -> Result<jni::objects::JClass<'a>, String> {
    env.find_class("io/lanclip/desktop/AndroidBridge")
        .map_err(|error| format!("Android bridge class missing: {error}"))
}

pub fn clipboard_snapshot_json() -> Result<Option<String>, String> {
    with_bridge(|env, context| {
        let class = class(env)?;
        let value = env
            .call_static_method(
                class,
                "snapshot",
                "(Landroid/content/Context;)Ljava/lang/String;",
                &[JValue::Object(context)],
            )
            .map_err(|error| format!("Android clipboard snapshot failed: {error}"))?;
        let value = value.l().map_err(|error| error.to_string())?;
        if value.is_null() {
            return Ok(None);
        }
        let value = JString::from(value);
        let text: String = env
            .get_string(&value)
            .map_err(|error| format!("Android clipboard JSON failed: {error}"))?
            .into();
        Ok(Some(text))
    })
}

pub fn clipboard_write_text(text: &str) -> Result<(), String> {
    with_bridge(|env, context| {
        let class = class(env)?;
        let text = env
            .new_string(text)
            .map_err(|error| format!("Android text encode failed: {error}"))?;
        let value = env
            .call_static_method(
                class,
                "writeText",
                "(Landroid/content/Context;Ljava/lang/String;)Z",
                &[JValue::Object(context), JValue::Object(&text)],
            )
            .map_err(|error| format!("Android clipboard write failed: {error}"))?;
        if value.z().map_err(|error| error.to_string())? {
            Ok(())
        } else {
            Err("Android clipboard write returned false".into())
        }
    })
}

pub fn clipboard_write_files(paths: &[String]) -> Result<(), String> {
    with_bridge(|env, context| {
        let class = class(env)?;
        let array = env
            .new_object_array(paths.len() as i32, "java/lang/String", JObject::null())
            .map_err(|error| format!("Android path array failed: {error}"))?;
        for (index, path) in paths.iter().enumerate() {
            let value = env.new_string(path).map_err(|error| error.to_string())?;
            env.set_object_array_element(&array, index as i32, &value)
                .map_err(|error| format!("Android path array item failed: {error}"))?;
        }
        let value = env
            .call_static_method(
                class,
                "writeFiles",
                "(Landroid/content/Context;[Ljava/lang/String;)Z",
                &[JValue::Object(context), JValue::Object(&array)],
            )
            .map_err(|error| format!("Android clipboard files failed: {error}"))?;
        if value.z().map_err(|error| error.to_string())? {
            Ok(())
        } else {
            Err("Android clipboard file write returned false".into())
        }
    })
}

pub fn secret_get(account: &str) -> Result<Option<String>, String> {
    with_bridge(|env, context| {
        let class = class(env)?;
        let account = env.new_string(account).map_err(|error| error.to_string())?;
        let value = env
            .call_static_method(
                class,
                "getSecret",
                "(Landroid/content/Context;Ljava/lang/String;)Ljava/lang/String;",
                &[JValue::Object(context), JValue::Object(&account)],
            )
            .map_err(|error| format!("Android keystore read failed: {error}"))?;
        let value = value.l().map_err(|error| error.to_string())?;
        if value.is_null() {
            return Ok(None);
        }
        let value = JString::from(value);
        let text: String = env
            .get_string(&value)
            .map_err(|error| error.to_string())?
            .into();
        Ok(Some(text))
    })
}

pub fn secret_set(account: &str, value: &str) -> Result<(), String> {
    with_bridge(|env, context| {
        let class = class(env)?;
        let account = env.new_string(account).map_err(|error| error.to_string())?;
        let value = env.new_string(value).map_err(|error| error.to_string())?;
        let result = env
            .call_static_method(
                class,
                "storeSecret",
                "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)Z",
                &[
                    JValue::Object(context),
                    JValue::Object(&account),
                    JValue::Object(&value),
                ],
            )
            .map_err(|error| format!("Android keystore write failed: {error}"))?;
        if result.z().map_err(|error| error.to_string())? {
            Ok(())
        } else {
            Err("Android keystore write returned false".into())
        }
    })
}

pub fn secret_delete(account: &str) -> Result<(), String> {
    with_bridge(|env, context| {
        let class = class(env)?;
        let account = env.new_string(account).map_err(|error| error.to_string())?;
        let result = env
            .call_static_method(
                class,
                "deleteSecret",
                "(Landroid/content/Context;Ljava/lang/String;)Z",
                &[JValue::Object(context), JValue::Object(&account)],
            )
            .map_err(|error| format!("Android keystore delete failed: {error}"))?;
        if result.z().map_err(|error| error.to_string())? {
            Ok(())
        } else {
            Err("Android keystore delete returned false".into())
        }
    })
}
pub fn stage_content_uris(uris: &[String]) -> Result<String, String> {
    with_bridge(|env, context| {
        let class = class(env)?;
        let array = env
            .new_object_array(uris.len() as i32, "java/lang/String", JObject::null())
            .map_err(|error| format!("Android URI array failed: {error}"))?;
        for (index, uri) in uris.iter().enumerate() {
            let value = env.new_string(uri).map_err(|error| error.to_string())?;
            env.set_object_array_element(&array, index as i32, &value)
                .map_err(|error| format!("Android URI array item failed: {error}"))?;
        }
        let value = env
            .call_static_method(
                class,
                "stageContentUris",
                "(Landroid/content/Context;[Ljava/lang/String;)Ljava/lang/String;",
                &[JValue::Object(context), JValue::Object(&array)],
            )
            .map_err(|error| format!("Android document staging failed: {error}"))?;
        let value = value.l().map_err(|error| error.to_string())?;
        if value.is_null() {
            return Err("Android document staging returned null".into());
        }
        let value = JString::from(value);
        let text: String = env
            .get_string(&value)
            .map_err(|error| error.to_string())?
            .into();
        Ok(text)
    })
}
