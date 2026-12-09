//! Stochastic workspace: Gillespie SSA, one run or an ensemble, kept apart from the deterministic
//! time course because its settings differ. The engine does the runs (`gillespie_with_progress`, all
//! cores) and the per-time-point mean and standard deviation.
//! Variables, X Axis and slider values are the Time Course panel's (its Y Axis list sits under these controls).
use super::{Series, series_color};
use crate::project::{StochasticRunSettings, TimeCourseSettings};
use elegance::{Checkbox, TextInput};
use hwacha_engine::serde_json::json;
use hwacha_engine::{Ctx, Error, Stochastic as Ssa, TimeCourse, TimeCourseRequest};
use serde::{Deserialize, Serialize};

/// ponytail: runs kept and drawn one by one; past ~50 they are a smear, a density plot if more are wanted
pub const TRACES: usize = 50;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    start: String,
    end: String,
    points: String,
    runs: String,
    /// used when `random` is off
    seed: String,
    random: bool,
    /// off: each run at its own reaction events (no mean or sd)
    fixed_grid: bool,
    traces: bool,
    show_mean: bool,
    show_sd: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { start: "0".into(), end: "20".into(), points: "201".into(), runs: "1".into(), seed: String::new(), random: true,
                   fixed_grid: true, traces: true, show_mean: true, show_sd: true }
    }
}

/// The request for `runs` replicates from `seed`, with the model's default variables selected.
pub fn request(start: f64, end: f64, points: usize, runs: usize, seed: u64) -> TimeCourseRequest {
    TimeCourseRequest { start_time: start, end_time: end, number_of_points: points,
                        stochastic: Some(Ssa { replicates: runs, seed }), ..Default::default() }
}

/// Run on a worker: progress frames `{"done", "total"}` per finished batch; cancel keeps the runs done.
/// The first `traces` runs come back one by one, at reaction events with `event_times`.
pub fn run(ctx: &Ctx, source: &str, mut req: TimeCourseRequest, traces: usize, event_times: bool) -> Result<TimeCourse, Error> {
    crate::sim::default_selection(ctx, source, &mut req)?;
    hwacha_engine::gillespie_with_progress(source, &req, traces, event_times, ctx.cancel_flag(), &|d, n| ctx.progress(json!({"done": d, "total": n})))
}

impl Settings {
    pub(crate) fn configure_run(
        &mut self, start: Option<f64>, end: Option<f64>, points: Option<usize>, repeats: Option<usize>, seed: Option<u64>,
    ) -> Result<(), String> {
        let mut configured = self.clone();
        if let Some(start) = start { configured.start = start.to_string(); }
        if let Some(end) = end { configured.end = end.to_string(); }
        if let Some(points) = points { configured.points = points.to_string(); }
        if let Some(repeats) = repeats { configured.runs = repeats.to_string(); }
        if let Some(seed) = seed {
            configured.seed = seed.to_string();
            configured.random = false;
        }
        configured.run_settings()?;
        *self = configured;
        Ok(())
    }

    pub(crate) fn run_settings(&self) -> Result<(TimeCourseSettings, StochasticRunSettings), String> {
        let f = |s: &str, what: &str| s.trim().parse::<f64>().ok().filter(|v| v.is_finite()).ok_or(format!("{what} is not a number"));
        let (start, end) = (f(&self.start, "Start time")?, f(&self.end, "End time")?);
        if start >= end { return Err("End time must be after Start time".into()); }
        let points = self.points.trim().parse::<usize>().ok().filter(|p| *p >= 2).ok_or("Points must be a whole number, 2 or more")?;
        let runs = self.runs.trim().parse::<usize>().ok().filter(|r| *r >= 1).ok_or("Repeats must be a whole number, 1 or more")?;
        let seed = if self.random {
            web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos() as u64 % 1_000_000)
        } else {
            self.seed.trim().parse::<u64>().map_err(|_| "Seed must be a whole number (or tick Random seed)")?
        };
        Ok((TimeCourseSettings { start, end, points, reset: true, ..Default::default() }, StochasticRunSettings { repeats: runs, fixed_grid: self.fixed_grid, seed }))
    }

    pub(crate) fn restore(&mut self, time: &TimeCourseSettings, run: &StochasticRunSettings) {
        self.start = time.start.to_string();
        self.end = time.end.to_string();
        self.points = time.points.to_string();
        self.runs = run.repeats.to_string();
        self.fixed_grid = run.fixed_grid;
        self.seed = run.seed.to_string();
        self.random = false;
    }

    pub(crate) fn display(&self, steps: bool) -> Show {
        Show { traces: self.traces, mean: self.show_mean, sd: self.show_sd, steps }
    }
}

/// What to draw: kept runs, mean, mean ± sd; `steps`: the runs are at their reaction events (no grid), so
/// they are drawn as staircases and there is no mean or sd to draw.
#[derive(Clone, Copy)]
pub struct Show { pub traces: bool, pub mean: bool, pub sd: bool, pub steps: bool }

/// Against column `x` (time if the run lacks it), per variable in one colour: each kept run thin and faint
/// ("[A]"), the ± 1 sd band edges dashed ("[A] ± SD"), the mean thicker on top ("[A] mean"). A single run is
/// the trajectory itself: drawn in full colour under the variable's own name ("A"), with no mean or sd.
/// Against time, runs are staircases: a Gillespie state holds until the next event, so a run never seems to pass
/// through fractional molecule counts between its points.
pub fn series(tc: &TimeCourse, x: &str, show: Show, dark: bool) -> Vec<Series> {
    let xi = tc.column_names.iter().position(|c| c == x).unwrap_or(0);
    let n = tc.runs.first().map_or(0, |r| r.first().map_or(0, Vec::len));
    let ys: Vec<usize> = (1..tc.column_names.len()).filter(|&c| c != xi && !tc.column_names[c].ends_with(" sd")).collect();
    let slot = |name: &str| ys.iter().position(|&c| tc.column_names[c] == name).unwrap_or(0);
    let pts = |rows: &[Vec<f64>], c: usize| rows.iter().map(|r| [r[xi], r[c]]).collect::<Vec<_>>();
    // a Gillespie state holds until the next event: step to each new value at its event time
    // (a corner only where the count changes, and never the same point twice: egui draws a zero-length segment of a
    // thick line as a stray wedge)
    let stairs = |p: Vec<[f64; 2]>| {
        let mut s: Vec<[f64; 2]> = Vec::with_capacity(2 * p.len());
        for q in p {
            if let Some(&l) = s.last() && l[1] != q[1] { s.push([q[0], l[1]]); }
            if s.last() != Some(&q) { s.push(q); }
        }
        s
    };
    let mut out = vec![];
    let single = tc.runs.len() == 1 && tc.replicates.unwrap_or(1) <= 1;
    if show.traces || single {
        for (k, &c) in ys.iter().enumerate().filter(|(_, c)| **c < n) {
            let (rgb, width) = if single { (series_color(k, dark), 2.0) } else { (series_color(k, dark).gamma_multiply(0.35), 1.0) };
            let name = if single { tc.column_names[c].clone() } else { format!("[{}]", tc.column_names[c]) };
            // one legend entry per variable: egui_plot groups lines of the same name
            out.extend(tc.runs.iter().map(|r| {
                let p = if xi == 0 { stairs(pts(r, c)) } else { pts(r, c) };
                Series { rgb: Some(rgb), width, ..Series::line(name.clone(), p).styled(k, 0) }
            }));
        }
    }
    if show.steps || single { return out; }
    for (c, name) in tc.column_names.iter().enumerate().skip(1).filter(|(c, _)| *c != xi) {
        let base = name.strip_suffix(" + sd").or_else(|| name.strip_suffix(" - sd"));
        if !(if base.is_some() { show.sd } else { show.mean }) || base == Some(x) { continue; }
        let label = match base { Some(b) => format!("[{b}] ± SD"), None => format!("[{name}] mean") };
        let s = Series::line(label, pts(&tc.rows, c)).styled(slot(base.unwrap_or(name)), base.is_some() as u8);
        out.push(if base.is_some() { s } else { Series { width: 2.5, ..s } });
    }
    out
}

/// The Graph options on `series`: line widths scale with Line width (2 is the default), and a species' picked
/// colour (keyed by its name, as on the Plotting tab) colours its runs, band and mean. Returns one colour row per species.
pub(crate) fn style(series: &mut [Series], p: &crate::project::Project) -> Vec<Series> {
    let mut rows: Vec<Series> = vec![];
    for s in series {
        let name = variable(s).to_string();
        let c = p.colors.get(&name).map(|c| egui::Color32::from_rgb(c[0], c[1], c[2]));
        // a run is "[A]", faint as in `series`
        if let Some(c) = c { s.rgb = Some(if s.name.ends_with(']') { c.gamma_multiply(0.35) } else { c }); }
        // a species' own width and dash (Graph options, Lines) apply to its runs and mean; the sd band keeps its dash
        let own = p.line_styles.get(&name).copied().unwrap_or_default();
        s.width *= own.width.unwrap_or(p.line_width) / 2.0;
        if let Some(d) = own.dash && !s.name.ends_with(" SD") { s.dash = d; }
        if !rows.iter().any(|r| r.name == name) { rows.push(Series { rgb: c, ..Series::line(name, vec![]).styled(s.color.unwrap_or(0), 0) }); }
    }
    rows
}

pub(crate) fn variable(s: &Series) -> &str {
    s.name.strip_prefix('[').and_then(|name| name.rsplit_once(']')).map_or(&s.name, |(name, _)| name)
}

impl Settings {
    pub(crate) fn controls(&mut self, ui: &mut egui::Ui, running: bool, last_seed: Option<u64>) {
        // two rows, so the fields fit the control panel
        ui.horizontal(|ui| {
            for (v, label, id) in [(&mut self.start, "Start time", "ssa_start"), (&mut self.end, "End time", "ssa_end"), (&mut self.points, "Points", "ssa_points")] {
                ui.add_enabled(!running, TextInput::new(v).label(label).desired_width(70.0).id_salt(id));
            }
        });
        ui.horizontal(|ui| {
            ui.add_enabled(!running, TextInput::new(&mut self.runs).label("Repeats").desired_width(70.0).id_salt("ssa_runs"));
            if !self.random {
                ui.add_enabled(!running, TextInput::new(&mut self.seed).label("Seed").desired_width(90.0).id_salt("ssa_seed"))
                    .on_hover_text("Same seed, same runs. Run i of an ensemble uses seed + i.");
            }
        });
        ui.add(Checkbox::new(&mut self.fixed_grid, "Fixed grid"))
            .on_hover_text("On: every run on the Points grid. Off: each run at its own reaction events, as a staircase (no mean or SD).");
        if ui.add(Checkbox::new(&mut self.random, "Random seed")).changed() && !self.random && self.seed.trim().is_empty() {
            // start from the last run's seed, so unticking reproduces what is on screen
            self.seed = last_seed.unwrap_or(0).to_string();
        }
        ui.add(Checkbox::new(&mut self.traces, "Show individual trajectories"))
            .on_hover_text(format!("Each run thin and faint under the mean (the first {TRACES})"));
        // runs at their own reaction events share no time points: nothing to average
        for (v, label) in [(&mut self.show_mean, "Show mean"), (&mut self.show_sd, "Show +/- SD")] {
            let r = ui.add_enabled(self.fixed_grid, Checkbox::new(v, label));
            if !self.fixed_grid { r.on_disabled_hover_text("Needs Fixed grid"); }
        }
    }
}
