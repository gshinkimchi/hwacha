//! Validate workspace: every tool `val.tools` lists, run one or all through `val.runAll` (Stop
//! stops after the current tool), an optional data file for tools that need data, and one report per
//! tool: verdict, summary, findings grouped by severity with their location and evidence, limitations.
use super::{AppCtx, Job, Workspace};
use egui::{RichText, Sense, UiBuilder};
use elegance::{Accent, Badge, BadgeTone, Button, Callout, CalloutTone, CollapsingSection, ProgressBar, Theme};
use hwacha_engine::serde_json::{self, Map, Value, json};

#[derive(Default)]
pub struct Validate {
    tools: Vec<Value>,
    /// Latest report per tool id.
    reports: Vec<(String, Value)>,
    selected: Option<String>,
    job: Option<Job>,
    bridge: super::bridge::Reports,
    run_ids: Vec<String>,
    /// The model text the reports are about.
    src: String,
    /// (tool, done, total) from the collector, and the running tool's own progress line.
    current: Option<(String, usize, usize)>,
    inner: Option<String>,
    stopped: Option<(usize, usize)>,
    error: Option<String>,
    data_file: Option<String>,
    data: Option<Value>,
    data_error: Option<String>,
    /// scroll the selected row into view once (set when a run opens a report)
    reveal: bool,
}

/// Wide CSV/TSV (as the old Data box): a time column ("time"/"t", else the first), one column per
/// species, `X_sd`, `X sd`, `sd_X` or `sd(X)` columns for standard deviations; empty cells are missing.
pub fn parse_data(text: &str) -> Result<Value, String> {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty() && !l.trim().starts_with('#')).collect();
    if lines.len() < 2 { return Err("Need a header row and at least one data row.".into()); }
    let delim = ['\t', ',', ';'].into_iter().find(|d| lines[0].contains(*d));
    let split = |l: &str| -> Vec<String> {
        let cells: Vec<&str> = match delim { Some(d) => l.split(d).collect(), None => l.split_whitespace().collect() };
        cells.iter().map(|c| c.trim().trim_matches('"').to_string()).collect()
    };
    let header = split(lines[0]);
    let rows: Vec<Vec<String>> = lines[1..].iter().map(|l| split(l)).collect();
    let ti = header.iter().position(|h| h.eq_ignore_ascii_case("time") || h.eq_ignore_ascii_case("t")).unwrap_or(0);
    let num = |s: Option<&String>, r: usize, c: usize| -> Result<Option<f64>, String> {
        let Some(s) = s.filter(|s| !s.is_empty() && !["na", "nan", "null"].contains(&s.to_lowercase().as_str())) else { return Ok(None) };
        s.parse::<f64>().ok().filter(|v| v.is_finite()).map(Some)
            .ok_or_else(|| format!("Row {}, column \"{}\": \"{s}\" is not a number.", r + 1, header[c]))
    };
    let mut time = vec![];
    for (r, row) in rows.iter().enumerate() {
        time.push(num(row.get(ti), r + 1, ti)?.ok_or(format!("Row {} has no time value.", r + 2))?);
    }
    let (mut series, mut sd) = (Map::new(), Map::new());
    for (c, h) in header.iter().enumerate().filter(|(c, _)| *c != ti) {
        let col = rows.iter().enumerate().map(|(r, row)| num(row.get(c), r + 1, c)).collect::<Result<Vec<_>, _>>()?;
        let low = h.to_ascii_lowercase();
        let n = h.len();
        let of = if n > 3 && (low.ends_with("_sd") || low.ends_with(" sd")) { Some(&h[..n - 3]) }
            else if n > 3 && low.starts_with("sd_") { Some(&h[3..]) }
            else if n > 4 && low.starts_with("sd(") && low.ends_with(')') { Some(&h[3..n - 1]) }
            else { None };
        match of {
            Some(k) => { sd.insert(k.trim().to_string(), json!(col)); }
            None => { series.insert(h.clone(), json!(col)); }
        }
    }
    if series.is_empty() { return Err("No measurement columns besides time.".into()); }
    if let Some(k) = sd.keys().find(|k| !series.contains_key(*k)) { return Err(format!("sd column for \"{k}\" has no matching value column.")); }
    let mut d = json!({"time": time, "series": series});
    if !sd.is_empty() { d["sd"] = Value::Object(sd); }
    Ok(d)
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str { v[k].as_str().unwrap_or("") }

fn verdict_badge(v: &str) -> Badge {
    let tone = match v { "pass" => BadgeTone::Ok, "fail" => BadgeTone::Danger, "inconclusive" => BadgeTone::Warning, _ => BadgeTone::Neutral };
    Badge::new(v, tone)
}

impl Validate {
    fn report(&self, id: &str) -> Option<&Value> { self.reports.iter().find(|r| r.0 == id).map(|r| &r.1) }
    fn name<'a>(&'a self, id: &'a str) -> &'a str {
        self.tools.iter().find(|t| t["id"] == id).map_or(id, |t| s(t, "name"))
    }

    fn run(&mut self, ctx: &AppCtx, ids: Vec<String>) {
        let p = json!({"tools": ids, "data": self.data.clone().unwrap_or(Value::Null)});
        (self.current, self.inner, self.stopped, self.error) = (None, None, None, None);
        self.run_ids = ids;
        // reports on another model text do not sit beside this run's
        if self.src != ctx.antimony() { self.reports.clear(); self.src = ctx.antimony().to_string(); }
        self.job = Some(ctx.spawn("val.runAll", p));
    }

    fn poll(&mut self) {
        let Some(job) = &mut self.job else { return };
        for p in job.progress.try_iter() {
            self.bridge.progress(&p);
            let (done, total) = (p["done"].as_u64().unwrap_or(0) as usize, p["total"].as_u64().unwrap_or(0) as usize);
            if let Some(t) = p["tool"].as_str() {
                self.current = Some((t.to_string(), done, total));
                self.inner = None;
            } else if p.as_object().is_some_and(|o| o.keys().any(|k| k != "done" && k != "total")) || done < total {
                // the running tool's own progress: "reaction J3, 4 of 10"
                let extra: Vec<String> = p.as_object().into_iter().flatten().filter(|(k, _)| *k != "done" && *k != "total")
                    .map(|(k, v)| format!("{k} {}", v.as_str().map_or_else(|| v.to_string(), String::from))).collect();
                let count = if total > 0 { format!("{} of {total}", done + 1) } else { String::new() };
                self.inner = Some([extra.join(", "), count].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(", "));
            }
        }
        let result = job.take();
        if let Some(result) = &result { self.bridge.finish(result); }
        match result {
            None => {}
            Some(Ok(v)) => {
                let got: Vec<Value> = v["reports"].as_array().cloned().unwrap_or_default();
                if v["cancelled"] == true { self.stopped = Some((got.len(), self.run_ids.len())); }
                for r in &got {
                    let id = s(r, "tool").to_string();
                    match self.reports.iter_mut().find(|x| x.0 == id) { Some(x) => x.1 = r.clone(), None => self.reports.push((id, r.clone())) }
                }
                // open the most severe report: fail, then error, then inconclusive
                let rank = |r: &&Value| ["fail", "error", "inconclusive"].iter().position(|v| r["verdict"] == *v).unwrap_or(3);
                let first = got.iter().min_by_key(rank);
                if let Some(r) = first { self.selected = Some(s(r, "tool").to_string()); self.reveal = true; }
                self.job = None;
            }
            Some(Err(e)) => { self.error = Some(e); self.job = None; }
        }
    }

    fn export(&self, ctx: &AppCtx) {
        let Some(path) = rfd::FileDialog::new().add_filter("JSON", &["json"]).set_file_name("validation.json").save_file() else { return };
        let ordered: Vec<&Value> = self.tools.iter().filter_map(|t| self.report(s(t, "id"))).collect();
        let body = serde_json::to_string_pretty(&json!({"reports": ordered})).unwrap_or_default();
        if let Err(e) = std::fs::write(&path, body) {
            ctx.error(format!("Not saved: {e}"));
        }
    }

    fn pick_data(&mut self) {
        let Some(path) = rfd::FileDialog::new().add_filter("Data table", &["csv", "tsv", "txt"]).pick_file() else { return };
        self.data_file = path.file_name().map(|f| f.to_string_lossy().into_owned());
        match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| parse_data(&t)) {
            Ok(d) => { self.data = Some(d); self.data_error = None; }
            Err(e) => { self.data = None; self.data_error = Some(e); }
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, ctx: &AppCtx) {
        let muted = Theme::current(ui.ctx()).palette.text_muted;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let n = self.tools.len();
            if self.job.is_some() {
                if crate::jobs::stop_clicked(&ui.add(Button::new("Stop").accent(Accent::Red)).on_hover_text("Stop after the current tool")) {
                    if let Some(j) = &self.job { j.cancel() }
                }
                let (tool, done, total) = self.current.clone().unwrap_or_default();
                let total = total.max(1);
                let label = if tool.is_empty() { "Starting".to_string() } else { format!("{} ({} of {total})", self.name(&tool), done + 1) };
                ui.add(ProgressBar::new(done as f32 / total as f32).desired_width(160.0));
                ui.label(label);
                if let Some(i) = &self.inner { ui.label(RichText::new(i).color(muted)); }
            } else {
                let label = format!("Run all {n} tool{}", if n == 1 { "" } else { "s" });
                if crate::jobs::run_clicked(&ui.add(Button::new(label).accent(Accent::Green).enabled(n > 0))) {
                    let ids = self.tools.iter().map(|t| s(t, "id").to_string()).collect();
                    self.run(ctx, ids);
                }
            }
        });
        // the tally and export on their own row, so the control panel's width holds both rows
        if !self.reports.is_empty() { ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !self.reports.is_empty() {
                    if ui.add(Button::new("Export JSON").outline()).on_hover_text("Every report, as the engine returned it").clicked() {
                        self.export(ctx);
                    }
                    let tally: Vec<String> = ["fail", "error", "inconclusive", "pass"].iter()
                        .map(|v| (v, self.reports.iter().filter(|r| r.1["verdict"] == *v).count())).filter(|x| x.1 > 0)
                        .map(|(v, n)| format!("{n} {v}")).collect();
                    ui.label(RichText::new(tally.join(" · ")).color(muted));
                }
            });
        }); }
    }

    fn tool_list(&mut self, ui: &mut egui::Ui, ctx: &AppCtx) {
        let p = Theme::current(ui.ctx()).palette;
        let running = self.job.is_some();
        let current = self.current.as_ref().map(|c| c.0.clone());
        let mut clicked = None;
        let mut run_one = None;
        for t in &self.tools {
            let id = s(t, "id").to_string();
            let sel = self.selected.as_deref() == Some(&id);
            let frame = egui::Frame::new().inner_margin(egui::Margin::symmetric(8, 6)).corner_radius(6)
                .fill(if sel { p.card } else { egui::Color32::TRANSPARENT })
                .stroke(egui::Stroke::new(1.0, if sel { p.border } else { egui::Color32::TRANSPARENT }));
            let resp = ui.scope_builder(UiBuilder::new().id_salt(("val_tool", &id)).sense(Sense::click()), |ui| {
                frame.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let btn = Button::new("Run").outline().enabled(!running);
                            if crate::jobs::run_clicked(&ui.add(btn).on_hover_text(format!("Run {} only", s(t, "name")))) { run_one = Some(id.clone()); }
                            if running && (current.as_deref() == Some(&id) || (current.is_none() && self.run_ids.contains(&id))) {
                                ui.spinner();
                            } else if let Some(r) = self.report(&id) {
                                ui.add(verdict_badge(s(r, "verdict")));
                            }
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                let name = egui::Label::new(RichText::new(s(t, "name")).strong().color(p.text)).truncate().sense(Sense::click());
                                if ui.add(name).clicked() { clicked = Some(id.clone()); }
                            });
                        });
                    });
                    ui.label(RichText::new(s(t, "question")).small().color(p.text_muted));
                    let needs: Vec<&str> = t["inputs"].as_array().into_iter().flatten().filter_map(|x| x.as_str()).collect();
                    ui.label(RichText::new(format!("{} · needs {}", s(t, "status"), needs.join(", "))).small().color(p.text_faint));
                });
            }).response;
            if sel && self.reveal { resp.scroll_to_me(Some(egui::Align::Center)); }
            if resp.clicked() { clicked = Some(id); }
        }
        self.reveal = false;
        if let Some(id) = clicked { self.selected = Some(id); }
        if let Some(id) = run_one { self.selected = Some(id.clone()); self.run(ctx, vec![id]); }
    }

    fn data_box(&mut self, ui: &mut egui::Ui) {
        let p = Theme::current(ui.ctx()).palette;
        let users: Vec<String> = self.tools.iter().filter(|t| t["inputs"].as_array().is_some_and(|a| a.iter().any(|x| x == "data")))
            .map(|t| s(t, "name").to_string()).collect();
        if users.is_empty() { return; }
        ui.add_space(10.0);
        ui.label(RichText::new("Data").strong());
        ui.label(RichText::new(format!("Used by {}. Wide CSV or TSV: a time column, one column per species, optional X_sd columns.", users.join(", ")))
            .small().color(p.text_muted));
        ui.horizontal(|ui| {
            let label = if self.data_file.is_some() { "Change file" } else { "Choose data file" };
            if ui.add(Button::new(label).outline().enabled(self.job.is_none())).clicked() { self.pick_data(); }
            if self.data_file.is_some() && ui.add(Button::new("Clear").outline().enabled(self.job.is_none())).clicked() {
                (self.data_file, self.data, self.data_error) = (None, None, None);
            }
        });
        if let Some(f) = &self.data_file { ui.label(RichText::new(f).monospace().small()); }
        if let Some(e) = &self.data_error { ui.label(RichText::new(e).small().color(p.danger)); }
        let names: Vec<String> = self.data.as_ref().and_then(|d| d["series"].as_object()).map_or(vec![], |m| m.keys().cloned().collect());
        if let Some(d) = &self.data {
            let sd: Vec<&String> = d["sd"].as_object().map_or(vec![], |m| m.keys().collect());
            let times = d["time"].as_array().map_or(0, Vec::len);
            let mut line = format!("{} series × {times} times", names.len());
            if !sd.is_empty() { line += &format!(", sd for {}", sd.iter().map(|x| x.as_str()).collect::<Vec<_>>().join(", ")); }
            ui.label(RichText::new(line).small().color(p.text_muted));
        }
    }

    fn detail_scroll(&self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().id_salt("val_detail").show(ui, |ui| {
            ui.set_width(ui.available_width());
            self.detail(ui);
        });
    }

    fn detail(&self, ui: &mut egui::Ui) {
        let p = Theme::current(ui.ctx()).palette;
        if let Some(e) = &self.error {
            Callout::new(CalloutTone::Danger).title("Validation did not run").body(e.clone()).tinted().show(ui, |_| {});
            return;
        }
        if let Some((n, of)) = self.stopped {
            Callout::new(CalloutTone::Warning).title("Stopped").body(format!("{n} of {of} tools ran; the rest kept their earlier reports, if any.")).tinted().show(ui, |_| {});
            ui.add_space(6.0);
        }
        let Some(id) = &self.selected else {
            let msg = if self.reports.is_empty() { "Run all tools, or one from its row on the left. Each report opens here." } else { "Choose a tool on the left to read its report." };
            ui.label(RichText::new(msg).color(p.text_muted));
            return;
        };
        let Some(r) = self.report(id) else {
            let t = self.tools.iter().find(|t| t["id"] == id.as_str());
            ui.label(RichText::new(self.name(id)).heading());
            if let Some(t) = t { ui.label(RichText::new(s(t, "question")).color(p.text_muted)); }
            ui.add_space(4.0);
            ui.label(RichText::new("Not run yet.").color(p.text_muted));
            self.help(ui, id, true);
            return;
        };
        ui.horizontal(|ui| {
            ui.add(verdict_badge(s(r, "verdict")));
            ui.label(RichText::new(self.name(id)).heading());
            if let Some(t) = r["runtimeSec"].as_f64() {
                ui.label(RichText::new(format!("{t:.2} s")).monospace().color(p.text_muted)).on_hover_text("Run time");
            }
        });
        ui.add_space(2.0);
        ui.label(s(r, "summary"));
        ui.add_space(8.0);
        let findings: Vec<&Value> = r["findings"].as_array().map_or(vec![], |a| a.iter().collect());
        if findings.is_empty() {
            ui.label(RichText::new("No findings.").color(p.text_muted));
        }
        for (sev, title, color) in [("error", "Errors", p.danger), ("warning", "Warnings", p.warning), ("info", "Notes", p.text_muted)] {
            let group: Vec<&&Value> = findings.iter().filter(|f| f["severity"] == sev).collect();
            if group.is_empty() { continue; }
            let head = RichText::new(format!("{title} ({})", group.len())).strong().color(color);
            CollapsingSection::new(("val_sev", id, sev), head).default_open(sev != "info" || group.len() <= 6).show(ui, |ui| {
                for (i, f) in group.iter().enumerate() {
                    ui.add_space(3.0);
                    ui.label(s(f, "message"));
                    if let Some(w) = f["where"].as_str() { ui.label(RichText::new(w).monospace().small().color(p.text_muted)); }
                    if f["evidence"].as_object().is_some_and(|o| !o.is_empty()) {
                        CollapsingSection::new(("val_ev", id, sev, i), RichText::new("Evidence").small()).default_open(false).show(ui, |ui| {
                            let text = serde_json::to_string_pretty(&f["evidence"]).unwrap_or_default();
                            ui.add(egui::Label::new(RichText::new(text).monospace().small()).selectable(true));
                        });
                    }
                }
                ui.add_space(4.0);
            });
        }
        let lims: Vec<&str> = r["limitations"].as_array().into_iter().flatten().filter_map(|l| l.as_str()).collect();
        if !lims.is_empty() {
            ui.add_space(10.0);
            ui.label(RichText::new("Limitations").strong());
            for l in lims { ui.label(RichText::new(format!("- {l}")).color(p.text_muted)); }
        }
        self.help(ui, id, false);
    }

    /// "What this checks": the tool's own help lines (docs/VALIDATION.md has the long form).
    fn help(&self, ui: &mut egui::Ui, id: &str, open: bool) {
        let Some(t) = self.tools.iter().find(|t| t["id"] == id) else { return };
        let lines: Vec<&str> = t["help"].as_array().into_iter().flatten().filter_map(|l| l.as_str()).collect();
        if lines.is_empty() { return; }
        let muted = Theme::current(ui.ctx()).palette.text_muted;
        ui.add_space(10.0);
        CollapsingSection::new(("val_help", id), RichText::new("What this checks").strong()).default_open(open).show(ui, |ui| {
            for l in lines { ui.label(RichText::new(format!("- {l}")).color(muted)); }
        });
    }
}

impl Workspace for Validate {
    fn bridge_start(&mut self, ctx: &mut AppCtx, action: &str, args: &Value) -> Result<Option<Value>, String> {
        use crate::bridge_actions::read;
        if action != "run" { return Err(format!("Unknown validation action {action:?}.")); }
        self.poll();
        if self.job.is_some() { return Err("Validation is already running.".into()); }
        let ids: Option<Vec<String>> = read(&args["tools"])?;
        let csv: Option<String> = read(&args["csv"])?;
        let data = csv.as_deref().map(parse_data).transpose()?;
        self.tools = hwacha_validation::tool_list()["tools"].as_array().cloned().unwrap_or_default();
        let ids = ids.filter(|ids| !ids.is_empty()).unwrap_or_else(|| self.tools.iter().map(|t| s(t, "id").to_owned()).collect());
        if let Some(data) = data {
            self.data = Some(data);
            self.data_file = Some("Bridge data.csv".into());
            self.data_error = None;
        }
        self.bridge.start();
        self.run(ctx, ids);
        Ok(None)
    }
    fn bridge_poll(&mut self, _: &mut AppCtx, progress: &mut dyn FnMut(Value)) -> Option<Result<Value, String>> {
        self.poll();
        self.bridge.take(progress)
    }
    fn bridge_cancel(&mut self) { if let Some(job) = &self.job { job.cancel(); } }
    fn restore(&mut self, _: Option<&Value>) { self.bridge_cancel(); *self = Self::default(); }
    fn clear_results(&mut self) {
        self.bridge_cancel();
        *self = Self { data: self.data.take(), data_file: self.data_file.take(), data_error: self.data_error.take(), ..Self::default() };
    }
    fn running(&mut self) -> bool { self.job.as_mut().is_some_and(Job::is_running) }
    fn name(&self) -> &'static str { "validation" }
    fn tab_label(&self) -> &str { "Validate" }
    fn controls(&mut self, ui: &mut egui::Ui, ctx: &mut AppCtx) {
        if self.tools.is_empty() {
            self.tools = hwacha_validation::tool_list()["tools"].as_array().cloned().unwrap_or_default();
        }
        self.poll();
        self.toolbar(ui, ctx);
        ui.add_space(6.0);
        self.tool_list(ui, ctx);
        self.data_box(ui);
    }
    fn output(&mut self, ui: &mut egui::Ui, ctx: &mut AppCtx) {
        super::stale_note(ui, !self.reports.is_empty() && self.src != ctx.antimony(), "Run all");
        self.detail_scroll(ui);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn parse_data_reads_sd_and_missing() {
        let d = super::parse_data("time,S1,S1_sd,sd(S2),S2\n0,10,0.5,0.1,1\n1,,0.5,0.1,2\n").unwrap();
        assert_eq!(d["series"]["S1"][1], super::Value::Null);
        assert_eq!(d["sd"]["S1"][0], 0.5);
        assert_eq!(d["sd"]["S2"][1], 0.1);
        assert!(super::parse_data("time,S1\n0,x\n").unwrap_err().contains("not a number"));
        assert!(super::parse_data("time,S1_sd\n0,1\n").is_err());
    }
}
