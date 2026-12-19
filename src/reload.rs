//! The audio thread is the sole owner of profile transitions. Other workers
//! hold work tickets from enqueue through final consumption, including clones.
use crate::Args;
use std::sync::{
    Arc, OnceLock, RwLock,
    atomic::{AtomicUsize, Ordering},
};
static COUNT: AtomicUsize = AtomicUsize::new(0);
#[derive(Debug)]
pub struct Work(());
impl Work {
    pub fn new() -> Self {
        COUNT.fetch_add(1, Ordering::AcqRel);
        Self(())
    }
}
impl Clone for Work {
    fn clone(&self) -> Self {
        Self::new()
    }
}
impl Drop for Work {
    fn drop(&mut self) {
        COUNT.fetch_sub(1, Ordering::AcqRel);
    }
}
pub fn idle() -> bool {
    COUNT.load(Ordering::Acquire) == 0
}
static ACTIVE: OnceLock<RwLock<Arc<Args>>> = OnceLock::new();
static PENDING: OnceLock<std::sync::Mutex<Option<Arc<Args>>>> = OnceLock::new();
pub fn current() -> Option<Arc<Args>> {
    Some(ACTIVE.get()?.read().ok()?.clone())
}
pub fn pending() -> Option<Arc<Args>> {
    PENDING.get()?.try_lock().ok()?.take()
}
pub fn apply(next: Arc<Args>) {
    *ACTIVE.get().unwrap().write().unwrap() = next;
    eprintln!("Applied receiver settings in place");
}
pub const MODEL_KEYS: [&str; 5] = [
    "SAME_MODEL",
    "SAME_PRECISION",
    "SAME_STATUS",
    "SAME_CORRECT",
    "RAYON_NUM_THREADS",
];
#[cfg(not(unix))]
pub fn initialize(args: Args) -> anyhow::Result<Args> {
    Ok(args)
}
#[cfg(unix)]
pub fn initialize(args: Args) -> anyhow::Result<Args> {
    use std::{env, fs, path::PathBuf, thread, time::Duration};
    let Ok(initial) = env::var("SAME_INITIAL_PROFILE") else {
        return Ok(args);
    };
    let dir = PathBuf::from(env::var("SAME_DATA_DIR")?);
    let external = env::var_os("SAME_EXTERNAL_FEED").is_some();
    let mut args = args;
    args.profile = serde_json::from_str(&initial)?;
    let defaults = args.profile.clone();
    ACTIVE.get_or_init(|| RwLock::new(Arc::new(args.clone())));
    let slot = PENDING.get_or_init(|| std::sync::Mutex::new(None));
    thread::spawn(move || {
        let mut last = None;
        loop {
            thread::sleep(Duration::from_millis(300));
            let Ok(raw) = fs::read(dir.join("settings.json")) else {
                continue;
            };
            if last.as_ref() == Some(&raw) {
                continue;
            }
            let parsed = serde_json::from_slice::<std::collections::BTreeMap<String, String>>(&raw);
            last = Some(raw);
            let Ok(mut v) = parsed else { continue };
            for (k, value) in &defaults {
                v.entry(k.clone()).or_insert_with(|| value.clone());
            }
            if external {
                v.insert("DELIVERY".into(), "0".into());
                v.insert("FREQUENCY_HZ".into(), defaults["FREQUENCY_HZ"].clone());
            }
            if let Ok(next) = crate::web::runtime(v, &dir, external) {
                *slot.lock().unwrap() = Some(Arc::new(next));
            }
        }
    });
    Ok(args)
}
