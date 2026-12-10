//! Runtime Android Skia bridge for COLRv1 and device-specific bitmap fonts.
use jni::{objects::{GlobalRef, JClass, JIntArray, JValue}, JNIEnv, JavaVM};
use crate::{fonts::Fonts, paint::Glyph};
use std::{collections::HashMap, sync::{atomic::{AtomicU64, Ordering}, mpsc, Arc, OnceLock}};

const MAX_IN_FLIGHT: usize = 64;
static WORKER: OnceLock<Option<mpsc::SyncSender<Job>>> = OnceLock::new();

type FontKey = (usize, u32);
type Key = (FontKey, String);
type Completed = (u64, Key, Result<Bitmap, String>);

struct Job {
    key: Key,
    path: String,
    index: u32,
    epoch: u64,
    active: Arc<AtomicU64>,
    reply: mpsc::Sender<Completed>,
}

fn worker() -> Option<&'static mpsc::SyncSender<Job>> {
    WORKER.get_or_init(|| {
        let (send, receive) = mpsc::sync_channel::<Job>(MAX_IN_FLIGHT);
        std::thread::Builder::new().name("beardr-color-font".into()).spawn(move || {
            // A single process-wide worker owns the Java Paint and Typeface
            // cache, including while GL contexts/surfaces are replaced.
            while let Ok(job) = receive.recv() {
                let image = if job.active.load(Ordering::Relaxed) == job.epoch {
                    rasterize(&job.path, job.index, &job.key.1, f32::from_bits(job.key.0.1))
                } else { Err("stale raster request".into()) };
                let _ = job.reply.send((job.epoch, job.key, image));
            }
        }).ok()?;
        Some(send)
    }).as_ref()
}

#[derive(Clone, Copy)]
pub enum Lookup { Busy, Pending, Ready(Glyph), Failed }

pub struct Cache {
    glyphs: HashMap<FontKey, HashMap<String, Lookup>>,
    active: Arc<AtomicU64>,
    send: mpsc::Sender<Completed>,
    receive: mpsc::Receiver<Completed>,
    in_flight: usize,
}
impl Default for Cache {
    fn default() -> Self {
        let (send, receive) = mpsc::channel();
        Self { glyphs: HashMap::new(), active: Arc::new(AtomicU64::new(0)), send, receive, in_flight: 0 }
    }
}
impl Drop for Cache {
    fn drop(&mut self) { self.active.fetch_add(1, Ordering::Relaxed); }
}
impl Cache {
    pub fn reset(&mut self) {
        self.active.fetch_add(1, Ordering::Relaxed);
        self.glyphs.clear();
    }
    pub fn lookup(&mut self, fonts: &Fonts, face: usize, text: &str, size: f32) -> Lookup {
        let key = (face, size.to_bits());
        let entries = self.glyphs.entry(key).or_default();
        if let Some(state) = entries.get(text) { return *state; }
        if self.in_flight >= MAX_IN_FLIGHT { return Lookup::Busy; }
        let Some((path, index)) = fonts.color_source(face) else { return Lookup::Failed; };
        let Some(worker) = worker() else { return Lookup::Failed; };
        let job = Job { key: (key, text.to_owned()), path: path.into(), index,
            epoch: self.active.load(Ordering::Relaxed), active: Arc::clone(&self.active), reply: self.send.clone() };
        match worker.try_send(job) {
            Ok(()) => {
                self.in_flight += 1;
                entries.insert(text.into(), Lookup::Pending);
                Lookup::Pending
            }
            Err(mpsc::TrySendError::Full(_)) => Lookup::Busy,
            Err(mpsc::TrySendError::Disconnected(_)) => Lookup::Failed,
        }
    }
    pub fn next(&mut self) -> Option<(Key, Result<Bitmap, String>)> {
        while let Ok((epoch, key, result)) = self.receive.try_recv() {
            self.in_flight -= 1;
            if epoch == self.active.load(Ordering::Relaxed) { return Some((key, result)); }
        }
        None
    }
    pub fn finish(&mut self, (key, text): Key, glyph: Option<Glyph>) {
        self.glyphs.entry(key).or_default().insert(text, glyph.map_or(Lookup::Failed, Lookup::Ready));
    }
}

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

fn rasterize(path: &str, index: u32, text: &str, size: f32) -> Result<Bitmap, String> {
    let (vm, class) = PLATFORM.get().ok_or("color font platform is not initialized")?;
    let mut env = vm.attach_current_thread_permanently().map_err(|e| e.to_string())?;
    // Release transient Java references on the long-lived raster worker.
    let result = env.with_local_frame(8, |env| -> jni::errors::Result<Bitmap> {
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
    });
    if env.exception_check().unwrap_or(false) { let _ = env.exception_clear(); }
    result.map_err(|e| format!("system color font rasterization failed: {e}"))
}
