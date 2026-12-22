//! Runs of the task panel: one at a time, on a worker thread, and the results they leave for the output tabs.
use crate::app::{ModelStatus, State, Tab, Task};
use crate::jobs::Job;
use crate::project;
use crate::sim::{self, Outcome};
use crate::workspaces::stochastic;
use hwacha_engine::SteadyState;

pub(crate) enum RunOutput {
    Deterministic(Outcome, Option<String>),
    Stochastic(hwacha_engine::TimeCourse),
}

pub(crate) struct Running {
    pub(crate) job: Job<RunOutput>,
    pub(crate) task: Task,
    pub(crate) slider_refresh: bool,
    slider_change: u32,
    model: String,
    settings: project::RunSettings,
}

#[derive(Default)]
pub(crate) struct Runs {
    pub(crate) current: Option<Running>,
    /// A queued time-course run, with flags for reset and slider refresh.
    pub(crate) rerun: Option<(bool, bool)>,
    /// Counts slider changes; one drag is one change, however many runs it starts.
    pub(crate) slider_change: u32,
    /// The slider change that made the newest history entry: a later run of the same drag replaces that entry.
    newest_change: Option<u32>,
    /// A run asked for while the model still loads.
    pub(crate) after_load: Option<(Task, bool, bool)>,
    pub(crate) ms: Option<f64>,
    /// The last run's error, with the task that failed: shown only with that task's results.
    pub(crate) error: Option<(Task, String)>,
    pub(crate) progress: Option<(u64, u64)>,
    /// The end state that the next run of the same task continues from.
    pub(crate) continuation: Option<(Task, String)>,
}

impl Runs {
    pub(crate) fn take_continuation(&mut self, task: Task, reset: bool) -> Option<String> {
        self.continuation.take().filter(|(saved_task, _)| *saved_task == task && !reset).map(|(_, state)| state)
    }
}

/// What the output tabs show.
#[derive(Default)]
pub(crate) struct Results {
    pub(crate) outcome: Option<Outcome>,
    /// The model texts `outcome` and `steady` came from: a later edit marks them out of date.
    pub(crate) outcome_src: String,
    pub(crate) steady_src: String,
    pub(crate) stochastic: Option<(hwacha_engine::TimeCourse, project::RunSettings, String)>,
    pub(crate) steady: Option<SteadyState>,
}

impl Results {
    /// A result goes to its tab, with the text of the model it came from.
    pub(crate) fn show(&mut self, o: Outcome, model: String) {
        match o {
            Outcome::Steady(s) => (self.steady, self.steady_src) = (Some(s), model),
            o => (self.outcome, self.outcome_src) = (Some(o), model),
        }
    }

    pub(crate) fn clear(&mut self) { (self.outcome, self.steady, self.stochastic) = (None, None, None); }
}

impl State {
    /// The selection the engine gets (empty project selection uses the model defaults).
    pub(crate) fn selection(&self) -> Vec<String> {
        let p = self.project.as_ref().unwrap();
        if !p.selection.is_empty() {
            let s: Vec<String> = p.selection.iter().filter(|s| !s.is_empty()).cloned().collect();
            // An empty request would resolve to the model defaults instead of time only.
            return if s.is_empty() { vec!["time".into()] } else { s };
        }
        self.model.info.as_ref().map(sim::default_variables).unwrap_or_default()
    }

    pub(crate) fn request(&self) -> hwacha_engine::TimeCourseRequest {
        let p = self.project.as_ref().unwrap();
        let tc = &p.time_course;
        let mut sel = self.selection();
        if p.x_axis != "time" && !sel.contains(&p.x_axis) { sel.push(p.x_axis.clone()); }
        for v in self.traj.iter().flatten() { if v != "time" && !sel.contains(v) { sel.push(v.clone()); } }
        hwacha_engine::TimeCourseRequest {
            start_time: tc.start, end_time: tc.end, number_of_points: tc.points, selection_list: sel,
            reset_initial_conditions: tc.reset,
            variable_values: p.sliders.iter().filter(|s| s.value != s.model_value).map(|s| (s.name.clone(), s.value)).collect(),
            parameter_scan_options: None,
            stochastic: None,
            integrator: tc.solver.clone(),
        }
    }

    /// Start a run of `task` (one at a time; a slider move while running queues one re-run).
    pub(crate) fn start(&mut self, task: Task) {
        self.start_run(task, false, false);
    }

    pub(crate) fn start_run(&mut self, task: Task, reset: bool, slider_refresh: bool) {
        let Some(p) = &self.project else { return };
        if task == Task::History { return; }
        // Resolve the default variables and slider metadata before building a request for a new or restored model.
        if self.model.status == ModelStatus::Loading {
            self.runs.after_load = Some((task, reset, slider_refresh));
            return;
        }
        if self.runs.current.is_some() {
            if task == Task::TimeCourse {
                let (queued_reset, queued_slider) = self.runs.rerun.unwrap_or((false, true));
                self.runs.rerun = Some((queued_reset || reset, queued_slider && slider_refresh));
            }
            return;
        }
        let src = self.model.editor.text.clone();
        let model = src.clone();
        let mut req = self.request();
        req.reset_initial_conditions |= reset;
        let mut settings = project::RunSettings {
            time_course: p.time_course.clone(), sliders: p.sliders.clone(),
            selection: p.selection.clone(), x_axis: p.x_axis.clone(), trajectory: self.traj.clone(),
            scan: (task == Task::Scan).then(|| p.scan.clone()), stochastic: None, continuation: None,
            steady_state: (task == Task::Steady || task == Task::Scan && p.scan.steady).then(|| p.steady_state.clone()),
        };
        settings.time_course.reset = req.reset_initial_conditions;
        self.runs.error = None;
        let job = match task {
            Task::TimeCourse => {
                let state = self.runs.take_continuation(task, req.reset_initial_conditions);
                self.runner.spawn(move |c| sim::run_time_course(c, &src, req, true, state.as_deref())
                    .map(|(o, state)| RunOutput::Deterministic(o, state)))
            }
            Task::Stochastic => {
                let (time, st) = match p.stochastic.run_settings() {
                    Ok(parsed) => parsed,
                    Err(e) => { self.error("Stochastic run not started", e); return; }
                };
                let req = hwacha_engine::TimeCourseRequest {
                    selection_list: req.selection_list, variable_values: req.variable_values,
                    ..stochastic::request(time.start, time.end, time.points, st.repeats, st.seed)
                };
                settings.time_course = time;
                let events = !st.fixed_grid;
                self.runs.progress = Some((0, st.repeats as u64));
                settings.stochastic = Some(st);
                self.runner.spawn(move |c| stochastic::run(c, &src, req, stochastic::TRACES, events).map(RunOutput::Stochastic))
            }
            Task::Steady => {
                let r = hwacha_engine::SteadyStateRequest { variable_values: req.variable_values.clone(), parameter_scan_options: None, solver: p.steady_state.clone() };
                self.runner.spawn(move |c| sim::steady_state(c, &src, &r).map(|o| RunOutput::Deterministic(o, None)))
            }
            Task::Scan => {
                let s = p.scan.clone();
                let steady = p.steady_state.clone();
                let values = if s.use_list { sim::parse_list(&s.list) } else { sim::scan_values(s.min, s.max, s.count, s.log) };
                let values = match values { Ok(v) => v, Err(e) => { self.runs.error = Some((Task::Scan, e.clone())); self.error("Parameter scan not started", e); return; } };
                if s.steady { req.selection_list = self.selection(); }
                let state = self.runs.take_continuation(task, s.steady || req.reset_initial_conditions);
                self.runner.spawn(move |c| sim::run_scan(c, &src, req, &s, &steady, &values, true, state.as_deref())
                    .map(|(o, state)| RunOutput::Deterministic(o, state)))
            }
            Task::History => unreachable!(),
        };
        self.runs.current = Some(Running { job, task, model, settings, slider_refresh, slider_change: self.runs.slider_change });
    }

    pub(crate) fn poll_run(&mut self) {
        if let Some(running) = &mut self.runs.current {
            for v in running.job.progress.try_iter() {
                if let (Some(d), Some(t)) = (v["done"].as_u64(), v["total"].as_u64()) { self.runs.progress = Some((d, t)); }
            }
            let ms = running.job.elapsed().as_secs_f64() * 1e3;
            if let Some(r) = running.job.take() {
                let running = self.runs.current.take().unwrap();
                self.runs.progress = None;
                if running.task != Task::Stochastic { self.runs.ms = Some(ms); }
                match r {
                    Ok(o) => self.finished(o, running),
                    Err(e) => { self.runs.error = Some((running.task, e.clone())); self.error("Simulation failed", e); }
                }
                if let Some((reset, slider_refresh)) = self.runs.rerun.take() { self.start_run(Task::TimeCourse, reset, slider_refresh); }
            }
        }
    }

    pub(crate) fn finished(&mut self, output: RunOutput, Running { task, model, mut settings, slider_refresh, slider_change, .. }: Running) {
        let (kind, result) = match output {
            RunOutput::Deterministic(o, continuation) => {
                settings.continuation = continuation;
                let entry = (o.kind().into(), Some(o.clone()));
                self.results.show(o, model.clone());
                entry
            }
            RunOutput::Stochastic(tc) => {
                let st = settings.stochastic.as_mut().unwrap();
                st.seed = tc.seed.unwrap_or(st.seed);
                self.results.stochastic = Some((tc, settings.clone(), model.clone()));
                ("Stochastic".into(), None)
            }
        };
        let p = self.project.as_mut().unwrap();
        let change = slider_refresh.then_some(slider_change);
        if change.is_some() && self.runs.newest_change == change && !p.history.is_empty() { p.history.remove(0); }
        self.runs.newest_change = change;
        p.history.insert(0, project::HistoryEntry { kind, when: project::now(), model, result, settings: Some(settings) });
        p.history.truncate(25);
        self.saving.saved.clear();
        if self.task == task {
            self.focus_tab = Some(if task == Task::Steady { Tab::Steady } else { Tab::Plot });
        }
    }

    /// Drop the current run. Its thread keeps the old session until it ends, so what comes next gets a new one.
    pub(crate) fn abandon_run(&mut self) {
        let Some(r) = self.runs.current.take() else { return };
        r.job.cancel();
        self.runner.session = Default::default();
    }

    pub(crate) fn discard_run(&mut self) {
        crate::bridge_actions::run_stopped(self);
        self.abandon_run();
        self.model.job = None;
        self.model.due = None;
        self.runs.after_load = None;
        self.runs.rerun = None;
        self.runs.newest_change = None;
        self.runs.progress = None;
        self.runs.error = None;
        // a change offered for, or a new name typed for, what was open must not land on what opens next
        (self.proposal, self.renaming) = (None, None);
    }
}
