//! Runtime Android Skia bridge for COLRv1 and device-specific bitmap fonts.
use jni::{objects::{GlobalRef, JClass, JIntArray, JValue}, JNIEnv, JavaVM};
use std::sync::OnceLock;

static PLATFORM: OnceLock<(JavaVM, GlobalRef)> = OnceLock::new();

pub fn initialize(env: &mut JNIEnv<'_>) -> Result<(), String> {
    if PLATFORM.get().is_none() {
        let vm = env.get_java_vm().map_err(|e| e.to_string())?;
        let class = env.find_class("io/github/zerodice0/beardr/SystemFontRasterizer").map_err(|e| e.to_string())?;
        let class = env.new_global_ref(class).map_err(|e| e.to_string())?;
        let _ = PLATFORM.set((vm, class));
    }
    Ok(())
}

pub struct Bitmap {
    pub width: usize,
    pub height: usize,
    pub left: f32,
    pub top: f32,
    pub pixels: Vec<u8>,
}

pub fn rasterize(path: &str, index: u32, text: &str, size: f32) -> Result<Bitmap, String> {
    let (vm, class) = PLATFORM.get().ok_or("color font platform is not initialized")?;
    let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
    // This is called only on a cache miss. A local frame releases all transient
    // Java references before returning to the long-lived GLSurfaceView thread.
    env.with_local_frame(8, |env| -> jni::errors::Result<Bitmap> {
        let path = env.new_string(path)?; let text = env.new_string(text)?;
        let class: &JClass<'_> = class.as_obj().into();
        let value = env.call_static_method(class, "rasterize", "(Ljava/lang/String;ILjava/lang/String;F)[I",
            &[JValue::Object(path.as_ref()), JValue::Int(index as i32), JValue::Object(text.as_ref()), JValue::Float(size)])?;
        let array = JIntArray::from(value.l()?);
        let length = env.get_array_length(&array)? as usize;
        let mut values = vec![0; length]; env.get_int_array_region(&array, 0, &mut values)?;
        if length < 4 || values[0] <= 0 || values[1] <= 0 || values[0] as usize * values[1] as usize != length - 4 {
            return Err(jni::errors::Error::NullPtr("invalid platform glyph bitmap"));
        }
        let mut pixels = Vec::with_capacity((length - 4) * 4);
        for argb in &values[4..] { let p = *argb as u32; pixels.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8, (p >> 24) as u8]); }
        Ok(Bitmap { width: values[0] as usize, height: values[1] as usize, left: values[2] as f32, top: values[3] as f32, pixels })
    }).map_err(|e| format!("system color font rasterization failed: {e}"))
}
