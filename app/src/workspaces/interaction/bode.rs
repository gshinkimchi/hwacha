mod plots;

use super::{AppCtx, Job};
use crate::{panels::section, sim};
use egui::{RichText, Ui};
use elegance::{
    Accent, Button, Callout, CalloutTone, Checkbox, SegmentedControl, Select, TextInput,
};
use hwacha_engine::{BodeRequest, BodeResult, Error, ModelInfo, Session};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Layout {
    #[default]
    Overlay,
    Grid,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Settings {
    input: String,
    grid_inputs: Option<Vec<String>>,
    outputs: Option<Vec<String>>,
    automatic: bool,
    from: String,
    to: String,
    points: String,
    hz: bool,
    linear: bool,
    layout: Layout,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            input: String::new(),
            grid_inputs: None,
            outputs: None,
            automatic: true,
            from: "0.01".into(),
            to: "100".into(),
            points: "200".into(),
            hz: false,
            linear: false,
            layout: Layout::Overlay,
        }
    }
}

#[derive(Default)]
struct Choices {
    inputs: Vec<String>,
    species: Vec<String>,
    reactions: Vec<String>,
}

impl Choices {
    fn from_model(info: &ModelInfo) -> Self {
        let independent = |name: &String| !info.rate_rules.contains(name);
        Self {
            inputs: info
                .parameters
                .iter()
                .chain(&info.boundary_species)
                .map(|(name, _)| name)
                .filter(|name| independent(name))
                .cloned()
                .collect(),
            species: info
                .floating_species
                .iter()
                .map(|(name, _)| name)
                .filter(|name| independent(name))
                .cloned()
                .collect(),
            reactions: info.reactions.clone(),
        }
    }

    fn unavailable(&self) -> Option<&'static str> {
        match (self.inputs.is_empty(), self.species.is_empty()) {
            (true, true) => Some("The model has no eligible inputs or floating species."),
            (true, false) => Some(
                "The model has no eligible inputs. Add a global parameter or boundary species.",
            ),
            (false, true) => Some("The model has no floating species for frequency response."),
            (false, false) => None,
        }
    }
}

impl Settings {
    fn refresh(&mut self, choices: &Choices) {
        if !choices.inputs.contains(&self.input) {
            self.input = choices.inputs.first().cloned().unwrap_or_default();
        }
        if let Some(inputs) = &mut self.grid_inputs {
            inputs.retain(|name| choices.inputs.contains(name));
        }
        if let Some(outputs) = &mut self.outputs {
            outputs
                .retain(|name| choices.species.contains(name) || choices.reactions.contains(name));
        }
    }

    fn frequency_range(&self) -> Result<(f64, f64), &'static str> {
        if self.automatic {
            return Ok((0.0, 0.0));
        }
        let from = self.from.trim().parse::<f64>().ok();
        let to = self.to.trim().parse::<f64>().ok();
        match (from, to) {
            (Some(from), Some(to))
                if from.is_finite() && to.is_finite() && from > 0.0 && from < to =>
            {
                Ok((from, to))
            }
            _ => Err("Enter positive frequencies with From below To."),
        }
    }

    fn request(
        &self,
        choices: &Choices,
        ctx: &AppCtx,
    ) -> Result<(Vec<String>, BodeRequest), &'static str> {
        if let Some(message) = choices.unavailable() {
            return Err(message);
        }
        let inputs = match self.layout {
            Layout::Overlay => vec![self.input.clone()],
            Layout::Grid => self.grid_inputs.clone().unwrap_or_default(),
        };
        let outputs = self.outputs.as_ref().unwrap_or(&choices.species);
        if inputs.is_empty() || outputs.is_empty() {
            return Err("Choose at least one input and one output.");
        }
        if self.layout == Layout::Grid && (inputs.len() > 4 || outputs.len() > 6) {
            return Err("Choose fewer variables for Grid. Use up to 4 inputs and 6 outputs.");
        }
        let (fmin, fmax) = self.frequency_range()?;
        let points = self
            .points
            .trim()
            .parse()
            .ok()
            .filter(|p| (2..=10_000).contains(p))
            .ok_or("Enter a whole number from 2 to 10,000 for Points.")?;
        Ok((
            inputs,
            BodeRequest {
                outputs: outputs.clone(),
                fmin,
                fmax,
                points,
                hz: self.hz,
                variable_values: ctx.time_course.variable_values.clone(),
                solver: ctx
                    .graph
                    .as_deref()
                    .map(|p| p.steady_state.clone())
                    .unwrap_or_default(),
                ..Default::default()
            },
        ))
    }
}

#[derive(Default)]
pub(super) struct BodePanel {
    pub(super) settings: Settings,
    source: String,
    choices: Option<Choices>,
    job: Option<Job<Figure>>,
    figure: Option<Figure>,
    view: plots::View,
    error: Option<String>,
}

impl BodePanel {
    pub(super) fn refresh_model(&mut self, ctx: &AppCtx) {
        let source_changed = self.source != ctx.antimony();
        if source_changed {
            self.source = ctx.antimony().to_string();
        }
        if source_changed || ctx.model_info.is_none() {
            self.choices = None;
            self.job = None;
            self.figure = None;
            self.error = None;
        }
        if let Some(info) = ctx.model_info {
            self.choices.get_or_insert_with(|| {
                let choices = Choices::from_model(info);
                self.settings.refresh(&choices);
                choices
            });
        }
    }

    fn poll(&mut self, frame: u64) {
        if let Some(result) = self.job.as_mut().and_then(Job::take) {
            self.job = None;
            match result {
                Ok(figure) => {
                    self.figure = Some(figure);
                    self.view = plots::View::new(frame);
                    self.error = None;
                }
                Err(error) => self.error = Some(error),
            }
        }
    }

    pub(super) fn bridge_run(&mut self, ctx: &AppCtx) -> Result<(), String> {
        self.refresh_model(ctx);
        self.poll(ctx.runner.egui.cumulative_frame_nr());
        if self.job.is_some() { return Err("A frequency response is already running.".into()); }
        let choices = self.choices.as_ref().ok_or("Load a valid model first.")?;
        let (inputs, request) = self.settings.request(choices, ctx)?;
        let source = self.source.clone();
        let layout = self.settings.layout;
        self.start(ctx, source, layout, inputs, request);
        Ok(())
    }

    pub(super) fn bridge_result(&mut self, frame: u64) -> Option<Result<serde_json::Value, String>> {
        self.poll(frame);
        if self.job.is_some() { return None; }
        if let Some(error) = &self.error { return Some(Err(error.clone())); }
        Some(self.figure.as_ref().map(|figure| {
            let (columns, rows) = figure.table(self.settings.linear);
            serde_json::json!({"columns": columns, "rows": rows})
        }).ok_or_else(|| "No frequency response result.".into()))
    }

    pub(super) fn bridge_stop(&mut self) { self.job = None; }
    pub(super) fn running(&self) -> bool { self.job.is_some() }

    pub(super) fn controls(&mut self, ui: &mut Ui, ctx: &mut AppCtx) {
        self.poll(ui.ctx().cumulative_frame_nr());
        let Some(choices) = &self.choices else {
            ui.label("Load a valid model to choose inputs and outputs.");
            return;
        };
        let settings = &mut self.settings;
        let mut layout = usize::from(settings.layout == Layout::Grid);
        ui.add(
            SegmentedControl::new(&mut layout, ["Overlay", "Grid"])
                .fill()
                .id_salt("bode_layout"),
        )
        .on_hover_text("Layout");
        settings.layout = [Layout::Overlay, Layout::Grid][layout];

        match settings.layout {
            Layout::Overlay => {
                ui.add(
                    Select::new("bode_input", &mut settings.input)
                        .options(
                            choices
                                .inputs
                                .iter()
                                .map(|name| (name.clone(), name.as_str())),
                        )
                        .label("Input")
                        .width(ui.available_width()),
                );
            }
            Layout::Grid => {
                section(ui, "Inputs");
                let selected = settings.grid_inputs.get_or_insert_with(|| {
                    choices
                        .inputs
                        .contains(&settings.input)
                        .then(|| settings.input.clone())
                        .into_iter()
                        .collect()
                });
                choices_scroll(ui, "bode_inputs", |ui| {
                    for name in &choices.inputs {
                        checkbox(ui, name, selected);
                    }
                });
            }
        }
        section(ui, "Outputs");
        // Follow the model's floating species until the user explicitly chooses outputs.
        let mut defaults = choices.species.clone();
        let selected = settings.outputs.as_mut().unwrap_or(&mut defaults);
        choices_scroll(ui, "bode_outputs", |ui| {
            group(ui, "Floating Species", &choices.species, selected);
            group(ui, "Reaction Rates", &choices.reactions, selected);
        });
        if settings.outputs.is_none() && defaults != choices.species {
            settings.outputs = Some(defaults);
        }

        section(ui, "Frequency range");
        ui.add(Checkbox::new(&mut settings.automatic, "Automatic"));
        if !settings.automatic {
            ui.horizontal(|ui| {
                let width = ((ui.available_width() - ui.spacing().item_spacing.x) / 2.0).max(55.0);
                ui.add(
                    TextInput::new(&mut settings.from)
                        .label("From")
                        .desired_width(width)
                        .id_salt("bode_from"),
                );
                ui.add(
                    TextInput::new(&mut settings.to)
                        .label("To")
                        .desired_width(width)
                        .id_salt("bode_to"),
                );
            });
        }
        ui.add(
            TextInput::new(&mut settings.points)
                .label("Points")
                .desired_width(90.0)
                .id_salt("bode_points"),
        );
        section(ui, "Units");
        let mut units = usize::from(settings.hz);
        ui.add(
            SegmentedControl::new(&mut units, ["rad/s", "Hz"])
                .fill()
                .id_salt("bode_units"),
        );
        settings.hz = units == 1;
        section(ui, "Magnitude");
        let mut scale = usize::from(settings.linear);
        if ui
            .add(
                SegmentedControl::new(&mut scale, ["dB", "|H|"])
                    .fill()
                    .id_salt("bode_scale"),
            )
            .changed()
        {
            self.view.reset();
        }
        settings.linear = scale == 1;

        ui.add_space(6.0);
        let request = settings.request(choices, ctx);
        if let Err(message) = &request {
            ui.label(
                RichText::new(*message)
                    .small()
                    .color(ctx.theme().palette.text_muted),
            );
        }
        if self.job.is_some() {
            if crate::jobs::stop_clicked(&ui.add(Button::new("Stop").accent(Accent::Red).full_width())) {
                self.job = None;
            }
            ui.spinner();
        } else if crate::jobs::run_clicked(
            &ui.add(
                Button::new("Compute")
                    .accent(Accent::Green)
                    .full_width()
                    .enabled(request.is_ok()),
            ),
        )
            && let Ok((inputs, request)) = request
        {
            let source = self.source.clone();
            let layout = settings.layout;
            self.start(ctx, source, layout, inputs, request);
        }
    }

    fn start(&mut self, ctx: &AppCtx, source: String, layout: Layout, inputs: Vec<String>, request: BodeRequest) {
        self.error = None;
        self.job = Some(ctx.runner.spawn(move |c| compute(&source, inputs, request, layout, c)));
    }

    pub(super) fn output(&mut self, ui: &mut Ui, ctx: &mut AppCtx) {
        if let Some(error) = &self.error {
            Callout::new(CalloutTone::Danger)
                .title("Frequency response failed")
                .body(error)
                .multiline()
                .tinted()
                .show(ui, |_| {});
        }
        let Some(figure) = &self.figure else {
            let message = match &self.choices {
                None => "Load a valid model to compute a frequency response.",
                Some(choices) => choices.unavailable().unwrap_or(if self.job.is_some() {
                    "Computing frequency response…"
                } else {
                    "Press Compute in the control panel."
                }),
            };
            ui.label(message);
            return;
        };

        let mut export = None;
        ui.horizontal_wrapped(|ui| {
            let copy = crate::app::CopyFeedback::new(ui, "bode_table");
            if ui.add(copy.button(ui, "Copy table").outline()).clicked() {
                let (cols, rows) = figure.table(self.settings.linear);
                ui.ctx().copy_text(sim::tsv(&cols, &rows));
                copy.copied(ui.ctx());
            }
            if ui.add(Button::new("Save CSV").outline()).clicked() {
                export = Some("csv");
            }
            for (format, label) in [("png", "Export PNG"), ("pdf", "Export PDF")] {
                if ui.add(Button::new(label).outline()).clicked() {
                    export = Some(format);
                }
            }
            if ui.add(Button::new("Reset view").outline()).clicked() {
                self.view.reset();
            }
            crate::panels::graph_options_button(ui, "bode");
        });

        let series: Vec<_> = figure.results[0]
            .outputs
            .iter()
            .map(|name| {
                let mut line = crate::workspaces::Series::line(name, vec![]);
                if let Some(project) = ctx.graph.as_deref() {
                    line.apply_style(project);
                }
                line
            })
            .collect();
        ctx.bode_graph_options(ui, &series);
        let paint = plots::FigurePlot {
            figure,
            linear: self.settings.linear,
            project: ctx.graph.as_deref(),
        };
        if let Some(format) = export
            && let Some(path) = rfd::FileDialog::new()
                .add_filter(format.to_uppercase(), &[format])
                .set_file_name(format!("frequency-response.{format}"))
                .save_file()
        {
            let bytes = if format == "csv" {
                let (cols, rows) = figure.table(self.settings.linear);
                Ok(sim::csv(&cols, &rows).into_bytes())
            } else {
                paint.export(ui, &self.view, format)
            };
            if let Err(err) = bytes
                .and_then(|bytes| std::fs::write(&path, bytes).map_err(|err| err.to_string()))
            {
                ctx.error(err);
            }
        }
        paint.show(ui, &mut self.view);
    }
}

fn choices_scroll(ui: &mut Ui, id: &str, contents: impl FnOnce(&mut Ui)) {
    egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(132.0)
        .show(ui, contents);
}

fn checkbox(ui: &mut Ui, name: &str, selected: &mut Vec<String>) {
    let mut checked = selected.iter().any(|s| s == name);
    if ui.add(Checkbox::new(&mut checked, name)).changed() {
        if checked {
            selected.push(name.into());
        } else {
            selected.retain(|s| s != name);
        }
    }
}

fn group(ui: &mut Ui, label: &str, names: &[String], selected: &mut Vec<String>) {
    if names.is_empty() {
        return;
    }
    let count = names.iter().filter(|name| selected.contains(name)).count();
    let mut all = count == names.len();
    if ui
        .add(
            Checkbox::new(&mut all, RichText::new(label).strong())
                .indeterminate(count > 0 && count < names.len()),
        )
        .changed()
    {
        selected.retain(|name| !names.contains(name));
        if all {
            selected.extend(names.iter().cloned());
        }
    }
    ui.indent(label, |ui| {
        for name in names {
            checkbox(ui, name, selected);
        }
    });
}

struct Figure {
    layout: Layout,
    results: Vec<BodeResult>,
}

impl Figure {
    fn table(&self, linear: bool) -> (Vec<String>, Vec<Vec<f64>>) {
        let unit = if self.results[0].hz { "Hz" } else { "rad/s" };
        let mut cols = vec![format!("frequency ({unit})")];
        let scale = if linear { "|H|" } else { "dB" };
        let mut rows: Vec<_> = self.results[0].frequency.iter().map(|&f| vec![f]).collect();
        for result in &self.results {
            for (i, name) in result.outputs.iter().enumerate() {
                cols.push(format!("{scale} {name} <- {}", result.input));
                cols.push(format!("phase {name} <- {}", result.input));
                for (j, row) in rows.iter_mut().enumerate() {
                    row.extend([magnitude(result, linear)[i][j], result.phase[i][j]]);
                }
            }
        }
        (cols, rows)
    }
}

fn magnitude(result: &BodeResult, linear: bool) -> &[Vec<f64>] {
    if linear {
        &result.magnitude
    } else {
        &result.magnitude_db
    }
}

fn compute(
    source: &str,
    inputs: Vec<String>,
    mut request: BodeRequest,
    layout: Layout,
    ctx: &hwacha_engine::Ctx,
) -> Result<Figure, Error> {
    if inputs.is_empty() {
        return Err(Error::value("Choose at least one input."));
    }
    // These solves each move the model to steady state. Use a private session so that the app's
    // model and any time course continued from its current state are left alone.
    let mut session = Session::new();
    let mut run = |request: &mut BodeRequest| {
        inputs
            .iter()
            .map(|name| {
                if ctx.cancelled() {
                    return Err(Error::runtime("Stopped."));
                }
                request.input.clone_from(name);
                session.bode(Some(source), request)
            })
            .collect::<Result<Vec<_>, _>>()
    };
    let mut results = run(&mut request)?;
    if request.fmin == 0.0
        && request.fmax == 0.0
        && results[1..]
            .iter()
            .any(|r| r.frequency != results[0].frequency)
    {
        request.fmin = results
            .iter()
            .map(|r| r.frequency[0])
            .fold(f64::INFINITY, f64::min);
        request.fmax = results
            .iter()
            .filter_map(|r| r.frequency.last().copied())
            .fold(0.0, f64::max);
        results = run(&mut request)?;
    }
    Ok(Figure { layout, results })
}
