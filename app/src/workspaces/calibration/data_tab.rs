//! Calibrate's Data tab (FMX 6.2, 13.4): import, paste or clear tables (one experiment each), then the picked experiment's
//! kind, weighting, mapping row and editable grid and its observable expressions. From two datasets on (FMX level 1) a
//! dataset list sits at the left and a conditions line under the grid; a condition can be unknown and fitted (level 3).
use super::{Calibrate, Experiment, Param, WEIGHTINGS, cell, exact, model_name, muted, named, obs_id, parse_num, s};
use crate::workspaces::{AppCtx, num};
use egui::{RichText, Role};
use elegance::{Accent, Badge, BadgeTone, Button, Callout, CalloutTone, Checkbox, CollapsingSection, SegmentedControl, Select, TextArea, TextInput, Theme};
use hwacha_engine::serde_json::json;

/// Width of one grid column: its header, mapping select and cells.
const COL_W: f32 = 84.0;
/// Width of the Kind label and its Time course / Dose response control.
const KIND_W: f32 = 250.0;

/// The model line, beside the Data / Results tabs: it names the model, with a link to the editor.
pub(super) fn model_line(ui: &mut egui::Ui, ctx: &mut AppCtx) {
    ui.label(muted(ui, format!("Model: {}  ·", model_name(ctx.antimony()))));
    if ui.link("Edit model").on_hover_text("Opens the model in the editor").clicked() { ctx.edit_model(); }
}

pub(super) fn show(c: &mut Calibrate, ui: &mut egui::Ui, ctx: &mut AppCtx) {
    egui::ScrollArea::vertical().id_salt("cal_data").auto_shrink([false, false]).show(ui, |ui| {
        // FMX level 0: one dataset, nothing new; the list appears with a second one
        if c.exps.len() < 2 {
            sources(c, ui, ctx);
            if !c.exps.is_empty() { ui.add_space(4.0); experiment(c, ui); }
            return;
        }
        // the import buttons go under the list, so the grid keeps the height
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| { ui.set_width(LIST_W); datasets(c, ui, ctx); ui.add_space(4.0); sources(c, ui, ctx); });
            ui.separator();
            ui.vertical(|ui| experiment(c, ui));
        });
    });
}

/// Width of the dataset list.
const LIST_W: f32 = 210.0;

/// A condition's quantity without `init([...])`.
fn base(k: &str) -> &str { k.strip_prefix("init([").and_then(|k| k.strip_suffix("])")).unwrap_or(k) }

/// The dataset list: tick (in the fit), id, what differs (or how many columns are mapped), the last fit's error share; [+] [-].
fn datasets(c: &mut Calibrate, ui: &mut egui::Ui, ctx: &AppCtx) {
    ui.label(RichText::new("Data sets").strong());
    let share = c.result.as_ref().map(|r| r["share"].clone()).unwrap_or_default();
    for (i, e) in c.exps.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.add(Checkbox::new(&mut e.on, format!("include {}", e.id)).hide_label()).on_hover_text("Include this dataset in the fit");
            if ui.selectable_label(c.sel == i, &e.id).on_hover_text(&e.file).clicked() { c.sel = i; }
            if let Some(p) = share[&e.id].as_f64() {
                ui.label(muted(ui, if p < 1.0 { "<1%".into() } else { format!("{p:.0}%") })).on_hover_text("Share of the total error in the last fit");
            }
            let what = if e.cond.is_empty() { format!("{} mapped", mapped(e)) } else { conds(e, &c.params) };
            ui.add(egui::Label::new(muted(ui, what)).truncate());
        });
    }
    ui.horizontal(|ui| {
        if ui.add(Button::new("+").outline()).on_hover_text("Import another dataset").clicked() { c.import(ctx); }
        if ui.add(Button::new("-").outline()).on_hover_text("Removes the selected dataset and its data").clicked() {
            let e = c.exps.remove(c.sel.min(c.exps.len() - 1));
            c.remove_condition_parameters(&e);
            c.sel = c.sel.saturating_sub(1);
        }
    });
}

/// What a dataset sets, as "S1 10, k1 (fit)": an unknown condition (a fitted parameter) shows as "(fit)".
fn conds(e: &Experiment, params: &[Param]) -> String {
    e.cond.iter().map(|(k, v)| if params.iter().any(|p| p.id == *v && p.source == "condition") { format!("{} (fit)", base(k)) } else { format!("{} {v}", base(k)) })
        .collect::<Vec<_>>().join(", ")
}

/// Removes the fitted parameter a condition value names (an unknown condition); returns its start value.
fn drop_unknown(params: &mut Vec<Param>, v: &str) -> Option<String> {
    params.iter().position(|p| p.id == v && p.source == "condition").map(|j| params.remove(j).value)
}

/// FMX level 2 and 3: the selected dataset's quantity/value list; a value ticked unknown is a fitted parameter `<dataset>_<quantity>`.
fn conditions(e: &mut Experiment, sel: usize, keys: &[String], params: &mut Vec<Param>, ui: &mut egui::Ui) {
    ui.label(RichText::new(format!("Conditions for '{}'", e.id)).strong()).on_hover_text("Starting amounts or parameter values for this dataset only");
    let mut remove = None;
    egui::Grid::new(("cal_cond", sel)).num_columns(4).spacing([8.0, 4.0]).show(ui, |ui| {
        for (i, (k, v)) in e.cond.iter_mut().enumerate() {
            let mut unknown = params.iter().any(|p| p.id == *v && p.source == "condition");
            // the parameter is named after the quantity: untick unknown to change it
            named(ui.add_enabled(!unknown, Select::strings(("cal_ck", sel, i), k, keys.to_vec()).width(130.0)), Role::ComboBox, "Quantity");
            ui.add_enabled(!unknown, TextInput::new(v).desired_width(80.0).id_salt(("cal_cv", sel, i)));
            if ui.add(Checkbox::new(&mut unknown, "unknown, estimate it")).changed() {
                if unknown {
                    let id = format!("{}_{}", e.id, obs_id(base(k)));
                    drop_unknown(params, &id);
                    let x = parse_num(v).unwrap_or(1.0);
                    let (lower, upper, log) = if x > 0.0 { (num(x / 100.0), num(x * 100.0), true) } else { ("0".into(), "1".into(), false) };
                    params.push(Param { id: id.clone(), fit: true, value: exact(x), lower, upper, log, by_hand: false, source: "condition".into() });
                    *v = id;
                } else if let Some(old) = drop_unknown(params, v) { *v = old; }
            }
            if ui.add(Button::new("Remove").outline()).clicked() { remove = Some(i); }
            ui.end_row();
        }
    });
    if let Some(i) = remove { let (_, v) = e.cond.remove(i); drop_unknown(params, &v); }
    let can = !keys.is_empty();
    if ui.add(Button::new("+ add").outline().enabled(can).disabled_reason((!can).then_some("The model has nothing to set"))).clicked() {
        e.cond.push((keys[0].clone(), "1".into()));
    }
}

/// Measured columns mapped to a model id (the independent column is not one).
fn mapped(e: &Experiment) -> usize {
    let x = e.indep().map(|j| e.columns()[j].clone());
    e.map.iter().filter(|m| !m.target.is_empty() && !["time", "sd", "se"].contains(&m.role.as_str()) && Some(&m.column) != x.as_ref()).count()
}

fn sources(c: &mut Calibrate, ui: &mut egui::Ui, ctx: &AppCtx) {
    ui.horizontal_wrapped(|ui| {
        if ui.add(Button::new("Import CSV…").accent(Accent::Blue)).on_hover_text("CSV, TSV or JSON; each file becomes one experiment").clicked() { c.import(ctx); }
        if ui.add(Button::new("Paste…").outline()).clicked() { c.paste_open = !c.paste_open; }
        // beside Paste…, not under the table: a long paste would push it out of the panel
        let empty = c.paste.trim().is_empty();
        if c.paste_open && ui.add(Button::new("Add as experiment").enabled(!empty).disabled_reason(empty.then_some("Paste a table first"))).clicked() {
            let text = std::mem::take(&mut c.paste);
            c.parsing.push(("pasted".into(), ctx.spawn("calib.parseData", json!({"text": text}))));
            c.paste_open = false;
        }
        let none = c.exps.is_empty();
        if ui.add(Button::new("Clear").outline().enabled(!none).disabled_reason(none.then_some("No data to clear"))).on_hover_text("Removes every experiment and its data").clicked() {
            (c.exps, c.sel) = (vec![], 0);
            // tables still being read, and the unknown conditions' parameters, go too
            c.parsing.clear();
            c.params.retain(|p| p.source != "condition");
        }
        if ui.add(Button::new("Import PEtab…").outline().enabled(c.petab.is_none()))
            .on_hover_text("A PEtab problem YAML: its experiments, observables and parameters, and its SBML model (shown for review before it replaces yours)").clicked() {
            if let Some(p) = rfd::FileDialog::new().add_filter("PEtab problem", &["yaml", "yml"]).pick_file() {
                c.petab = Some(ctx.spawn("calib.importPetab", json!({"path": p.to_string_lossy()})));
            }
        }
        if c.petab.is_some() { ui.spinner(); ui.label(muted(ui, "Reading the PEtab problem")); }
        for (f, _) in &c.parsing { ui.spinner(); ui.label(muted(ui, format!("Reading {f}"))); }
    });
    if c.paste_open { ui.add(TextArea::new(&mut c.paste).label("Table").hint("time,A,B\n0,10,0\n1,7.05,2.66").rows(6).id_salt("cal_paste")); }
    if c.exps.is_empty() {
        ui.add_space(16.0);
        ui.label(muted(ui, "No data yet. Import a table with a time column and one column per measured quantity, or paste one."));
        return;
    }
}

/// The problem as it would be sent, in one line: "2 data sets · 32 measurements · 2 species · 1 condition · 3 parameters to fit".
fn summary(c: &Calibrate) -> String {
    let pr = c.problem();
    let ex = pr["experiments"].as_array().cloned().unwrap_or_default();
    let obs: Vec<_> = ex.iter().flat_map(|e| e["observables"].as_object().into_iter().flat_map(|o| o.values())).collect();
    let meas = obs.iter().flat_map(|o| o["values"].as_array().into_iter().flatten()).filter(|v| !v.is_null()).count();
    let species: std::collections::BTreeSet<String> = obs.iter().map(|o| s(&o["expr"])).collect();
    let conds: std::collections::BTreeSet<&String> = ex.iter().flat_map(|e| e["conditions"].as_object().into_iter().flat_map(|c| c.keys())).collect();
    let fit = pr["parameters"].as_array().into_iter().flatten().filter(|p| p["fit"] == true).count();
    let n = |k: usize, w: &str| format!("{k} {w}{}", if k == 1 { "" } else { "s" });
    format!("{} · {} · {} species · {} · {} to fit", n(ex.len(), "data set"), n(meas, "measurement"), species.len(), n(conds.len(), "condition"), n(fit, "parameter"))
}

fn experiment(c: &mut Calibrate, ui: &mut egui::Ui) {
    let sel = c.sel.min(c.exps.len().saturating_sub(1));
    let many = c.exps.len() > 1;
    let summary = summary(c);
    let Some(e) = c.exps.get_mut(sel) else { return };
    let p = e.parsed.clone();
    let (layout, time) = (s(&p["layout"]), p["timeColumn"].as_str().map(String::from));
    if layout == "long" {
        Callout::new(CalloutTone::Warning).title("Long-format table").body(if p["long"]["petab"] == true { "This is a PEtab measurement table. Use Import PEtab… with its YAML file: that brings the conditions, observables and parameters too." }
                else { "This table has one row per measurement. Fitting reads wide tables only (one column per quantity); pivot it to wide and import again." }).tinted().show(ui, |_| {});
    } else if time.is_none() && e.kind == "time" {
        Callout::new(CalloutTone::Warning).title("No time column").body("Name a column time, t, hours, min or sec, or put time first.").tinted().show(ui, |_| {});
    }
    let dose_keys: Vec<String> = c.cond_keys.iter().filter(|k| !k.starts_with("init(")).cloned().collect();
    // labels beside the fields, not above: the grid keeps the height
    ui.horizontal_wrapped(|ui| {
        ui.label("Experiment");
        named(ui.add(TextInput::new(&mut e.id).desired_width(80.0).id_salt(("cal_eid", sel))), Role::TextInput, "Experiment");
        // a narrow pane puts Kind on a line of its own, label and control together
        // ponytail: Kind's width at the default font; measure it if the text size setting makes this wrap wrong
        if ui.available_size_before_wrap().x < KIND_W { ui.end_row(); }
        ui.label("Kind");
        let mut k = (e.kind == "dose") as usize;
        ui.add(SegmentedControl::new(&mut k, ["Time course", "Dose response"]).id_salt(("cal_kind", sel)));
        e.kind = if k == 1 { "dose" } else { "time" }.into();
    });
    if e.kind == "dose" {
        // the first column is the swept quantity: its header, if the model has it
        if e.dose.is_empty() { e.dose = e.columns().first().filter(|h| dose_keys.contains(h)).or(dose_keys.first()).cloned().unwrap_or_default(); }
        ui.horizontal(|ui| {
            ui.label("Swept quantity");
            named(ui.add(Select::strings(("cal_dose", sel), &mut e.dose, dose_keys.clone()).width(130.0)), Role::ComboBox, "Swept quantity")
                .on_hover_text("The boundary species or parameter the first column sets: one steady state per row");
        });
        // the data sets it per row, so the problem leaves its parameter row out
        if e.on && c.params.iter().any(|p| p.fit && p.id == e.dose) {
            ui.label(RichText::new(format!("{} is the swept quantity of {}; it is not fitted", e.dose, e.id)).color(Theme::current(ui.ctx()).palette.amber));
        }
    }
    ui.horizontal_wrapped(|ui| {
        ui.label("Weighting");
        if named(ui.add(Select::new(("cal_w", sel), &mut e.weighting).options(WEIGHTINGS.map(|(v, l)| (v.to_string(), l))).width(150.0)), Role::ComboBox, "Weighting")
            .on_hover_text("How each measurement's error is scaled. Imported value +/- error cells take precedence.").changed() { c.objective = None; }
        ui.label("Multiplier");
        let m = named(ui.add(TextInput::new(&mut e.multiplier).desired_width(40.0).id_salt(("cal_mult", sel))), Role::TextInput, "Multiplier");
        if parse_num(&e.multiplier).is_some_and(|m| m > 0.0) { m.on_hover_text("Scales this experiment's weight in the fit"); }
        else {
            ui.painter().rect_stroke(m.rect, 2.0, egui::Stroke::new(1.5, Theme::current(ui.ctx()).palette.red), egui::StrokeKind::Inside);
            m.on_hover_text("The multiplier must be a positive number");
        }
    });
    ui.label(muted(ui, summary)).on_hover_text(format!("{}: {layout} layout, time column: {}", e.file, time.as_deref().unwrap_or("none")));
    if let Some(objective) = &c.objective { ui.label(muted(ui, format!("Fit objective: {objective}"))); }
    if !super::is_default_transform(&e.transform) || !e.transform_undo.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.label(muted(ui, format!("{} rows excluded", e.transform.exclude.len())));
            if e.transform.drop_missing { ui.label(muted(ui, "Incomplete rows omitted from fit")); }
            if ui.add_enabled(!e.transform_undo.is_empty(), Button::new("Undo transform").outline()).clicked()
                && let Some(previous) = e.transform_undo.pop() { e.transform = previous; }
        });
    }
    // the grid takes the pane's height, leaving the conditions line under it in view
    grid(e, sel, &c.targets, ui, if many { 38.0 } else { 0.0 });
    if many {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let now = if e.cond.is_empty() { "same as the model".to_string() } else { conds(e, &c.params) };
            ui.label(muted(ui, format!("Conditions: {now}")));
            if ui.add(Button::new(if c.cond_open { "Done" } else { "Change…" }).outline()).clicked() { c.cond_open = !c.cond_open; }
        });
        if c.cond_open { conditions(e, sel, &c.cond_keys, &mut c.params, ui); }
    }
    expressions(e, sel, ui);
    let notes: Vec<String> = p["notes"].as_array().into_iter().flatten().map(s).collect();
    CollapsingSection::new(("cal_notes", c.sel), format!("Notes from reading the file ({})", notes.len())).show(ui, |ui| {
        for n in &notes { ui.label(muted(ui, n)); }
    });
}

/// The mapping row over the columns, then every cell as a text field. A cell that does not read as a number,
/// `value +/- error` or empty gets a red outline and says why on hover.
/// `below`: room kept under the grid in view.
fn grid(e: &mut Experiment, sel: usize, targets: &[String], ui: &mut egui::Ui, below: f32) {
    let cols = e.columns();
    let x = e.indep();
    let errs = e.cell_errors();
    let red = Theme::current(ui.ctx()).palette.red;
    let unmapped = "— unmapped —".to_string();
    let options: Vec<String> = std::iter::once(unmapped.clone()).chain(targets.iter().cloned()).collect();
    // ponytail: every row is laid out each frame; page the rows if tables of thousands of rows get slow
    let room = ui.clip_rect().max.y - ui.cursor().min.y - below;
    egui::ScrollArea::both().id_salt(("cal_grid_scroll", sel)).max_height(room.max(150.0)).show(ui, |ui| egui::Grid::new(("cal_grid", sel)).num_columns(cols.len())
        .min_col_width(COL_W).max_col_width(COL_W).spacing([4.0, 4.0]).striped(true).show(ui, |ui| {
        for c in &cols { ui.add(egui::Label::new(RichText::new(c).strong().monospace()).truncate()).on_hover_text(c); }
        ui.end_row();
        for (j, c) in cols.iter().enumerate() {
            let Some(m) = e.map.iter_mut().find(|m| &m.column == c) else { ui.label(""); continue };
            let numeric = (0..e.cells.len()).any(|i| matches!(cell(e.cells[i].get(j).map_or("", |t| t)), Ok(Some(_))));
            if Some(j) == x || m.role == "time" { ui.label(muted(ui, if Some(j) == x && e.kind == "dose" { "dose" } else { "time" })); }
            else if m.role == "sd" || m.role == "se" { ui.label(muted(ui, format!("{} of {}", m.role, m.of))).on_hover_text(if m.role == "sd" { "standard deviation" } else { "standard error" }); }
            else if ["condition", "replicate"].contains(&m.role.as_str()) || (m.role == "label" && !numeric) { ui.label(muted(ui, format!("{}, not fitted", m.role))); }
            else {
                let mut t = if m.target.is_empty() { unmapped.clone() } else { m.target.clone() };
                let r = ui.add(Select::strings(("cal_t", sel, j), &mut t, options.clone()).width(COL_W));
                m.target = if t == unmapped { String::new() } else { t };
                if let Some(conf) = m.conf.filter(|_| !m.reason.is_empty()) { r.on_hover_text(format!("{:.0}% confident: {}", conf * 100.0, m.reason)); }
            }
        }
        ui.end_row();
        for (i, row) in e.cells.iter_mut().enumerate() {
            for (j, text) in row.iter_mut().enumerate() {
                let r = ui.add(egui::TextEdit::singleline(text).desired_width(COL_W).margin(egui::Margin::symmetric(4, 1)).id_salt(("cal_cell", sel, i, j)));
                let label = format!("{} row {i}", cols.get(j).map_or("", |c| c));
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, &label));
                if let Some((.., msg)) = errs.iter().find(|(ei, ej, _)| (*ei, *ej) == (i, j)) {
                    ui.painter().rect_stroke(r.rect, 2.0, egui::Stroke::new(1.5, red), egui::StrokeKind::Inside);
                    r.on_hover_text(msg);
                }
            }
            ui.end_row();
        }
    }));
}

/// Each measured column's optional observable expression, the mapping guess's confidence and its missing cells.
fn expressions(e: &mut Experiment, sel: usize, ui: &mut egui::Ui) {
    CollapsingSection::new(("cal_expr", sel), "Observable expressions").show(ui, |ui| {
        egui::Grid::new(("cal_map", sel)).num_columns(4).spacing([12.0, 6.0]).striped(true).show(ui, |ui| {
            for h in ["Column", "Expression", "Confidence", "Missing"] { ui.label(muted(ui, h).small()); }
            ui.end_row();
            for (i, m) in e.map.iter_mut().enumerate().filter(|(_, m)| !m.target.is_empty() && !["time", "sd", "se"].contains(&m.role.as_str())) {
                ui.label(RichText::new(&m.column).monospace());
                ui.add_sized([110.0, 30.0], TextInput::new(&mut m.expr).hint(m.target.as_str()).desired_width(110.0).id_salt(("cal_x", sel, i)))
                    .on_hover_text("Optional observable: arithmetic over model ids, for data in arbitrary units. Empty = the model id itself.");
                match m.conf {
                    Some(c) if !m.reason.is_empty() => {
                        let (t, tone) = if c >= 0.9 { ("high", BadgeTone::Ok) } else if c >= 0.7 { ("medium", BadgeTone::Warning) } else { ("low", BadgeTone::Danger) };
                        ui.add(Badge::new(format!("{t} {:.0}%", c * 100.0), tone)).on_hover_text(&m.reason);
                    }
                    _ => { ui.label(""); }
                }
                ui.label(if m.missing > 0 { m.missing.to_string() } else { String::new() });
                ui.end_row();
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::{Calibrate, Experiment, Param, sources};
    use crate::workspaces::AppCtx;
    use egui_kittest::kittest::Queryable;
    use hwacha_engine::serde_json::json;

    /// Clear drops tables still being read (they would come back) and the unknown conditions' parameter rows.
    #[test]
    fn clear_drops_parsing_and_condition_rows() {
        let runner = crate::jobs::Runner::new(egui::Context::default());
        let mut c = Calibrate::default();
        c.exps.push(Experiment::default());
        c.params = vec![Param { id: "k1".into(), ..Default::default() }, Param { id: "e_S1".into(), source: "condition".into(), ..Default::default() }];
        c.parsing.push(("late.csv".into(), runner.spawn(|_| Ok(json!({})))));
        let mut h = egui_kittest::Harness::new_ui_state(move |ui, c: &mut Calibrate| {
            let (theme, mut proposal) = (elegance::Theme::current(ui.ctx()), None);
            let ctx = AppCtx { antimony: "", theme: &theme, proposal: &mut proposal, runner: &runner, time_course: Default::default(), model_info: None, graph: None, graph_settings: None, edit_model: false, model_edit: None, editor_history: (false, false), export_sbml: false };
            sources(c, ui, &ctx);
        }, c);
        h.get_by_label("Clear").click();
        h.run_steps(3);
        let c = h.state();
        assert!(c.exps.is_empty() && c.parsing.is_empty(), "no table left to come back");
        assert_eq!(c.params.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["k1"], "the condition's parameter goes, the model's stays");
    }
}
