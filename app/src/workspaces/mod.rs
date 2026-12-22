//! Workspaces: analyses beside the built-in ones (Bifurcation, Calibrate, Validate, Pathway, Interaction).
//!
//! The window keeps Iridium's left-to-right workflow for every analysis: control panel, Model
//! editor, output. A workspace is picked on the toolbar; its
//! [`Workspace::controls`] draw in the left control panel and its [`Workspace::output`] in its
//! tab on the right. Both share the workspace's one state, and `controls` runs first each frame.
//!
//! Adding one takes two lines outside your own file:
//! 1. `app/src/workspaces/<name>.rs` with a type implementing [`Workspace`], plus
//!    `mod <name>;` and one `Box::new(..)` line in [`registered`] below.
//! 2. If it calls a feature crate: one dependency line in `app/Cargo.toml` and one
//!    `<crate>::handlers()` line in `app/src/registry.rs::build()`.
//!
//! [`AppCtx`] is all a workspace sees of the app: the model text, model proposals (shown to the
//! user as a diff to apply, never applied silently), background engine jobs, the theme,
//! error toasts, and [`plot`] for charts that match the Results plot.
//!
//! ```no_run
//! use hwacha::workspaces::{AppCtx, Job, Series, Workspace, plot};
//! use hwacha_engine::serde_json::json;
//!
//! #[derive(Default)]
//! struct Decay { job: Option<Job>, points: Vec<[f64; 2]> }
//!
//! impl Workspace for Decay {
//!     fn name(&self) -> &'static str { "decay" }
//!     fn tab_label(&self) -> &str { "Decay" }
//!     fn controls(&mut self, ui: &mut egui::Ui, ctx: &mut AppCtx) {
//!         if ui.button("Run").clicked() {
//!             self.job = Some(ctx.spawn("model.info", json!({})));   // engine call on a thread
//!         }
//!         if let Some(job) = &mut self.job {
//!             for p in job.progress.try_iter() { ui.label(p.to_string()); }
//!             if ui.button("Stop").clicked() { job.cancel(); }
//!             match job.take() {
//!                 Some(Ok(v)) => { ui.label(format!("Done: {v}")); self.job = None; }
//!                 Some(Err(e)) => { ctx.error(e); self.job = None; }   // engine text, verbatim
//!                 None => { ui.spinner(); }
//!             }
//!         }
//!         if ui.button("Add a comment").clicked() {
//!             let text = format!("{}\n// reviewed\n", ctx.antimony());
//!             ctx.propose_model("Add a review comment", text);        // user sees a diff first
//!         }
//!     }
//!     fn output(&mut self, ui: &mut egui::Ui, _ctx: &mut AppCtx) {
//!         plot(ui, "decay_plot", "time", "S1", &[Series::line("S1", self.points.clone())]);
//!     }
//! }
//! ```
#[cfg(feature = "assistant")]
pub(crate) mod ai;
mod annotate;
mod bifurcation;
mod bridge;
mod calibration;
mod floating_legend;
mod interaction;
mod pathway;
pub mod stochastic;
pub(crate) mod validation;
use crate::jobs::Runner;
pub use crate::jobs::Job;
use elegance::{BadgeTone, Theme, Toast};
use hwacha_engine::serde_json::Value;

/// One analysis: settings in the control panel on the left, output in its tab on the right.
pub trait Workspace {
    /// Stable id (persisted layout, tests). Lowercase, no spaces.
    fn name(&self) -> &'static str;
    /// Text on the toolbar entry and the output tab.
    fn tab_label(&self) -> &str;
    /// Settings and run controls, in the left control panel (drawn first each frame: poll jobs here).
    fn controls(&mut self, ui: &mut egui::Ui, ctx: &mut AppCtx);
    /// Plot or report, in the workspace's output tab on the right.
    fn output(&mut self, ui: &mut egui::Ui, ctx: &mut AppCtx);
    /// A workspace that needs the width (Pathway, Calibrate): no control panel, `controls` draw as a bar
    /// on top of the output, and the output takes most of the window beside a narrow Model pane.
    fn wide(&self) -> bool { false }
    /// What the workspace would send to the engine now, as JSON (tests).
    fn request(&self) -> Option<Value> { None }
    /// What the workspace keeps in the project file; None = nothing.
    fn state(&self) -> Option<Value> { None }
    /// Start a bridge operation. A pending result is collected on subsequent frames.
    #[doc(hidden)]
    fn bridge_start(&mut self, _ctx: &mut AppCtx, action: &str, _args: &Value) -> Result<Option<Value>, String> {
        Err(format!("Unknown bridge action {action:?}."))
    }
    #[doc(hidden)]
    fn bridge_poll(&mut self, _ctx: &mut AppCtx, _progress: &mut dyn FnMut(Value)) -> Option<Result<Value, String>> { None }
    #[doc(hidden)]
    fn bridge_cancel(&mut self) {}
    /// Back to the state an opened project saved; None: the project has none (start fresh).
    fn restore(&mut self, _state: Option<&Value>) {}
    /// Another model took the place of this one (an example, a run from History): drop the old one's results.
    fn clear_results(&mut self) {}
    /// It has a Run button for ⌘↵ (which goes through [`crate::jobs::run_clicked`]).
    fn can_run(&self) -> bool { true }
    /// A run that [`Workspace::stop`] can end is going, also while the workspace is out of view.
    fn running(&mut self) -> bool { false }
    /// End that run (⌘.).
    fn stop(&mut self) { self.bridge_cancel(); }
}

/// Every workspace the app shows, in toolbar and tab order. One line per workspace.
pub fn registered() -> Vec<Box<dyn Workspace>> {
    vec![
        Box::new(bifurcation::Bifurcation::default()),
        Box::new(calibration::Calibrate::default()),
        Box::new(validation::Validate::default()),
        Box::new(pathway::Pathway::default()),
        Box::new(interaction::Interaction::default()),
        Box::new(annotate::Annotate::default()),
    ]
}

/// A model text a workspace wants to put in the editor; the user applies or discards it.
#[derive(Clone, Debug)]
pub struct Proposal { pub title: String, pub text: String }

pub(crate) enum ModelEdit {
    Replace(String),
    Undo,
    Redo,
}

/// The app, as a workspace sees it.
pub struct AppCtx<'a> {
    pub(crate) antimony: &'a str,
    pub(crate) theme: &'a Theme,
    pub(crate) proposal: &'a mut Option<Proposal>,
    pub(crate) runner: &'a Runner,
    /// The Time Course panel's request (variables with the X Axis one, slider values).
    pub(crate) time_course: hwacha_engine::TimeCourseRequest,
    /// Metadata from the currently loaded model, when the editor text is valid.
    pub(crate) model_info: Option<&'a hwacha_engine::ModelInfo>,
    /// The project's Graph options, available to workspace plots.
    pub(crate) graph: Option<&'a mut crate::project::Project>,
    pub(crate) graph_settings: Option<(&'a mut crate::project::Settings, &'a mut std::collections::HashMap<String, crate::app::NumField>)>,
    /// Set by [`AppCtx::edit_model`]: bring the Model editor to the front after this frame.
    pub(crate) edit_model: bool,
    /// Apply an explicit annotation action through the Model editor's history.
    pub(crate) model_edit: Option<ModelEdit>,
    pub(crate) editor_history: (bool, bool),
    pub(crate) export_sbml: bool,
}

impl AppCtx<'_> {
    /// The current Antimony text in the editor.
    pub fn antimony(&self) -> &str { self.antimony }
    /// Offer `text` as the new model. Shown as a diff; replaces any earlier pending proposal.
    pub fn propose_model(&mut self, title: impl Into<String>, text: impl Into<String>) {
        *self.proposal = Some(Proposal { title: title.into(), text: text.into() });
    }
    /// Run registry feature `name` on a worker thread with the current model loaded.
    pub fn spawn(&self, name: &str, payload: Value) -> Job<Value> { self.runner.call(self.antimony, name, payload) }
    pub fn theme(&self) -> &Theme { self.theme }
    /// Bring the Model editor to the front, focused.
    pub fn edit_model(&mut self) { self.edit_model = true; }
    pub(crate) fn bode_graph_options(&mut self, ui: &mut egui::Ui, series: &[Series]) {
        if let (Some(project), Some((settings, fields))) = (&mut self.graph, &mut self.graph_settings) {
            let before = settings.plot_bg;
            let _ = crate::panels::graph_options(ui, "bode", project, fields, settings, series, crate::panels::GraphKind::Bode);
            if settings.plot_bg != before {
                set_plot_bg(ui.ctx(), settings);
                ui.ctx().request_repaint();
            }
        }
    }
    /// An error toast that stays until dismissed; pass engine errors unchanged.
    pub fn error(&self, text: impl Into<String>) {
        Toast::new("Error").tone(BadgeTone::Danger).description(text).persistent().show(&self.runner.egui)
    }
}

/// One line above a result when the model text is no longer the one it was made from.
pub(crate) fn stale_note(ui: &mut egui::Ui, stale: bool, button: &str) {
    if !stale { return; }
    let color = Theme::current(ui.ctx()).palette.warning;
    ui.add(egui::Label::new(egui::RichText::new(format!("The model changed after this run. Press {button} to update.")).color(color)).truncate());
}

/// One plotted series for [`plot`].
#[derive(Clone, Debug)]
pub struct Series {
    pub name: String, pub points: Vec<[f64; 2]>, pub markers: bool,
    /// palette slot (None = position in the list); 0 solid, 1 dashed, 2 dotted
    pub color: Option<usize>, pub dash: u8,
    /// a colour the user picked (overrides the palette slot); line width in points
    pub rgb: Option<egui::Color32>, pub width: f32,
    /// one vertical bar `[from, to]` per point, drawn at its x (error bars, residual stems); empty or non-finite = none
    pub bars: Vec<[f64; 2]>,
    /// markers only: shape (index into [`MARKERS`]) and radius in points
    pub shape: u8, pub radius: f32,
}

/// Marker shapes for measured data, as Graph options names them.
pub const MARKERS: [(&str, egui_plot::MarkerShape); 6] = [("Circle", egui_plot::MarkerShape::Circle), ("Square", egui_plot::MarkerShape::Square),
    ("Diamond", egui_plot::MarkerShape::Diamond), ("Triangle", egui_plot::MarkerShape::Up), ("Cross", egui_plot::MarkerShape::Cross), ("Plus", egui_plot::MarkerShape::Plus)];

impl Series {
    pub fn line(name: impl Into<String>, points: Vec<[f64; 2]>) -> Series { Series { name: name.into(), points, markers: false, color: None, dash: 0, rgb: None, width: 2.0, bars: vec![], shape: 0, radius: 2.5 } }
    /// Points only, no line (measured data).
    pub fn markers(name: impl Into<String>, points: Vec<[f64; 2]>) -> Series { Series { markers: true, ..Series::line(name, points) } }
    /// Fixed colour slot and dash style, to group related curves (e.g. one colour per scan value).
    pub fn styled(mut self, color: usize, dash: u8) -> Series { (self.color, self.dash) = (Some(color), dash); self }

    pub(crate) fn apply_style(&mut self, project: &crate::project::Project) {
        self.width = project.line_width;
        if let Some(&[r, g, b]) = project.colors.get(&self.name) {
            self.rgb = Some(egui::Color32::from_rgb(r, g, b));
        }
        if let Some(style) = project.line_styles.get(&self.name) {
            self.width = style.width.unwrap_or(self.width);
            self.dash = style.dash.unwrap_or(self.dash);
        }
    }
}

/// The colour `s` is drawn in at list position `i`: the plot, the colour list and the data table all use this.
pub fn color_of(s: &Series, i: usize, dark: bool) -> egui::Color32 { s.rgb.unwrap_or_else(|| series_color(s.color.unwrap_or(i), dark)) }

/// Time-course scan gradients: first scan value at the first stop, last value at the last.
pub const SCAN_GRADIENTS: [(&str, &[u32]); 6] = [
    ("Blue → Red", &[0x2166AC, 0xD6604D]), ("Green → Red", &[0x1A9850, 0xD73027]), ("Blue → Green", &[0x2166AC, 0x1A9850]),
    ("Purple → Orange", &[0x762A83, 0xE08214]), ("Viridis", &[0x440154, 0x3B528B, 0x21918C, 0x5EC962, 0xFDE725]), ("Grayscale", &[0x404040, 0xD0D0D0]),
];

/// Colour of scan value `j` of `n` on gradient `g` (wraps past the last preset), interpolated in linear RGB.
pub fn scan_color(g: usize, j: usize, n: usize) -> egui::Color32 {
    let tab = SCAN_GRADIENTS[g % SCAN_GRADIENTS.len()].1;
    let c = |x: u32| egui::Rgba::from(egui::Color32::from_rgb((x >> 16) as u8, (x >> 8) as u8, x as u8));
    let t = j as f32 / (n.max(2) - 1) as f32 * (tab.len() - 1) as f32;
    let i = (t as usize).min(tab.len() - 2);
    (c(tab[i]) * (1.0 - (t - i as f32)) + c(tab[i + 1]) * (t - i as f32)).into()
}

/// Categorical series colours (Okabe-Ito first), readable on both elegance palettes; repeats after 12.
pub fn series_color(i: usize, dark: bool) -> egui::Color32 {
    const DARK: [u32; 12] = [0x56B4E9, 0xE69F00, 0x009E73, 0xF0E442, 0xCC79A7, 0xD55E00, 0x7FA6FF, 0xBBBBBB, 0x9EDC6B, 0xFF8FA3, 0x4FD1C5, 0xC9A2FF];
    const LIGHT: [u32; 12] = [0x0072B2, 0xD55E00, 0x009E73, 0xB8860B, 0xCC79A7, 0x8B4513, 0x4B5FC8, 0x555555, 0x4D8B1F, 0xC2185B, 0x00838F, 0x6A3FB5];
    let c = if dark { DARK } else { LIGHT }[i % 12];
    egui::Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

/// A line chart with legend (click an entry to hide it), drag to pan, scroll/pinch to zoom,
/// double-click to reset, and a hover readout of the nearest point.
pub fn plot(ui: &mut egui::Ui, id: &str, x_label: &str, y_label: &str, series: &[Series]) -> egui_plot::PlotResponse<()> {
    plot_y(ui, id, x_label, y_label, series, None, Some(Grid::default()), [false, false], [0.0, 0.0])
}

/// [`plot`] with the y axis held at `y_range` (no vertical pan or zoom); `None` autoscales it again.
/// Every "Reset view" button bumps one counter: each plot refits once when it sees a new value.
pub fn reset_all_views(ctx: &egui::Context) { ctx.data_mut(|d| *d.get_temp_mut_or(egui::Id::unique("plot_reset_gen"), 0u64) += 1); }

/// True once per Reset view press for the plot `id` (call before or inside its `show`).
pub fn refit(ctx: &egui::Context, id: &str) -> bool {
    ctx.data_mut(|d| {
        let g = d.get_temp::<u64>(egui::Id::unique("plot_reset_gen")).unwrap_or(0);
        g != std::mem::replace(d.get_temp_mut_or(egui::Id::unique((id, "reset_seen")), g), g)
    })
}

/// The "Reset view" button: fits every plot to its data again (as double-clicking one plot does).
pub fn reset_view_button(ui: &mut egui::Ui) {
    if ui.add(elegance::Button::icon_text(elegance::glyphs::REFRESH, "Reset view").outline()).on_hover_text("Fit every plot to its data again (or double-click a plot)").clicked() { reset_all_views(ui.ctx()); }
}

/// The plot background picked in Graph options, set from Settings; `None` uses the theme.
pub fn plot_bg(ctx: &egui::Context) -> Option<egui::Color32> {
    ctx.data(|d| d.get_temp::<PlotBackground>(egui::Id::unique("plot_bg"))).map(|(color, _, _)| color)
}
type PlotBackground = (egui::Color32, crate::project::DarkTheme, crate::project::LightTheme);

fn copy_plot_bg(from: &egui::Context, to: &egui::Context) {
    let id = egui::Id::unique("plot_bg");
    if let Some(bg) = from.data(|d| d.get_temp::<PlotBackground>(id)) {
        to.data_mut(|d| d.insert_temp(id, bg));
    }
}

pub(crate) fn set_plot_bg(ctx: &egui::Context, settings: &crate::project::Settings) {
    let id = egui::Id::unique("plot_bg");
    ctx.data_mut(|d| match settings.plot_bg {
        Some([r, g, b]) => {
            d.insert_temp(id, (egui::Color32::from_rgb(r, g, b), settings.dark_theme, settings.light_theme));
        }
        None => d.remove::<PlotBackground>(id),
    });
}
/// Palette and dark flag to draw a plot with: the light or dark theme's, whichever reads on the plot background.
/// The palette's `card` is the background itself.
pub fn plot_palette(ctx: &egui::Context) -> (elegance::Palette, bool) {
    let Some((bg, dark_theme, light_theme)) = ctx.data(|d| d.get_temp::<PlotBackground>(egui::Id::unique("plot_bg"))) else {
        return (Theme::current(ctx).palette, ctx.global_style().visuals.dark_mode);
    };
    let luminance = |color: egui::Color32| {
        let c = egui::Rgba::from(color);
        0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
    };
    let bg_luma = luminance(bg);
    let light = bg_luma > 0.179;
    let mut p = crate::app::theme_for(light, dark_theme, light_theme).palette;
    let text_luma = luminance(p.text);
    if (bg_luma.max(text_luma) + 0.05) / (bg_luma.min(text_luma) + 0.05) < 4.5 {
        p.text = if light { egui::Color32::BLACK } else { egui::Color32::WHITE };
    }
    p.card = bg;
    (p, !light)
}
/// True when plot colours should be the dark theme's.
pub fn plot_dark(ctx: &egui::Context) -> bool { plot_palette(ctx).1 }
/// Draw an egui_plot inside `f` on the plot background: axes, grid, legend and text switch to colours that read on it.
pub fn on_plot_bg<R>(ui: &mut egui::Ui, f: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let Some(bg) = plot_bg(ui.ctx()) else { return f(ui) };
    let (pal, dark) = plot_palette(ui.ctx());
    egui::Frame::NONE.fill(bg).show(ui, |ui| {
        let v = ui.visuals_mut();
        (v.dark_mode, v.extreme_bg_color, v.override_text_color, v.widgets.noninteractive.bg_stroke.color) = (dark, bg, Some(pal.text), pal.border);
        f(ui)
    }).inner
}

/// The plot grid: its opacity (Grid strength, 1 = full), its vertical (x) and horizontal (y) lines, and each axis's minor lines.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid { pub strength: f32, pub x: bool, pub y: bool, pub minor_x: bool, pub minor_y: bool }
impl Default for Grid { fn default() -> Self { Grid { strength: 1.0, x: true, y: true, minor_x: true, minor_y: true } } }
impl Grid {
    pub(crate) fn project(p: Option<&crate::project::Project>) -> Option<Self> {
        p.map_or(Some(Self::default()), |p| p.grid.then_some(Self {
            strength: p.grid_strength, x: p.grid_x, y: p.grid_y, minor_x: p.grid_minor_x, minor_y: p.grid_minor_y,
        }))
    }
}

/// An axis's grid marks: major lines at the numbered ticks, every `step` (the user's tick step; 0 = automatic) when
/// those are more than `label_px` apart (`label_px` being egui_plot's label spacing for the axis, so the numbers never
/// overlap), else the smallest 1, 2 or 5 x 10^n step at least `MIN_MAJOR_PX` apart; and with `minor`, lines between
/// two ticks on round values (see [`minor_parts`]), the same on x and y.
/// egui_plot fades a line, and hides its number, by its `step_size` in pixels, which would make y's minor lines
/// (squeezed between numbers 20 px apart) all but invisible. So step sizes here are what the drawing should be,
/// not the true spacing: every major line at least `MAJOR_PX` (as strong as Plot::grid_spacing lets it be,
/// numbered), every minor line `MINOR_PX` (faint, below both label spacings, never numbered). The tick
/// numbers' decimals come from the true major step, kept in `major` for [`tick_text`].
fn grid_spacer(minor: bool, step: f64, label_px: f64, major: std::sync::Arc<std::sync::atomic::AtomicU64>) -> impl Fn(egui_plot::GridInput) -> Vec<egui_plot::GridMark> {
    const MAJOR_PX: f64 = 61.0;
    const MINOR_PX: f64 = 19.0;
    const MIN_MAJOR_PX: f64 = 60.0;
    move |input: egui_plot::GridInput| {
        // base_step_size is Plot::grid_spacing's minimum (8 px) in plot units
        if !(input.base_step_size > 0.0) { return vec![]; }
        let px = 8.0 / input.base_step_size;
        let m = if step > 0.0 && step.is_finite() && step * px > label_px { step } else {
            let min = MIN_MAJOR_PX.max(label_px);
            // the smallest 1-2-5 step whose lines are more than `min` apart
            let decade = 10f64.powf((min / px).log10().floor());
            [1.0, 2.0, 5.0].into_iter().map(|k| k * decade).find(|m| m * px > min).unwrap_or(10.0 * decade)
        };
        major.store(m.to_bits(), std::sync::atomic::Ordering::Relaxed);
        let (lo, hi) = input.bounds;
        let marks = |step: f64, every: i64, px_as: f64| ((lo / step).ceil() as i64..=(hi / step).floor() as i64)
            .filter(move |i| every == 0 || i % every != 0).map(move |i| egui_plot::GridMark { value: i as f64 * step, step_size: px_as / px });
        let mut out: Vec<_> = marks(m, 0, MAJOR_PX.max(m * px)).collect();
        if minor && let Some(k) = minor_parts(m, px) {
            out.extend(marks(m / k as f64, k, MINOR_PX));
        }
        out
    }
}

/// How many parts to split a major `step` into for minor lines: the first of 5, 4, 2, 3 whose part is a round number
/// (1, 2, 2.5 or 5 x 10^n) at least 8 px wide (`px` points per unit): 1 -> 5 (0.2), 2 -> 4 (0.5), 5 -> 5, 3 -> 3.
fn minor_parts(step: f64, px: f64) -> Option<i64> {
    let round = |v: f64| { let r = v / 10f64.powf(v.log10().floor()); [1.0, 2.0, 2.5, 5.0, 10.0].iter().any(|c| (r - c).abs() < 1e-6) };
    [5i64, 4, 2, 3].into_iter().find(|&k| round(step / k as f64) && step / k as f64 * px >= 8.0)
}

/// A tick number with as many decimals as the axis's true major step (see [`grid_spacer`]); below 1e-3 with a step that
/// needs more than 4 decimals, the same digits as a power of ten (a model in M with nanomolar species).
fn tick_text(mark: egui_plot::GridMark, major: &std::sync::atomic::AtomicU64) -> String {
    tick_num(mark.value, f64::from_bits(major.load(std::sync::atomic::Ordering::Relaxed)))
}

/// [`tick_text`] for a value and its axis's step.
pub(crate) fn tick_num(v: f64, step: f64) -> String {
    // the fewest that write the step exactly: 0.1, 0.2, 0.5 -> 1, 0.25 -> 2, 2.5 -> 1, 2 -> 0
    let decimals = if step > 0.0 && step.is_finite() {
        (0..=300).find(|&d| { let x = step * 10f64.powi(d); x > 0.5 && (x - x.round()).abs() < 1e-6 * x }).unwrap_or(12) as usize
    } else { 0 };
    if decimals > 4 && v.abs() < step * 1e-3 { return "0".into(); }
    if decimals > 4 && v.abs() < 1e-3 { return format!("{v:.*e}", (decimals as i32 + (v.abs() * (1.0 + 1e-9)).log10().floor() as i32).max(0) as usize); }
    let decimals = decimals.min(15);
    egui::emath::format_with_decimals_in_range(v, decimals..=decimals)
}

/// A log10 axis's grid marks, in log10 units (what the plot draws): major lines at powers of 10 (every decade, or every
/// 2nd, 5th, 10th... when decades are closer than `label_px`), with `minor` the 2x to 9x lines inside a decade when
/// they fit (all of them, or only 2x and 5x). Step sizes are set for the drawing, as in [`grid_spacer`].
fn log_spacer(minor: bool, label_px: f64) -> impl Fn(egui_plot::GridInput) -> Vec<egui_plot::GridMark> {
    move |input: egui_plot::GridInput| {
        if !(input.base_step_size > 0.0) { return vec![]; }
        let px = 8.0 / input.base_step_size; // points per decade
        let every = [1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0].into_iter().find(|k| k * px > label_px).unwrap_or(100.0);
        let (lo, hi) = input.bounds;
        let mut out: Vec<_> = ((lo / every).ceil() as i64..=(hi / every).floor() as i64)
            .map(|i| egui_plot::GridMark { value: i as f64 * every, step_size: 61f64.max(every * px) / px }).collect();
        // the narrowest gap inside a decade is 9x to 10x; with all of them closer than 3 px, only 2x and 5x
        let inner: &[f64] = if every > 1.0 || !minor { &[] } else if px * (10f64 / 9.0).log10() >= 3.0 { &[2., 3., 4., 5., 6., 7., 8., 9.] }
            else if px * 2f64.log10() >= 8.0 { &[2., 5.] } else { &[] };
        for d in (lo.floor() as i64)..=(hi.ceil() as i64) {
            out.extend(inner.iter().map(|m| d as f64 + m.log10()).filter(|v| (lo..=hi).contains(v))
                .map(|value| egui_plot::GridMark { value, step_size: 19.0 / px }));
        }
        out
    }
}

/// A log axis tick: the value it stands for, 10^v (1, 10, 0.01, ... and 1e6, 1e-5 beyond).
fn log_tick_text(mark: egui_plot::GridMark) -> String {
    let v = mark.value.round() as i32;
    if (-4..=5).contains(&v) { num(10f64.powi(v)) } else { format!("1e{v}") }
}

/// `grid`: which grid lines and how strong; `None` hides it.
/// `log`: draw x / y on a log10 scale. The points are drawn at log10 of their values, values at or below 0 left out;
/// ticks and the hover readout give the real values. `y_range` stays in real values.
/// `step`: the x and y tick step on a linear axis, 0 = automatic (see [`grid_spacer`]).
pub fn plot_y(ui: &mut egui::Ui, id: &str, x_label: impl Into<egui::WidgetText>, y_label: impl Into<egui::WidgetText>, series: &[Series], y_range: Option<[f64; 2]>, grid: Option<Grid>,
              log: [bool; 2], step: [f64; 2]) -> egui_plot::PlotResponse<()> {
    on_plot_bg(ui, |ui| plot_y_on(ui, id, x_label.into(), y_label.into(), series, y_range, grid, log, step))
}
#[allow(clippy::too_many_arguments)]
fn plot_y_on(ui: &mut egui::Ui, id: &str, x_label: egui::WidgetText, y_label: egui::WidgetText, series: &[Series], y_range: Option<[f64; 2]>, grid: Option<Grid>,
             log: [bool; 2], step: [f64; 2]) -> egui_plot::PlotResponse<()> {
    let dark = ui.visuals().dark_mode;
    // to drawing space: log10 on a log axis (NaN at or below 0, then left out); `back` the other way, for the readout
    let to = |v: f64, k: usize| if !log[k] { v } else if v > 0.0 { v.log10() } else { f64::NAN };
    let back = |v: f64, k: usize| if log[k] { 10f64.powf(v) } else { v };
    let y_range = y_range.and_then(|[lo, hi]| { let r = [to(lo, 1), to(hi, 1)]; (r[0].is_finite() && r[1].is_finite()).then_some(r) });
    let key = egui::Id::unique((id, "y_fixed"));
    let was_fixed = ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or(key, false), y_range.is_some()));
    let free = y_range.is_none();
    // a pan or zoom turns egui_plot's autoscale off for good: new data (a run, a slider move) or Reset view fits again
    let data = { use std::hash::{Hash, Hasher}; let mut h = std::collections::hash_map::DefaultHasher::new();
        log.hash(&mut h);
        for s in series { s.name.hash(&mut h); for q in &s.points { q[0].to_bits().hash(&mut h); q[1].to_bits().hash(&mut h); } } h.finish() };
    let new_data = ui.data_mut(|d| data != std::mem::replace(d.get_temp_mut_or(egui::Id::unique((id, "data")), data), data));
    let fit = refit(ui.ctx(), id) | new_data | (free && was_fixed);
    let (xm, ym) = (std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)), std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)));
    let (xf, yf) = (xm.clone(), ym.clone());
    let mut legend = floating_legend::FloatingLegend::new(ui, id);
    let over_legend = legend.contains_pointer(ui);
    let r = egui_plot::Plot::new(id)
        .allow_drag([true, free]).allow_zoom([!over_legend, free && !over_legend]).allow_scroll(!over_legend)
        // ponytail: egui_plot 0.38 strokes grid lines at a fixed 1 px, so only opacity is adjustable
        .show_grid(grid.map_or([false, false], |g| [g.x, g.y]))
        // full strength (a major line) is half the text colour, then Grid strength; a minor line ~45% of a major
        .grid_color(ui.visuals().text_color().gamma_multiply(0.5 * grid.map_or(1.0, |g| g.strength)))
        .grid_spacing(8.0..=61.0)
        // egui_plot's label spacing: 60 px on x (labels are wide), 20 px on y
        .x_grid_spacer(move |i| if log[0] { log_spacer(grid.is_none_or(|g| g.minor_x), 60.0)(i) } else { grid_spacer(grid.is_none_or(|g| g.minor_x), step[0], 60.0, xm.clone())(i) })
        .y_grid_spacer(move |i| if log[1] { log_spacer(grid.is_none_or(|g| g.minor_y), 20.0)(i) } else { grid_spacer(grid.is_none_or(|g| g.minor_y), step[1], 20.0, ym.clone())(i) })
        .x_axis_formatter(move |m, _| if log[0] { log_tick_text(m) } else { tick_text(m, &xf) })
        .y_axis_formatter(move |m, _| if log[1] { log_tick_text(m) } else { tick_text(m, &yf) })
        .x_axis_label(x_label)
        .y_axis_label(y_label)
        .label_formatter(|h| match h {
            egui_plot::HoverPosition::NearDataPoint { plot_name, position, .. } =>
                Some(format!("{plot_name}\nx = {}\ny = {}", num(back(position.x, 0)), num(back(position.y, 1)))),
            _ => None,
        })
        .show(ui, |p| {
            if fit { p.set_auto_bounds([true, free]); }
            if let Some([lo, hi]) = y_range { p.set_plot_bounds_y(lo..=hi); }
            for (i, s) in series.iter().enumerate() {
                let c = color_of(s, i, dark);
                let pts: Vec<[f64; 2]> = s.points.iter().map(|q| [to(q[0], 0), to(q[1], 1)]).collect();
                // a point a log axis cannot show is left out; a line goes on through the next one it can
                let pts: egui_plot::PlotPoints = pts.into_iter().filter(|q| q[0].is_finite() && q[1].is_finite()).collect::<Vec<_>>().into();
                if s.markers {
                    legend.add(p, egui_plot::Points::new(s.name.clone(), pts).color(c).radius(s.radius).shape(MARKERS[s.shape as usize % MARKERS.len()].1));
                    // under the same name: the legend entry hides a point's bar with it, and the bars count in autoscale
                    for (q, b) in s.points.iter().zip(&s.bars) {
                        let (x, b) = (to(q[0], 0), [to(b[0], 1), to(b[1], 1)]);
                        if !(x.is_finite() && b[0].is_finite() && b[1].is_finite()) { continue; }
                        legend.add(p, egui_plot::Line::new(s.name.clone(), vec![[x, b[0]], [x, b[1]]]).color(c).width(1.0));
                    }
                } else {
                    let style = [egui_plot::LineStyle::Solid, egui_plot::LineStyle::dashed_dense(), egui_plot::LineStyle::dotted_dense()][s.dash as usize % 3];
                    // never egui_plot's min/max band: its height is the stroke width, so steep stretches drew thinner than
                    // flat ones whenever two points shared a pixel column, and a staircase filled in wedges.
                    // ponytail: every point is stroked; bring the band back for very long runs if drawing gets slow
                    legend.add(p, egui_plot::Line::new(s.name.clone(), pts).color(c).width(s.width).style(style).allow_band(false));
                }
            }
        });
    // the x and y axis lines, along the bottom and left of the plot area: egui_plot draws none of its own (what
    // looked like axes were the grid's lines at zero), so they stay when the grid is off
    let f = r.transform.frame();
    draw_plot_axes(ui, f);
    legend.show(ui, *f, egui::Align::RIGHT, egui::TextStyle::Small);
    r
}

fn draw_plot_axes(ui: &egui::Ui, f: &egui::Rect) {
    let axis = egui::Stroke::new(1.0, ui.visuals().text_color().gamma_multiply(0.7));
    ui.painter().line_segment([f.left_bottom(), f.right_bottom()], axis);
    ui.painter().line_segment([f.left_top(), f.left_bottom()], axis);
}

/// Compact number text for readouts and tables: 6 significant digits.
pub fn num(v: f64) -> String {
    if !v.is_finite() { return v.to_string(); }
    let a = v.abs();
    if a != 0.0 && !(1e-4..1e6).contains(&a) { format!("{v:.5e}") } else { format!("{}", (v * 1e6).round() / 1e6) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plot of nanomolar values in M, or of a narrow range, keeps numbers that differ from tick to tick.
    #[test]
    fn small_ticks_keep_their_value() {
        let t = tick_num;
        assert_eq!((t(2e-9, 1e-9), t(1.5e-8, 5e-9), t(1e-15, 1e-15), t(0.0, 1e-9)), ("2e-9".into(), "1.5e-8".into(), "1e-15".into(), "0".into()));
        assert_eq!((t(0.500000002, 1e-9), t(0.25, 0.25), t(-20.0, 20.0), t(0.0005, 0.0005)), ("0.500000002".into(), "0.25".into(), "-20".into(), "0.0005".into()));
        assert_eq!((t(0.0, 0.1), t(3.0, 1.0)), ("0.0".into(), "3".into()));
    }
}
