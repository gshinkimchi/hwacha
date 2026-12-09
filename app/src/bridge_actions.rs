//! Dispatch local bridge calls from the window's frame loop.
use crate::bridge_view::{self, Controls};
use crate::{
    app::{Action, ModelStatus, State, Tab, Task, range_for},
    bridge::{Call, Server},
    jobs::Job,
    project::{Project, SliderState, TimeCourseSettings},
    sim,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use elegance::DockLayout;
use hwacha_engine::Error;
use hwacha_sbml_import::biomodels;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, mpsc};

const NO_PROJECT: &str = "No project is open.";

#[derive(Default)]
pub(crate) struct Dispatcher {
    pub server: Option<Server>,
    pub controls: Option<Arc<Mutex<Controls>>>,
    pub tab_rects: HashMap<Tab, egui::Rect>,
    active: Option<(Call, Wait, Option<String>)>,
    queued: VecDeque<Call>,
}

enum Wait {
    Load(Value, bool),
    Run(RunReply, Option<(u64, u64)>),
    Job(Job<Value>),
    Export(Job<Vec<u8>>, String, bool),
    Import(Job<(String, String)>, bool),
    Click(Value),
    Capture(Tab, bool, bool),
    Pdf,
    Screenshot(mpsc::Receiver<Reply>),
    Workspace(usize),
}

enum RunReply {
    Simulation(Task),
    Data(Value),
}

type Reply = Result<Value, String>;

enum ResultInFrame {
    Now(Value),
    Later(Wait),
}

use ResultInFrame::{Later, Now};

pub(crate) fn poll(app: &mut State, layout: &mut DockLayout<Tab>, ctx: &egui::Context) {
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
        let result = if call.cancelled() {
            wait.cancel(app, layout, ctx);
            Some(Err("Cancelled.".into()))
        } else if !matches!(
            wait,
            Wait::Job(_) | Wait::Export(..) | Wait::Click(_) | Wait::Screenshot(_)
        ) && project.as_deref() != app.project.as_ref().map(|p| p.id.as_str())
        {
            Some(Err("The active project changed.".into()))
        } else {
            wait.poll(app, ctx, &call)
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
        if app.run.is_some() || app.status == ModelStatus::Loading && app.project.is_some() {
            return;
        }
        let Some(call) = app.bridge.queued.pop_front() else {
            return;
        };
        if call.cancelled() {
            continue;
        }
        match handle(app, layout, ctx, &call.action, &call.args) {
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
            Self::Workspace(index) => app.workspaces[*index].bridge_cancel(),
            Self::Export(job, ..) => job.cancel(),
            Self::Import(job, ..) => job.cancel(),
            Self::Load(_, false)
            | Self::Click(_)
            | Self::Capture(..)
            | Self::Pdf
            | Self::Screenshot(_) => {}
        }
    }

    fn poll(&mut self, app: &mut State, ctx: &egui::Context, call: &Call) -> Option<Reply> {
        match self {
            Self::Load(_, run)
                if app.status == ModelStatus::Loading || *run && app.run.is_some() =>
            {
                None
            }
            Self::Load(value, run) => {
                if value.is_null() {
                    Some(Ok(model_result(app)))
                } else if let ModelStatus::Error(error) = &app.status {
                    Some(Err(error.clone()))
                } else if *run && let Some((_, error)) = &app.run_error {
                    Some(Err(error.clone()))
                } else {
                    Some(Ok(value.take()))
                }
            }
            Self::Run(reply, progress) => {
                if app.progress != *progress {
                    *progress = app.progress;
                    if let Some((done, total)) = *progress {
                        call.progress(json!({"done": done, "total": total}));
                    }
                }
                if app.run.is_some() || app.status == ModelStatus::Loading {
                    return None;
                }
                Some(if let Some((_, error)) = &app.run_error {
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
            Self::Capture(tab, plot, export) => {
                let Some(rect) = app.bridge.tab_rects.get(tab).copied() else {
                    return Some(Err(format!(
                        "The {} tab is not visible.",
                        app.tab_label(*tab)
                    )));
                };
                let rect = if *plot && app.plot_rect.is_positive() {
                    rect.intersect(app.plot_rect)
                } else {
                    rect
                };
                *self = Self::Screenshot(bridge_view::screenshot(
                    ctx,
                    Some(rect),
                    export.then_some("plot.png"),
                ));
                None
            }
            Self::Pdf => Some(if app.plot_rect.is_positive() {
                export_bytes("plot.pdf", crate::pdf::plot(ctx, app.plot_rect), true)
            } else {
                Err("No plot to export. Run a simulation first.".into())
            }),
            Self::Screenshot(receiver) => match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("The window did not return a screenshot.".into()))
                }
            },
            Self::Import(job, simulate) => {
                let (name, sbml) = match job.take()? {
                    Ok(model) => model,
                    Err(e) => return Some(Err(e)),
                };
                if let Err(e) = app.create_import(&name, sbml, true, *simulate) {
                    return Some(Err(e));
                }
                let value = project_info(app.project.as_ref().unwrap());
                *self = Self::Load(value, *simulate);
                None
            }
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

fn status(app: &State, layout: &DockLayout<Tab>) -> Value {
    json!({
        "project": app.project.as_ref().map(project_info),
        "task": format!("{:?}", app.task),
        "tabs": if app.project.is_some() {
            layout.active_tabs().into_iter().map(|tab| app.tab_label(*tab)).collect::<Vec<_>>()
        } else { Vec::new() },
        "theme": if app.settings.light { "light" } else { "dark" },
        "running": app.run.is_some() || matches!(app.bridge.active, Some((_, Wait::Workspace(_), _))),
        "model_status": match (app.project.is_some(), &app.status) {
            (true, ModelStatus::Loaded) => "Loaded",
            (true, ModelStatus::Loading) => "Loading",
            (true, ModelStatus::Error(_)) => "Error",
            _ => "Empty",
        },
    })
}

fn model_result(app: &State) -> Value {
    match &app.status {
        ModelStatus::Error(error) => {
            json!({"ok": false, "errors": [error], "antimony": app.editor.text})
        }
        _ => json!({"ok": true, "antimony": app.editor.text}),
    }
}

fn example(app: &mut State, name: &str) -> Result<usize, String> {
    app.examples = app.store.examples();
    app.examples
        .iter()
        .position(|example| example.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| format!("Example {name:?} was not found."))
}

fn handle(
    app: &mut State,
    layout: &mut DockLayout<Tab>,
    ctx: &egui::Context,
    action: &str,
    args: &Value,
) -> Result<ResultInFrame, String> {
    match action {
        "projects.list" => {
            return Ok(Now(json!({"projects": app.store.list().into_iter()
            .map(|p| json!({"id": p.id, "name": p.name, "updated": p.updated})).collect::<Vec<_>>()})));
        }
        "projects.create" => return create(app, args),
        "projects.open" => {
            let projects = app.store.list();
            let selected = if let Some(id) = args["id"].as_str() {
                projects.iter().find(|p| p.id == id)
            } else {
                let name = required(args, "name")?;
                projects.iter().find(|p| p.name.eq_ignore_ascii_case(name))
            }
            .ok_or("Project was not found.")?;
            let p = app.store.load(&selected.id)?;
            let info = project_info(&p);
            app.open(p);
            return Ok(Later(Wait::Load(info, false)));
        }
        "projects.delete" => {
            confirmed(args)?;
            let id = required(args, "id")?;
            if !app.store.list().iter().any(|p| p.id == id)
                || id.contains(['/', '\\'])
                || matches!(id, "." | "..")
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
            return Ok(Now(
                json!({"examples": app.store.examples().into_iter().map(|e| e.name).collect::<Vec<_>>()}),
            ));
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
            let result = controls.lock().unwrap().click(args)?;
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
            layout.activate(&tab);
            return Ok(Later(Wait::Capture(tab, plot, false)));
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
        "model.get" => Ok(Now(json!({"antimony": app.editor.text}))),
        "model.set" => {
            let text = args["antimony"].as_str().ok_or("Provide antimony.")?;
            app.editor.replace(text.to_owned());
            app.model_changed(0.0);
            layout.activate(&Tab::Model);
            Ok(Later(Wait::Load(Value::Null, false)))
        }
        "model.undo" => {
            let redo = args["redo"] == true;
            let changed = if redo {
                app.editor.redo()
            } else {
                app.editor.undo()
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
            let index = example(app, required(args, "name")?)?;
            let name = app.examples[index].name.clone();
            app.act(Action::LoadExample(index), layout, ctx);
            if app.status != ModelStatus::Loading {
                return Err(format!("Could not load {name}."));
            }
            Ok(Later(Wait::Load(
                json!({"name": name}),
                app.settings.auto_simulate,
            )))
        }
        "sim.timeCourse" | "sim.steadyState" | "sim.scan" | "sim.stochastic" => {
            simulate(app, layout, ctx, action, args)
        }
        "sliders.set" | "sliders.reset" => sliders(app, layout, ctx, action, args),
        "sliders.copyToModel" => {
            if let Some(text) = crate::panels::slider_model_text(project(app)?, &app.editor.text) {
                app.editor.replace(text);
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
                    app.plot_rect.is_positive()
                        && matches!(tab, Tab::Plot | Tab::Plot3d | Tab::Steady)
                })
                .unwrap_or(Tab::Plot);
            layout.activate(&tab);
            if args["kind"] == "pdf" {
                Ok(Later(Wait::Pdf))
            } else {
                Ok(Later(Wait::Capture(tab, true, true)))
            }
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
    if let Some(name) = args.example {
        let index = example(app, &name)?;
        let example = &app.examples[index];
        let mut p = app.store.create(
            args.name.as_deref().unwrap_or(&example.name),
            &example.model()?,
        )?;
        if let Some((a, b, n)) = example.preset {
            (p.time_course.start, p.time_course.end, p.time_course.points) = (a, b, n);
        }
        p.x_axis = example.x_axis.unwrap_or("time").into();
        app.store.save(&p)?;
        app.open(p);
        if simulate {
            app.start(Task::TimeCourse);
        }
    } else {
        let sbml = args.sbml.is_some();
        let has_model = sbml || args.antimony.is_some();
        let text = args
            .sbml
            .or(args.antimony)
            .unwrap_or_else(|| "model empty()\nend\n".into());
        app.create_import(
            args.name.as_deref().unwrap_or("Untitled"),
            text,
            sbml,
            simulate && has_model,
        )?;
    }
    Ok(Later(Wait::Load(project_info(project(app)?), simulate)))
}

fn download(
    app: &State,
    id: &str,
    name: Option<String>,
    simulate: bool,
) -> Result<ResultInFrame, String> {
    let id = id.to_owned();
    Ok(Later(Wait::Import(
        app.runner.spawn(move |_| {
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
            Ok((name, sbml))
        }),
        simulate,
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
    if let ModelStatus::Error(error) = &app.status {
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
            p.time_course = time;
            if let Some(selections) = args.selections {
                p.selection = selections;
            }
            Task::TimeCourse
        }
        "sim.stochastic" => {
            let args: TimeArgs = read(args)?;
            let (mut time, mut run) = p.stochastic.run_settings()?;
            time_settings(&mut time, &args)?;
            run.repeats = args.repeats.unwrap_or(run.repeats);
            if run.repeats == 0 {
                return Err("Repeats must be at least 1.".into());
            }
            run.seed = args.seed.unwrap_or(run.seed);
            p.stochastic.restore(&time, &run);
            Task::Stochastic
        }
        "sim.scan" => {
            let args: ScanArgs = read(args)?;
            let log = args.log.unwrap_or(false);
            sim::scan_values(args.min, args.max, args.count, log)?;
            if !app
                .info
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
    const LIMIT: usize = 2000;
    let sample = if rows.len() <= LIMIT {
        rows.iter().collect::<Vec<_>>()
    } else {
        (0..LIMIT)
            .map(|i| &rows[i * (rows.len() - 1) / (LIMIT - 1)])
            .collect()
    };
    json!({"columns": columns, "rows": sample, "downsampled": rows.len() > LIMIT, "plotted": true})
}

fn simulation_result(app: &State, task: Task) -> Reply {
    if task == Task::Steady {
        return app
            .steady
            .as_ref()
            .map(|steady| json!(steady))
            .ok_or("No steady-state result.".into());
    }
    if task == Task::Stochastic {
        return app
            .stochastic
            .as_ref()
            .map(|(t, _, _)| table(&t.column_names, &t.rows))
            .ok_or("No stochastic result.".into());
    }
    app.outcome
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
    let adjustable = app.info.as_ref().map(sim::settable).unwrap_or_default();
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
                json!({"filename": format!("{name}.ant"), "text": app.editor.text}),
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
    layout.activate(&Tab::Workspace(index));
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
    if axes.as_ref().is_some_and(|axes| !matches!(&app.outcome,
        Some(sim::Outcome::TimeCourse(table)) if axes.iter().all(|axis| table.columns.contains(axis)))) {
        app.start(Task::TimeCourse);
        Ok(Later(Wait::Run(RunReply::Data(value), None)))
    } else {
        Ok(Now(value))
    }
}
