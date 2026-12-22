//! Dispatch local bridge calls from the window's frame loop.
use crate::bridge_view::{self, Controls};
use crate::{
    app::{Action, ModelStatus, State, Tab, Task, range_for},
    bridge::{Call, Server},
    jobs::Job,
    project::{Example, Project, SliderState, Store, TimeCourseSettings},
    sim::{self, MAX_ROWS, sample_indices},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use elegance::DockLayout;
use hwacha_engine::Error;
use hwacha_sbml_import::biomodels;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, atomic::Ordering, mpsc};

const NO_PROJECT: &str = "No project is open.";

#[derive(Default)]
pub(crate) struct Dispatcher {
    pub server: Option<Server>,
    pub startup: Option<std::thread::JoinHandle<std::io::Result<Server>>>,
    pub controls: Option<Arc<Mutex<Controls>>>,
    pub tab_rects: HashMap<Tab, egui::Rect>,
    pub plot_rect: Option<egui::Rect>,
    active: Option<(Call, Wait, Option<String>)>,
    queued: VecDeque<Call>,
}

impl Drop for Dispatcher {
    fn drop(&mut self) {
        // On exit, let an in-flight startup finish so its server can remove the key file.
        if let Some(startup) = self.startup.take() {
            let _ = startup.join();
        }
    }
}

#[cfg(test)]
impl Dispatcher {
    pub(crate) fn has_queued_call(&self) -> bool {
        !self.queued.is_empty()
    }
}

enum Wait {
    Load(Value, bool),
    Run(RunReply, Option<(u64, u64)>),
    Job(Job<Value>),
    Open(Job<Project>, Option<bool>),
    Example(Job<(Example, String)>),
    Export(Job<Vec<u8>>, String, bool),
    Click(Value),
    Capture(Tab, Capture),
    Screenshot(mpsc::Receiver<Reply>),
    Workspace(usize),
}

enum RunReply {
    Simulation(Task),
    Data(Value),
}

enum Capture {
    Tab,
    Plot,
    Png,
    Pdf,
}

type Reply = Result<Value, String>;

enum ResultInFrame {
    Now(Value),
    Later(Wait),
}

use ResultInFrame::{Later, Now};

pub(crate) fn project_changing(app: &mut State) {
    let Some((_, wait, _)) = &app.bridge.active else { return };
    match wait {
        Wait::Job(_) | Wait::Export(..) | Wait::Click(_) | Wait::Screenshot(_) => return,
        Wait::Open(job, _) => job.cancel(),
        Wait::Example(job) => job.cancel(),
        Wait::Workspace(index) => app.workspaces[*index].bridge_cancel(),
        _ => {}
    }
    if let Some((call, _, _)) = app.bridge.active.take() {
        call.reply(Err("The active project changed.".into()));
    }
}

pub(crate) fn run_stopped(app: &mut State) {
    if matches!(app.bridge.active, Some((_, Wait::Run(..) | Wait::Load(_, true), _)))
        && let Some((call, _, _)) = app.bridge.active.take()
    {
        call.reply(Err("Cancelled.".into()));
    }
}

/// Run the UI for a bridge call even when the window is covered or minimized: eframe skips `App::ui`
/// for an occluded window, and that is where calls are handled.
pub(crate) fn wake(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
    ctx.request_repaint();
}

pub(crate) fn poll(app: &mut State, layout: &mut DockLayout<Tab>, ctx: &egui::Context) {
    poll_calls(app, layout, ctx);
    // a call still in progress needs more frames, also while the window is hidden
    if app.bridge.active.is_some() || !app.bridge.queued.is_empty() { wake(ctx); }
}

fn poll_calls(app: &mut State, layout: &mut DockLayout<Tab>, ctx: &egui::Context) {
    if app.bridge.startup.as_ref().is_some_and(|startup| startup.is_finished())
        && let Some(startup) = app.bridge.startup.take()
        && let Ok(Ok(server)) = startup.join()
    {
        app.bridge.server = Some(server);
        app.bridge.controls.get_or_insert_with(|| bridge_view::Input::install(ctx));
    }
    if app.bridge.startup.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(20));
    }
    for _ in 0..16 {
        let Some(call) = app.bridge.server.as_ref().and_then(Server::try_next) else {
            break;
        };
        if call.cancelled() {
            continue;
        }
        if call.action == "app.status" {
            call.reply(Ok(status(app, layout)));
        } else {
            app.bridge.queued.push_back(call);
        }
        ctx.request_repaint();
    }
    if let Some((call, mut wait, project)) = app.bridge.active.take() {
        let result = if !matches!(
            wait,
            Wait::Job(_) | Wait::Export(..) | Wait::Click(_) | Wait::Screenshot(_)
        ) && project.as_deref() != app.project.as_ref().map(|p| p.id.as_str())
        {
            Some(Err("The active project changed.".into()))
        } else if call.cancelled() {
            wait.cancel(app, layout, ctx);
            Some(Err("Cancelled.".into()))
        } else {
            wait.poll(app, layout, ctx, &call)
        };
        match result {
            Some(result) => call.reply(result),
            None => {
                let project = app.project.as_ref().map(|p| p.id.clone());
                app.bridge.active = Some((call, wait, project));
                return;
            }
        }
    }

    // UI-originated simulations and model loads use the same state as bridge calls.
    for _ in 0..16 {
        if app.runs.current.is_some() || app.model.status == ModelStatus::Loading && app.project.is_some() {
            return;
        }
        let Some(call) = app.bridge.queued.pop_front() else {
            return;
        };
        if call.cancelled() {
            continue;
        }
        match handle(app, layout, ctx, &call) {
            Ok(Now(value)) => call.reply(Ok(value)),
            Ok(Later(wait)) => {
                app.bridge.active = Some((call, wait, app.project.as_ref().map(|p| p.id.clone())));
                ctx.request_repaint();
                return;
            }
            Err(error) => call.reply(Err(error)),
        }
        ctx.request_repaint();
    }
}

impl Wait {
    fn cancel(&self, app: &mut State, layout: &mut DockLayout<Tab>, ctx: &egui::Context) {
        match self {
            Self::Run(..) | Self::Load(_, true) => app.act(Action::Stop, layout, ctx),
            Self::Job(job) => job.cancel(),
            Self::Open(job, _) => job.cancel(),
            Self::Example(job) => job.cancel(),
            Self::Workspace(index) => app.workspaces[*index].bridge_cancel(),
            Self::Export(job, ..) => job.cancel(),
            Self::Click(_) => {
                if let Some(controls) = &app.bridge.controls {
                    controls.lock().unwrap().cancel_click();
                }
            }
            Self::Load(_, false) | Self::Capture(..) | Self::Screenshot(_) => {}
        }
    }

    fn poll(&mut self, app: &mut State, layout: &mut DockLayout<Tab>, ctx: &egui::Context, call: &Call) -> Option<Reply> {
        match self {
            Self::Load(_, run)
                if app.model.status == ModelStatus::Loading || *run && app.runs.current.is_some() =>
            {
                None
            }
            Self::Load(value, run) => {
                if value.is_null() {
                    Some(Ok(model_result(app)))
                } else if let ModelStatus::Error(error) = &app.model.status {
                    Some(Err(error.clone()))
                } else if *run && let Some((_, error)) = &app.runs.error {
                    Some(Err(error.clone()))
                } else {
                    Some(Ok(value.take()))
                }
            }
            Self::Run(reply, progress) => {
                if app.runs.progress != *progress {
                    *progress = app.runs.progress;
                    if let Some((done, total)) = *progress {
                        call.progress(json!({"done": done, "total": total}));
                    }
                }
                if app.runs.current.is_some() || app.model.status == ModelStatus::Loading {
                    return None;
                }
                Some(if let Some((_, error)) = &app.runs.error {
                    Err(error.clone())
                } else {
                    match reply {
                        RunReply::Simulation(task) => simulation_result(app, *task),
                        RunReply::Data(data) => Ok(data.take()),
                    }
                })
            }
            Self::Job(job) => {
                for progress in job.progress.try_iter() {
                    call.progress(progress);
                }
                job.take()
            }
            Self::Open(job, simulate) => {
                let project = match job.take()? {
                    Ok(project) => project,
                    Err(error) => return Some(Err(error)),
                };
                let info = project_info(&project);
                if let Some(open) = &app.project && open.id == project.id {
                    return Some(Ok(project_info(open)));
                }
                if !app.save_now() {
                    return Some(Err("The active project could not be saved.".into()));
                }
                app.open(project);
                if let Some(simulate) = *simulate {
                    app.act(Action::SetTask(Task::TimeCourse), layout, ctx);
                    if simulate {
                        app.start(Task::TimeCourse);
                    }
                }
                *self = Self::Load(info, simulate.unwrap_or(false));
                ctx.request_repaint();
                None
            }
            Self::Example(job) => {
                let (example, text) = match job.take()? {
                    Ok(example) => example,
                    Err(error) => return Some(Err(error)),
                };
                app.load_example(text, example.preset, example.x_axis, layout, ctx);
                *self = Self::Load(json!({"name": example.name}), app.settings.auto_simulate);
                None
            }
            Self::Export(job, filename, binary) => Some(
                job.take()?
                    .and_then(|bytes| export_bytes(filename, bytes, *binary)),
            ),
            Self::Workspace(index) => app.with_workspace(*index, ctx, |workspace, ctx| {
                workspace.bridge_poll(ctx, &mut |progress| call.progress(progress))
            }),
            Self::Click(value) => app
                .bridge
                .controls
                .as_ref()?
                .lock()
                .unwrap()
                .click_finished()
                .then(|| Ok(value.take())),
            Self::Capture(tab, capture) => {
                let Some(rect) = app.bridge.tab_rects.get(tab).copied() else {
                    return Some(Err(format!(
                        "The {} tab is not visible.",
                        app.tab_label(*tab)
                    )));
                };
                let plot = app.bridge.plot_rect.map(|plot| rect.intersect(plot))
                    .filter(egui::Rect::is_positive);
                let (rect, filename) = match capture {
                    Capture::Tab => (rect, None),
                    Capture::Plot => (plot.unwrap_or(rect), None),
                    Capture::Png if let Some(plot) = plot => (plot, Some("plot.png")),
                    Capture::Pdf if let Some(plot) = plot => return Some(export_bytes(
                        "plot.pdf", crate::pdf::plot(ctx, plot), true
                    )),
                    Capture::Png | Capture::Pdf => {
                        return Some(Err("No plot to export. Run a simulation first.".into()));
                    }
                };
                *self = Self::Screenshot(bridge_view::screenshot(ctx, Some(rect), filename));
                None
            }
            Self::Screenshot(receiver) => match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("The window did not return a screenshot.".into()))
                }
            },
        }
    }
}

pub(crate) fn read<T: DeserializeOwned>(args: &Value) -> Result<T, String> {
    serde_json::from_value(args.clone()).map_err(|e| format!("Invalid arguments: {e}"))
}

pub(crate) fn required<'a>(args: &'a Value, field: &str) -> Result<&'a str, String> {
    args[field]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("Provide {field}."))
}

pub(crate) fn confirmed(args: &Value) -> Result<(), String> {
    if args["confirm"] == true {
        Ok(())
    } else {
        Err("Deletion requires confirm: true.".into())
    }
}

fn project(app: &State) -> Result<&Project, String> {
    app.project.as_ref().ok_or_else(|| NO_PROJECT.into())
}

fn project_info(project: &Project) -> Value {
    json!({"id": project.id, "name": project.name})
}

pub(crate) fn valid_project_id(id: &str) -> bool {
    !id.contains(['/', '\\', ':']) && !matches!(id, "" | "." | "..")
}

fn status(app: &State, layout: &DockLayout<Tab>) -> Value {
    json!({
        "project": app.project.as_ref().map(project_info),
        "task": format!("{:?}", app.task),
        "tabs": if app.project.is_some() {
            layout.active_tabs().into_iter().map(|tab| app.tab_label(*tab)).collect::<Vec<_>>()
        } else { Vec::new() },
        "theme": if app.settings.light { "light" } else { "dark" },
        "running": app.runs.current.is_some() || matches!(app.bridge.active, Some((_, Wait::Workspace(_), _))),
        "model_status": match (app.project.is_some(), &app.model.status) {
            (true, ModelStatus::Loaded) => "Loaded",
            (true, ModelStatus::Loading) => "Loading",
            (true, ModelStatus::Error(_)) => "Error",
            _ => "Empty",
        },
    })
}

fn model_result(app: &State) -> Value {
    match &app.model.status {
        ModelStatus::Error(error) => {
            json!({"ok": false, "errors": [error], "antimony": app.model.editor.text})
        }
        _ => json!({"ok": true, "antimony": app.model.editor.text}),
    }
}

fn example(store: &Store, name: &str) -> Result<Example, String> {
    store.examples()
        .into_iter()
        .find(|example| example.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| format!("Example {name:?} was not found."))
}

fn handle(
    app: &mut State,
    layout: &mut DockLayout<Tab>,
    ctx: &egui::Context,
    call: &Call,
) -> Result<ResultInFrame, String> {
    let action = call.action.as_str();
    let args = &call.args;
    match action {
        "projects.list" => {
            let store = app.store.clone();
            return Ok(Later(Wait::Job(app.runner.spawn(move |_| {
                Ok(json!({"projects": store.list().into_iter()
                    .map(|p| json!({"id": p.id, "name": p.name, "updated": p.updated})).collect::<Vec<_>>()}))
            }))));
        }
        "projects.create" => return create(app, args),
        "projects.open" => {
            let id = args["id"].as_str().map(str::to_owned);
            let name = if id.is_none() { required(args, "name")?.to_owned() } else { String::new() };
            let store = app.store.clone();
            return Ok(Later(Wait::Open(app.runner.spawn(move |_| {
                let projects = store.list();
                let selected = projects.into_iter().find(|p| match &id {
                    Some(id) => &p.id == id,
                    None => p.name.eq_ignore_ascii_case(&name),
                }).filter(|p| valid_project_id(&p.id)).ok_or_else(|| Error::value("Project was not found."))?;
                store.load(&selected.id).map_err(Error::runtime)
            }), None)));
        }
        "projects.delete" => {
            confirmed(args)?;
            let id = required(args, "id")?;
            if !app.store.list().iter().any(|p| p.id == id)
                || !valid_project_id(id)
            {
                return Err("Project was not found.".into());
            }
            if app.project.as_ref().is_some_and(|p| p.id == id) {
                app.act(Action::CloseProject, layout, ctx);
                if app.project.is_some() {
                    return Err("Project could not be saved.".into());
                }
            }
            app.store.delete(id)?;
            app.refresh_projects();
            return Ok(Now(json!({"deleted": id})));
        }
        "examples.list" => {
            let store = app.store.clone();
            return Ok(Later(Wait::Job(app.runner.spawn(move |_| {
                Ok(json!({"examples": store.examples().into_iter().map(|e| e.name).collect::<Vec<_>>()}))
            }))));
        }
        "biomodels.search" => {
            let query = required(args, "query")?.to_owned();
            return Ok(Later(Wait::Job(app.runner.spawn(move |_| {
                let results = biomodels::search(&query)
                    .map_err(Error::runtime)?
                    .into_iter()
                    .map(|h| json!({"id": h.id, "name": h.name}))
                    .collect::<Vec<_>>();
                Ok(json!({"results": results}))
            }))));
        }
        "biomodels.open" => return download(app, required(args, "id")?, None, true),
        "ui.labels" => {
            let controls = app
                .bridge
                .controls
                .as_ref()
                .ok_or("Window controls are unavailable.")?;
            return Ok(Now(controls.lock().unwrap().labels()));
        }
        "ui.click" => {
            let controls = app
                .bridge
                .controls
                .as_ref()
                .ok_or("Window controls are unavailable.")?;
            let result = controls.lock().unwrap().click(args, call.cancel_flag())?;
            return Ok(Later(Wait::Click(result)));
        }
        "ui.screenshot" => {
            let view = args["view"].as_str().unwrap_or("window");
            if view.eq_ignore_ascii_case("window") {
                return Ok(Later(Wait::Screenshot(bridge_view::screenshot(
                    ctx, None, None,
                ))));
            }
            project(app)?;
            let plot = view.eq_ignore_ascii_case("plot");
            let tab = match view.to_ascii_lowercase().as_str() {
                "plot" => Tab::Plot,
                "steady" => Tab::Steady,
                _ => tab_named(app, layout, view).ok_or("Unknown screenshot view.")?,
            };
            crate::app::bring(layout, tab);
            return Ok(Later(Wait::Capture(tab, if plot { Capture::Plot } else { Capture::Tab })));
        }
        "ui.show" => return show(app, layout, ctx, args),
        _ => {}
    }

    project(app)?;
    match action {
        "projects.rename" => {
            let project = app.project.as_mut().unwrap();
            let old = std::mem::replace(&mut project.name, required(args, "name")?.trim().into());
            let info = project_info(project);
            if !app.save_now() {
                app.project.as_mut().unwrap().name = old;
                return Err("Project could not be saved.".into());
            }
            Ok(Now(info))
        }
        "projects.close" => {
            let info = project_info(project(app)?);
            app.act(Action::CloseProject, layout, ctx);
            if app.project.is_some() {
                return Err("Project could not be saved.".into());
            }
            Ok(Now(json!({"closed": info})))
        }
        "model.get" => Ok(Now(json!({"antimony": app.model.editor.text}))),
        "model.set" => {
            let text = args["antimony"].as_str().ok_or("Provide antimony.")?;
            app.model.editor.replace(text.to_owned());
            app.model_changed(0.0);
            layout.activate(&Tab::Model);
            Ok(Later(Wait::Load(Value::Null, false)))
        }
        "model.undo" => {
            let redo = args["redo"] == true;
            let changed = if redo {
                app.model.editor.redo()
            } else {
                app.model.editor.undo()
            };
            if !changed {
                return Err(if redo {
                    "Nothing to redo."
                } else {
                    "Nothing to undo."
                }
                .into());
            }
            app.model_changed(0.0);
            layout.activate(&Tab::Model);
            Ok(Later(Wait::Load(Value::Null, false)))
        }
        "examples.load" => {
            let name = required(args, "name")?.to_owned();
            let store = app.store.clone();
            Ok(Later(Wait::Example(app.runner.spawn(move |_| {
                let example = example(&store, &name).map_err(Error::runtime)?;
                let text = example.model().map_err(Error::runtime)?;
                Ok((example, text))
            }))))
        }
        "sim.timeCourse" | "sim.steadyState" | "sim.scan" | "sim.stochastic" => {
            simulate(app, layout, ctx, action, args)
        }
        "sliders.set" | "sliders.reset" => sliders(app, layout, ctx, action, args),
        "sliders.copyToModel" => {
            if let Some(text) = crate::panels::slider_model_text(project(app)?, &app.model.editor.text)? {
                app.model.editor.replace(text);
                app.model_changed(0.0);
                Ok(Later(Wait::Load(Value::Null, false)))
            } else {
                Ok(Now(model_result(app)))
            }
        }
        "history.list" => Ok(Now(json!({"runs": project(app)?.history.iter().enumerate()
            .map(|(index, h)| json!({"index": index, "kind": h.kind, "time": h.when})).collect::<Vec<_>>()}))),
        "history.restore" | "history.delete" => {
            let index = args["index"]
                .as_u64()
                .and_then(|i| usize::try_from(i).ok())
                .filter(|i| *i < app.project.as_ref().unwrap().history.len())
                .ok_or("Run was not found.")?;
            if action == "history.delete" {
                confirmed(args)?;
                app.project.as_mut().unwrap().history.remove(index);
                Ok(Now(json!({"deleted": index})))
            } else {
                app.act(Action::Restore(index, args["run"] == true), layout, ctx);
                Ok(Later(Wait::Load(
                    json!({"restored": index}),
                    args["run"] == true,
                )))
            }
        }
        "graph.options" => graph_options(app, layout, args),
        "plot3d.set" => plot3d(app, layout, ctx, args),
        action if action.contains('.') => workspace(app, layout, ctx, action, args),
        "export" if matches!(args["kind"].as_str(), Some("png" | "pdf")) => {
            let tab = layout
                .active_tabs()
                .into_iter()
                .copied()
                .find(|tab| {
                    matches!(tab, Tab::Plot | Tab::Plot3d | Tab::Steady)
                        && app.bridge.plot_rect.is_some()
                })
                .unwrap_or(Tab::Plot);
            layout.activate(&tab);
            let capture = if args["kind"] == "pdf" { Capture::Pdf } else { Capture::Png };
            Ok(Later(Wait::Capture(tab, capture)))
        }
        "export" => export(app, args),
        _ => Err(format!("Unknown bridge action {action:?}.")),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Create {
    name: Option<String>,
    antimony: Option<String>,
    sbml: Option<String>,
    example: Option<String>,
    biomodels_id: Option<String>,
    simulate: Option<bool>,
}

fn create(app: &mut State, args: &Value) -> Result<ResultInFrame, String> {
    let args: Create = read(args)?;
    let simulate = args.simulate.unwrap_or(true);
    if [
        args.antimony.is_some(),
        args.sbml.is_some(),
        args.example.is_some(),
        args.biomodels_id.is_some(),
    ]
    .into_iter()
    .filter(|given| *given)
    .count()
        > 1
    {
        return Err("Choose one model source.".into());
    }
    if let Some(id) = args.biomodels_id {
        return download(app, &id, args.name, simulate);
    }
    let simulate = simulate && (args.example.is_some() || args.sbml.is_some() || args.antimony.is_some());
    let store = app.store.clone();
    let egui = app.runner.egui.clone();
    let job = app.runner.spawn(move |ctx| {
        if let Some(name) = args.example {
            let example = example(&store, &name).map_err(Error::runtime)?;
            let text = example.model().map_err(Error::runtime)?;
            return store.create_with(args.name.as_deref().unwrap_or(&example.name), &text, |p| {
                if let Some((start, end, points)) = example.preset {
                    (p.time_course.start, p.time_course.end, p.time_course.points) = (start, end, points);
                }
                p.x_axis = example.x_axis.unwrap_or("time").into();
            }, || ctx.cancel_flag().load(Ordering::Relaxed)).map_err(Error::runtime);
        }
        let name = args.name.as_deref().unwrap_or("Untitled");
        let text = match args.sbml {
            Some(sbml) => crate::app::import_sbml(&egui, name, sbml),
            None => args.antimony.unwrap_or_else(|| "model empty()\nend\n".into()),
        };
        store.create_with(name, &text, |_| {}, || ctx.cancel_flag().load(Ordering::Relaxed)).map_err(Error::runtime)
    });
    Ok(Later(Wait::Open(job, Some(simulate))))
}

fn download(
    app: &State,
    id: &str,
    name: Option<String>,
    simulate: bool,
) -> Result<ResultInFrame, String> {
    let id = id.to_owned();
    let store = app.store.clone();
    let egui = app.runner.egui.clone();
    Ok(Later(Wait::Open(
        app.runner.spawn(move |ctx| {
            let sbml = biomodels::download(&id).map_err(Error::runtime)?;
            let name = name.unwrap_or_else(|| {
                biomodels::cached()
                    .and_then(|entries| {
                        entries
                            .iter()
                            .find(|(hit, _)| hit.id == id)
                            .map(|(hit, _)| hit.name.clone())
                    })
                    .unwrap_or(id)
            });
            let text = crate::app::import_sbml(&egui, &name, sbml);
            store.create_with(&name, &text, |_| {}, || ctx.cancel_flag().load(Ordering::Relaxed)).map_err(Error::runtime)
        }),
        Some(simulate),
    )))
}

fn show(
    app: &mut State,
    layout: &mut DockLayout<Tab>,
    ctx: &egui::Context,
    args: &Value,
) -> Result<ResultInFrame, String> {
    let task = args["task"]
        .as_str()
        .map(|task| match task {
            "TimeCourse" => Ok(Task::TimeCourse),
            "Steady" => Ok(Task::Steady),
            "Scan" => Ok(Task::Scan),
            "Stochastic" => Ok(Task::Stochastic),
            "History" => Ok(Task::History),
            _ => Err("Unknown task."),
        })
        .transpose()?;
    let tab = args["tab"]
        .as_str()
        .map(|label| tab_named(app, layout, label).ok_or("Unknown tab."))
        .transpose()?;
    let light = args["theme"]
        .as_str()
        .map(|theme| match theme.to_ascii_lowercase().as_str() {
            "light" => Ok(true),
            "dark" => Ok(false),
            _ => Err("Theme must be light or dark."),
        })
        .transpose()?;
    if let Some(t) = task {
        app.act(Action::SetTask(t), layout, ctx);
    }
    if let Some(tab) = tab {
        app.act(Action::ShowTab(tab), layout, ctx);
    }
    if light.is_some_and(|light| light != app.settings.light) {
        app.act(Action::ToggleTheme, layout, ctx);
    }
    if args["sliders"]
        .as_bool()
        .is_some_and(|show| show != app.settings.show_sliders)
    {
        app.act(Action::ToggleSliders, layout, ctx);
    }
    Ok(Now(status(app, layout)))
}

fn tab_named(app: &State, layout: &DockLayout<Tab>, label: &str) -> Option<Tab> {
    layout
        .tabs()
        .into_iter()
        .copied()
        // a workspace has a tab in the dock only while it is chosen
        .chain((0..app.workspaces.len()).map(Tab::Workspace))
        .find(|tab| app.tab_label(*tab).eq_ignore_ascii_case(label))
}

#[derive(Deserialize)]
struct TimeArgs {
    start: Option<f64>,
    end: Option<f64>,
    points: Option<usize>,
    selections: Option<Vec<String>>,
    repeats: Option<usize>,
    seed: Option<u64>,
}

#[derive(Deserialize)]
struct ScanArgs {
    parameter: String,
    min: f64,
    max: f64,
    count: usize,
    log: Option<bool>,
    steady: Option<bool>,
}

fn time_settings(time: &mut TimeCourseSettings, args: &TimeArgs) -> Result<(), String> {
    time.start = args.start.unwrap_or(time.start);
    time.end = args.end.unwrap_or(time.end);
    time.points = args.points.unwrap_or(time.points);
    if time.end <= time.start || time.points < 2 {
        return Err("End must be after start and points must be at least 2.".into());
    }
    Ok(())
}

fn model_ready(app: &State) -> Result<(), String> {
    if let ModelStatus::Error(error) = &app.model.status {
        Err(error.clone())
    } else {
        Ok(())
    }
}

fn simulate(
    app: &mut State,
    layout: &mut DockLayout<Tab>,
    ctx: &egui::Context,
    action: &str,
    args: &Value,
) -> Result<ResultInFrame, String> {
    model_ready(app)?;
    let p = app.project.as_mut().unwrap();
    let task = match action {
        "sim.timeCourse" => {
            let args: TimeArgs = read(args)?;
            let mut time = p.time_course.clone();
            time_settings(&mut time, &args)?;
            // a name that the model does not have would fail this run and stay in the project, out of the Y Axis list
            let known: Vec<String> = app.model.info.as_ref().into_iter().flat_map(sim::variable_groups).flat_map(|(_, names)| names).collect();
            if let Some(name) = args.selections.iter().flatten().find(|name| !known.contains(name)) {
                return Err(format!("Unknown variable {name:?}. The model has: {}.", known.join(", ")));
            }
            if time.start < 0.0 || time.end > 1e7 || time.points > 10_000_000 {
                return Err("Time must be between 0 and 10,000,000 and points at most 10,000,000.".into());
            }
            p.time_course = time;
            if let Some(selections) = args.selections {
                p.selection = selections;
            }
            Task::TimeCourse
        }
        "sim.stochastic" => {
            let args: TimeArgs = read(args)?;
            p.stochastic.configure_run(args.start, args.end, args.points, args.repeats, args.seed)?;
            Task::Stochastic
        }
        "sim.scan" => {
            let args: ScanArgs = read(args)?;
            let log = args.log.unwrap_or(false);
            sim::scan_values(args.min, args.max, args.count, log)?;
            if !app
                .model.info
                .as_ref()
                .into_iter()
                .flat_map(sim::settable)
                .any(|(name, _, _)| name == args.parameter)
            {
                return Err(format!("Unknown scan parameter {:?}.", args.parameter));
            }
            p.scan = crate::project::ScanSettings {
                parameter: args.parameter,
                min: args.min,
                max: args.max,
                count: args.count,
                log,
                steady: args.steady.unwrap_or(false),
                ..Default::default()
            };
            Task::Scan
        }
        _ => Task::Steady,
    };
    app.act(Action::RunTask(task), layout, ctx);
    layout.activate(&if task == Task::Steady {
        Tab::Steady
    } else {
        Tab::Plot
    });
    Ok(Later(Wait::Run(RunReply::Simulation(task), None)))
}

fn table(columns: &[String], rows: &[Vec<f64>]) -> Value {
    let sample = sample_indices(rows.len()).map(|i| &rows[i]).collect::<Vec<_>>();
    json!({"columns": columns, "rows": sample, "downsampled": rows.len() > MAX_ROWS, "plotted": true})
}

fn simulation_result(app: &State, task: Task) -> Reply {
    if task == Task::Steady {
        let steady = app.results.steady.as_ref().ok_or("No steady-state result.")?;
        let len = steady.concentrations.len();
        let (names, rows): (Vec<_>, Vec<_>) = sample_indices(len)
            .map(|i| (&steady.concentrations[i].name, [steady.concentrations[i].value]))
            .unzip();
        let mut result = serde_json::to_value(steady).map_err(|e| e.to_string())?;
        result["columns"] = json!(["concentration"]);
        result["rows"] = json!(rows);
        result["rowNames"] = json!(names);
        result["downsampled"] = json!(len > MAX_ROWS);
        result["plotted"] = json!(true);
        return Ok(result);
    }
    if task == Task::Stochastic {
        return app
            .results.stochastic
            .as_ref()
            .map(|(t, _, _)| table(&t.column_names, &t.rows))
            .ok_or("No stochastic result.".into());
    }
    app.results.outcome
        .as_ref()
        .and_then(sim::Outcome::table)
        .map(|t| table(&t.columns, &t.rows))
        .ok_or("No simulation result.".into())
}

fn sliders(
    app: &mut State,
    layout: &mut DockLayout<Tab>,
    ctx: &egui::Context,
    action: &str,
    args: &Value,
) -> Result<ResultInFrame, String> {
    model_ready(app)?;
    let adjustable = app.model.info.as_ref().map(sim::slidable).unwrap_or_default();
    let p = app.project.as_mut().unwrap();
    if action == "sliders.set" {
        let changes: BTreeMap<String, f64> = read(&args["values"])?;
        for name in changes.keys() {
            if !adjustable.iter().any(|(id, _, _)| id == name) {
                return Err(format!("Unknown slider {name:?}."));
            }
        }
        for (name, value) in changes {
            if let Some(slider) = p.sliders.iter_mut().find(|s| s.name == name) {
                slider.value = value;
                if value < slider.min || value > slider.max {
                    (slider.min, slider.max) = range_for(value);
                }
            } else {
                let (_, label, model_value) =
                    adjustable.iter().find(|(id, _, _)| id == &name).unwrap();
                let (min, max) = range_for(*model_value);
                p.sliders.push(SliderState {
                    name,
                    label: label.clone(),
                    value,
                    min: min.min(value),
                    max: max.max(value),
                    model_value: *model_value,
                });
            }
        }
    } else {
        let ids: Option<Vec<String>> = read(&args["ids"])?;
        for id in ids.iter().flatten() {
            if !p.sliders.iter().any(|s| &s.name == id) {
                return Err(format!("Unknown slider {id:?}."));
            }
        }
        for slider in &mut p.sliders {
            if ids.as_ref().is_none_or(|ids| ids.contains(&slider.name)) {
                slider.value = slider.model_value;
            }
        }
    }
    let values: BTreeMap<_, _> = p
        .sliders
        .iter()
        .map(|s| (s.name.clone(), s.value))
        .collect();
    app.act(Action::SetTask(Task::TimeCourse), layout, ctx);
    layout.activate(&Tab::Plot);
    app.runs.slider_change += 1;
    app.start_run(Task::TimeCourse, false, true);
    Ok(Later(Wait::Run(
        RunReply::Data(json!({"values": values, "plotted": true})),
        None,
    )))
}

fn export_bytes(filename: &str, bytes: Vec<u8>, binary: bool) -> Reply {
    if binary {
        Ok(json!({"filename": filename, "base64": STANDARD.encode(bytes)}))
    } else {
        Ok(
            json!({"filename": filename, "text": String::from_utf8(bytes).map_err(|e| e.to_string())?}),
        )
    }
}

fn export(app: &State, args: &Value) -> Result<ResultInFrame, String> {
    let name = &project(app)?.name;
    let kind = match required(args, "kind")? {
        "antimony" => {
            return Ok(Now(
                json!({"filename": format!("{name}.ant"), "text": app.model.editor.text}),
            ));
        }
        "csv" => {
            let t = app.results_table().ok_or("No results to export.")?;
            return Ok(Now(
                json!({"filename": "results.csv", "text": sim::csv(&t.columns, &t.rows)}),
            ));
        }
        "sbml" => ("sbml", "xml"),
        "python" => ("python", "py"),
        "sedml" => ("sedml", "sedml"),
        "omex" => ("omex", "omex"),
        _ => return Err("Unknown export format.".into()),
    };
    Ok(Later(Wait::Export(
        app.export_job(kind.0),
        format!("{name}.{}", kind.1),
        kind.0 == "omex",
    )))
}

fn workspace(
    app: &mut State,
    layout: &mut DockLayout<Tab>,
    ctx: &egui::Context,
    action: &str,
    args: &Value,
) -> Result<ResultInFrame, String> {
    let (group, command) = action.split_once('.').unwrap();
    let name = match group {
        "calibrate" => "calibration",
        "validate" => "validation",
        name => name,
    };
    let index = app
        .workspaces
        .iter()
        .position(|workspace| workspace.name() == name)
        .ok_or_else(|| format!("Unknown bridge action {action:?}."))?;
    let result = app.with_workspace(index, ctx, |workspace, ctx| {
        workspace.bridge_start(ctx, command, args)
    })?;
    crate::app::bring(layout, Tab::Workspace(index));
    Ok(match result {
        Some(value) => Now(value),
        None => Later(Wait::Workspace(index)),
    })
}

#[derive(Deserialize)]
struct LineOptions {
    color: Option<String>,
    dash: Option<String>,
    width: Option<f32>,
}

fn line_width(width: f32) -> Result<f32, String> {
    if width.is_finite() && (0.5..=6.0).contains(&width) {
        Ok(width)
    } else {
        Err("Line width must be between 0.5 and 6.".into())
    }
}

fn graph_options(
    app: &mut State,
    layout: &mut DockLayout<Tab>,
    args: &Value,
) -> Result<ResultInFrame, String> {
    let width: Option<f32> = read(&args["lineWidth"])?;
    let width = width.map(line_width).transpose()?;
    let series: Option<BTreeMap<String, LineOptions>> = read(&args["series"])?;
    let y_range: Option<[f64; 2]> = read(&args["yRange"])?;
    if let Some([low, high]) = y_range
        && low >= high
    {
        return Err("The Y minimum must be below the maximum.".into());
    }
    let log_x: Option<bool> = read(&args["logX"])?;
    let log_y: Option<bool> = read(&args["logY"])?;
    let grid: Option<bool> = read(&args["grid"])?;
    let mut changes = Vec::new();
    for (name, style) in series.into_iter().flatten() {
        let color = style
            .color
            .map(|code| {
                let hex = code
                    .strip_prefix('#')
                    .filter(|hex| hex.len() == 6)
                    .ok_or("Use a color in #rrggbb format.")?;
                let rgb = u32::from_str_radix(hex, 16)
                    .map_err(|_| "Use a color in #rrggbb format.")?
                    .to_be_bytes();
                Ok::<_, &str>([rgb[1], rgb[2], rgb[3]])
            })
            .transpose()?;
        let dash = style
            .dash
            .map(|dash| match dash.as_str() {
                "solid" => Ok(0),
                "dashed" => Ok(1),
                "dotted" => Ok(2),
                _ => Err("Dash must be solid, dashed or dotted."),
            })
            .transpose()?;
        changes.push((name, color, dash, style.width.map(line_width).transpose()?));
    }

    let project = app.project.as_mut().unwrap();
    if let Some(width) = width {
        project.line_width = width;
        for style in project.line_styles.values_mut() {
            style.width = None;
        }
    }
    if let Some(log_x) = log_x {
        project.log_x = log_x;
    }
    if let Some(log_y) = log_y {
        project.log_y = log_y;
    }
    if let Some(grid) = grid {
        project.grid = grid;
    }
    if args.get("yRange").is_some() {
        project.y_fixed = y_range.is_some();
        if let Some([low, high]) = y_range {
            (project.y_min, project.y_max) = (low, high);
        }
    }
    for (name, color, dash, width) in changes {
        if let Some(color) = color {
            project.colors.insert(name.clone(), color);
        }
        let style = project.line_styles.entry(name).or_default();
        if let Some(dash) = dash {
            style.dash = Some(dash);
        }
        if let Some(width) = width {
            style.width = Some(width);
        }
    }
    layout.activate(&Tab::Plot);
    Ok(Now(
        json!({"lineWidth": project.line_width, "logX": project.log_x, "logY": project.log_y,
        "grid": project.grid, "yRange": project.y_fixed.then_some([project.y_min, project.y_max])}),
    ))
}

fn plot3d(
    app: &mut State,
    layout: &mut DockLayout<Tab>,
    ctx: &egui::Context,
    args: &Value,
) -> Result<ResultInFrame, String> {
    let mode = required(args, "mode")?;
    let axes = match mode {
        "series" => None,
        "trajectory" => {
            model_ready(app)?;
            let opts = app.trajectory_variables();
            let axes: Option<[String; 3]> = read(&args["axes"])?;
            let axes = axes
                .or_else(|| app.traj.clone())
                .unwrap_or_else(|| crate::plot3d::default_xyz(&opts));
            if let Some(axis) = axes.iter().find(|axis| !opts.contains(axis)) {
                return Err(format!("Unknown trajectory axis {axis:?}."));
            }
            Some(axes)
        }
        _ => return Err("3D mode must be series or trajectory.".into()),
    };
    app.traj.clone_from(&axes);
    crate::plot3d::set_trajectory(ctx, axes.clone());
    if axes.is_some() && app.task != Task::TimeCourse {
        app.act(Action::SetTask(Task::TimeCourse), layout, ctx);
    }
    layout.activate(&Tab::Plot3d);
    let value = json!({"mode": mode, "axes": axes});
    if axes.as_ref().is_some_and(|axes| !matches!(&app.results.outcome,
        Some(sim::Outcome::TimeCourse(table)) if axes.iter().all(|axis| table.columns.contains(axis)))) {
        app.start(Task::TimeCourse);
        Ok(Later(Wait::Run(RunReply::Data(value), None)))
    } else {
        Ok(Now(value))
    }
}
