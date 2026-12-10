//! Runtime Android Skia bridge for COLRv1 and device-specific bitmap fonts.
use jni::{objects::{GlobalRef, JClass, JIntArray, JValue, WeakRef}, JNIEnv, JavaVM};
use crate::{fonts::Fonts, paint::Glyph};
use std::{collections::HashMap, panic::{catch_unwind, AssertUnwindSafe}, sync::{atomic::{AtomicBool, AtomicU64, Ordering}, mpsc, Arc, Mutex, OnceLock, Weak}};

const MAX_IN_FLIGHT: usize = 64;
static WORKER: OnceLock<Option<Worker>> = OnceLock::new();

type FontKey = (usize, u32);
type Key = (FontKey, String);
type Completed = (u64, u64, Key, Result<Bitmap, String>);

pub struct Wake {
    surface: WeakRef,
    slot: AtomicBool,
}
impl Wake {
    pub fn new(surface: WeakRef) -> Self { Self { surface, slot: AtomicBool::new(false) } }
    fn request_frame(&self) {
        let Some((vm, _)) = PLATFORM.get() else { return; };
        let Ok(mut env) = vm.attach_current_thread_permanently() else { return; };
        let _ = env.with_local_frame(1, |env| -> jni::errors::Result<()> {
            if let Some(surface) = self.surface.upgrade_local(env)? {
                env.call_method(surface, "requestRender", "()V", &[])?;
            }
            Ok(())
        });
        if env.exception_check().unwrap_or(false) { let _ = env.exception_clear(); }
    }
}

struct Worker {
    send: mpsc::SyncSender<Job>,
    waiters: Arc<Mutex<Vec<Weak<Wake>>>>,
}

struct Job {
    id: u64,
    wake: Weak<Wake>,
    key: Key,
    path: String,
    index: u32,
    epoch: u64,
    active: Arc<AtomicU64>,
    reply: mpsc::Sender<Completed>,
}

impl Job {
    fn complete(self, raster: impl FnOnce(&Self) -> Result<Bitmap, String>) {
        let image = if self.active.load(Ordering::Relaxed) == self.epoch {
            // Keep the worker alive and retire this request even if rasterization unwinds.
            catch_unwind(AssertUnwindSafe(|| raster(&self)))
                .unwrap_or_else(|_| Err("system color font rasterizer panicked".into()))
        } else { Err("stale raster request".into()) };
        if self.reply.send((self.epoch, self.id, self.key, image)).is_ok() {
            if let Some(wake) = self.wake.upgrade() { wake.request_frame(); }
        }
    }
}

fn worker() -> Option<&'static Worker> {
    WORKER.get_or_init(|| {
        let (send, receive) = mpsc::sync_channel::<Job>(MAX_IN_FLIGHT);
        let waiters = Arc::<Mutex<Vec<Weak<Wake>>>>::default();
        let worker_waiters = waiters.clone();
        std::thread::Builder::new().name("beardr-color-font".into()).spawn(move || {
            // A single process-wide worker owns the Java Paint and Typeface
            // cache, including while GL contexts/surfaces are replaced.
            while let Ok(job) = receive.recv() {
                // Popping a job frees a queue slot. Registration is paired with
                // try_send under the same lock so a full queue cannot lose a wake.
                let waiting = std::mem::take(&mut *worker_waiters.lock().unwrap());
                for waiter in waiting.into_iter().filter_map(|w| w.upgrade()) {
                    waiter.slot.store(true, Ordering::Release);
                    waiter.request_frame();
                }
                job.complete(|job| rasterize(&job.path, job.index, &job.key.1, f32::from_bits(job.key.0.1)));
            }
        }).ok()?;
        Some(Worker { send, waiters })
    }).as_ref()
}

#[derive(Clone, Copy)]
pub enum Lookup { Busy, Pending(u64), Ready(Glyph), Failed }

pub struct Cache {
    glyphs: HashMap<FontKey, HashMap<String, Lookup>>,
    active: Arc<AtomicU64>,
    send: mpsc::Sender<Completed>,
    receive: mpsc::Receiver<Completed>,
    in_flight: usize,
    next_id: u64,
    wake: Option<Arc<Wake>>,
}
impl Default for Cache {
    fn default() -> Self {
        let (send, receive) = mpsc::channel();
        Self { glyphs: HashMap::new(), active: Arc::new(AtomicU64::new(0)), send, receive, in_flight: 0, next_id: 0, wake: None }
    }
}
impl Drop for Cache {
    fn drop(&mut self) { self.active.fetch_add(1, Ordering::Relaxed); }
}
impl Cache {
    pub fn set_wake(&mut self, wake: Wake) { self.wake = Some(Arc::new(wake)); }
    pub fn take_queue_wake(&self) -> bool {
        self.wake.as_ref().is_some_and(|w| w.slot.swap(false, Ordering::AcqRel))
    }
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
        let id = self.next_id;
        let wake = self.wake.as_ref().map_or_else(Weak::new, Arc::downgrade);
        let job = Job { id, wake, key: (key, text.to_owned()), path: path.into(), index,
            epoch: self.active.load(Ordering::Relaxed), active: Arc::clone(&self.active), reply: self.send.clone() };
        let mut waiters = worker.waiters.lock().unwrap();
        match worker.send.try_send(job) {
            Ok(()) => {
                self.in_flight += 1;
                self.next_id = id.wrapping_add(1);
                entries.insert(text.into(), Lookup::Pending(id));
                Lookup::Pending(id)
            }
            Err(mpsc::TrySendError::Full(job)) => {
                if !waiters.iter().any(|w| w.ptr_eq(&job.wake)) { waiters.push(job.wake); }
                Lookup::Busy
            }
            Err(mpsc::TrySendError::Disconnected(_)) => Lookup::Failed,
        }
    }
    pub fn next(&mut self) -> Option<(u64, u64, Key, Result<Bitmap, String>)> {
        let result = self.receive.try_recv().ok()?;
        self.in_flight -= 1;
        Some(result)
    }
    pub fn is_active(&self, epoch: u64) -> bool { epoch == self.active.load(Ordering::Relaxed) }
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
    // AutoLocal releases transient JNI references even if this worker unwinds.
    let result = (|| -> jni::errors::Result<Bitmap> {
        let path = env.auto_local(env.new_string(path)?);
        let text = env.auto_local(env.new_string(text)?);
        let class: &JClass<'_> = class.as_obj().into();
        let value = env.call_static_method(class, "rasterize", "(Ljava/lang/String;ILjava/lang/String;F)[I",
            &[JValue::Object(path.as_ref()), JValue::Int(index as i32), JValue::Object(text.as_ref()), JValue::Float(size)])?;
        let array = env.auto_local(JIntArray::from(value.l()?));
        let length = env.get_array_length(&*array)? as usize;
        let mut values = vec![0; length]; env.get_int_array_region(&*array, 0, &mut values)?;
        if length < 4 || values[0] <= 0 || values[1] <= 0 || values[0] as usize * values[1] as usize != length - 4 {
            return Err(jni::errors::Error::NullPtr("invalid platform glyph bitmap"));
        }
        let mut pixels = Vec::with_capacity((length - 4) * 4);
        for argb in &values[4..] { let p = *argb as u32; pixels.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8, (p >> 24) as u8]); }
        Ok(Bitmap { width: values[0] as usize, height: values[1] as usize, left: values[2] as f32, top: values[3] as f32, pixels })
    })();
    if env.exception_check().unwrap_or(false) { let _ = env.exception_clear(); }
    result.map_err(|e| format!("system color font rasterization failed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raster_panic_releases_pending_request_and_allows_next_job() {
        let mut cache = Cache::default();
        let fonts = Fonts::new().unwrap();
        let font = (0, 24f32.to_bits());
        let mut pending = |id, text: &str| {
            cache.in_flight += 1;
            cache.glyphs.entry(font).or_default().insert(text.into(), Lookup::Pending(id));
            Job { id, wake: Weak::new(), key: (font, text.into()), path: String::new(), index: 0,
                epoch: 0, active: Arc::clone(&cache.active), reply: cache.send.clone() }
        };
        let first = pending(0, "😀");
        let next = pending(1, "🎉");
        first.complete(|_| panic!("injected raster panic"));
        next.complete(|_| Ok(Bitmap { width: 1, height: 1, left: 0.0, top: 0.0, pixels: vec![255; 4] }));

        let (epoch, id, key, result) = cache.next().expect("error completion");
        assert!(cache.is_active(epoch));
        assert_eq!(id, 0);
        assert_eq!(result.err().as_deref(), Some("system color font rasterizer panicked"));
        assert_eq!(cache.in_flight, 1);
        cache.finish(key, None);
        assert!(matches!(cache.lookup(&fonts, 0, "😀", 24.0), Lookup::Failed));

        let (_, id, _, result) = cache.next().expect("next job completion");
        assert_eq!(id, 1);
        assert!(result.is_ok());
        assert_eq!(cache.in_flight, 0);
        assert!(cache.next().is_none());
    }
}
