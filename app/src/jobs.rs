//! Background work: every engine call runs on its own thread against the shared [`Session`].
//! The UI never blocks; it polls a [`Job`] each frame and the worker wakes the UI on progress
//! and on completion. Cancel is an atomic flag the engine checks.
use hwacha_engine::serde_json::Value;
use hwacha_engine::{Ctx, Error, Registry, Session};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

/// Shared engine handles: the one model session, the feature registry and the egui context to wake.
#[derive(Clone)]
pub struct Runner {
    pub session: Arc<Mutex<Session>>,
    pub registry: Arc<Registry>,
    pub egui: egui::Context,
}

impl Runner {
    pub fn new(egui: egui::Context) -> Runner {
        Runner { session: Arc::default(), registry: Arc::new(crate::registry::build()), egui }
    }

    /// Run `f` on a worker thread with a [`Ctx`] on the shared session.
    pub fn spawn<T: Send + 'static>(&self, f: impl FnOnce(&Ctx) -> Result<T, Error> + Send + 'static) -> Job<T> {
        let (ptx, progress) = channel();
        let (rtx, result) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (wake, wake2) = (self.egui.clone(), self.egui.clone());
        let ctx = Ctx::new(self.session.clone(), move |v| { let _ = ptx.send(v); wake.request_repaint(); }, cancel.clone());
        std::thread::spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&ctx)))
                .unwrap_or_else(|_| Err(Error::runtime("The engine panicked.")));
            let _ = rtx.send(r.map_err(|e| e.to_string()));
            wake2.request_repaint();
        });
        Job { progress, cancel, result, done: None, started: web_time::Instant::now() }
    }

    /// A registry feature call on `source` (loaded into the session first).
    pub fn call(&self, source: &str, name: &str, payload: Value) -> Job<Value> {
        let (reg, src, name) = (self.registry.clone(), source.to_string(), name.to_string());
        self.spawn(move |ctx| {
            ctx.session().model(Some(&src))?;
            reg.call(&name, ctx, &payload)
        })
    }
}

/// A Stop button's click, minus the second click of a double-click: Run turns into Stop in the
/// same place, so a double-clicked Run would otherwise start the run and cancel it at once.
pub fn stop_clicked(r: &egui::Response) -> bool { r.clicked() && !r.double_clicked() }

/// A workspace's Run button was clicked, or ⌘↵ pressed while it can run. Its output tab comes to the front.
pub fn run_clicked(r: &egui::Response) -> bool {
    let key = r.enabled() && r.ctx.data_mut(|d| d.remove_temp::<bool>(egui::Id::unique(RUN_KEY))).is_some();
    let run = r.clicked() || key;
    if run { r.ctx.data_mut(|d| d.insert_temp(egui::Id::unique(RUN_STARTED), true)); }
    run
}
/// Set in egui's memory for one frame: ⌘↵ for the workspace's Run button, and that button's answer to the window.
pub(crate) const RUN_KEY: &str = "ws_run_key";
pub(crate) const RUN_STARTED: &str = "ws_run_started";

/// A running (or finished) engine call. Errors are the engine's text, verbatim.
pub struct Job<T = Value> {
    /// Progress values the handler sent with `ctx.progress(..)`; drain with `try_iter()`.
    pub progress: Receiver<Value>,
    cancel: Arc<AtomicBool>,
    result: Receiver<Result<T, String>>,
    done: Option<Result<T, String>>,
    started: web_time::Instant,
}

/// Nobody can take a dropped job's result: its work stops at the next cancel point.
impl<T> Drop for Job<T> {
    fn drop(&mut self) { self.cancel() }
}

impl<T> Job<T> {
    /// Ask the handler to stop; it returns what it has (or an error) soon after.
    pub fn cancel(&self) { self.cancel.store(true, Ordering::Relaxed) }
    pub fn is_cancelled(&self) -> bool { self.cancel.load(Ordering::Relaxed) }
    /// `None` while running; the result once finished (stays available).
    pub fn poll(&mut self) -> Option<&Result<T, String>> {
        if self.done.is_none() { self.done = self.result.try_recv().ok(); }
        self.done.as_ref()
    }
    /// Finished: take the result out (`None` while still running).
    pub fn take(&mut self) -> Option<Result<T, String>> { self.poll(); self.done.take() }
    pub fn is_running(&mut self) -> bool { self.poll().is_none() }
    pub fn elapsed(&self) -> std::time::Duration { self.started.elapsed() }
}
