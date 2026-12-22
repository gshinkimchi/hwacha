//! The window: menu bar, task panel, docked Model / workspace / Results tabs, status bar.
use crate::editor::Editor;
use crate::jobs::{Job, Runner};
use crate::project::{self, DarkTheme, Example, LightTheme, Listed, Project, Settings, Store};
use crate::sim::{self, Outcome};
use crate::workspaces::stochastic;
use crate::workspaces::{self, AppCtx, Proposal, Workspace};
use egui::{Key, KeyboardShortcut, Modifiers, RichText};
use elegance::{
    Accent, BadgeTone, BrandLogo, Button, Dock, DockEvent, DockLayout, DockNode, DockTab, DockViewer, Indicator, IndicatorState, MenuBar,
    MenuItem, Modal, SubMenuItem, Theme, Toast, Toasts, glyphs,
};
use hwacha_engine::{ModelInfo, SteadyState};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tab { Model, Workspace(usize), Plot, Text, Plot3d, Steady }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Task { TimeCourse, Stochastic, Steady, Scan, History }

#[derive(Clone, Debug, PartialEq)]
pub enum ModelStatus { Empty, Loading, Loaded, Error(String) }

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Action {
    NewProject, Import, BioModels, ExportAnt, Export(&'static str), ExportCsv, ExportPng, ExportPdf, CopyPng(CopyFeedback), CloseProject, OpenProject(String),
    DeleteProject(String), Run, RunTask(Task), Stop, SetTask(Task), ToggleSliders, ToggleTheme, LoadExample(usize),
    Restore(usize, bool), About, Prefs, Url(&'static str), ShowTab(Tab), OpenExamples, AddExample,
}

/// Transient, per-button clipboard feedback stored in egui memory.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CopyFeedback(egui::Id);

impl CopyFeedback {
    const SECONDS: f64 = 1.5;

    pub(crate) fn new(ui: &egui::Ui, salt: impl std::hash::Hash + std::fmt::Debug) -> Self {
        Self(ui.make_persistent_id(("copy_feedback", salt)))
    }

    pub(crate) fn copied(self, ctx: &egui::Context) {
        let until = ctx.input(|i| i.time) + Self::SECONDS;
        ctx.data_mut(|d| d.insert_temp(self.0, until));
        ctx.request_repaint();
    }

    pub(crate) fn visible(self, ui: &egui::Ui) -> bool {
        let now = ui.input(|i| i.time);
        if let Some(until) = ui.data(|d| d.get_temp::<f64>(self.0)) && until > now {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(until - now));
            return true;
        }
        false
    }

    pub(crate) fn button(self, ui: &egui::Ui, label: &str) -> Button {
        if self.visible(ui) { Button::icon_text(glyphs::CHECK, "Copied") }
        else { Button::icon_text(glyphs::COPY, label) }
    }
}

enum RunOutput {
    Deterministic(Outcome, Option<String>),
    Stochastic(hwacha_engine::TimeCourse),
}

pub(crate) struct Running {
    job: Job<RunOutput>,
    pub(crate) task: Task,
    pub(crate) slider_refresh: bool,
    model: String,
    settings: project::RunSettings,
}

/// A number box that rejects bad input with a reason and keeps the old value (§7.1).
#[derive(Default)]
pub(crate) struct NumField { pub text: String, pub msg: Option<String>, pub synced: Option<f64> }

/// A font size spin box, 8 to 32 pt: − / + step by 1, or drag / type the number (#33).
pub(crate) fn font_spin(ui: &mut egui::Ui, f: &mut f32) { spin(ui, f, 8.0..=32.0, 1.0, 0, " pt"); }

/// A spin box: − / + step by `step` to the next multiple of it within `range`, or drag / type the number
/// (shown with `decimals`). True when the value changed.
pub(crate) fn spin(ui: &mut egui::Ui, v: &mut f32, range: std::ops::RangeInclusive<f32>, step: f32, decimals: usize, suffix: &str) -> bool {
    let (lo, hi, old) = (*range.start(), *range.end(), *v);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        if ui.add_enabled(*v > lo, egui::Button::new("−")).on_hover_text("Smaller").clicked() { *v = ((*v / step - 1e-4).ceil() - 1.0).max(lo / step) * step; }
        ui.add(egui::DragValue::new(v).range(range).speed(step / 4.0).fixed_decimals(decimals).suffix(suffix));
        if ui.add_enabled(*v < hi, egui::Button::new("+")).on_hover_text("Larger").clicked() { *v = ((*v / step + 1e-4).floor() + 1.0).min(hi / step) * step; }
    });
    *v != old
}

pub struct State {
    pub(crate) runner: Runner,
    pub(crate) bridge: crate::bridge_actions::Dispatcher,
    pub(crate) store: Store,
    pub(crate) settings: Settings,
    pub(crate) project: Option<Project>,
    pub(crate) projects: Vec<Listed>,
    pub(crate) confirm_delete: Option<String>,
    pub(crate) renaming: Option<String>,
    pub(crate) editor: Editor,
    pub(crate) example_undo_hint: bool,
    pub(crate) examples: Vec<Example>,
    pub(crate) task: Task,
    pub(crate) info: Option<ModelInfo>,
    pub(crate) status: ModelStatus,
    load_job: Option<Job<ModelInfo>>,
    load_due: Option<f64>,
    run_after_load: Option<(Task, bool, bool)>,
    pub(crate) run: Option<Running>,
    /// A queued time-course run, with flags for reset and slider refresh.
    rerun: Option<(bool, bool)>,
    pub(crate) run_ms: Option<f64>,
    /// The last run's error, with the task that failed: shown only with that task's results.
    pub(crate) run_error: Option<(Task, String)>,
    pub(crate) progress: Option<(u64, u64)>,
    pub(crate) outcome: Option<Outcome>,
    /// The model texts `outcome` and `steady` came from: a later edit marks them out of date.
    pub(crate) outcome_src: String,
    pub(crate) steady_src: String,
    pub(crate) stochastic: Option<(hwacha_engine::TimeCourse, project::RunSettings, String)>,
    continuation: Option<(Task, String)>,
    pub(crate) steady: Option<SteadyState>,
    pub(crate) fields: HashMap<String, NumField>,
    pub(crate) var_filter: String,
    pub(crate) var_group: usize,
    pub(crate) slider_filter: String,
    pub(crate) add_slider: String,
    pub(crate) decimals: usize,
    pub(crate) proposal: Option<Proposal>,
    pub(crate) workspaces: Vec<Box<dyn Workspace>>,
    /// The workspace whose output tab is in front, so its controls fill the control panel (None = the task panel).
    pub(crate) ws_view: Option<usize>,
    /// The floating chat composer (no tab: it sits under every view so the plot stays visible).
    #[cfg(feature = "assistant")]
    pub(crate) assistant: workspaces::ai::Assistant,
    pub(crate) plot_rect: egui::Rect,
    pub(crate) about: bool,
    pub(crate) prefs: bool,
    pub(crate) biomodels: crate::biomodels::BioModels,
    saved: Vec<u8>,
    /// Bit i: workspace i was drawn (could have changed) since the last save check.
    drawn: u64,
    last_save_check: f64,
    pending: Vec<Action>,
    exports: Vec<(Job<Vec<u8>>, PathBuf)>,
    /// Text View's Python view: (model + settings it was made from, the export.python job).
    pub(crate) python: Option<(String, Job<Vec<u8>>)>,
    pub(crate) text_python: bool,
    /// Text View: selected rows and the shift-click anchor.
    pub(crate) text_sel: std::collections::BTreeSet<usize>, pub(crate) text_anchor: usize,
    focus_tab: Option<Tab>,
    /// The 3D tab's trajectory X, Y, Z while Trajectory is shown: every run keeps these columns.
    pub(crate) traj: Option<[String; 3]>,
}

/// `split`: the user's Model / output split, kept while a wide workspace (Pathway) narrows it.
pub struct HwachaApp { layout: DockLayout<Tab>, st: State, split: Option<f32> }

/// Set the Model / output split of the dock's root; elegance has no setter, so rebuild it and keep the tabs in front.
fn set_split(layout: &mut DockLayout<Tab>, to: f32) -> Option<f32> {
    let Some(DockNode::Split { direction, fraction, first, second }) = layout.to_node() else { return None };
    let front: Vec<Tab> = layout.active_tabs().into_iter().cloned().collect();
    *layout = DockLayout::from_node(DockNode::Split { direction, fraction: to, first, second });
    for t in &front { layout.activate(t); }
    Some(fraction)
}

/// The workspace chosen on the toolbar: the one whose output tab is in the dock.
fn chosen(layout: &DockLayout<Tab>) -> Option<usize> { layout.tabs().iter().find_map(|t| if let Tab::Workspace(i) = t { Some(*i) } else { None }) }

/// Take the chosen workspace's tab out of the dock. Its state and a running job stay with the workspace.
fn leave_workspace(layout: &mut DockLayout<Tab>) { layout.retain(|t| !matches!(t, Tab::Workspace(_))); }

/// Bring `t` to the front. A workspace's tab is only in the dock while it is chosen, so this also chooses it.
pub(crate) fn bring(layout: &mut DockLayout<Tab>, t: Tab) {
    if matches!(t, Tab::Workspace(_)) && !layout.contains(&t) {
        leave_workspace(layout);
        layout.activate(&Tab::Plot); // a new tab opens in the group in focus: the output
        layout.add_tab(t);
    } else { layout.activate(&t); }
}

/// The analysis panels, as the toolbar and the View menu name them. Stochastic sits beside Steady, with the other simulations (#30).
const TASKS: [(Task, &str, &str); 5] = [(Task::TimeCourse, "Time Course", "Time-course simulation panel"), (Task::Steady, "Steady", "Steady-state panel"),
    (Task::Stochastic, "Stochastic", "Stochastic simulation panel"), (Task::Scan, "Scan", "Parameter scan panel"), (Task::History, "History", "Past runs")];

/// The default Hwacha theme for the given light/dark mode.
pub fn theme(light: bool) -> Theme {
    theme_for(light, DarkTheme::default(), LightTheme::default())
}

pub(crate) fn theme_for(light: bool, dark_theme: DarkTheme, light_theme: LightTheme) -> Theme {
    let rgb = egui::Color32::from_rgb;
    // muted: field captions and secondary labels, about 12:1 on the window and card backgrounds (elegance's own
    // are 6-7:1, hard to read at caption size), still a step below the body text
    let (mut theme, faint, muted) = if light {
        match light_theme {
            LightTheme::Frost => (Theme::frost(), rgb(0x56, 0x65, 0x79), rgb(0x1e, 0x29, 0x3b)),
            LightTheme::Paper => (Theme::paper(), rgb(0x64, 0x5e, 0x54), rgb(0x2e, 0x2a, 0x24)),
        }
    } else {
        match dark_theme {
            DarkTheme::Slate => (Theme::slate(), rgb(0x84, 0x93, 0xa8), rgb(0xcb, 0xd5, 0xe1)),
            DarkTheme::Charcoal => (Theme::charcoal(), rgb(0x89, 0x89, 0x91), rgb(0xd4, 0xd4, 0xd8)),
        }
    };
    // Meet WCAG AA (4.5:1) on both the window and card backgrounds.
    let p = &mut theme.palette;
    p.text_faint = faint;
    p.text_muted = muted;
    if light {
        p.success = rgb(0x14, 0x74, 0x38);
        p.warning = rgb(0xa6, 0x4b, 0x09);
        p.danger = rgb(0xb9, 0x1c, 0x1c);
    }
    theme
}

const RUN: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Enter);
const STOP: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Period);
const NEW: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::N);
const OPEN: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::O);
const SAVE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);

impl HwachaApp {
    /// `data_dir`: where projects and settings live (None = the OS user data directory).
    pub fn new(egui: egui::Context, data_dir: Option<PathBuf>) -> HwachaApp {
        let start_bridge = std::env::var_os("HWACHA_BRIDGE_DIR").is_some() || (!cfg!(test) && data_dir.is_none());
        let store = Store::new(data_dir);
        let settings = store.settings();
        let workspaces = workspaces::registered();
        // Iridium's columns: control panel (left, beside the dock), Model, output; the chosen workspace adds its output tab
        let layout = DockLayout::from_node(DockNode::row(0.4, DockNode::tabs([Tab::Model]), DockNode::tabs([Tab::Plot, Tab::Text, Tab::Plot3d, Tab::Steady])));
        let mut st = State {
            bridge: Default::default(), runner: Runner::new(egui), store, settings, project: None, projects: vec![], confirm_delete: None, renaming: None,
            editor: Editor::default(), example_undo_hint: false, examples: project::examples(), task: Task::TimeCourse, info: None, status: ModelStatus::Empty,
            load_job: None, load_due: None, run_after_load: None, run: None, rerun: None, run_ms: None, run_error: None, progress: None, outcome: None, outcome_src: String::new(), steady_src: String::new(),
            steady: None, stochastic: None, continuation: None, fields: HashMap::new(), var_filter: String::new(), var_group: 1, slider_filter: String::new(),
            add_slider: String::new(), decimals: 4, proposal: None, workspaces, ws_view: None,
            #[cfg(feature = "assistant")]
            assistant: Default::default(),
            plot_rect: egui::Rect::NOTHING,
            about: false, prefs: false, biomodels: Default::default(), saved: vec![], drawn: 0, last_save_check: 0.0, pending: vec![], exports: vec![], python: None, text_python: false, text_sel: Default::default(), text_anchor: 0, focus_tab: None, traj: None,
        };
        #[cfg(feature = "assistant")]
        { st.assistant.chats_dir = Some(st.store.chats_dir()); st.assistant.chat_height = st.settings.chat_height; }
        // Open the last project; on the very first launch create the starter project (§3).
        // A file that is gone is no error; one that does not read is.
        let last = st.settings.last_project.clone().filter(|id| st.store.list().iter().any(|l| l.id == *id))
            .and_then(|id| st.store.load(&id).map_err(|e| st.error("The last project could not be opened", e)).ok());
        match last {
            Some(p) => st.open(p),
            None if st.store.list().is_empty() => match st.store.create("Starter Project", project::STARTER) {
                Ok(p) => st.open(p),
                Err(e) => st.error("Project could not be created", e),
            },
            None => st.refresh_projects(),
        }
        let mut app = HwachaApp { layout, st, split: None };
        if start_bridge {
            let ctx = app.st.runner.egui.clone();
            app.st.bridge.startup = std::thread::Builder::new().name("hwacha-bridge-startup".into()).spawn(move || {
                let wake = ctx.clone();
                crate::bridge::Server::start_with_wake(&crate::bridge::bridge_dir(), move || crate::bridge_actions::wake(&wake))
            }).ok();
        }
        app
    }

    /// Start the local app bridge in an explicit directory (also used by isolated tests).
    pub fn start_bridge(&mut self, dir: &std::path::Path) -> std::io::Result<()> {
        let ctx = self.st.runner.egui.clone();
        let wake = ctx.clone();
        self.st.bridge.server = Some(crate::bridge::Server::start_with_wake(dir, move || crate::bridge_actions::wake(&wake))?);
        if self.st.bridge.controls.is_none() {
            self.st.bridge.controls = Some(crate::bridge_view::Input::install(&ctx));
        }
        Ok(())
    }

    /// Test hooks.
    pub fn editor_text(&self) -> &str { &self.st.editor.text }
    pub fn set_editor_text(&mut self, text: &str) { self.st.editor.replace(text.into()); self.st.model_changed(0.0); }
    pub fn load_example(&mut self, name: &str) {
        let i = self.st.examples.iter().position(|e| e.name == name).expect("example");
        self.st.pending.push(Action::LoadExample(i));
    }
    pub fn run_task(&mut self, t: Task) { self.st.pending.push(Action::RunTask(t)); }
    pub fn set_task(&mut self, t: Task) { self.st.task = t; }
    pub fn is_busy(&mut self) -> bool { self.st.run.is_some() || !self.st.exports.is_empty() || self.st.load_job.is_some() || self.st.load_due.is_some() || !self.st.pending.is_empty() }
    pub fn status(&self) -> &ModelStatus { &self.st.status }
    pub fn run_error(&self) -> Option<&str> { self.st.run_error.as_ref().map(|e| e.1.as_str()) }
    pub fn steady_state(&self) -> Option<&SteadyState> { self.st.steady.as_ref() }
    /// Exactly what the Plotting tab draws.
    pub fn plotted(&self) -> Vec<workspaces::Series> {
        if self.st.task == Task::Stochastic { self.st.stochastic_series().1 } else { self.st.series().1 }
    }
    pub fn set_light(&mut self, light: bool) { self.st.settings.light = light; }
    /// The open project's settings (tests).
    pub fn project_mut(&mut self) -> Option<&mut Project> { self.st.project.as_mut() }
    /// Export without the file dialog (tests).
    pub fn export(&mut self, kind: &'static str, path: PathBuf) { self.st.export_to(kind, path); }
    /// The plot as PDF, as Export PDF writes it; call right after `show` in the same frame (tests).
    pub fn plot_pdf(&self, ctx: &egui::Context) -> Vec<u8> { crate::pdf::plot(ctx, self.st.plot_rect) }
    pub fn close_project(&mut self) { self.st.push(Action::CloseProject); }
    /// Import a model file without the file dialog (tests).
    pub fn import_file(&mut self, path: &std::path::Path) { self.st.import_path(path); }
    /// Show the BioModels dialog with given state (tests, snapshots).
    pub fn show_biomodels(&mut self, b: crate::biomodels::BioModels) { self.st.biomodels = b; }
    /// Ask the running job to stop, as the Stop button does.
    pub fn stop(&mut self) { self.st.push(Action::Stop); }
    /// Bring a tab to the front (tests, screenshots).
    pub fn show_tab(&mut self, t: Tab) { bring(&mut self.layout, t); }
    /// Run time varies between machines; snapshots hide it.
    pub fn hide_run_time(&mut self) { self.st.run_ms = None; }
    /// Help > About Hwacha (tests, snapshots).
    pub fn show_about(&mut self) { self.st.about = true; }
    /// App settings (tests); `save_settings` writes them as the Preferences dialog does.
    pub fn settings_mut(&mut self) -> &mut Settings { &mut self.st.settings }
    pub fn save_settings(&mut self) { let _ = self.st.store.save_settings(&self.st.settings); }
    /// Whether tab `t` is the one in view in its pane (tests).
    pub fn shows(&self, t: Tab) -> bool { self.layout.active_tabs().contains(&&t) }
    /// What workspace `name` would send to the engine now (tests).
    pub fn workspace_request(&self, name: &str) -> Option<hwacha_engine::serde_json::Value> { self.st.workspaces.iter().find(|w| w.name() == name)?.request() }
    /// Offer a model change for review, as a workspace does (tests, snapshots).
    pub fn propose(&mut self, title: &str, text: &str) { self.st.proposal = Some(workspaces::Proposal { title: title.into(), text: text.into() }); }
}

impl eframe::App for HwachaApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) { self.show(ui); }
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) { self.st.save_now(); }
}

impl HwachaApp {
    /// One frame of the whole window (also driven by the headless tests).
    pub fn show(&mut self, ui: &mut egui::Ui) {
        let Settings { light, dark_theme, light_theme, .. } = self.st.settings;
        let theme = theme_for(light, dark_theme, light_theme);
        let pal = theme.palette.clone();
        theme.install(ui.ctx());
        ui.reset_style();
        workspaces::set_plot_bg(ui.ctx(), &self.st.settings);
        let st = &mut self.st;
        st.poll(ui.ctx());
        st.shortcuts(ui);
        // the control panel: the chosen workspace's own controls, else the task panel
        st.ws_view = chosen(&self.layout);
        // a wide workspace (Pathway's diagram) folds the control panel into its tab and takes most of the width
        let wide = st.ws_view.is_some_and(|i| st.workspaces[i].wide());
        // the output gets ~980 px (canvas ~450 beside PathwayDesigner's palette and inspector), the Model pane the rest
        let dock_w = ui.available_width() - 16.0;
        if wide && self.split.is_none() { self.split = set_split(&mut self.layout, ((dock_w - 980.0).max(280.0) / dock_w).min(0.4)); }
        if !wide { if let Some(f) = self.split.take() { set_split(&mut self.layout, f); } }

        egui::Panel::top("menubar").frame(egui::Frame::NONE.fill(pal.card)).show(ui, |ui| st.menu_bar(ui));
        egui::Panel::top("toolbar").frame(egui::Frame::NONE.fill(pal.card).inner_margin(egui::Margin::symmetric(8, 4))).show(ui, |ui| st.toolbar(ui));
        egui::Panel::bottom("status").frame(egui::Frame::NONE.fill(pal.card).inner_margin(egui::Margin::symmetric(12, 4))).show(ui, |ui| st.status_bar(ui));
        // the control panel is always on the left (Iridium's LayoutContainer), whichever analysis is in view
        if st.project.is_some() && !wide {
            egui::Panel::left("tasks").resizable(true).default_size(330.0).min_size(300.0)
                .frame(egui::Frame::NONE.fill(pal.card).inner_margin(egui::Margin::same(12)))
                .show(ui, |ui| match st.ws_view {
                    Some(i) => { egui::ScrollArea::both().id_salt("ws_controls").auto_shrink([false, false]).show(ui, |ui| st.workspace(ui, i, true)); }
                    None => st.task_panel(ui),
                });
        }
        // the chat pill gets its own strip above the status bar, so it never covers a plot axis
        #[cfg(feature = "assistant")]
        let pill = st.project.is_some().then(|| egui::Panel::bottom("chat").resizable(false)
            .frame(egui::Frame::NONE.fill(pal.bg).inner_margin(egui::Margin { left: 8, right: 8, top: 2, bottom: 12 }))
            .show(ui, |ui| { let c = ui.ctx().clone(); st.with_ai(&c, |ai, ctx| ai.bar(ui, ctx)) }).inner);
        st.bridge.tab_rects.clear();
        st.bridge.plot_rect = None;
        let dock = egui::CentralPanel::default().frame(egui::Frame::NONE.fill(pal.bg).inner_margin(egui::Margin::same(8))).show(ui, |ui| {
            if st.project.is_some() {
                // tabs stay where the app puts them. elegance's dock has no switch to turn tab dragging off, so a
                // press held on a tab is never allowed to become a drag (a click still selects the tab). A tab's id
                // is Dock::show's base id with ("tab", hash of the tab); its rect is last frame's.
                let base = ui.scope_id().with_salt(egui::IdSalt::new(("elegance::dock", "main")));
                let held = ui.input(|i| if i.pointer.primary_down() { i.pointer.press_origin() } else { None });
                if let Some(p) = held && self.layout.tabs().iter().any(|t| {
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    std::hash::Hash::hash(t, &mut h);
                    ui.ctx().read_response(base.with(("tab", std::hash::Hasher::finish(&h)))).is_some_and(|r| r.rect.contains(p))
                }) { ui.ctx().stop_dragging(); }
                let before = self.layout.clone();
                let out = Dock::new("main").min_pane_size(if wide { 280.0 } else { 320.0 }).show(ui, &mut self.layout, st);
                // safety net, should the ids above ever stop matching elegance's: a moved tab goes back
                if let Some(t) = out.events.iter().find_map(|e| if let DockEvent::TabMoved(t) = e { Some(t.clone()) } else { None }) {
                    self.layout = before;
                    self.layout.activate(&t);
                }
            } else {
                st.start_screen(ui);
            }
        }).response.rect;
        #[cfg(feature = "assistant")]
        if let Some(pill) = pill {
            let font = st.settings.ai_font.clamp(8.0, 32.0);
            st.with_ai(ui.ctx(), |ai, ctx| ai.card_over(ui.ctx(), ctx, pill, dock.shrink(8.0), font));
        }
        // the conversation card's height, saved once the drag that resized it ends
        #[cfg(feature = "assistant")]
        if st.assistant.chat_height != st.settings.chat_height && !ui.ctx().input(|i| i.pointer.any_down()) {
            st.settings.chat_height = st.assistant.chat_height;
            let _ = st.store.save_settings(&st.settings);
        }
        #[cfg(not(feature = "assistant"))]
        let _ = dock;
        st.overlays(ui.ctx());
        Toasts::new().anchor(if st.settings.messages_left { egui::Align2::LEFT_BOTTOM } else { egui::Align2::RIGHT_BOTTOM }).render(ui.ctx());

        // §8: steady state lands on its tab; a time course keeps the results tab unless that is Steady State
        if let Some(t) = st.take_focus_tab() {
            if (t == Tab::Steady || st.task == Task::Stochastic || self.layout.active_tabs().contains(&&Tab::Steady))
                && st.ws_view.is_none() { self.layout.activate(&t); }
        }
        // a started workspace run shows its output; a run key no button took is spent
        if ui.data_mut(|d| { d.remove_temp::<bool>(egui::Id::unique(crate::jobs::RUN_KEY)); d.remove_temp::<bool>(egui::Id::unique(crate::jobs::RUN_STARTED)) }).is_some()
            && let Some(i) = st.ws_view { bring(&mut self.layout, Tab::Workspace(i)); }
        for a in std::mem::take(&mut st.pending) {
            st.act(a, &mut self.layout, ui.ctx());
        }
        crate::bridge_actions::poll(st, &mut self.layout, ui.ctx());
        if st.settings.light != light { ui.ctx().request_repaint(); }
    }
}

impl State {
    /// The assistant with the app as a workspace sees it.
    #[cfg(feature = "assistant")]
    fn with_ai<R>(&mut self, egui: &egui::Context, f: impl FnOnce(&mut workspaces::ai::Assistant, &mut AppCtx) -> R) -> R {
        let theme = Theme::current(egui);
        let State { assistant, editor, proposal, runner, .. } = self;
        f(assistant, &mut AppCtx { antimony: &editor.text, theme: &theme, proposal, runner, time_course: Default::default(), model_info: None, graph: None, graph_settings: None, edit_model: false, model_edit: None, editor_history: (false, false), export_sbml: false })
    }

    /// Workspace `i`'s controls (left panel) or output (its tab), with the app as it sees it.
    fn workspace(&mut self, ui: &mut egui::Ui, i: usize, controls: bool) {
        if !controls { self.splitters(ui, false); }
        let egui = ui.ctx().clone();
        self.with_workspace(i, &egui, |workspace, ctx| {
            if controls { workspace.controls(ui, ctx) } else { workspace.output(ui, ctx) }
        });
        if !controls { self.splitters(ui, true); }
    }

    pub(crate) fn with_workspace<R>(
        &mut self, i: usize, egui: &egui::Context, f: impl FnOnce(&mut dyn Workspace, &mut AppCtx) -> R,
    ) -> R {
        let theme = Theme::current(egui);
        self.drawn |= 1 << i;
        let time_course = if self.project.is_some() { self.request() } else { Default::default() };
        let model_info = (self.status == ModelStatus::Loaded).then_some(self.info.as_ref()).flatten();
        let State { workspaces, editor, proposal, runner, project, settings, fields, .. } = self;
        let before = settings.plot_bg;
        let graph = project.as_mut();
        let mut ctx = AppCtx { antimony: &editor.text, theme: &theme, proposal, runner, time_course, model_info, graph, graph_settings: Some((settings, fields)), edit_model: false, model_edit: None, editor_history: editor.history(), export_sbml: false };
        let result = f(workspaces[i].as_mut(), &mut ctx);
        let AppCtx { edit_model, model_edit, export_sbml, .. } = ctx;
        if settings.plot_bg != before { let _ = self.store.save_settings(settings); }
        let changed = match model_edit {
            Some(workspaces::ModelEdit::Replace(text)) => {
                let changed = editor.text != text;
                editor.replace(text);
                changed
            }
            Some(workspaces::ModelEdit::Undo) => editor.undo(),
            Some(workspaces::ModelEdit::Redo) => editor.redo(),
            None => false,
        };
        if changed { self.model_changed(0.0); }
        if export_sbml { self.push(Action::Export("sbml")); }
        if edit_model {
            self.push(Action::ShowTab(Tab::Model));
            egui.memory_mut(|m| m.request_focus(crate::editor::Editor::id()));
        }
        result
    }

    /// Calibrate's splitters in the output tab `ui`: put into egui's memory from Settings before the tab draws
    /// (`save` false), and back into Settings once a drag ends (`save` true).
    fn splitters(&mut self, ui: &egui::Ui, save: bool) {
        if save && ui.input(|i| i.pointer.any_down()) { return; }
        // egui keys a panel's size by its parent's scope (egui 0.37 `Ui::new_child`: parent.with(IdSalt)): a panel's
        // content is salted with the panel's id, then Frame's "child"; CentralPanel's content is two "child"s down
        let sub = |id: egui::Id, s: egui::IdSalt| id.with(s);
        let child = |id| sub(id, egui::IdSalt::new("child"));
        let (tab, left) = (ui.scope_id(), ui.scope_id().with("cal_left"));
        let panels = [("cal_left", left, 0), ("cal_params", child(sub(tab, egui::IdSalt::new(left))).with("cal_params"), 1),
                      ("cal_lower", child(child(tab)).with("cal_lower"), 1)];
        let mut changed = false;
        for (name, id, axis) in panels {
            match (egui::PanelState::load(ui.ctx(), id), self.settings.splitters.get(name)) {
                (None, Some(&v)) if !save => ui.data_mut(|d| d.insert_persisted(id, egui::PanelState { outer_rect: egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::splat(v)) })),
                (Some(p), old) if save && old != Some(&p.size()[axis]) => { self.settings.splitters.insert(name.into(), p.size()[axis]); changed = true; }
                _ => {}
            }
        }
        if changed { let _ =self.store.save_settings(&self.settings); }
    }

    pub(crate) fn tab_label(&self, tab: Tab) -> &str {
        match tab {
            Tab::Model => "Model",
            Tab::Workspace(i) => self.workspaces[i].tab_label(),
            Tab::Plot => "Plotting",
            Tab::Text => "Text View",
            Tab::Plot3d => "3D",
            Tab::Steady => "Steady State",
        }
    }

    pub(crate) fn push(&mut self, a: Action) { self.pending.push(a); }

    pub(crate) fn record_plot_rect(&mut self, rect: egui::Rect) {
        self.plot_rect = rect;
        self.bridge.plot_rect = Some(rect);
    }

    pub(crate) fn error(&self, title: &str, e: impl Into<String>) {
        Toast::new(title).tone(BadgeTone::Danger).description(e).persistent().show(&self.runner.egui);
    }

    pub(crate) fn refresh_projects(&mut self) { self.projects = self.store.list(); }

    pub(crate) fn open(&mut self, mut p: Project) {
        if !self.save_now() { return; } // the error is on screen; opening would drop the unsaved edits
        crate::bridge_actions::project_changing(self);
        // a project from before data sets: its one data file becomes the first
        if let Some((file, data)) = p.data.take() { p.datasets.insert(0, project::Dataset { file, data, ..Default::default() }); }
        self.settings.last_project = Some(p.id.clone());
        let _ = self.store.save_settings(&self.settings);
        self.editor = Editor::new(p.model.clone());
        for w in &mut self.workspaces { w.restore(p.workspaces.get(w.name())); }
        // the blocks as the workspaces write them now: an old or missing one is no unsaved change
        keep_states(&mut p, &self.workspaces, u64::MAX);
        self.saved = fingerprint(&mut p);
        self.project = Some(p);
        self.discard_run();
        self.runner.session = Default::default();
        (self.outcome, self.steady, self.stochastic) = (None, None, None);
        self.fields.clear();
        self.info = None;
        self.model_changed(0.0);
    }

    /// A result goes to its tab, with the text of the model it came from.
    fn show_result(&mut self, o: Outcome, model: String) {
        match o {
            Outcome::Steady(s) => (self.steady, self.steady_src) = (Some(s), model),
            o => (self.outcome, self.outcome_src) = (Some(o), model),
        }
    }

    /// Another model replaces this one: no tab may show the old one's results.
    fn clear_results(&mut self) {
        (self.outcome, self.steady, self.stochastic) = (None, None, None);
        for w in &mut self.workspaces { w.clear_results(); }
    }

    pub(crate) fn save_now(&mut self) -> bool {
        let Some(p) = &mut self.project else { return true };
        p.model = self.editor.text.clone();
        let changed = keep_states(p, &self.workspaces, std::mem::take(&mut self.drawn));
        let fp = fingerprint(p);
        if fp == self.saved && !changed { return true; }
        p.updated = project::now();
        match self.store.save(p) {
            Ok(()) => { self.saved = fingerprint(p); true }
            // cleared: the next check tries again, even when only a workspace block changed
            Err(e) => { self.saved.clear(); self.error("Project could not be saved", e); false }
        }
    }

    /// The editor text changed: reload the model shortly (debounced while typing).
    pub(crate) fn model_changed(&mut self, delay: f64) {
        if std::mem::take(&mut self.example_undo_hint) { self.runner.egui.request_repaint(); }
        self.continuation = None;
        self.run_after_load = None;
        let now = self.runner.egui.input(|i| i.time);
        self.load_due = Some(now + delay);
        self.status = ModelStatus::Loading;
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        if let Some(p) = &mut self.project { if p.model != self.editor.text { p.model.clone_from(&self.editor.text); } }
        if self.load_due.is_some_and(|t| now >= t) && self.load_job.is_none() {
            self.load_due = None;
            let src = self.editor.text.clone();
            self.load_job = Some(self.runner.spawn(move |c| c.session().load_model(Some(&src))));
        } else if let Some(t) = self.load_due { ctx.request_repaint_after(std::time::Duration::from_secs_f64((t - now).max(0.0))); }
        if let Some(r) = self.load_job.as_mut().and_then(Job::take) {
            self.load_job = None;
            if self.load_due.is_none() {
                match r {
                    Ok(info) => { self.status = ModelStatus::Loaded; self.model_loaded(info); }
                    // the last good model's variables no longer apply; project sliders and selection stay for recovery
                    Err(e) => { self.status = ModelStatus::Error(e); self.info = None; }
                }
                if let Some((task, reset, slider_refresh)) = self.run_after_load.take() { self.start_run(task, reset, slider_refresh); }
            }
        }
        if let Some(running) = &mut self.run {
            for v in running.job.progress.try_iter() {
                if let (Some(d), Some(t)) = (v["done"].as_u64(), v["total"].as_u64()) { self.progress = Some((d, t)); }
            }
            let ms = running.job.elapsed().as_secs_f64() * 1e3;
            if let Some(r) = running.job.take() {
                let running = self.run.take().unwrap();
                self.progress = None;
                if running.task != Task::Stochastic { self.run_ms = Some(ms); }
                match r {
                    Ok(o) => self.finished(o, running),
                    Err(e) => { self.run_error = Some((running.task, e.clone())); self.error("Simulation failed", e); }
                }
                if let Some((reset, slider_refresh)) = self.rerun.take() { self.start_run(Task::TimeCourse, reset, slider_refresh); }
            }
        }
        for (mut job, path) in std::mem::take(&mut self.exports) {
            match job.take() {
                None => self.exports.push((job, path)),
                Some(r) => {
                    if let Err(e) = r.and_then(|b| std::fs::write(&path, b).map_err(|e| e.to_string())) {
                        self.error("Export failed", e);
                    }
                }
            }
        }
        if now - self.last_save_check > 1.0 {
            self.last_save_check = now;
            self.save_now();
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
    }

    fn model_loaded(&mut self, info: ModelInfo) {
        let Some(p) = &mut self.project else { return };
        // Refresh the sliders the project already has. New controls are added from the selector.
        let set = sim::settable(&info);
        let mut sliders = vec![];
        for (name, label, v) in &sim::slidable(&info) {
            let Some(old) = p.sliders.iter().find(|s| &s.name == name) else { continue };
            let (lo, hi) = range_for(*v);
            sliders.push(match old {
                s if s.model_value == *v => s.clone(),
                s if s.value != s.model_value => {
                    Toast::new("Variable changed while slider active").tone(BadgeTone::Warning)
                        .description(format!("The {label} slider still overrides the model value; reset the slider to use {v}.")).show(&self.runner.egui);
                    project::SliderState { model_value: *v, ..s.clone() }
                }
                _ => project::SliderState { name: name.clone(), label: label.clone(), value: *v, min: lo, max: hi, model_value: *v },
            });
        }
        p.sliders = sliders;
        let groups = sim::variable_groups(&info);
        let all: Vec<&String> = groups.iter().flat_map(|g| &g.1).collect();
        p.selection.retain(|s| s.is_empty() || all.contains(&s));
        if p.x_axis != "time" && !all.contains(&&p.x_axis) { p.x_axis = "time".into(); }
        // a trajectory from the previous model (Lorenz u, v, w) would be requested as selections
        if self.traj.as_ref().is_some_and(|t| t.iter().any(|v| v != "time" && !all.contains(&v))) { self.traj = None; }
        if p.scan.parameter.is_empty() || !set.iter().any(|s| s.0 == p.scan.parameter) {
            p.scan.parameter = set.first().map(|s| s.0.clone()).unwrap_or_default();
            if let Some((_, _, v)) = set.first() { (p.scan.min, p.scan.max) = range_for(*v); }
        } else {
            // a range the user did not change follows the parameter's new value
            let value = |set: &[(String, String, f64)]| set.iter().find(|s| s.0 == p.scan.parameter).map(|s| range_for(s.2));
            let old = self.info.as_ref().and_then(|i| value(&sim::settable(i)));
            if old == Some((p.scan.min, p.scan.max)) && let Some(new) = value(&set) { (p.scan.min, p.scan.max) = new; }
        }
        self.info = Some(info);
    }

    /// The selection the engine gets (empty project selection uses the model defaults).
    pub(crate) fn selection(&self) -> Vec<String> {
        let p = self.project.as_ref().unwrap();
        if !p.selection.is_empty() {
            let s: Vec<String> = p.selection.iter().filter(|s| !s.is_empty()).cloned().collect();
            // An empty request would resolve to the model defaults instead of time only.
            return if s.is_empty() { vec!["time".into()] } else { s };
        }
        self.info.as_ref().map(sim::default_variables).unwrap_or_default()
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
        if self.status == ModelStatus::Loading {
            self.run_after_load = Some((task, reset, slider_refresh));
            return;
        }
        if self.run.is_some() {
            if task == Task::TimeCourse {
                let (queued_reset, queued_slider) = self.rerun.unwrap_or((false, true));
                self.rerun = Some((queued_reset || reset, queued_slider && slider_refresh));
            }
            return;
        }
        let src = self.editor.text.clone();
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
        self.run_error = None;
        let job = match task {
            Task::TimeCourse => {
                let state = self.take_continuation(task, req.reset_initial_conditions);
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
                self.progress = Some((0, st.repeats as u64));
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
                let values = match values { Ok(v) => v, Err(e) => { self.run_error = Some((Task::Scan, e.clone())); self.error("Parameter scan not started", e); return; } };
                if s.steady { req.selection_list = self.selection(); }
                let state = self.take_continuation(task, s.steady || req.reset_initial_conditions);
                self.runner.spawn(move |c| sim::run_scan(c, &src, req, &s, &steady, &values, true, state.as_deref())
                    .map(|(o, state)| RunOutput::Deterministic(o, state)))
            }
            Task::History => unreachable!(),
        };
        self.run = Some(Running { job, task, model, settings, slider_refresh });
    }

    fn take_continuation(&mut self, task: Task, reset: bool) -> Option<String> {
        self.continuation.take().filter(|(saved_task, _)| *saved_task == task && !reset).map(|(_, state)| state)
    }

    fn finished(&mut self, output: RunOutput, Running { task, model, mut settings, .. }: Running) {
        let (kind, result) = match output {
            RunOutput::Deterministic(o, continuation) => {
                settings.continuation = continuation;
                let entry = (o.kind().into(), Some(o.clone()));
                self.show_result(o, model.clone());
                entry
            }
            RunOutput::Stochastic(tc) => {
                let st = settings.stochastic.as_mut().unwrap();
                st.seed = tc.seed.unwrap_or(st.seed);
                self.stochastic = Some((tc, settings.clone(), model.clone()));
                ("Stochastic".into(), None)
            }
        };
        let p = self.project.as_mut().unwrap();
        p.history.insert(0, project::HistoryEntry { kind, when: project::now(), model, result, settings: Some(settings) });
        p.history.truncate(25);
        self.saved.clear();
        if self.task == task {
            self.focus_tab = Some(if task == Task::Steady { Tab::Steady } else { Tab::Plot });
        }
    }

    /// Drop the current run. Its thread keeps the old session until it ends, so what comes next gets a new one.
    fn abandon_run(&mut self) {
        let Some(r) = self.run.take() else { return };
        r.job.cancel();
        self.runner.session = Default::default();
    }

    fn discard_run(&mut self) {
        crate::bridge_actions::run_stopped(self);
        self.abandon_run();
        self.load_job = None;
        self.load_due = None;
        self.run_after_load = None;
        self.rerun = None;
        self.progress = None;
        self.run_error = None;
        // a change offered for, or a new name typed for, what was open must not land on what opens next
        (self.proposal, self.renaming) = (None, None);
    }

    fn take_focus_tab(&mut self) -> Option<Tab> { self.focus_tab.take() }

    fn shortcuts(&mut self, ui: &mut egui::Ui) {
        let (run, stop, new, open, save) = ui.input_mut(|i| (i.consume_shortcut(&RUN), i.consume_shortcut(&STOP), i.consume_shortcut(&NEW), i.consume_shortcut(&OPEN), i.consume_shortcut(&SAVE)));
        if run { self.push(Action::Run); }
        if stop { self.push(Action::Stop); }
        if new { self.push(Action::NewProject); }
        if open { self.push(Action::Import); }
        if save && self.project.is_some() { self.push(Action::ExportAnt); }
        // A file dropped on the window opens as Import File does.
        for f in ui.input(|i| i.raw.dropped_files.clone()) {
            let path = f.path();
            if path.extension().and_then(|e| e.to_str()).is_some_and(|e| project::MODEL_EXT.contains(&e.to_ascii_lowercase().as_str())) { self.import_path(path); }
            else { self.error("Failed to import file", format!("{} is not a model file (.ant, .txt, .xml, .sbml)", path.display())); }
        }
    }

    pub(crate) fn act(&mut self, a: Action, layout: &mut DockLayout<Tab>, ctx: &egui::Context) {
        match a {
            Action::NewProject => match self.store.create("Starter Project", project::STARTER) {
                Ok(p) => { self.open(p); self.start(Task::TimeCourse); }
                Err(e) => self.error("Project could not be created", e),
            },
            Action::Import => self.import(),
            Action::BioModels => self.biomodels.open = true,
            Action::ExportAnt => {
                let name = self.project.as_ref().map(|p| p.name.clone()).unwrap_or_default();
                save_file(self, "Antimony", &["ant"], &format!("{name}.ant"), || Ok(self.editor.text.clone().into_bytes()));
            }
            Action::Export(kind) => {
                let name = self.project.as_ref().map(|p| p.name.clone()).unwrap_or_default();
                let (filter, ext) = match kind { "sbml" => ("SBML", "xml"), "sedml" => ("SED-ML", "sedml"), "python" => ("Python script", "py"), _ => ("COMBINE archive", "omex") };
                if let Some(path) = rfd::FileDialog::new().add_filter(filter, &[ext]).set_file_name(format!("{name}.{ext}")).save_file() {
                    self.export_to(kind, path);
                }
            }
            Action::ExportCsv => {
                if let Some(t) = self.results_table() {
                    let body = sim::csv(&t.columns, &t.rows);
                    save_file(self, "CSV", &["csv"], "results.csv", || Ok(body.into_bytes()));
                }
            }
            Action::ExportPng | Action::CopyPng(_) => {
                // no path: copy to the clipboard
                let (path, feedback) = if let Action::CopyPng(feedback) = a { (None, Some(feedback)) } else {
                    let Some(p) = rfd::FileDialog::new().add_filter("PNG image", &["png"]).set_file_name("plot.png").save_file() else { return };
                    (Some(p), None)
                };
                let (ctx, r) = (self.runner.egui.clone(), self.plot_rect);
                let ppp = ctx.pixels_per_point();
                // crop the window screenshot to the plot
                self.runner.egui.request_screenshot(move |img| {
                    let (x0, y0) = (((r.min.x * ppp) as usize).min(img.size[0]), ((r.min.y * ppp) as usize).min(img.size[1]));
                    let (w, h) = (((r.width() * ppp) as usize).min(img.size[0] - x0), ((r.height() * ppp) as usize).min(img.size[1] - y0));
                    let Some(path) = path else {
                        ctx.copy_image(img.region_by_pixels([x0, y0], [w, h]));
                        if let Some(feedback) = feedback { feedback.copied(&ctx); }
                        return;
                    };
                    let mut buf = image::RgbaImage::new(w as u32, h as u32);
                    for y in 0..h { for x in 0..w { buf.put_pixel(x as u32, y as u32, image::Rgba(img.pixels[(y0 + y) * img.size[0] + x0 + x].to_array())); } }
                    if let Err(e) = buf.save_with_format(&path, image::ImageFormat::Png) {
                        Toast::new("Plot not saved").tone(BadgeTone::Danger).description(e.to_string()).persistent().show(&ctx);
                    }
                    ctx.request_repaint();
                });
            }
            Action::ExportPdf => {
                // vector: the shapes this frame painted in the plot (the act loop runs after drawing)
                let pdf = crate::pdf::plot(&self.runner.egui, self.plot_rect);
                save_file(self, "PDF", &["pdf"], "plot.pdf", || Ok(pdf));
            }
            Action::CloseProject => {
                if !self.save_now() { self.error("Project not closed: it could not be saved", "Fix the problem above and try again."); return; }
                crate::bridge_actions::project_changing(self);
                self.discard_run();
                self.project = None;
                self.settings.last_project = None;
                let _ = self.store.save_settings(&self.settings);
                self.refresh_projects();
            }
            Action::OpenProject(id) => match self.store.load(&id) { Ok(p) => self.open(p), Err(e) => self.error("Project could not be opened", e) },
            Action::DeleteProject(id) => {
                if let Err(e) = self.store.delete(&id) { self.error("Project could not be deleted", e); }
                self.confirm_delete = None;
                self.refresh_projects();
            }
            Action::Run => match self.ws_view {
                // its Run button takes the key in the next frame, with the checks a click gets
                Some(i) => {
                    bring(layout, Tab::Workspace(i));
                    ctx.data_mut(|d| d.insert_temp(egui::Id::unique(crate::jobs::RUN_KEY), true));
                    ctx.request_repaint();
                }
                None => self.start(self.task),
            },
            Action::RunTask(t) => { self.act(Action::SetTask(t), layout, ctx); self.start(t); }
            Action::Stop if self.ws_view.is_some_and(|i| self.workspaces[i].running()) => self.workspaces[self.ws_view.unwrap()].stop(),
            Action::Stop => {
                crate::bridge_actions::run_stopped(self);
                self.rerun = None;
                self.run_after_load = None;
                match &self.run {
                    // the ODE integrator and the steady-state solver have no cancel point: abandon, discard the result
                    Some(r) if matches!(r.task, Task::Steady | Task::TimeCourse) => {
                        self.abandon_run();
                        Toast::new("Run abandoned").tone(BadgeTone::Ok)
                            .description("A deterministic run cannot be interrupted; it finishes in the background and its result is discarded.").show(&self.runner.egui);
                    }
                    Some(r) => r.job.cancel(),
                    None => {}
                }
            }
            Action::SetTask(t) => {
                let switching_plot = t == Task::Stochastic || self.task == Task::Stochastic && matches!(t, Task::TimeCourse | Task::Scan);
                self.task = t;
                let front = |t: &Tab| layout.active_tabs().contains(&t);
                let from_workspace = chosen(layout).is_some_and(|i| front(&Tab::Workspace(i)));
                // its result comes to the front; Text View and 3D show a time course or scan too, and stay
                let show = if t == Task::Steady { Some(Tab::Steady) }
                    else if switching_plot || from_workspace || t != Task::History && front(&Tab::Steady) { Some(Tab::Plot) } else { None };
                leave_workspace(layout);
                if let Some(tab) = show { layout.activate(&tab); }
            }
            Action::ToggleSliders => { self.settings.show_sliders ^= true; let _ = self.store.save_settings(&self.settings); }
            Action::ToggleTheme => { self.settings.light ^= true; let _ = self.store.save_settings(&self.settings); }
            Action::LoadExample(i) => {
                let ex = &self.examples[i];
                let text = match ex.model() { Ok(t) => t, Err(e) => return self.error("Failed to load example", e) };
                self.load_example(text, ex.preset, ex.x_axis, layout, ctx);
            }
            Action::Restore(i, run_again) => {
                let Some(p) = &mut self.project else { return };
                let Some(h) = p.history.get(i).cloned() else { return };
                let task = match &h.result {
                    Some(Outcome::TimeCourse(_)) => Task::TimeCourse,
                    Some(Outcome::Scan { .. }) => Task::Scan,
                    Some(Outcome::Steady(_)) => Task::Steady,
                    None => Task::Stochastic,
                };
                let mut continuation = None;
                if let Some(s) = h.settings {
                    (p.sliders, p.selection, p.x_axis) = (s.sliders, s.selection, s.x_axis);
                    if let Some(st) = s.stochastic {
                        p.stochastic.restore(&s.time_course, &st);
                    } else {
                        p.time_course = s.time_course;
                    }
                    if let Some(scan) = s.scan { p.scan = scan; }
                    if let Some(ss) = s.steady_state { p.steady_state = ss; }
                    self.traj = s.trajectory;
                    continuation = s.continuation.map(|state| (task, state));
                    self.task = task;
                    self.runner.session = Default::default();
                    self.info = None;
                    self.fields.clear();
                }
                self.discard_run();
                if h.model != self.editor.text { self.clear_results(); }
                self.editor.replace(h.model.clone());
                self.model_changed(0.0);
                self.continuation = continuation;
                match h.result {
                    Some(o) => self.show_result(o, h.model),
                    None => self.stochastic = None,
                }
                leave_workspace(layout);
                layout.activate(&if task == Task::Steady { Tab::Steady } else { Tab::Plot });
                if run_again { self.start(task); }
            }
            Action::About => self.about = true,
            Action::Prefs => self.prefs = true,
            Action::Url(u) => self.runner.egui.open_url(egui::OpenUrl::new_tab(u)),
            Action::ShowTab(t) => bring(layout, t),
            Action::OpenExamples => {
                let dir = self.store.examples_dir();
                let _ = std::fs::create_dir_all(&dir);
                let cmd = if cfg!(target_os = "macos") { "open" } else if cfg!(windows) { "explorer" } else { "xdg-open" };
                if let Err(e) = std::process::Command::new(cmd).arg(&dir).spawn() { self.error("Could not open the examples folder", e.to_string()); }
            }
            Action::AddExample => {
                let name = self.project.as_ref().map_or("Model".into(), |p| p.name.clone());
                if let Err(e) = self.store.add_example(&name, &self.editor.text) {
                    self.error("Could not add the example", e.to_string());
                }
            }
        }
    }

    /// SBML / SED-ML / OMEX through the export feature, on a worker thread; written to `path` when done.
    pub(crate) fn export_to(&mut self, kind: &'static str, path: PathBuf) {
        let job = self.export_job(kind);
        self.exports.push((job, path));
    }

    /// Python can reproduce the last stochastic run. The other generated files use the current model with the moved
    /// sliders' values, as the runs do, so a file repeats what the plot shows. (Antimony is the editor text itself.)
    pub(crate) fn export_model(&self, kind: &str) -> Result<(String, hwacha_engine::serde_json::Value), String> {
        use hwacha_engine::serde_json::json;
        let p = self.project.as_ref().unwrap();
        if kind == "python" && self.task == Task::Stochastic
            && let Some((result, settings, model)) = &self.stochastic
            && let Some(run) = &settings.stochastic
        {
            let time = &settings.time_course;
            let selections: Vec<_> = result.column_names.iter().filter(|c| !c.ends_with(" sd")).collect();
            let values: Vec<_> = settings.sliders.iter().filter(|s| s.value != s.model_value)
                .map(|s| (&s.name, s.value)).collect();
            return Ok((model.clone(), json!({"startTime": time.start, "endTime": time.end, "numberOfPoints": time.points,
                "selections": selections, "stochastic": {"seed": run.seed, "repeats": result.replicates.unwrap_or(run.repeats),
                    "fixedGrid": run.fixed_grid}, "values": values})));
        }
        let model = crate::panels::slider_model_text(p, &self.editor.text)?.unwrap_or_else(|| self.editor.text.clone());
        Ok((model, json!({"startTime": p.time_course.start, "endTime": p.time_course.end,
            "numberOfPoints": p.time_course.points, "selections": self.selection(), "integrator": p.time_course.solver})))
    }

    /// One export's bytes, made on a worker thread.
    pub(crate) fn export_job(&self, kind: &'static str) -> Job<Vec<u8>> {
        if kind == "python" && self.task == Task::Stochastic && self.stochastic.is_none() {
            return self.runner.spawn(|_| Err(hwacha_engine::Error::value("Run a stochastic simulation to export its Python script.")));
        }
        let (src, payload) = match self.export_model(kind) {
            Ok(m) => m,
            Err(e) => return self.runner.spawn(move |_| Err(hwacha_engine::Error::value(e))),
        };
        let reg = self.runner.registry.clone();
        self.runner.spawn(move |c| {
            c.session().model(Some(&src))?;
            if kind == "omex" { return hwacha_export::omex_bytes(c, &payload); }
            let v = reg.call(&format!("export.{kind}"), c, &payload)?;
            Ok(v[kind].as_str().unwrap_or_default().as_bytes().to_vec())
        })
    }

    fn import(&mut self) {
        let Some(path) = rfd::FileDialog::new().add_filter("Model files", &project::MODEL_EXT).pick_file() else { return };
        self.import_path(&path);
    }

    pub(crate) fn import_path(&mut self, path: &std::path::Path) {
        let text = match std::fs::read_to_string(path) { Ok(t) => t, Err(e) => return self.error("Failed to import file", e.to_string()) };
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text).to_string(); // a byte order mark (Windows Notepad)
        let name = path.file_stem().and_then(|f| f.to_str()).unwrap_or("Imported");
        self.import_text(name, text, project::is_sbml(path), true);
    }

    /// A new project from model text; SBML is converted to Antimony first (SPEC §5.2: on failure the text is used as it is).
    fn import_text(&mut self, name: &str, text: String, sbml: bool, simulate: bool) {
        if let Err(e) = self.create_import(name, text, sbml, simulate) { self.error("Failed to create project", e); }
    }

    pub(crate) fn load_example(
        &mut self, text: String, preset: Option<(f64, f64, usize)>, x_axis: Option<&str>,
        layout: &mut DockLayout<Tab>, ctx: &egui::Context,
    ) {
        let replaced = self.editor.text != text;
        self.editor.replace(text);
        self.editor.top = true;
        if let Some(p) = &mut self.project {
            if let Some((start, end, points)) = preset {
                (p.time_course.start, p.time_course.end, p.time_course.points) = (start, end, points);
            }
            p.x_axis = x_axis.unwrap_or("time").into();
            p.selection.clear();
            p.scan.parameter.clear(); // chosen again, with its range, when the model loads
        }
        self.info = None; // the old model's variables no longer apply
        self.fields.clear();
        // nor do its results: no tab may show the previous model's run (#26)
        self.discard_run();
        self.clear_results();
        self.model_changed(0.0);
        self.example_undo_hint = replaced;
        layout.activate(&Tab::Model);
        if replaced { ctx.memory_mut(|m| m.request_focus(Editor::id())); }
        ctx.request_repaint();
        // With the preference on, run the panel in use (#26).
        if self.settings.auto_simulate { self.start(self.task); }
    }

    fn create_import(&mut self, name: &str, text: String, sbml: bool, simulate: bool) -> Result<(), String> {
        let text = if sbml { import_sbml(&self.runner.egui, name, text) } else { text };
        let project = self.store.create(name, &text)?;
        self.open(project);
        if simulate { self.start(Task::TimeCourse); }
        else { self.push(Action::SetTask(Task::TimeCourse)); }
        Ok(())
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        let has = self.project.is_some();
        let running = self.run.is_some();
        // ⌘↵ and ⌘. act on the panel in use
        let (can_run, can_stop) = match self.ws_view {
            Some(i) => { let w = &mut self.workspaces[i]; let busy = w.running(); (w.can_run() && !busy, busy || running) }
            None => (!running && self.task != Task::History, running),
        };
        let mut out = vec![];
        let pal = Theme::current(ui.ctx()).palette;
        MenuBar::new("menubar").brand("Hwacha").brand_logo(BrandLogo::Image(egui::ImageSource::Texture((&logo(ui.ctx())).into()))).show(ui, |bar| {
            bar.menu("File", |ui| {
                if ui.add(MenuItem::new("New Project").shortcut("⌘N")).clicked() { out.push(Action::NewProject); }
                if ui.add(MenuItem::new("Import File…").shortcut("⌘O")).clicked() { out.push(Action::Import); }
                if ui.add(MenuItem::new("Open from BioModels…")).clicked() { out.push(Action::BioModels); }
                SubMenuItem::new("Examples").enabled(has).show(ui, |ui| {
                    self.examples = self.store.examples(); // the user folder may have changed (#42)
                    let user = self.examples.iter().position(|e| e.path.is_some());
                    egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                        for (i, e) in self.examples.iter().enumerate() {
                            if user == Some(i) { ui.separator(); ui.label(RichText::new("User").color(pal.text_muted)); }
                            if ui.add(MenuItem::new(&e.name)).clicked() { out.push(Action::LoadExample(i)); }
                        }
                    });
                    ui.separator();
                    if ui.add(MenuItem::new("Add Current Model to User Examples")).clicked() { out.push(Action::AddExample); }
                    if ui.add(MenuItem::new("Open User Examples Folder")).clicked() { out.push(Action::OpenExamples); }
                });
                ui.separator();
                if ui.add(MenuItem::new("Download as Antimony…").shortcut("⌘S").enabled(has)).clicked() { out.push(Action::ExportAnt); }
                if ui.add(MenuItem::new("Download as SBML…").enabled(has)).clicked() { out.push(Action::Export("sbml")); }
                ui.separator();
                if ui.add(MenuItem::new("Close Project").enabled(has)).clicked() { out.push(Action::CloseProject); }
            });
            bar.menu_keep_open("View", |ui| {
                // the toolbar's analyses, by the same names and with the same one chosen
                for (t, l, _) in TASKS {
                    if ui.add(MenuItem::new(l).radio(self.task == t && self.ws_view.is_none()).enabled(has)).clicked() { out.push(Action::SetTask(t)); }
                }
                for (i, w) in self.workspaces.iter().enumerate() {
                    if ui.add(MenuItem::new(w.tab_label()).radio(self.ws_view == Some(i)).enabled(has)).clicked() { out.push(Action::ShowTab(Tab::Workspace(i))); ui.close(); }
                }
                ui.separator();
                if ui.add(MenuItem::new("Sliders").checked(self.settings.show_sliders).enabled(has)).clicked() { out.push(Action::ToggleSliders); }
                if ui.add(MenuItem::new("Light Theme").checked(self.settings.light)).clicked() { out.push(Action::ToggleTheme); }
            });
            bar.menu("Run", |ui| {
                if ui.add(MenuItem::new("Simulate Time Course").enabled(has && !running)).clicked() { out.push(Action::RunTask(Task::TimeCourse)); }
                if ui.add(MenuItem::new("Compute Steady State").enabled(has && !running)).clicked() { out.push(Action::RunTask(Task::Steady)); }
                if ui.add(MenuItem::new("Run Parameter Scan").enabled(has && !running)).clicked() { out.push(Action::RunTask(Task::Scan)); }
                ui.separator();
                if ui.add(MenuItem::new("Run Current Panel").shortcut("⌘↵").enabled(has && can_run)).clicked() { out.push(Action::Run); }
                if ui.add(MenuItem::new("Cancel Run").shortcut("⌘.").enabled(has && can_stop)).clicked() { out.push(Action::Stop); }
            });
            bar.menu("Export", |ui| {
                if ui.add(MenuItem::new("Antimony…").enabled(has)).clicked() { out.push(Action::ExportAnt); }
                if ui.add(MenuItem::new("SBML…").enabled(has)).clicked() { out.push(Action::Export("sbml")); }
                if ui.add(MenuItem::new("SED-ML…").enabled(has)).on_hover_text("The current time-course settings as a SED-ML experiment").clicked() { out.push(Action::Export("sedml")); }
                if ui.add(MenuItem::new("COMBINE archive (.omex)…").enabled(has)).on_hover_text("SBML model plus SED-ML experiment in one archive").clicked() { out.push(Action::Export("omex")); }
                if ui.add(MenuItem::new("Python script (.py)…").enabled(has && (self.task != Task::Stochastic || self.stochastic.is_some())))
                    .on_hover_text("Reproduce the simulation in Python with tellurium")
                    .clicked() { out.push(Action::Export("python")); }
                let table = if self.task == Task::Stochastic { self.stochastic.is_some() }
                    else { self.outcome.as_ref().and_then(Outcome::table).is_some() };
                if ui.add(MenuItem::new("Results as CSV…").enabled(table)).clicked() { out.push(Action::ExportCsv); }
                if ui.add(MenuItem::new("Plot as PNG…").enabled(table)).clicked() { out.push(Action::ExportPng); }
                if ui.add(MenuItem::new("Plot as PDF…").enabled(table)).on_hover_text("Vector PDF of the plot in view").clicked() { out.push(Action::ExportPdf); }
            });
            bar.menu("Help", |ui| {
                if ui.add(MenuItem::new("Antimony Reference")).clicked() { out.push(Action::Url("https://tellurium.readthedocs.io/en/latest/antimony.html")); }
                if ui.add(MenuItem::new("GitHub")).clicked() { out.push(Action::Url("https://github.com/gshinkimchi/hwacha")); }
                ui.separator();
                if ui.add(MenuItem::new("About Hwacha")).clicked() { out.push(Action::About); }
            });
            // BioModels search at the top right edge (#43): the menu row has the room the toolbar lacks
            let Some(p) = &mut self.project else { bar.trailing(|ui| { ui.allocate_ui(egui::vec2(240.0, 30.0), |ui| self.biomodels.search_box(ui, &self.runner)); }); return };
            let ui = bar.ui();
            ui.add_space(16.0);
            match &mut self.renaming {
                Some(name) => {
                    let r = ui.add(egui::TextEdit::singleline(name).desired_width(200.0).id_salt("rename"));
                    r.request_focus();
                    let (enter, esc) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
                    let ok = ui.add(Button::icon(glyphs::CHECK, "Save name").outline()).clicked();
                    let cancel = ui.add(Button::icon(glyphs::X, "Cancel rename").outline()).clicked();
                    if (enter || ok) && !name.trim().is_empty() { p.name = name.trim().to_string(); self.renaming = None; }
                    else if esc || cancel { self.renaming = None; }
                }
                None => {
                    let r = ui.add(egui::Button::new(RichText::new(format!("{}  {}", p.name, glyphs::PENCIL)).color(pal.text_muted)).frame(false).min_size(egui::vec2(0.0, 28.0)))
                        .on_hover_text("Rename project");
                    if r.clicked() { self.renaming = Some(p.name.clone()); }
                }
            }
            bar.trailing(|ui| {
                if ui.add(Button::icon(glyphs::X, "Close project").outline()).clicked() {
                    out.push(Action::CloseProject);
                }
                { ui.allocate_ui(egui::vec2(240.0, 30.0), |ui| self.biomodels.search_box(ui, &self.runner)); };
            });
        });
        self.pending.extend(out);
    }

    /// The toolbar under the menus: file buttons with Iridium's icons, then the analysis panels (as Iridium's toolbar), then Preferences.
    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let has = self.project.is_some();
        let icon = |ui: &mut egui::Ui, key: &'static str, png: &'static [u8], label: &str, tip: &str, on: bool| {
            let img = egui::Image::new(&texture(ui.ctx(), key, png)).fit_to_exact_size(egui::vec2(18.0, 18.0));
            ui.add_enabled(on, egui::Button::image_and_text(img, label).min_size(egui::vec2(0.0, 30.0))).on_hover_text(tip).clicked()
        };
        // wrapped: this is the one place to choose an analysis, so every entry stays in reach in a narrow window
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if icon(ui, "tb-new", include_bytes!("../assets/toolbar/new.png"), "New", "New project (⌘N)", true) { self.push(Action::NewProject); }
            if icon(ui, "tb-open", include_bytes!("../assets/toolbar/open.png"), "Open", "Open an Antimony or SBML file (⌘O)", true) { self.push(Action::Import); }
            if icon(ui, "tb-save", include_bytes!("../assets/toolbar/save.png"), "Save", "Save the model to an Antimony file (⌘S). The project itself saves on its own.", has) { self.push(Action::ExportAnt); }
            ui.separator();
            // the workspaces too: each puts its controls on the left and brings its output tab to the front
            let ws_button = |app: &mut Self, ui: &mut egui::Ui, i: usize| {
                let b = Button::new(app.workspaces[i].tab_label()).enabled(has);
                let tip = if app.workspaces[i].wide() { format!("Open {}", app.workspaces[i].tab_label()) }
                    else { format!("{} panel: settings on the left, output on the right", app.workspaces[i].tab_label()) };
                if ui.add(if app.ws_view == Some(i) { b } else { b.outline() }).on_hover_text(tip).clicked() { app.push(Action::ShowTab(Tab::Workspace(i))); }
            };
            for (t, l, tip) in TASKS {
                let b = Button::new(l).enabled(has);
                if ui.add(if self.task == t && self.ws_view.is_none() { b } else { b.outline() }).on_hover_text(tip).clicked() { self.push(Action::SetTask(t)); }
            }
            for i in 0..self.workspaces.len() { ws_button(self, ui, i); }
            // icon only so the toolbar fits 1280 px; the accessible name stays "Preferences"
            let img = egui::Image::new(&texture(ui.ctx(), "tb-prefs", include_bytes!("../assets/toolbar/preferences.png"))).fit_to_exact_size(egui::vec2(18.0, 18.0));
            let r = ui.add(egui::Button::image(img).min_size(egui::vec2(30.0, 30.0))).on_hover_text("Theme, editor font size and example loading");
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Preferences"));
            if r.clicked() { self.push(Action::Prefs); }
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let pal = Theme::current(ui.ctx()).palette;
        ui.horizontal(|ui| {
            let mut status = None;
            if self.project.is_some() {
                let mut pick = None;
                ui.menu_button(RichText::new(format!("Example Models {}", glyphs::CHEVRON_DOWN)).color(pal.text_muted), |ui| {
                    self.examples = self.store.examples();
                    let user = self.examples.iter().position(|e| e.path.is_some());
                    egui::ScrollArea::vertical().max_height(480.0).show(ui, |ui| {
                        for (i, e) in self.examples.iter().enumerate() {
                            if user == Some(i) { ui.separator(); ui.label(RichText::new("User").color(pal.text_muted)); }
                            if ui.button(&e.name).clicked() { pick = Some(i); ui.close(); }
                        }
                    });
                });
                if let Some(i) = pick { self.push(Action::LoadExample(i)); }
                ui.separator();
                // a workspace's run goes on while another panel is open: say so here
                let busy: Vec<String> = self.workspaces.iter_mut().filter_map(|w| w.running().then(|| w.tab_label().to_string())).collect();
                let (txt, col) = match &self.status {
                    _ if self.run.is_some() => ("Simulating".to_string(), pal.focus),
                    _ if !busy.is_empty() => (format!("Running {}", busy.join(", ")), pal.focus),
                    ModelStatus::Empty => (String::new(), pal.text_muted),
                    ModelStatus::Loading => ("Model Loading".into(), pal.text_muted),
                    ModelStatus::Loaded => ("Model Loaded".into(), pal.success),
                    ModelStatus::Error(e) => (format!("Model Error: {}", e.lines().next().unwrap_or("")), pal.danger),
                };
                status = Some(RichText::new(txt).color(col));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = if self.settings.light { "Dark theme" } else { "Light theme" };
                if ui.add(Button::new(label).outline()).on_hover_text("Switch between the paired dark and light palettes").clicked() {
                    self.push(Action::ToggleTheme);
                }
                ui.separator();
                ui.label(RichText::new("Nitro").color(pal.text_muted)).on_hover_text("RoadRunner Nitro runs inside this process");
                ui.add(Indicator::new(IndicatorState::On));
                if let Some(ms) = self.run_ms {
                    ui.separator();
                    ui.label(RichText::new(format!("Last run {}", fmt_ms(ms))).color(pal.text_muted).monospace());
                }
                // last, in the room that is left: a long model error ends before the items on the right
                if let Some(text) = status {
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let r = ui.add(egui::Label::new(text).truncate());
                        if let ModelStatus::Error(e) = &self.status { r.on_hover_text(e); }
                    });
                }
            });
        });
    }

    fn start_screen(&mut self, ui: &mut egui::Ui) {
        let pal = Theme::current(ui.ctx()).palette;
        ui.vertical_centered(|ui| {
            ui.set_max_width(720.0);
            ui.add_space(24.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("My Projects").size(15.0).strong().color(pal.text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(Button::new("New Project")).clicked() { self.push(Action::NewProject); }
                    if ui.add(Button::new("Import File").outline()).clicked() { self.push(Action::Import); }
                });
            });
            ui.add_space(6.0);
            if self.projects.is_empty() {
                ui.label(RichText::new("No projects yet. Create one with New Project or import an Antimony or SBML file.").color(pal.text_muted));
            }
            egui::Grid::new("projects").num_columns(4).striped(true).min_col_width(170.0).spacing([16.0, 6.0]).show(ui, |ui| {
                ui.label(RichText::new("Name").color(pal.text_muted));
                ui.label(RichText::new("Created").color(pal.text_muted));
                ui.label(RichText::new("Updated").color(pal.text_muted));
                ui.label("");
                ui.end_row();
                for p in self.projects.clone() {
                    if ui.add(egui::Button::new(RichText::new(&p.name).color(pal.text)).frame(false)).on_hover_text("Open project").clicked() {
                        self.push(Action::OpenProject(p.id.clone()));
                    }
                    ui.label(RichText::new(ago(p.created)).color(pal.text_muted));
                    ui.label(RichText::new(ago(p.updated)).color(pal.text_muted));
                    if self.confirm_delete.as_deref() == Some(&p.id) {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("Delete “{}”? This cannot be undone.", p.name)).color(pal.danger));
                            if ui.add(Button::new("Delete").accent(Accent::Red)).clicked() { self.push(Action::DeleteProject(p.id.clone())); }
                            if ui.add(Button::new("Cancel").outline()).clicked() { self.confirm_delete = None; }
                        });
                    } else if ui.add(Button::icon(glyphs::TRASH, "Delete project").outline()).clicked() {
                        self.confirm_delete = Some(p.id.clone());
                    }
                    ui.end_row();
                }
            });
        });
    }

    fn overlays(&mut self, ctx: &egui::Context) {
        let mut open = self.about;
        Modal::new("about", &mut open).heading("About Hwacha").max_width(520.0).show(ctx, |ui| {
            let pal = Theme::current(ui.ctx()).palette;
            let logo = logo(ctx);
            ui.horizontal(|ui| {
                ui.add(egui::Image::new(&logo).fit_to_exact_size(egui::vec2(72.0, 72.0)).corner_radius(8)).widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "Hwacha logo"));
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new(format!("Hwacha {}", env!("CARGO_PKG_VERSION"))).heading());
                    ui.label("Desktop systems-biology modeling and simulation on the RoadRunner Nitro engine, in process.");
                });
            });
            ui.add_space(8.0);
            ui.label(RichText::new(format!("Engine: RoadRunner Nitro {}. GUI: egui with egui-elegance. Written entirely in Rust.", hwacha_engine::roadrunner_nitro::version_str())).color(pal.text_muted));
            ui.label(RichText::new("Supported by NIH grant P41EB023912 (Center for Reproducible Biomedical Modeling).").color(pal.text_muted));
            ui.add_space(8.0);
            ui.label(RichText::new("License: MIT (2026)").color(pal.text_muted));
            ui.label(RichText::new("Built on WebIridium and Iridium from the Sauro Lab, University of Washington. Upstream development was supported by NIH grant P41EB023912 (Center for Reproducible Biomedical Modeling).").color(pal.text_muted));
            egui::CollapsingHeader::new("Annotation data sources and licenses").show(ui, |ui| {
                ui.label("PathwayAnnotator knowledge pack");
                ui.hyperlink_to("BiGG Models · CC BY 4.0 (BRIGHT) and BiGG Models license", "https://bigg.bio");
                ui.hyperlink_to("ChEBI release 257 · CC BY 4.0", "https://www.ebi.ac.uk/chebi");
                ui.hyperlink_to("BioModels curated data · CC0 1.0", "https://www.biomodels.org");
                let sources = include_str!("../assets/annotate/DATA-SOURCES.md");
                if let Some((_, notice)) = sources.split_once("## BiGG Models license notice") {
                    egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                        ui.strong("BiGG Models license notice");
                        for paragraph in notice.trim().split("\n\n") {
                            let text = paragraph.replace("&copy;", "©").replace('\n', " ");
                            ui.label(text);
                        }
                    });
                }
            });
        });
        self.about = open;
        let mut open = self.prefs;
        let before = self.settings.clone();
        Modal::new("prefs", &mut open).heading("Preferences").max_width(420.0).show(ctx, |ui| {
            ui.label(RichText::new("Theme").strong());
            egui::Grid::new("theme_choices").show(ui, |ui| {
                ui.label("Dark theme");
                ui.radio_value(&mut self.settings.dark_theme, DarkTheme::Slate, "Slate");
                ui.radio_value(&mut self.settings.dark_theme, DarkTheme::Charcoal, "Charcoal");
                ui.end_row();
                ui.label("Light theme");
                ui.radio_value(&mut self.settings.light_theme, LightTheme::Frost, "Frost");
                ui.radio_value(&mut self.settings.light_theme, LightTheme::Paper, "Paper");
                ui.end_row();
            });
            ui.separator();
            egui::Grid::new("message_side").show(ui, |ui| {
                ui.label("Messages").on_hover_text("Where error and status messages appear");
                ui.radio_value(&mut self.settings.messages_left, true, "Bottom left");
                ui.radio_value(&mut self.settings.messages_left, false, "Bottom right");
                ui.end_row();
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.label("Editor font size");
                font_spin(ui, &mut self.settings.editor_font);
            });
            #[cfg(feature = "assistant")]
            ui.horizontal(|ui| {
                ui.label("AI output font size");
                font_spin(ui, &mut self.settings.ai_font);
            });
            ui.add(elegance::Checkbox::new(&mut self.settings.auto_simulate, "Simulate an example as soon as it is selected"));
        });
        self.prefs = open;
        if self.settings != before {
            let _ = self.store.save_settings(&self.settings);
            ctx.request_repaint();
        }
        if let Some((name, sbml)) = self.biomodels.show(ctx, &self.runner) { self.import_text(&name, sbml, true, false); }
        let mut keep = self.proposal.is_some();
        if let Some(prop) = self.proposal.clone() {
            let pal = Theme::current(ctx).palette;
            let mut apply = false;
            Modal::new("proposal", &mut keep).heading(format!("Proposed model change: {}", prop.title)).max_width(820.0).show(ctx, |ui| {
                egui::ScrollArea::vertical().max_height(440.0).show(ui, |ui| {
                    for (tag, line) in diff_lines(&self.editor.text, &prop.text) {
                        let (c, bg) = match tag { '+' => (pal.success, pal.success.gamma_multiply(0.12)), '-' => (pal.danger, pal.danger.gamma_multiply(0.12)), _ => (pal.text_muted, egui::Color32::TRANSPARENT) };
                        ui.label(RichText::new(format!("{tag} {line}")).monospace().color(c).background_color(bg));
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add(Button::new("Apply to model").accent(Accent::Green)).clicked() { apply = true; }
                    if ui.add(Button::new("Discard").outline()).clicked() { self.proposal = None; }
                });
            });
            if apply { self.editor.replace(prop.text); self.model_changed(0.0); self.proposal = None; }
            if !keep { self.proposal = None; }
        }
    }
}

pub(crate) fn import_sbml(ctx: &egui::Context, name: &str, text: String) -> String {
    match hwacha_sbml_import::sbml_to_antimony(&text) {
        Ok(imp) => {
            if !imp.warnings.is_empty() {
                let n = imp.warnings.len();
                let more = if n > 6 { format!("\n…and {} more.", n - 6) } else { String::new() };
                Toast::new(format!("Imported {name} with {n} note{}", if n == 1 { "" } else { "s" })).tone(BadgeTone::Warning)
                    .description(format!("{}{more}", imp.warnings[..n.min(6)].join("\n"))).persistent().show(ctx);
            }
            imp.antimony
        }
        Err(error) => {
            Toast::new("SBML was not converted").tone(BadgeTone::Danger).description(error).persistent().show(ctx);
            text
        }
    }
}

impl DockViewer for State {
    type Tab = Tab;
    fn tab(&mut self, tab: &Tab) -> DockTab {
        DockTab::new(self.tab_label(*tab)).closable(false)
    }
    fn ui(&mut self, ui: &mut egui::Ui, tab: &Tab) {
        if self.bridge.server.is_some() {
            self.bridge.tab_rects.insert(*tab, ui.clip_rect());
        }
        match tab {
            Tab::Model => self.model_tab(ui),
            Tab::Workspace(i) => {
                if self.workspaces[*i].wide() { self.workspace(ui, *i, true); ui.separator(); }
                self.workspace(ui, *i, false)
            }
            Tab::Plot => self.plot_tab(ui),
            Tab::Text => self.text_tab(ui),
            Tab::Plot3d => self.plot3d_tab(ui),
            Tab::Steady => self.steady_tab(ui),
        }
    }
}

/// Extensions Import File opens: Antimony text, or SBML (`xml`, `sbml`).

/// The app logo texture, loaded once and kept in egui's memory (menu bar brand, About).
fn logo(ctx: &egui::Context) -> egui::TextureHandle { texture(ctx, "hwacha-logo", crate::LOGO) }

/// A bundled PNG as a texture, loaded once under `key` (logo, toolbar icons).
fn texture(ctx: &egui::Context, key: &'static str, png: &[u8]) -> egui::TextureHandle {
    png_texture(ctx, key, || Some(png.to_vec())).expect("bundled png")
}

/// A PNG as a texture, decoded once under `key` and kept in egui's memory (bundled icons, chat figures and
/// formulas); None if `png` gives nothing or does not decode. ponytail: a failure is kept too, so a file
/// written later under the same path is not seen until restart.
pub(crate) fn png_texture(ctx: &egui::Context, key: &str, png: impl FnOnce() -> Option<Vec<u8>>) -> Option<egui::TextureHandle> {
    let id = egui::Id::unique(("png", key));
    if let Some(t) = ctx.data(|d| d.get_temp::<Option<egui::TextureHandle>>(id)) { return t; }
    let t = png().and_then(|b| image::load_from_memory(&b).ok()).map(|i| {
        let i = i.to_rgba8();
        ctx.load_texture(key, egui::ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], &i), Default::default())
    });
    ctx.data_mut(|d| d.insert_temp(id, t.clone()));
    t
}

/// The `state()` of each workspace in the bit set `drawn` into the project, under its name; true if one changed.
/// Only a drawn workspace can have changed: the others' blocks (Calibrate's fit trajectories) are not rebuilt.
fn keep_states(p: &mut Project, workspaces: &[Box<dyn Workspace>], drawn: u64) -> bool {
    let mut changed = false;
    for (_, w) in workspaces.iter().enumerate().filter(|(i, _)| drawn >> i & 1 == 1) {
        let s = w.state();
        if p.workspaces.get(w.name()) == s.as_ref() { continue; }
        changed = true;
        match s { Some(v) => p.workspaces.insert(w.name().into(), v), None => p.workspaces.remove(w.name()) };
    }
    changed
}

/// Project fingerprint for autosave: everything but bulky history results (count + newest stamp) and the
/// workspace blocks (`keep_states` compares those); neither is copied.
fn fingerprint(p: &mut Project) -> Vec<u8> {
    let (h, w) = (std::mem::take(&mut p.history), std::mem::take(&mut p.workspaces));
    let mut v = serde_json::to_vec(&*p).unwrap_or_default();
    v.extend(format!("{}:{:?}", h.len(), h.first().map(|e| e.when)).bytes());
    (p.history, p.workspaces) = (h, w);
    v
}

/// The slider track: 1/10 to 10x the model value, 0..1 when the value is 0 (§9).
pub(crate) fn range_for(v: f64) -> (f64, f64) {
    if v == 0.0 || !v.is_finite() { (0.0, 1.0) } else if v > 0.0 { (v / 10.0, v * 10.0) } else { (v * 10.0, v / 10.0) }
}

pub(crate) fn save_file(st: &State, kind: &str, ext: &[&str], name: &str, body: impl FnOnce() -> Result<Vec<u8>, String>) {
    let Some(path) = rfd::FileDialog::new().add_filter(kind, ext).set_file_name(name).save_file() else { return };
    if let Err(e) = body().and_then(|b| std::fs::write(&path, b).map_err(|e| e.to_string())) {
        st.error("Not saved", e);
    }
}

fn fmt_ms(ms: f64) -> String { if ms < 1000.0 { format!("{ms:.0} ms") } else { format!("{:.2} s", ms / 1e3) } }

pub(crate) fn ago(t: u64) -> String {
    let d = project::now().saturating_sub(t);
    match d { 0..60 => "just now".into(), 60..3600 => format!("{} min ago", d / 60), 3600..86400 => format!("{} h ago", d / 3600), _ => format!("{} days ago", d / 86400) }
}

/// Line diff (LCS). ponytail: O(n*m) table, fine for models of a few thousand lines.
pub fn diff_lines<'a>(a: &'a str, b: &'a str) -> Vec<(char, &'a str)> {
    let (a, b): (Vec<&str>, Vec<&str>) = (a.lines().collect(), b.lines().collect());
    let mut l = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() { for j in (0..b.len()).rev() { l[i][j] = if a[i] == b[j] { l[i + 1][j + 1] + 1 } else { l[i + 1][j].max(l[i][j + 1]) }; } }
    let (mut i, mut j, mut out) = (0, 0, vec![]);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] { out.push((' ', a[i])); i += 1; j += 1; }
        else if j < b.len() && (i == a.len() || l[i][j + 1] >= l[i + 1][j]) { out.push(('+', b[j])); j += 1; }
        else { out.push(('-', a[i])); i += 1; }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn theme_palette_contrast() {
        use super::{DarkTheme, LightTheme, theme_for};

        let luma = |color| {
            let linear = egui::Rgba::from(color);
            0.2126 * linear.r() + 0.7152 * linear.g() + 0.0722 * linear.b()
        };
        for (name, light, dark_theme, light_theme) in [
            ("Slate", false, DarkTheme::Slate, LightTheme::Frost),
            ("Charcoal", false, DarkTheme::Charcoal, LightTheme::Frost),
            ("Frost", true, DarkTheme::Slate, LightTheme::Frost),
            ("Paper", true, DarkTheme::Slate, LightTheme::Paper),
        ] {
            let p = theme_for(light, dark_theme, light_theme).palette;
            for (surface, bg) in [("window", p.bg), ("card", p.card)] {
                for (role, fg) in [("faint text", p.text_faint), ("success", p.success), ("warning", p.warning), ("danger", p.danger)] {
                    let (fg, bg) = (luma(fg), luma(bg));
                    let ratio = (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05);
                    assert!(ratio >= 4.5, "{name} {role} on {surface}: {ratio:.2}:1");
                }
            }
        }
    }

    #[test]
    fn diff() {
        let d = super::diff_lines("a\nb\nc", "a\nx\nc");
        assert_eq!(d, vec![(' ', "a"), ('+', "x"), ('-', "b"), (' ', "c")]);
    }

    #[test]
    fn biomodels_import_waits_for_simulate() {
        use super::{HwachaApp, ModelStatus, Task};
        use egui_kittest::{Harness, kittest::Queryable};

        let dir = std::env::temp_dir().join(format!("hwacha-biomodels-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = HwachaApp::new(egui::Context::default(), Some(dir.clone()));
        let mut h = Harness::new_ui_state(|ui, app: &mut HwachaApp| app.show(ui), app);
        h.state_mut().st.task = Task::History;
        h.state_mut().st.settings.auto_simulate = true;
        let sbml = include_str!("../../engine/features/sbmlimport/tests/fixtures/BIOMD0000000003.xml");
        h.state_mut().st.import_text("BioModels fixture", sbml.into(), true, false);
        let settle = |h: &mut Harness<'_, HwachaApp>| {
            for _ in 0..600 {
                h.step();
                if !h.state_mut().is_busy() { return; }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("engine work did not finish");
        };
        settle(&mut h);
        assert_eq!(h.state().status(), &ModelStatus::Loaded);
        assert!(h.state().plotted().is_empty());
        h.get_by_label("Simulate").click();
        settle(&mut h);
        assert!(!h.state().plotted().is_empty(), "{:?}", h.state().run_error());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn bridge_queues_behind_a_run_and_handles_a_closed_project() {
        use super::{HwachaApp, Task};
        use std::sync::atomic::AtomicBool;
        use std::time::{Duration, Instant};

        let dir = std::env::temp_dir().join(format!("hwacha-bridge-queue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            |ui, app: &mut Option<HwachaApp>| {
                app.get_or_insert_with(|| HwachaApp::new(ui.ctx().clone(), Some(dir.join("data"))))
                    .show(ui);
            },
            None,
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while h.state_mut().as_mut().unwrap().is_busy() {
            assert!(Instant::now() < deadline, "starter model did not load");
            h.step();
            std::thread::sleep(Duration::from_millis(2));
        }
        let app = h.state_mut().as_mut().unwrap();
        app.start_bridge(&dir).unwrap();
        let session = app.st.runner.session.clone();
        let held_session = session.lock().unwrap();
        app.run_task(Task::TimeCourse);
        h.step();

        std::thread::scope(|scope| {
            let client = scope.spawn(|| crate::bridge::call(
                &dir, "sim.timeCourse", &serde_json::json!({"points": 35}),
                Duration::from_secs(5), &mut |_| {}, &AtomicBool::new(false),
            ));
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                h.step();
                let app = h.state().as_ref().unwrap();
                assert!(app.st.run.is_some(), "the first run must still be active");
                assert!(!client.is_finished(), "the second run must wait");
                if app.st.bridge.has_queued_call() { break; }
                assert!(Instant::now() < deadline, "the second run did not reach the queue");
                std::thread::sleep(Duration::from_millis(2));
            }
            h.state_mut().as_mut().unwrap().close_project();
            h.step();
            assert_eq!(client.join().unwrap(), Err("No project is open.".into()));
        });
        drop(held_session);
        drop(h);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A stopped deterministic run ends in the background and holds its session until then: the next run must not wait for it.
    #[test]
    fn a_stopped_run_does_not_block_the_next() {
        use super::{HwachaApp, Task};
        use std::time::{Duration, Instant};
        let dir = std::env::temp_dir().join(format!("hwacha-stop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            |ui, app: &mut Option<HwachaApp>| {
                app.get_or_insert_with(|| HwachaApp::new(ui.ctx().clone(), Some(dir.join("data")))).show(ui);
            },
            None,
        );
        let settle = |h: &mut egui_kittest::Harness<'_, Option<HwachaApp>>| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while h.state_mut().as_mut().unwrap().is_busy() {
                assert!(Instant::now() < deadline, "still busy");
                h.step();
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        settle(&mut h);
        let session = h.state().as_ref().unwrap().st.runner.session.clone();
        let long_run = session.lock().unwrap();
        let app = h.state_mut().as_mut().unwrap();
        app.run_task(Task::TimeCourse);
        app.stop();
        app.run_task(Task::TimeCourse);
        settle(&mut h);
        assert!(!h.state().as_ref().unwrap().plotted().is_empty());
        drop(long_run);
        drop(h);
        let _ = std::fs::remove_dir_all(dir);
    }
}
