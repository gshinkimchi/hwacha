//! Projects as plain JSON files in the OS user data directory, app settings, bundled examples.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use web_time::{SystemTime, UNIX_EPOCH};

pub const STARTER: &str = include_str!("../assets/default.ant");

pub fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TimeCourseSettings {
    pub start: f64, pub end: f64, pub points: usize, pub reset: bool,
    /// the ODE integrator's settings (Time Course and Parameter Scan share them)
    pub solver: hwacha_engine::IntegratorSettings,
}
impl Default for TimeCourseSettings {
    fn default() -> Self { TimeCourseSettings { start: 0.0, end: 20.0, points: 200, reset: true, solver: Default::default() } }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ScanSettings {
    pub steady: bool, pub parameter: String, pub min: f64, pub max: f64, pub count: usize, pub log: bool,
    pub use_list: bool, pub list: String,
}
impl Default for ScanSettings {
    fn default() -> Self { ScanSettings { steady: false, parameter: String::new(), min: 0.1, max: 1.0, count: 5, log: false, use_list: false, list: String::new() } }
}

/// A slider: `name` is the engine setValue name (parameter id or `init([S])`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SliderState { pub name: String, pub label: String, pub value: f64, pub min: f64, pub max: f64, pub model_value: f64 }

/// The saved sliders without the ones that had a NaN or infinite value, which JSON holds as null.
fn sliders<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<SliderState>, D::Error> {
    Ok(Vec::<serde_json::Value>::deserialize(d)?.into_iter().filter_map(|s| serde_json::from_value(s).ok()).collect())
}

/// One measured data file over the plot: its name, `parse_data` output (null = missing), whether it is drawn, and its
/// marker (index into `workspaces::MARKERS`) and marker size (radius, points).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Dataset { pub file: String, pub data: serde_json::Value, pub shown: bool, pub marker: u8, pub size: f32 }
impl Default for Dataset {
    fn default() -> Self { Dataset { file: String::new(), data: serde_json::Value::Null, shown: true, marker: 0, size: 2.5 } }
}

/// One curve's own style in Graph options: None keeps the shared line width / the curve's usual dash.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LineStyle { pub width: Option<f32>, /** 0 solid, 1 dashed, 2 dotted */ pub dash: Option<u8> }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AxisTitle { pub text: String, pub size: f32 }
impl Default for AxisTitle {
    fn default() -> Self { Self { text: String::new(), size: 14.0 } }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub kind: String,
    pub when: u64,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<crate::sim::Outcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<RunSettings>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunSettings {
    pub time_course: TimeCourseSettings,
    #[serde(deserialize_with = "sliders")]
    pub sliders: Vec<SliderState>,
    pub selection: Vec<String>,
    pub x_axis: String,
    pub trajectory: Option<[String; 3]>,
    pub scan: Option<ScanSettings>,
    pub stochastic: Option<StochasticRunSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<String>,
    /// the steady-state solver settings of a Steady State run or steady-state scan
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steady_state: Option<hwacha_engine::SteadyStateSettings>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StochasticRunSettings { pub repeats: usize, pub fixed_grid: bool, pub seed: u64 }

impl HistoryEntry {
    pub fn summary(&self) -> String {
        let Some(s) = &self.settings else { return self.kind.clone() };
        let t = &s.time_course;
        if let Some(st) = &s.stochastic {
            format!("Stochastic, {}-{}, {} repeats, seed {}", t.start, t.end, st.repeats, st.seed)
        } else if self.kind == "Steady State" || s.scan.as_ref().is_some_and(|s| s.steady) {
            format!("{}, ODE", self.kind)
        } else {
            format!("{}, ODE, {}-{}, {} pts", self.kind, t.start, t.end, t.points)
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    pub id: String, pub name: String, pub created: u64, pub updated: u64, pub model: String,
    pub time_course: TimeCourseSettings, pub scan: ScanSettings,
    /// the steady-state solver's settings (Steady State and steady-state scans share them)
    pub steady_state: hwacha_engine::SteadyStateSettings,
    pub stochastic: crate::workspaces::stochastic::Settings,
    /// Plotted variables (UI names). An empty list uses the floating species and ODE states.
    pub selection: Vec<String>, pub x_axis: String,
    #[serde(deserialize_with = "sliders")]
    pub sliders: Vec<SliderState>, pub history: Vec<HistoryEntry>,
    /// Plotting tab style: line width (points) and colours the user picked, by series name
    pub line_width: f32, pub colors: std::collections::BTreeMap<String, [u8; 3]>,
    /// Plotting tab style: one curve's own width and dash, by series name (else `line_width`, and its usual dash)
    pub line_styles: std::collections::BTreeMap<String, LineStyle>,
    /// Graph options: hold the y axis at [y_min, y_max] instead of autoscaling (#31, #39)
    pub y_fixed: bool, pub y_min: f64, pub y_max: f64,
    /// Graph options: x and y titles. Blank text uses the plot's usual title.
    pub axis_titles: [AxisTitle; 2],
    /// Graph options: log10 x and y axes (values at or below 0 are not drawn)
    pub log_x: bool, pub log_y: bool,
    /// Graph options: draw the grid, and its opacity (1 = egui_plot's own look)
    pub grid: bool, pub grid_strength: f32,
    /// Graph options, with the grid on: its vertical (x) and horizontal (y) lines, and each axis's minor lines between numbered ticks
    pub grid_x: bool, pub grid_y: bool, pub grid_minor_x: bool, pub grid_minor_y: bool,
    /// Graph options: the x and y tick (major grid line) step on a linear axis; 0 = automatic
    pub tick_step: [f64; 2],
    /// Graph options: gradient a time-course scan's curves run through (index into `workspaces::SCAN_GRADIENTS`)
    pub scan_colors: usize,
    /// measured data drawn over the plot, one entry per file (Graph options, Data)
    pub datasets: Vec<Dataset>,
    /// before `datasets`: the one data file, (file name, `parse_data` output); read from old projects and moved
    /// into `datasets` when the project opens, never written
    #[serde(skip_serializing)]
    pub data: Option<(String, serde_json::Value)>,
    /// Consume the retired slider exclusion list when opening projects saved before sliders were opt-in.
    #[serde(rename = "no_slider", skip_serializing)]
    _legacy_no_slider: Option<serde::de::IgnoredAny>,
    /// Each workspace as the user left it (`Workspace::state`), at the top level under its name ("calibration"); absent = none
    #[serde(flatten)]
    pub workspaces: std::collections::BTreeMap<String, serde_json::Value>,
}
impl Default for Project {
    fn default() -> Self {
        Project { id: String::new(), name: String::new(), created: 0, updated: 0, model: STARTER.into(), time_course: Default::default(),
                  scan: Default::default(), steady_state: Default::default(), stochastic: Default::default(), selection: vec![], x_axis: "time".into(), sliders: vec![], history: vec![],
                  line_width: 2.0, colors: Default::default(), line_styles: Default::default(), y_fixed: false, y_min: 0.0, y_max: 1.0, axis_titles: Default::default(), log_x: false, log_y: false, grid: true, grid_strength: 1.0, grid_x: true, grid_y: true, grid_minor_x: true, grid_minor_y: true, tick_step: [0.0, 0.0], scan_colors: 0, datasets: vec![], data: None, _legacy_no_slider: None, workspaces: Default::default() }
    }
}
impl Project {
    /// Remove the slider at `i` and keep it off on reload; true if it was moved off its model value (the run is stale).
    pub fn remove_slider(&mut self, i: usize) -> bool {
        let s = self.sliders.remove(i);
        s.value != s.model_value
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum DarkTheme {
    #[default]
    Slate,
    Charcoal,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum LightTheme {
    #[default]
    Frost,
    Paper,
}

/// App-wide settings (not per project).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub light: bool, pub last_project: Option<String>, pub show_sliders: bool,
    pub dark_theme: DarkTheme,
    pub light_theme: LightTheme,
    /// Antimony editor font size (points); `auto_simulate`: picking an example also runs the current panel.
    pub editor_font: f32, pub auto_simulate: bool,
    /// Text View table font size (points).
    pub text_font: f32,
    /// Assistant output font size (points).
    pub ai_font: f32,
    /// Assistant conversation card height (points) the user dragged it to; 0 = automatic.
    pub chat_height: f32,
    /// Splitter positions: each resizable panel's size (points) by panel id ("cal_left"); absent = the panel's default.
    pub splitters: std::collections::BTreeMap<String, f32>,
    /// Graph options background for 2D/3D plots and exports. Same setting previously edited in Preferences.
    pub plot_bg: Option<[u8; 3]>,
    /// Error and status messages in the bottom-left corner instead of the bottom-right.
    pub messages_left: bool,
}
impl Default for Settings {
    fn default() -> Self { Settings { light: false, dark_theme: DarkTheme::default(), light_theme: LightTheme::default(), last_project: None, show_sliders: false, editor_font: 13.0, auto_simulate: false, text_font: 13.0, ai_font: 16.0, chat_height: 0.0, splitters: Default::default(), plot_bg: None, messages_left: false } }
}

/// Summary row for the start screen.
#[derive(Clone, Debug)]
pub struct Listed { pub id: String, pub name: String, pub created: u64, pub updated: u64 }

#[derive(Clone)]
pub struct Store { root: PathBuf }

impl Store {
    /// `root` defaults to the OS data dir (macOS `~/Library/Application Support/Hwacha`).
    pub fn new(root: Option<PathBuf>) -> Store {
        let root = root.or_else(|| directories::ProjectDirs::from("", "", "Hwacha").map(|d| d.data_dir().to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("Hwacha"));
        Store { root }
    }
    fn dir(&self) -> PathBuf { self.root.join("projects") }
    /// Where saved assistant chats live.
    pub fn chats_dir(&self) -> PathBuf { self.root.join("chats") }
    fn path(&self, id: &str) -> PathBuf { self.dir().join(format!("{id}.json")) }
    /// User example models (#42): model files dropped here join the bundled examples, under "User".
    pub fn examples_dir(&self) -> PathBuf { self.root.join("examples") }
    /// Bundled examples, then the user's (sorted by name).
    pub fn examples(&self) -> Vec<Example> {
        let mut user: Vec<Example> = std::fs::read_dir(self.examples_dir()).into_iter().flatten().flatten().map(|e| e.path())
            .filter(|p| p.extension().and_then(|x| x.to_str()).is_some_and(|x| MODEL_EXT.contains(&x.to_lowercase().as_str())))
            .filter_map(|p| Some(Example { name: format_name(p.file_name()?.to_str()?), text: "", preset: None, x_axis: None, path: Some(p) }))
            .collect();
        user.sort_by(|a, b| a.name.cmp(&b.name));
        let mut v = examples();
        v.append(&mut user);
        v
    }
    /// Save `text` as a user example named `base` (or `base 2`, ...); returns the file written.
    pub fn add_example(&self, base: &str, text: &str) -> std::io::Result<PathBuf> {
        let (dir, base) = (self.examples_dir(), base.replace(['/', '\\', ':'], "-"));
        let path = (1..).map(|i| dir.join(if i == 1 { format!("{base}.ant") } else { format!("{base} {i}.ant") })).find(|p| !p.exists()).unwrap();
        write_atomic(&path, text.as_bytes())?;
        Ok(path)
    }

    pub fn settings(&self) -> Settings {
        std::fs::read(self.root.join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    pub fn save_settings(&self, s: &Settings) -> std::io::Result<()> {
        write_atomic(&self.root.join("settings.json"), &serde_json::to_vec_pretty(s)?)
    }

    pub fn list(&self) -> Vec<Listed> {
        let mut v: Vec<Listed> = std::fs::read_dir(self.dir()).into_iter().flatten().flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| Some(e.path().file_stem()?.to_str()?.to_string())).filter(|id| !id.starts_with('.'))
            .map(|id| match self.load(&id) {
                Ok(p) => Listed { id, name: p.name, created: p.created, updated: p.updated },
                // a damaged file stays in sight: opening it gives the reason
                Err(_) => Listed { name: format!("Unreadable project {id}"), id, created: 0, updated: 0 },
            }).collect();
        v.sort_by(|a, b| b.updated.cmp(&a.updated));
        v
    }
    pub fn load(&self, id: &str) -> Result<Project, String> {
        if !crate::bridge_actions::valid_project_id(id) { return Err(format!("'{id}' is not a project id.")); }
        let b = std::fs::read(self.path(id)).map_err(|e| format!("{}: {e}", self.path(id).display()))?;
        let p: Project = serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", self.path(id).display()))?;
        Ok(Project { id: id.into(), ..p }) // the file name is the id: a copied file is its own project
    }
    pub fn save(&self, p: &Project) -> Result<(), String> {
        let b = serde_json::to_vec(p).map_err(|e| e.to_string())?;
        write_atomic(&self.path(&p.id), &b).map_err(|e| e.to_string())
    }
    pub fn delete(&self, id: &str) -> Result<(), String> { std::fs::remove_file(self.path(id)).map_err(|e| e.to_string()) }

    /// A new project named `base`, or `base 2`, `base 3`, ... if taken.
    pub fn create(&self, base: &str, model: &str) -> Result<Project, String> {
        self.create_with(base, model, |_| {}, || false)
    }

    pub(crate) fn create_with(
        &self, base: &str, model: &str, setup: impl FnOnce(&mut Project), cancelled: impl FnOnce() -> bool,
    ) -> Result<Project, String> {
        // Bridge and UI creation share the name and id allocation in the same store.
        static CREATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _create = CREATE.lock().map_err(|_| "Project creation was interrupted.")?;
        let names: Vec<String> = self.list().into_iter().map(|l| l.name).collect();
        if cancelled() { return Err("Cancelled.".into()); }
        let name = (1..).map(|i| if i == 1 { base.to_string() } else { format!("{base} {i}") }).find(|n| !names.contains(n)).unwrap();
        let t = now();
        let mut id = format!("{}", SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0));
        while self.path(&id).exists() { id.push('x'); }
        let mut p = Project { id, name, created: t, updated: t, model: model.into(), ..Default::default() };
        setup(&mut p);
        self.save(&p)?;
        Ok(p)
    }
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(path.parent().unwrap())?;
    // its own temporary file: the app and `hwacha mcp` may save the same project at once
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let tmp = path.with_extension(format!("{}-{}.tmp", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, path)).inspect_err(|_| { let _ = std::fs::remove_file(&tmp); })
}

/// Example: display name, text, time-course preset (start, end, points), x axis; `path` = a user example, read when loaded.
pub struct Example { pub name: String, pub text: &'static str, pub preset: Option<(f64, f64, usize)>, pub x_axis: Option<&'static str>, pub path: Option<PathBuf> }
impl Example {
    /// The model as Antimony: the bundled text, or the user's file (SBML converted).
    pub fn model(&self) -> Result<String, String> {
        let Some(p) = &self.path else { return Ok(self.text.into()) };
        let text = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
        if is_sbml(p) { hwacha_sbml_import::sbml_to_antimony(&text).map(|i| i.antimony) } else { Ok(text) }
    }
}
/// The model files Hwacha opens.
pub const MODEL_EXT: [&str; 5] = ["ant", "antimony", "txt", "xml", "sbml"];
/// Is this file SBML by its name (`.xml`, `.sbml`, any case)? The others are Antimony.
pub fn is_sbml(p: &Path) -> bool { p.extension().is_some_and(|e| e.eq_ignore_ascii_case("xml") || e.eq_ignore_ascii_case("sbml")) }

macro_rules! ex { ($f:literal) => { ($f, include_str!(concat!("../assets/examples/", $f))) } }
const FILES: &[(&str, &str)] = &[
    ex!("BIOMD0000000010.ant"), ex!("BIOMD0000000042.ant"), ex!("BIOMD0000000833.ant"),
    ex!("Schokker2013-Salmonella-Immune-Response.ant"),
    ex!("Two-Tank-Model.ant"), ex!("default-model.ant"), ex!("enzyme-catalyzed-three-step-pathway.txt"),
    ex!("example-big-model.ant"), ex!("example-large-model.txt"), ex!("feedback-oscillator-model.txt"),
    ex!("five-step-closed-mass-action-pathway.ant"), ex!("five-step-mass-action-pathway.ant"),
    ex!("jana-wolf-glycolytic-model.txt"), ex!("lorenz-attractor-phase-plot.ant"), ex!("lorenz-attractor.txt"),
    ex!("metadata-demo.ant"), ex!("model-1.ant"), ex!("model-2.ant"), ex!("model-3.ant"), ex!("phosphorylation.ant"),
    ex!("relaxation-oscillator-from-heinrich-1997-review.txt"), ex!("simple-bistable-model.txt"), ex!("simple-output-demo.ant"),
    ex!("simple-three-step-pathway.txt"), ex!("smallest-bistable-model-by-thomas-wilhelm.txt"),
    ex!("smallest-hopf-model-by-wilhelm-and-heinrich.txt"), ex!("tau-doyle-integral-controller.txt"),
    ex!("three-step-reversible-mass-action-pathway.ant"), ex!("twenty-step-mass-action-pathway.txt"),
    ex!("two-moiety-converved-cycle-model.txt"),
];
/// Presets from the React app's `examplePresets`.
const PRESETS: &[(&str, f64, f64, usize, Option<&str>)] = &[
    ("enzyme-catalyzed-three-step-pathway", 0.0, 20.0, 200, None), ("example-large-model", 0.0, 20.0, 200, None),
    ("feedback-oscillator-model", 0.0, 20.0, 200, None), ("jana-wolf-glycolytic-model", 0.0, 5.0, 500, None),
    ("lorenz-attractor", 0.0, 20.0, 2000, Some("u")), ("relaxation-oscillator-from-heinrich-1997-review", 0.0, 10.0, 200, None),
    ("simple-bistable-model", 0.0, 10.0, 200, None), ("smallest-bistable-model-by-thomas-wilhelm", 0.0, 15.0, 100, None),
    ("smallest-hopf-model-by-wilhelm-and-heinrich", 0.0, 50.0, 500, None), ("tau-doyle-integral-controller", 0.0, 100.0, 500, None),
    ("twenty-step-mass-action-pathway", 0.0, 60.0, 200, None), ("two-moiety-converved-cycle-model", 0.0, 7.0, 100, None),
    ("three-step-reversible-mass-action-pathway", 0.0, 40.0, 100, None), ("example-big-model", 0.0, 20.0, 400, None),
    ("lorenz-attractor-phase-plot", 0.0, 40.0, 2500, Some("u")), ("metadata-demo", 0.0, 20.0, 200, None),
];

/// "jana-wolf-glycolytic-model.txt" -> "Jana Wolf Glycolytic Model" (React `formatName`).
pub fn format_name(file: &str) -> String {
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    stem.split('-').map(|w| { let mut c = w.chars(); c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default() })
        .collect::<Vec<String>>().join(" ")
}

pub fn examples() -> Vec<Example> {
    FILES.iter().map(|(f, text)| {
        let stem = f.split('.').next().unwrap();
        let p = PRESETS.iter().find(|p| p.0 == stem);
        Example { name: format_name(f), text, preset: p.map(|p| (p.1, p.2, p.3)), x_axis: p.and_then(|p| p.4), path: None }
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_round_trip() {
        let dir = std::env::temp_dir().join(format!("hwacha-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = Store::new(Some(dir.clone()));
        let mut a = s.create("Starter Project", "A -> B; k*A; k = 1; A = 1").unwrap();
        let b = s.create("Starter Project", "x = 1").unwrap();
        assert_eq!(b.name, "Starter Project 2");
        a.time_course.end = 42.0;
        a.stochastic.restore(&TimeCourseSettings { end: 8.0, points: 41, ..Default::default() },
            &StochasticRunSettings { repeats: 12, fixed_grid: false, seed: u64::MAX });
        a.selection = vec!["A".into()];
        a.sliders.push(SliderState { name: "k".into(), label: "k".into(), value: 2.0, min: 0.1, max: 10.0, model_value: 1.0 });
        s.save(&a).unwrap();
        let back = s.load(&a.id).unwrap();
        assert_eq!((back.model.as_str(), back.time_course.end, back.selection.clone()), (a.model.as_str(), 42.0, a.selection.clone()));
        assert_eq!(back.sliders, a.sliders);
        let (time, ssa) = back.stochastic.run_settings().unwrap();
        assert_eq!((time.end, time.points, ssa.repeats, ssa.fixed_grid, ssa.seed), (8.0, 41, 12, false, u64::MAX));
        assert_eq!(s.list().len(), 2);
        s.delete(&b.id).unwrap();
        assert_eq!(s.list().len(), 1);
        // settings written before the font and auto-simulate options existed get their defaults
        assert_eq!(serde_json::from_str::<Settings>(r#"{"light":true,"hide_sliders":true}"#).unwrap().editor_font, 13.0);
        assert_eq!(serde_json::from_str::<Settings>(r#"{"editor_font":17.0}"#).unwrap().text_font, 13.0);
        let old: Settings = serde_json::from_str(r#"{"light":true,"editor_font":17.0}"#).unwrap();
        assert_eq!((old.light, old.dark_theme, old.light_theme), (true, DarkTheme::Slate, LightTheme::Frost));
        assert_eq!(old.ai_font, 16.0);
        let set = Settings { light: true, dark_theme: DarkTheme::Charcoal, light_theme: LightTheme::Paper, last_project: Some(a.id.clone()), editor_font: 17.0, ai_font: 21.0, auto_simulate: true, ..Default::default() };
        s.save_settings(&set).unwrap();
        assert_eq!(s.settings(), set);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// JSON has no NaN: a run with one (ln(0) at t = 0, the control coefficients of a species at 0) is saved as null.
    /// The project must still open, with the gaps where they were.
    #[test]
    fn project_with_nan_results_opens() {
        let dir = std::env::temp_dir().join(format!("hwacha-nan-{}", std::process::id()));
        let s = Store::new(Some(dir.clone()));
        let mut p = s.create("NaN", STARTER).unwrap();
        let table = crate::sim::Table { columns: vec!["time".into(), "r".into()], rows: vec![vec![0.0, f64::NEG_INFINITY], vec![1.0, 2.0]] };
        let mut session = hwacha_engine::Session::default();
        session.load_model(Some("J: A -> B; k*A; A = 1; k = 1")).unwrap();
        let mut steady = session.steady_state(None, &Default::default()).unwrap();
        (steady.value, steady.concentrations[1].value, steady.eigen_values[0].1) = (f64::NAN, f64::INFINITY, f64::NAN);
        assert!(steady.elasticities.values[0][0].is_nan());
        for o in [crate::sim::Outcome::TimeCourse(table), crate::sim::Outcome::Steady(steady)] {
            p.history.push(serde_json::from_value(serde_json::json!({"when": 0, "kind": o.kind(), "model": STARTER})).unwrap());
            p.history.last_mut().unwrap().result = Some(o);
        }
        s.save(&p).unwrap();
        let back = s.load(&p.id).unwrap();
        let (Some(crate::sim::Outcome::TimeCourse(t)), Some(crate::sim::Outcome::Steady(st))) = (&back.history[0].result, &back.history[1].result) else { panic!() };
        assert!(t.rows[0][1].is_nan() && t.rows[1] == [1.0, 2.0]);
        assert!(st.elasticities.values[0][0].is_nan() && st.value.is_nan() && st.concentrations[1].value.is_nan() && st.eigen_values[0].1.is_nan());
        assert!(st.concentrations[0].value.is_finite() && st.eigen_values[0].0.is_finite());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The start screen shows every project file: a damaged one is listed (opening it says why), and a copy made in
    /// Finder is its own project, not a second row for the original.
    #[test]
    fn damaged_and_copied_projects_are_listed() {
        let dir = std::env::temp_dir().join(format!("hwacha-dmg-{}", std::process::id()));
        let s = Store::new(Some(dir.clone()));
        let p = s.create("P", STARTER).unwrap();
        std::fs::copy(s.path(&p.id), s.path("copy")).unwrap();
        std::fs::write(s.path("bad"), b"{\"id\":").unwrap();
        s.save_settings(&Settings::default()).unwrap();
        let mut ids: Vec<_> = s.list().into_iter().map(|l| l.id).collect();
        ids.sort();
        assert_eq!(ids, [p.id.as_str(), "bad", "copy"]);
        assert!(s.load("bad").is_err());
        assert!(s.load("../settings").is_err(), "only files in projects/ are projects");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The app's autosave and `hwacha mcp` save_project may write one project at the same time.
    #[test]
    fn concurrent_saves_leave_a_whole_file() {
        let dir = std::env::temp_dir().join(format!("hwacha-race-{}", std::process::id()));
        let s = Store::new(Some(dir.clone()));
        let p = s.create("P", STARTER).unwrap();
        std::thread::scope(|t| for n in [10, 400_000] {
            let (s, mut p) = (s.clone(), p.clone());
            t.spawn(move || for _ in 0..100 { p.model = "x".repeat(n); s.save(&p).unwrap(); s.load(&p.id).unwrap(); });
        });
        assert_eq!(std::fs::read_dir(s.dir()).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Workspace blocks sit at the top level under the workspace's name, as "calibration" always has.
    #[test]
    fn workspace_blocks_by_name() {
        let p: Project = serde_json::from_str(r#"{"id":"a","calibration":{"seed":"7"}}"#).unwrap();
        assert_eq!(p.workspaces["calibration"]["seed"], "7");
        assert_eq!(serde_json::to_value(&p).unwrap()["calibration"]["seed"], "7");
    }

    #[test]
    fn remove_all_sliders() {
        let sl = |n: &str, v| SliderState { name: n.into(), label: n.into(), value: v, min: 0.1, max: 10.0, model_value: 1.0 };
        let mut p: Project = serde_json::from_str(r#"{"no_slider":["a"]}"#).unwrap();
        p.sliders = vec![sl("a", 1.0), sl("b", 2.0)];
        let mut moved = false;
        while !p.sliders.is_empty() { moved |= p.remove_slider(0); }
        assert!(moved);
        assert!(p.sliders.is_empty());
        assert!(serde_json::to_value(&p).unwrap().get("no_slider").is_none());
    }

    /// #42: files in the user examples folder are listed after the bundled ones and load from disk.
    #[test]
    fn user_examples() {
        let dir = std::env::temp_dir().join(format!("hwacha-ex-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = Store::new(Some(dir.clone()));
        assert_eq!(s.examples().len(), examples().len());
        let p = s.add_example("my-class-model", "A -> B; k*A; k = 1; A = 1").unwrap();
        assert_eq!(s.add_example("my-class-model", "x = 1").unwrap().file_name().unwrap(), "my-class-model 2.ant");
        std::fs::write(s.examples_dir().join("notes.md"), "not a model").unwrap();
        let ex = s.examples();
        assert_eq!(ex.len(), examples().len() + 2);
        let u = ex.iter().find(|e| e.path.as_ref() == Some(&p)).unwrap();
        assert_eq!((u.name.as_str(), u.model().unwrap().as_str()), ("My Class Model", "A -> B; k*A; k = 1; A = 1"));
        std::fs::remove_file(&p).unwrap();
        assert_eq!(s.examples().len(), examples().len() + 1);
        std::fs::write(s.examples_dir().join("UPPER.XML"), r#"<sbml xmlns="http://www.sbml.org/sbml/level3/version2/core" level="3" version="2"><model id="m"/></sbml>"#).unwrap();
        assert!(!s.examples().iter().find(|e| e.name == "UPPER").unwrap().model().unwrap().contains("<sbml"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn examples_have_names_and_presets() {
        let ex = examples();
        assert_eq!(ex.len(), 30);
        let jw = ex.iter().find(|e| e.name == "Jana Wolf Glycolytic Model").unwrap();
        assert_eq!(jw.preset, Some((0.0, 5.0, 500)));
        // names fit the Examples menu and drop-down (#6)
        assert!(ex.iter().any(|e| e.name == "Schokker2013 Salmonella Immune Response"));
        for e in &ex { assert!(e.name.len() <= 48, "{} is too long for the menu", e.name); }
    }

    #[test]
    fn every_example_loads_and_simulates() {
        for e in examples() {
            let mut rr = hwacha_engine::load(e.text).unwrap_or_else(|err| panic!("{}: {err:?}", e.name));
            (rr.start, rr.end, rr.points) = e.preset.unwrap_or((0.0, 10.0, 100));
            let n = rr.simulate().unwrap_or_else(|err| panic!("{}: {err:?}", e.name)).data.len();
            assert!(n > 0, "{}", e.name);
        }
    }
}
