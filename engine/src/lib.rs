//! Hwacha engine, in process: a model [`Session`] (load / time course / Gillespie / steady state),
//! [`Ctx`] for long feature jobs, and a [`Registry`] of JSON-in/JSON-out feature [`Handler`]s.
//! Feature crates export `pub fn handlers() -> Vec<(&'static str, Handler)>`; the app assembles
//! `Registry::new(vec![hwacha_engine::handlers(), hwacha_calibration::handlers(), ...])`.
//!
//! ```
//! use hwacha_engine::{serde_json::{json, Value}, Ctx, Error, Registry};
//! fn decay(ctx: &Ctx, p: &Value) -> Result<Value, Error> {
//!     let k = p["k"].as_f64().ok_or_else(|| Error::value("payload.k must be a number"))?;
//!     let mut rr = ctx.fresh_model()?;                      // private RoadRunner for a long job
//!     rr.set_value("k1", k)?;                                // engine errors become "ValueError: ..."
//!     rr.set_selections(&["time".into(), "[S1]".into()])?;
//!     (rr.start, rr.end, rr.points) = (0.0, 10.0, 11);
//!     let last = *rr.simulate()?.data.last().unwrap();
//!     ctx.progress(json!({"done": 1, "total": 1}));          // streams to the GUI
//!     Ok(json!({"S1": last, "cancelled": ctx.cancelled()}))
//! }
//! let reg = Registry::new(vec![hwacha_engine::handlers(), vec![("demo.decay", decay)]]);
//! let ctx = Ctx::for_source("J1: S1 -> ; k1*S1; k1 = 0.1; S1 = 10").unwrap();  // test ctx: no GUI
//! let out = reg.call("demo.decay", &ctx, &json!({"k": 0.2})).unwrap();
//! assert!((out["S1"].as_f64().unwrap() - 10.0 * (-2.0f64).exp()).abs() < 1e-4);
//! assert_eq!(ctx.with_model(|rr| Ok(rr.reaction_ids())).unwrap(), vec!["J1"]);  // the shared model, briefly
//! ```
pub mod annotation_terms;
mod interaction;
mod session;
pub mod text;

pub use roadrunner_nitro;
pub use roadrunner_nitro::rr::{Matrix, RoadRunner};
// Jobs move models to worker threads (Arc<Mutex<Session>>, fresh_model); Sync is not needed.
const _: fn() = || { fn send<T: Send>() {} send::<RoadRunner>(); };
pub use serde_json;
pub use interaction::*;
pub use session::*;

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};

/// Shown to the user as `"<kind>: <message>"` (the Python server's `"<ExceptionType>: <message>"`).
#[derive(Debug, Clone, PartialEq)]
pub struct Error { pub kind: &'static str, pub message: String }

impl Error {
    pub fn new(kind: &'static str, message: impl Into<String>) -> Error { Error { kind, message: message.into() } }
    /// bad input or an engine failure (RoadRunner errors map here, as in Python)
    pub fn value(message: impl Into<String>) -> Error { Error::new("ValueError", message) }
    /// wrong state: no model loaded, cancelled before any result
    pub fn runtime(message: impl Into<String>) -> Error { Error::new("RuntimeError", message) }
    pub fn key(message: impl Into<String>) -> Error { Error::new("KeyError", message) }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { write!(f, "{}: {}", self.kind, self.message) }
}
impl std::error::Error for Error {}
impl From<String> for Error { fn from(e: String) -> Error { Error::value(e) } }
impl From<serde_json::Error> for Error { fn from(e: serde_json::Error) -> Error { Error::value(e.to_string()) } }

/// A feature handler: runs on a worker thread, takes and returns JSON.
pub type Handler = fn(&Ctx, &Value) -> Result<Value, Error>;

/// What a handler gets: the shared model session, a progress sink and a cancel flag.
pub struct Ctx {
    session: Arc<Mutex<Session>>,
    progress: Box<dyn Fn(Value) + Send + Sync>,
    cancel: Arc<AtomicBool>,
}

impl Ctx {
    pub fn new(session: Arc<Mutex<Session>>, progress: impl Fn(Value) + Send + Sync + 'static, cancel: Arc<AtomicBool>) -> Ctx {
        Ctx { session, progress: Box::new(progress), cancel }
    }
    /// A ctx on its own session with `source` loaded; progress is dropped, never cancelled (tests, CLI).
    pub fn for_source(source: &str) -> Result<Ctx, Error> {
        let mut s = Session::new();
        s.model(Some(source))?;
        Ok(Ctx::new(Arc::new(Mutex::new(s)), |_| {}, Arc::default()))
    }
    pub fn session(&self) -> MutexGuard<'_, Session> { self.session.lock().unwrap_or_else(|e| e.into_inner()) }
    /// Current Antimony text.
    pub fn source(&self) -> Option<String> { self.session().source().map(String::from) }
    /// The shared model, locked while `f` runs: keep it short.
    pub fn with_model<R>(&self, f: impl FnOnce(&mut RoadRunner) -> Result<R, Error>) -> Result<R, Error> {
        f(self.session().model(None)?)
    }
    /// A private RoadRunner for long jobs, so the GUI's model stays usable meanwhile.
    pub fn fresh_model(&self) -> Result<RoadRunner, Error> {
        load(&self.source().ok_or_else(|| Error::runtime("No model loaded."))?)
    }
    pub fn progress(&self, data: Value) { (self.progress)(data) }
    /// Stop soon and return partial results with `"cancelled": true`.
    pub fn cancelled(&self) -> bool { self.cancel.load(Ordering::Relaxed) }
    /// The flag itself, e.g. for [`Session::time_course`] / [`gillespie`].
    pub fn cancel_flag(&self) -> &AtomicBool { &self.cancel }
}

/// `core.ping`, `model.info`.
pub fn handlers() -> Vec<(&'static str, Handler)> {
    fn ping(_: &Ctx, p: &Value) -> Result<Value, Error> { Ok(json!({"pong": true, "echo": p})) }
    fn info(ctx: &Ctx, _: &Value) -> Result<Value, Error> {
        ctx.with_model(|rr| Ok(json!({"floating": rr.floating_ids(), "boundary": rr.boundary_ids(),
                                      "parameters": rr.global_parameter_ids(), "reactions": rr.reaction_ids()})))
    }
    vec![("core.ping", ping), ("model.info", info)]
}

pub struct Registry(HashMap<&'static str, Handler>);

impl Registry {
    /// Panics on a duplicate handler name (a startup bug, as the Python registry's assert).
    pub fn new(groups: Vec<Vec<(&'static str, Handler)>>) -> Registry {
        let mut m = HashMap::new();
        for (k, f) in groups.into_iter().flatten() {
            assert!(m.insert(k, f).is_none(), "duplicate handler {k}");
        }
        Registry(m)
    }
    pub fn names(&self) -> Vec<&'static str> { let mut v: Vec<_> = self.0.keys().copied().collect(); v.sort(); v }
    pub fn call(&self, name: &str, ctx: &Ctx, payload: &Value) -> Result<Value, Error> {
        let f = self.0.get(name).ok_or_else(|| Error::key(format!("\"Unknown request type '{name}'\"")))?;
        f(ctx, payload)
    }
}

/// A handler running on its own thread: poll `progress`, set `cancel`, then `join`.
pub struct Job {
    pub progress: mpsc::Receiver<Value>,
    pub cancel: Arc<AtomicBool>,
    handle: std::thread::JoinHandle<Result<Value, Error>>,
}

impl Job {
    pub fn spawn(registry: Arc<Registry>, name: String, session: Arc<Mutex<Session>>, payload: Value) -> Job {
        let (tx, progress) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let ctx = Ctx::new(session, move |v| { let _ = tx.send(v); }, cancel.clone());
        let handle = std::thread::spawn(move || registry.call(&name, &ctx, &payload));
        Job { progress, cancel, handle }
    }
    pub fn is_finished(&self) -> bool { self.handle.is_finished() }
    pub fn join(self) -> Result<Value, Error> {
        self.handle.join().unwrap_or_else(|_| Err(Error::runtime("The handler panicked.")))
    }
}
