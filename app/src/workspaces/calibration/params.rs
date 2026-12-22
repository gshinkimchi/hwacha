//! Calibrate's lower-left panel (FMX 6.3, 6.4): the parameter grid, the optimizer settings and Run.
//! The optimizer and Run are pinned at the bottom; the grid scrolls above them.
use super::{Calibrate, Param, exact, f, muted, named, parse_num, s};
use crate::workspaces::{AppCtx, num};
use egui::{RichText, Role};
use elegance::{Accent, Badge, BadgeTone, Button, ButtonSize, Callout, CalloutTone, Checkbox, Select, TextInput, Theme};
use hwacha_engine::serde_json::Value;

/// FMX's optimizers (nitro). Differential Evolution and Particle Swarm are polished with Levenberg-Marquardt by default.
const METHODS: [(&str, &str); 4] = [("lm", "Levenberg-Marquardt"), ("nelder", "Nelder-Mead"), ("de", "Differential Evolution"), ("pso", "Particle Swarm")];
/// Hwacha's other nitro methods, behind "More methods".
const MORE: [(&str, &str); 4] = [("trf", "Trust-region reflective"), ("lbfgsb", "L-BFGS-B"), ("shade", "SHADE"), ("multistart", "Multistart")];
const LOG_LOWER: &str = "lower bound must be above zero for log10, scale set to linear";

/// The global methods: they get Polish, population size and seed.
pub(super) fn global(m: &str) -> bool { ["de", "pso", "shade"].contains(&m) }

/// FMX's default scale: log10 when both bounds are positive and span 100x or more.
fn auto_scale(lower: f64, upper: f64) -> bool { lower > 0.0 && upper / lower >= 100.0 }

impl Param {
    /// The default scale for the bounds, unless the scale was set by hand.
    pub(super) fn rescale(&mut self) {
        if let (false, Some(lo), Some(hi)) = (self.by_hand, parse_num(&self.lower), parse_num(&self.upper)) { self.log = auto_scale(lo, hi); }
    }
    /// A fitted start value outside its bounds moves to the nearest bound; true when it moved.
    fn clamp(&mut self) -> bool {
        let (Some(v), Some(lo), Some(hi)) = (parse_num(&self.value), parse_num(&self.lower), parse_num(&self.upper)) else { return false };
        if !self.fit || lo >= hi || (lo..=hi).contains(&v) { return false; }
        self.value = exact(v.clamp(lo, hi));
        true
    }
}

pub(super) fn show(c: &mut Calibrate, ui: &mut egui::Ui, ctx: &mut AppCtx) {
    egui::Panel::bottom("cal_run").resizable(false).show_separator_line(false).frame(egui::Frame::NONE).show(ui, |ui| run(c, ui, ctx));
    egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
        ui.add_space(2.0);
        header(c, ui, ctx);
        egui::ScrollArea::both().id_salt("cal_params").auto_shrink([false, false]).show(ui, |ui| table(c, ui));
    });
}

/// "Parameters", [Reset parameters] [Reset to suggested] [Apply to model…].
fn header(c: &mut Calibrate, ui: &mut egui::Ui, ctx: &mut AppCtx) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Parameters").strong());
        let ran = c.ran.as_ref().and_then(|p| p["parameters"].as_array().cloned());
        if ui.add(Button::new("Reset parameters").outline().enabled(ran.is_some()).disabled_reason(ran.is_none().then_some("No fit yet")))
            .on_hover_text("Restores the start values the last fit began from").clicked() {
            for q in ran.into_iter().flatten() {
                if let Some(p) = c.params.iter_mut().find(|p| p.id == s(&q["id"])) { p.value = exact(f(&q["value"])); }
            }
        }
        let can = !c.suggested.is_empty();
        if ui.add(Button::new("Reset to suggested").outline().enabled(can)).on_hover_text("Replaces the table with fresh suggestions; your edits are discarded").clicked() {
            c.params = c.suggested_parameters();
        }
        let fitted = c.fitted_model();
        let why = fitted.as_ref().err().map(String::as_str);
        if ui.add(Button::new("Apply to model…").accent(Accent::Blue).disabled_reason(why))
            .on_hover_text("Writes the fitted values into the model. Shows the change as a diff; nothing changes until you apply it").clicked()
            && let Ok((title, model)) = fitted {
            ctx.propose_model(title, model);
        }
    });
}

/// A text field with an accessible name (the grid has no label above its fields).
fn field(ui: &mut egui::Ui, text: &mut String, name: &str, salt: impl std::hash::Hash + std::fmt::Debug, hint: &str) -> egui::Response {
    let r = named(ui.add_sized([58.0, 22.0], TextInput::new(text).hint(hint).compact(true).desired_width(58.0).id_salt(salt)), Role::TextInput, name);
    // a typed value that is not a number blocks Run; mark it where it was typed
    if !text.trim().is_empty() && parse_num(text).is_none() {
        ui.painter().rect_stroke(r.rect, 2.0, egui::Stroke::new(1.5, Theme::current(ui.ctx()).palette.red), egui::StrokeKind::Inside);
        return r.on_hover_text(format!("{name} must be a number"));
    }
    r
}

fn table(c: &mut Calibrate, ui: &mut egui::Ui) {
    if c.params.is_empty() {
        ui.label(muted(ui, if c.suggest.is_some() { "Reading the model's parameters…" } else { "This model has no global parameter set by a plain value." }));
        return;
    }
    let fitted = c.result.as_ref().map(|r| r["parameters"].clone()).unwrap_or_default();
    let (mut note, mut edited) = (None, None);
    egui::Grid::new("cal_pgrid").num_columns(8).spacing([8.0, 4.0]).striped(true).show(ui, |ui| {
        for h in ["Fit", "Parameter", "Initial", "Lower", "Upper", "Scale", "Fitted", "±"] { ui.label(muted(ui, h).small()); }
        ui.end_row();
        for (i, p) in c.params.iter_mut().enumerate() {
            let before = (p.fit, p.value.clone(), p.lower.clone(), p.upper.clone(), p.log);
            ui.add(Checkbox::new(&mut p.fit, format!("fit {}", p.id)).hide_label());
            ui.horizontal(|ui| {
                ui.label(RichText::new(&p.id).monospace());
                if p.source == "condition" {
                    ui.add(Badge::new("condition", BadgeTone::Info)).on_hover_text("An unknown condition of one dataset (Data tab, Conditions), fitted like a parameter");
                } else if p.source == "heuristic" {
                    ui.add(Badge::new("heuristic", BadgeTone::Warning)).on_hover_text("Bounds suggested from the model value (value/100 to value*100), not from data. Check they are plausible.");
                }
            });
            let left = field(ui, &mut p.value, &format!("{} start", p.id), ("cal_pv", i), "").lost_focus();
            // one grid cell each
            let mut bound_left = ui.add_enabled_ui(p.fit, |ui| field(ui, &mut p.lower, &format!("{} lower", p.id), ("cal_pl", i), "").lost_focus()).inner;
            bound_left |= ui.add_enabled_ui(p.fit, |ui| field(ui, &mut p.upper, &format!("{} upper", p.id), ("cal_pu", i), "").lost_focus()).inner;
            let mut sc = if p.log { "log10" } else { "linear" }.to_string();
            if named(ui.add(Select::strings(("cal_ps", i), &mut sc, ["linear", "log10"]).enabled(p.fit).size(ButtonSize::Small).width(84.0)), Role::ComboBox, &format!("{} scale", p.id)).changed() {
                (p.log, p.by_hand) = (sc == "log10", true);
                if p.log && parse_num(&p.lower).is_some_and(|lo| lo <= 0.0) { (p.log, note) = (false, Some((i, LOG_LOWER.to_string()))); }
            }
            if (&before.2, &before.3) != (&p.lower, &p.upper) && p.source != "condition" { p.source = "user".into(); }
            // the bounds act when their field is left, not per keystroke (typing "0.01" passes through "0"):
            // log10 with lower <= 0 reverts (said once), otherwise the bounds pick the scale
            if bound_left {
                if p.log && parse_num(&p.lower).is_some_and(|lo| lo <= 0.0) { (p.log, note) = (false, Some((i, LOG_LOWER.to_string()))); } else { p.rescale(); }
            }
            if (left || bound_left) && p.clamp() { note = Some((i, format!("initial value of {} moved into its bounds", p.id))); }
            if before != (p.fit, p.value.clone(), p.lower.clone(), p.upper.clone(), p.log) { edited = Some(i); }
            let est = fitted.as_array().into_iter().flatten().find(|q| q["id"] == p.id.as_str());
            ui.label(RichText::new(est.map_or(String::new(), |q| num(f(&q["estimate"])))).monospace());
            // three significant digits: enough for an error
            ui.label(muted(ui, est.and_then(|q| q["se"].as_f64()).map_or(String::new(), |se| format!("{se:.2e}")))).on_hover_text("Standard error, in model units (log10: value · ln 10 · σ, really a multiplicative interval)");
            ui.end_row();
        }
    });
    // a note stays until the next edit of the row it is about
    let row = egui::Id::unique("cal_note_row");
    if edited.is_some() && edited == ui.data(|d| d.get_temp::<usize>(row)) { c.note = None; }
    if let Some((i, n)) = note { c.note = Some(n); ui.data_mut(|d| d.insert_temp(row, i)); }
    // a row's own problem goes under the table, so no column of messages runs off the pane
    for p in &c.params {
        if let Some(m) = p.issue() { ui.label(RichText::new(format!("{}: {m}", p.id)).color(Theme::current(ui.ctx()).palette.red)); }
    }
}

fn validation_line(c: &Calibrate, ui: &mut egui::Ui) {
    if c.exps.is_empty() { ui.add(egui::Label::new(muted(ui, "Import data on the Data tab to check the problem.")).truncate()); return; }
    let Some(v) = &c.validated.1 else { ui.spinner(); ui.label(muted(ui, "Checking the problem…")); return };
    let pal = Theme::current(ui.ctx()).palette;
    if v["ok"] == true { ui.label(RichText::new("Problem is valid.").color(pal.green)); }
    else if let Some(e) = v["errors"][0].as_str() {
        let all: Vec<String> = v["errors"].as_array().into_iter().flatten().map(s).collect();
        ui.add(egui::Label::new(RichText::new(e).color(pal.red)).truncate()).on_hover_text(all.join("\n"));
    }
    // warnings do not block Run: one line, the list on hover
    let warn: Vec<String> = v["warnings"].as_array().into_iter().flatten().map(s).collect();
    if !warn.is_empty() {
        ui.label(RichText::new(format!("{} warning{}", warn.len(), if warn.len() == 1 { "" } else { "s" })).color(pal.amber)).on_hover_text(warn.join("\n"));
    }
}

/// The running fit's line: objective evaluations so far and the best cost, SSR or, with estimated noise (gauss_nll), −log L.
fn progress(l: Option<&Value>, lik: bool) -> String {
    format!("evals {}  {} {}", l.map_or(0, |l| f(&l["evals"]) as u64), if lik { "−log L" } else { "SSR" }, l.map_or("…".into(), |l| num(f(&l["best"]))))
}

/// Optimizer [select] Max iter Tol / Polish, population, seed (global) / [Run] [Cancel] progress [More methods].
fn run(c: &mut Calibrate, ui: &mut egui::Ui, ctx: &AppCtx) {
    let running = c.fit.is_some();
    ui.add_space(4.0);
    ui.add_enabled_ui(!running, |ui| {
        ui.horizontal(|ui| {
            ui.label("Optimizer");
            // a More method, once picked, shows here too
            let opts = METHODS.iter().chain(MORE.iter().filter(|m| m.0 == c.method)).map(|(v, l)| (v.to_string(), *l)).collect::<Vec<_>>();
            named(ui.add(Select::new("cal_method", &mut c.method).options(opts)), Role::ComboBox, "Optimizer");
            ui.label("Max iter").on_hover_text("Iteration limit (global methods: generations); empty is the method's default");
            field(ui, &mut c.maxiter, "Max iterations", "cal_maxit", "auto");
            ui.label("Tol").on_hover_text("Tolerance: the local methods stop when the cost and the step change by less than this (relative)");
            field(ui, &mut c.tol, "Tolerance", "cal_tol", "1e-8");
        });
        if global(&c.method) || c.method == "multistart" {
            ui.horizontal(|ui| {
                if global(&c.method) {
                    ui.add(Checkbox::new(&mut c.polish, "Polish with Levenberg-Marquardt")).on_hover_text("Refines the global search's best member with Levenberg-Marquardt");
                    ui.label("Population");
                    field(ui, &mut c.population, "Population size", "cal_pop", "auto");
                } else {
                    ui.label("Starts");
                    field(ui, &mut c.starts, "Starts", "cal_starts", "20");
                    ui.add(Select::strings("cal_sampler", &mut c.sampler, ["lhs", "sobol", "random"]).width(80.0));
                }
                ui.label("Seed");
                field(ui, &mut c.seed, "Seed", "cal_seed", "0");
            });
        }
    });
    ui.horizontal(|ui| {
        let fitn = c.params.iter().filter(|p| p.fit).count();
        let why = if running { None }
            else if c.exps.is_empty() { Some("Import data on the Data tab first".to_string()) }
            else if c.stat.is_some() { Some("Wait for the profile or bootstrap, or cancel it".into()) }
            else if fitn == 0 { Some("Tick at least one parameter to fit".into()) }
            else if let Some(e) = c.cell_error() { Some(e) }
            else { match &c.validated.1 { None => Some("Checking the problem…".into()),
                Some(v) if v["ok"] != true => Some(format!("Fix the problem first: {}", v["errors"][0].as_str().unwrap_or(""))), _ => None } };
        let can = !running && why.is_none();
        if crate::jobs::run_clicked(&named(ui.add(Button::new("Run").accent(Accent::Green).enabled(can).disabled_reason(why)), Role::Button, "Run fit")) {
            c.start_fit(ctx);
        }
        let stop = named(ui.add(Button::new("Cancel").outline().enabled(running)), Role::Button, "Cancel fit")
            .on_hover_text("Stops the fit and keeps the best parameters found so far");
        if crate::jobs::stop_clicked(&stop) { if let Some(j) = &c.fit { j.cancel(); } }
        // More methods at the right first, so the status line truncates before it
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_enabled_ui(!running, |ui| ui.menu_button("More methods", |ui| {
                for (v, l) in MORE { if ui.selectable_label(c.method == v, l).clicked() { c.method = v.into(); ui.close(); } }
                ui.separator();
                if ui.add(Checkbox::new(&mut c.estimate, "Estimate noise per observable"))
                    .on_hover_text("Fits one noise SD per observable instead of the Data tab's weighting: a true likelihood, so AIC and BIC compare likelihoods.")
                    .changed() { c.objective = None; }
            }));
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                if running {
                    ui.spinner();
                    ui.label(RichText::new(progress(c.last.as_ref(), c.estimate)).monospace());
                } else { validation_line(c, ui); }
            });
        });
    });
    if let Some(n) = &c.note { ui.label(RichText::new(n).color(Theme::current(ui.ctx()).palette.amber)); }
    if let Some(e) = &c.error { Callout::new(CalloutTone::Danger).title("The fit did not run").body(e.clone()).tinted().show(ui, |_| {}); }
    ui.add_space(4.0);
}

#[cfg(test)]
mod tests {
    use hwacha_engine::serde_json::json;

    /// The engine's progress "iter" is its evaluation count, and under estimated noise the cost is −log L, not SSR.
    #[test]
    fn progress_says_evals_and_cost() {
        let l = json!({"iter": 40, "evals": 40, "best": 2.5});
        assert_eq!(super::progress(Some(&l), false), "evals 40  SSR 2.5");
        assert_eq!(super::progress(Some(&l), true), "evals 40  −log L 2.5");
        assert_eq!(super::progress(None, false), "evals 0  SSR …");
    }
}
