//! Bifurcation workspace: one-parameter equilibrium continuation (bifurcata via `bifurcation.run`).
//! Stable branches solid, unstable dashed, LP / BP / H marked as in AUTO and MatCont; the special
//! points table and the diagram share one selection.
use super::{AppCtx, Job, Workspace, num, series_color};
use egui::{Align2, RichText};
use egui_plot::{HoverPosition, Line, LineStyle, MarkerShape, Plot, PlotPoint, Points};
use elegance::{Button, Callout, CalloutTone, CollapsingSection, SegmentedControl, Select, Switch, TextInput, Theme};
use hwacha_engine::serde_json::{Value, json};

struct Pt { p: f64, u: Vec<f64>, unstable: u64, eig: Vec<[f64; 2]> }
struct Br { id: u64, pts: Vec<Pt>, stop: String, detail: String }

#[derive(Default)]
pub struct Bifurcation {
    seen: Option<String>,
    setup: Option<Job>,
    setup_error: Option<String>,
    params: Vec<(String, f64)>,
    species: Vec<String>,
    param: String,
    min: String,
    max: String,
    dir: usize,
    switch: bool,
    y: String,
    max_points: String,
    max_step: String,
    job: Option<Job>,
    bridge: super::bridge::Reports,
    ran: (String, Vec<String>),
    /// The model text of that run.
    src: String,
    branches: Vec<Br>,
    special: Vec<Value>,
    raw: Option<Value>,
    cancelled: bool,
    error: Option<String>,
    selected: Option<usize>,
    /// Refit the diagram on the next frame: a pan or zoom must not hide a new run's curve.
    fit: bool,
}

fn pt(v: &Value) -> Pt {
    let f = |v: &Value| v.as_f64().unwrap_or(f64::NAN);
    Pt { p: f(&v["p"]), u: v["u"].as_array().map_or(vec![], |a| a.iter().map(f).collect()),
         unstable: v["unstable"].as_u64().unwrap_or(0), eig: eigs(v) }
}
fn eigs(v: &Value) -> Vec<[f64; 2]> {
    v["eig"].as_array().map_or(vec![], |a| a.iter().map(|z| [z[0].as_f64().unwrap_or(f64::NAN), z[1].as_f64().unwrap_or(f64::NAN)]).collect())
}
fn eig_text(e: &[[f64; 2]]) -> String {
    e.iter().map(|z| if z[1] == 0.0 { num(z[0]) } else { format!("{} {} {}i", num(z[0]), if z[1] < 0.0 { "-" } else { "+" }, num(z[1].abs())) })
        .collect::<Vec<_>>().join(", ")
}

/// The plain-words reading of a special point (table hover, diagram hover).
fn meaning(s: &Value) -> String {
    let c = s["classification"].as_str().unwrap_or("unknown");
    match s["kind"].as_str().unwrap_or("") {
        "hopf" => {
            let l1 = s["l1"].as_f64().map_or("unavailable".into(), num);
            let w = s["omega"].as_f64().map_or("?".into(), num);
            let what = match c {
                "supercritical" => "Supercritical Hopf: a stable oscillation is born here.",
                "subcritical" => "Subcritical Hopf: an unstable oscillation is born here; expect hysteresis and a jump to a distant state.",
                "degenerate" => "Degenerate Hopf: l1 is too close to zero to give it a sign (a Bautin point may be near).",
                _ => "Hopf point: the first Lyapunov coefficient could not be computed, so its type is unknown.",
            };
            format!("{what}\nfrequency ω = {w}, period 2π/ω = {}\nl1 = {l1} (Kuznetsov), l1·ω = {} (MatCont)",
                s["omega"].as_f64().map_or("?".into(), |w| num(std::f64::consts::TAU / w)), s["l1MatCont"].as_f64().map_or("unavailable".into(), num))
        }
        "fold" => match s["a"].as_f64() {
            Some(a) if s["cuspSuspected"] == true => format!("Fold (limit point). Coefficient a = {} is near zero: a cusp is suspected.", num(a)),
            Some(a) => format!("Fold (limit point): two equilibria meet and vanish. Coefficient a = {}.", num(a)),
            None => "Fold (limit point); its coefficient could not be computed.".into(),
        },
        "branchPoint" => "Branch point: two branches of equilibria cross here.".into(),
        "neutralSaddle" => "Neutral saddle: a real eigenvalue pair sums to zero. Not a bifurcation.".into(),
        k => k.to_string(),
    }
}
fn class_short(s: &Value) -> String {
    match (s["kind"].as_str(), s["classification"].as_str()) {
        (Some("hopf"), Some("supercritical")) => "supercritical".into(),
        (Some("hopf"), Some("subcritical")) => "subcritical".into(),
        (Some("hopf"), Some("degenerate")) => "degenerate".into(),
        (Some("hopf"), _) => "l1 unknown".into(),
        (Some("fold"), _) if s["cuspSuspected"] == true => "cusp suspected".into(),
        (Some("fold"), _) => s["a"].as_f64().map_or("a unknown".into(), |a| format!("a = {}", num(a))),
        (Some("neutralSaddle"), _) => "not a bifurcation".into(),
        _ => String::new(),
    }
}
fn shape(label: &str) -> MarkerShape {
    match label { "LP" => MarkerShape::Square, "BP" => MarkerShape::Diamond, "H" => MarkerShape::Circle, _ => MarkerShape::Cross }
}
fn stop_words(stop: &str) -> &str {
    match stop {
        "parameterBound" => "reached the end of the range", "maxPoints" => "hit the point limit (raise Max points)",
        "stepTooSmall" => "stopped: the step size fell below the minimum", "correctorFailed" => "stopped: the corrector failed",
        "stateBound" => "stopped: a value blew up", "closedCurve" => "closed on itself", "userAborted" => "stopped by you", s => s,
    }
}

impl Bifurcation {
    fn refresh_setup(&mut self, ctx: &AppCtx) {
        if let Some(job) = &mut self.setup {
            match job.take() {
                None => return,
                Some(Ok(v)) => {
                    self.setup_error = None;
                    self.params = v["parameters"].as_array().into_iter().flatten()
                        .filter_map(|p| Some((p["id"].as_str()?.to_string(), p["value"].as_f64()?))).collect();
                    self.species = v["species"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(String::from)).collect();
                    if !self.species.contains(&self.y) { self.y = self.species.first().cloned().unwrap_or_default(); }
                    if !self.params.iter().any(|p| p.0 == self.param) {
                        let block = v["block"]["parameter"].as_str().filter(|b| self.params.iter().any(|p| p.0 == *b));
                        self.param = block.map(String::from).or_else(|| self.params.first().map(|p| p.0.clone())).unwrap_or_default();
                        match v["block"]["range"].as_array() {
                            Some(r) if block.is_some() => (self.min, self.max) = (num(r[0].as_f64().unwrap_or(0.0)), num(r[1].as_f64().unwrap_or(1.0))),
                            _ => self.default_range(),
                        }
                    }
                }
                Some(Err(e)) => self.setup_error = Some(e),
            }
            self.setup = None;
        }
        if self.seen.as_deref() != Some(ctx.antimony()) {
            self.seen = Some(ctx.antimony().to_string());
            self.setup = Some(ctx.spawn("bifurcation.setup", json!({})));
        }
    }

    fn default_range(&mut self) {
        let v = self.params.iter().find(|p| p.0 == self.param).map_or(1.0, |p| p.1);
        let (lo, hi) = crate::app::range_for(v);
        (self.min, self.max) = (num(lo), num(hi));
    }

    fn payload(&self) -> Result<Value, String> {
        let f = |s: &str, what: &str| s.trim().parse::<f64>().ok().filter(|v| v.is_finite()).ok_or(format!("{what} is not a number"));
        let (lo, hi) = (f(&self.min, "Min")?, f(&self.max, "Max")?);
        if lo >= hi { return Err("Min must be below Max".into()); }
        let v = self.params.iter().find(|p| p.0 == self.param).ok_or("Choose a parameter")?.1;
        if !(lo..=hi).contains(&v) { return Err(format!("The range must contain {} = {}, the model's value", self.param, num(v))); }
        let mut p = json!({"parameter": self.param, "min": lo, "max": hi, "direction": (["both", "+", "-"][self.dir]), "switch": self.switch});
        if !self.max_points.trim().is_empty() {
            p["maxPoints"] = self.max_points.trim().parse::<u64>().map_err(|_| "Max points is not a whole number")?.into();
        }
        if !self.max_step.trim().is_empty() {
            p["maxStep"] = f(&self.max_step, "Max step").and_then(|s| if s > 0.0 { Ok(s) } else { Err("Max step must be positive".into()) })?.into();
        }
        Ok(p)
    }

    fn poll(&mut self) {
        let Some(job) = &mut self.job else { return };
        for f in job.progress.try_iter() {
            self.bridge.progress(&f);
            let id = f["branch"].as_u64().unwrap_or(0);
            let i = match self.branches.iter().position(|b| b.id == id) {
                Some(i) => i,
                None => { self.branches.push(Br { id, pts: vec![], stop: "running".into(), detail: String::new() }); self.branches.len() - 1 }
            };
            self.branches[i].pts.extend(f["points"].as_array().into_iter().flatten().map(pt));
            self.special.extend(f["special"].as_array().into_iter().flatten().cloned());
        }
        let result = job.take();
        if let Some(result) = &result { self.bridge.finish(result); }
        match result {
            None => {}
            Some(Ok(v)) => {
                self.branches = v["branches"].as_array().into_iter().flatten().map(|b| Br {
                    id: b["id"].as_u64().unwrap_or(0),
                    pts: b["points"].as_array().into_iter().flatten().map(pt).collect(),
                    stop: b["stop"].as_str().unwrap_or("").into(), detail: b["stopDetail"].as_str().unwrap_or("").into(),
                }).collect();
                self.special = v["special"].as_array().cloned().unwrap_or_default();
                self.ran.1 = v["species"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(String::from)).collect();
                self.cancelled = v["cancelled"] == true;
                self.raw = Some(v["bifurcata"].clone());
                self.job = None;
            }
            Some(Err(e)) => { self.error = Some(e); self.branches.clear(); self.special.clear(); self.job = None; }
        }
    }

    fn run(&mut self, ctx: &AppCtx, payload: Value) {
        (self.branches, self.special, self.raw, self.error, self.selected, self.cancelled, self.fit) = (vec![], vec![], None, None, None, false, true);
        self.ran = (self.param.clone(), self.species.clone());
        self.src = ctx.antimony().to_string();
        self.job = Some(ctx.spawn("bifurcation.run", payload));
    }

    fn csv(&self) -> String {
        let mut s = format!("branch,point,{}", self.ran.0);
        for n in &self.ran.1 { s += &format!(",{n}"); }
        s += ",stable,unstableDirections\n";
        for b in &self.branches {
            for (i, p) in b.pts.iter().enumerate() {
                s += &format!("{},{i},{}", b.id, p.p);
                for v in &p.u { s += &format!(",{v}"); }
                s += &format!(",{},{}\n", p.unstable == 0, p.unstable);
            }
        }
        s
    }

    fn save(&self, ctx: &AppCtx, kind: &str, ext: &str, name: &str, body: String) {
        let Some(path) = rfd::FileDialog::new().add_filter(kind, &[ext]).set_file_name(name).save_file() else { return };
        if let Err(e) = std::fs::write(&path, body) {
            ctx.error(format!("Not saved: {e}"));
        }
    }

    fn setup_row(&mut self, ui: &mut egui::Ui, ctx: &AppCtx) {
        let running = self.job.is_some();
        // Short rows, so the setup fits the control panel.
        ui.horizontal(|ui| {
            let ids: Vec<String> = self.params.iter().map(|p| p.0.clone()).collect();
            let before = self.param.clone();
            ui.add(Select::strings("bif_param", &mut self.param, ids).label("Parameter").width(130.0).enabled(!running));
            if self.param != before { self.default_range(); }
            ui.add_enabled(!running, TextInput::new(&mut self.min).label("Min").desired_width(80.0).id_salt("bif_min"));
            ui.add_enabled(!running, TextInput::new(&mut self.max).label("Max").desired_width(80.0).id_salt("bif_max"));
        });
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled(!running, TextInput::new(&mut self.max_step).label("Max step").hint("0.1").desired_width(80.0).id_salt("bif_ms"))
                .on_hover_text("Largest step along the curve (arclength). Smaller gives a finer curve.");
            ui.add_enabled(!running, SegmentedControl::new(&mut self.dir, ["Both ways", "Up", "Down"]).id_salt("bif_dir"))
                .on_hover_text("Which way to follow the branch from the starting steady state");
            ui.add(Switch::new(&mut self.switch, "Switch at branch points").enabled(!running))
                .on_hover_text("At each branch point (BP), also follow the crossing branch both ways");
        });
        ui.horizontal(|ui| {
            let before = self.y.clone();
            ui.add(Select::strings("bif_y", &mut self.y, self.species.clone()).label("Y axis").width(130.0));
            self.fit |= self.y != before;
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Max), |ui| {
                if running {
                    if crate::jobs::stop_clicked(&ui.add(Button::new("Stop").accent(elegance::Accent::Red))) { if let Some(j) = &self.job { j.cancel() } }
                } else {
                    let p = self.payload();
                    let why = p.as_ref().err().cloned().or_else(|| self.setup_error.as_ref().map(|_| "The model does not load".into()));
                    if crate::jobs::run_clicked(&ui.add(Button::new("Run bifurcation").accent(elegance::Accent::Green).enabled(why.is_none()).disabled_reason(why))) {
                        if let Ok(p) = p { self.run(ctx, p) }
                    }
                }
            });
        });
        CollapsingSection::new("bif_adv", "Advanced").show(ui, |ui| {
            ui.add_enabled(!running, TextInput::new(&mut self.max_points).label("Max points per branch").hint("1000").desired_width(80.0).id_salt("bif_mp"));
        });
    }

    fn status(&mut self, ui: &mut egui::Ui, ctx: &AppCtx) {
        let pts: usize = self.branches.iter().map(|b| b.pts.len()).sum();
        if let Some(e) = &self.setup_error {
            Callout::new(CalloutTone::Danger).title("The model does not load").body(e.clone()).tinted().show(ui, |_| {});
        }
        if let Some(e) = &self.error {
            Callout::new(CalloutTone::Danger).title("Bifurcation analysis failed").body(e.clone()).tinted().show(ui, |_| {});
            return;
        }
        if self.job.is_some() {
            ui.horizontal(|ui| { ui.spinner(); ui.label(format!("Following branch {}, {pts} points so far", self.branches.len().max(1))); });
            return;
        }
        if self.raw.is_none() { return; }
        super::stale_note(ui, self.src != ctx.antimony(), "Run bifurcation");
        if self.cancelled {
            Callout::new(CalloutTone::Warning).title("Stopped").body(format!("Partial result: {pts} points on {} branches. Branches not started are absent.", self.branches.len())).tinted().show(ui, |_| {});
        }
        let odd: Vec<String> = self.branches.iter().filter(|b| matches!(b.stop.as_str(), "stepTooSmall" | "correctorFailed" | "stateBound" | "maxPoints"))
            .map(|b| format!("Branch {} {}{}", b.id, stop_words(&b.stop), if b.detail.is_empty() { String::new() } else { format!(": {}", b.detail) })).collect();
        if !odd.is_empty() {
            Callout::new(CalloutTone::Warning).title("Some branches ended early").body(odd.join("\n")).tinted().show(ui, |_| {});
        }
        let narrow = ui.available_width() < 520.0; // too narrow for one row: the buttons go under the text
        let row = |ui: &mut egui::Ui| {
            let ends: Vec<String> = self.branches.iter().map(|b| format!("{} {}", b.id, stop_words(&b.stop))).collect();
            ui.label(RichText::new(format!("{} branches, {pts} points, {} special points", self.branches.len(), self.special.len())).color(ui.visuals().weak_text_color()))
                .on_hover_text(ends.join("\n"));
            let buttons = |ui: &mut egui::Ui| {
                if ui.add(Button::new("Export CSV").outline()).on_hover_text("Branch points: parameter, every species, stability").clicked() {
                    self.save(ctx, "CSV", "csv", "bifurcation.csv", self.csv());
                }
                super::reset_view_button(ui);
                if ui.add(Button::new("Export JSON").outline()).on_hover_text("The full run in bifurcata/1 format").clicked() {
                    let body = hwacha_engine::serde_json::to_string_pretty(self.raw.as_ref().unwrap()).unwrap_or_default();
                    self.save(ctx, "bifurcata/1 JSON", "json", "bifurcation.json", body);
                }
            };
            if narrow { ui.horizontal_wrapped(buttons) } else { ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), buttons) };
        };
        if narrow { ui.vertical(row) } else { ui.horizontal(row) };
    }

    fn table(&mut self, ui: &mut egui::Ui) {
        let theme = Theme::current(ui.ctx());
        ui.label(RichText::new("Special points").strong());
        if self.special.is_empty() {
            let t = if self.job.is_some() { "None found yet." } else if self.raw.is_some() { "None on these branches." } else { "Folds, branch points and Hopf points appear here." };
            ui.label(RichText::new(t).color(theme.palette.text_muted));
            return;
        }
        egui::ScrollArea::vertical().id_salt("bif_table").show(ui, |ui| {
            egui::Grid::new("bif_grid").num_columns(3).spacing([12.0, 4.0]).striped(true).show(ui, |ui| {
                ui.label(RichText::new("").small());
                ui.label(RichText::new(&self.ran.0).small().color(theme.palette.text_muted));
                ui.label(RichText::new("Type").small().color(theme.palette.text_muted));
                ui.end_row();
                for (i, s) in self.special.iter().enumerate() {
                    let sel = self.selected == Some(i);
                    let tip = meaning(s);
                    let label = s["label"].as_str().unwrap_or("?");
                    let r1 = ui.selectable_label(sel, RichText::new(format!("{label}{}", i + 1)).monospace().strong());
                    let r2 = ui.selectable_label(sel, RichText::new(num(s["p"].as_f64().unwrap_or(f64::NAN))).monospace());
                    let r3 = ui.selectable_label(sel, class_short(s));
                    ui.end_row();
                    if [r1, r2, r3].into_iter().any(|r| r.on_hover_text(&tip).clicked()) { self.selected = if sel { None } else { Some(i) }; }
                }
            });
        });
    }

    fn diagram(&mut self, ui: &mut egui::Ui) {
        let yi = self.ran.1.iter().position(|s| *s == self.y).or_else(|| self.species.iter().position(|s| *s == self.y)).unwrap_or(0);
        let mut theme = Theme::current(ui.ctx());
        theme.palette = super::plot_palette(ui.ctx()).0; // marks and text over the plot read on its background (#45)
        let dark = crate::workspaces::plot_dark(ui.ctx());
        let line_c = series_color(0, dark);
        let mark_c = theme.palette.text;
        let empty = self.branches.iter().all(|b| b.pts.is_empty());
        let y = |p: &Pt| p.u.get(yi).copied().unwrap_or(f64::NAN);
        let branches = &self.branches;
        let special = &self.special;
        let sy = |s: &Value| s["u"][yi].as_f64().unwrap_or(f64::NAN);
        let fit = std::mem::take(&mut self.fit) | super::refit(ui.ctx(), "bif_plot");
        let resp = super::on_plot_bg(ui, |ui| {
            let mut legend = super::floating_legend::FloatingLegend::new(ui, "bif_plot");
            let over_legend = legend.contains_pointer(ui);
            let resp = Plot::new("bif_plot").id(egui::Id::unique("bif_plot"))
                .allow_scroll(!over_legend).allow_zoom(!over_legend)
                .x_axis_label(&self.ran.0).y_axis_label(&self.y)
                .show_axes(!empty).show_grid(!empty) // no numbers without data, and no axis line through the message
                .label_formatter(|h| {
                    let HoverPosition::NearDataPoint { plot_name, position, .. } = h else { return None };
                    if let Some(s) = special.iter().find(|s| s["p"].as_f64() == Some(position.x) && sy(s) == position.y) {
                        return Some(format!("{} at {} = {}\n{}\neigenvalues: {}", plot_name, self.ran.0, num(position.x), meaning(s), eig_text(&eigs(s))));
                    }
                    let p = branches.iter().flat_map(|b| &b.pts).find(|p| p.p == position.x && y(p) == position.y)?;
                    Some(format!("{} = {}\n{} = {}\n{}\neigenvalues: {}", self.ran.0, num(p.p), self.y, num(y(p)),
                        if p.unstable == 0 { "stable".to_string() } else { format!("unstable ({} unstable direction{})", p.unstable, if p.unstable == 1 { "" } else { "s" }) },
                        eig_text(&p.eig)))
                })
                .show(ui, |plot| {
                    if fit { plot.set_auto_bounds(true); }
                    for b in branches {
                        let mut i = 0;
                        while i + 1 < b.pts.len() {
                            let stable = b.pts[i].unstable == 0;
                            let mut j = i + 1;
                            while j + 1 < b.pts.len() && (b.pts[j].unstable == 0) == stable { j += 1; }
                            let pts: Vec<[f64; 2]> = b.pts[i..=j].iter().map(|p| [p.p, y(p)]).collect();
                            let line = Line::new(if stable { "stable (solid)" } else { "unstable (dashed)" }, pts).color(line_c);
                            legend.add(plot, if stable { line.width(2.0) } else { line.width(1.6).style(LineStyle::Dashed { length: 7.0 }) });
                            i = j;
                        }
                        if b.pts.len() == 1 { legend.add(plot, Points::new("stable (solid)", vec![[b.pts[0].p, y(&b.pts[0])]]).color(line_c).radius(2.0)); }
                    }
                    for (i, s) in special.iter().enumerate() {
                        let label = s["label"].as_str().unwrap_or("?");
                        let at = [s["p"].as_f64().unwrap_or(f64::NAN), sy(s)];
                        legend.add(plot, Points::new(label, vec![at]).shape(shape(label)).color(mark_c).filled(true).radius(4.5));
                        if Some(i) == self.selected {
                            plot.points(Points::new("", vec![at]).shape(MarkerShape::Circle).color(theme.palette.amber).filled(false).radius(10.0));
                        }
                    }
                });
            legend.show(ui, *resp.transform.frame(), egui::Align::LEFT, egui::TextStyle::Body);
            resp
        });
        // labels painted in screen space: up and right of the marker, clear of the curve and the
        // selection ring, and not part of the plot's auto-bounds
        let painter = ui.painter_at(resp.response.rect);
        for (i, s) in special.iter().enumerate() {
            let at = resp.transform.position_from_point(&PlotPoint::new(s["p"].as_f64().unwrap_or(f64::NAN), sy(s)));
            painter.text(at + egui::vec2(9.0, -7.0), Align2::LEFT_BOTTOM, format!("{}{}", s["label"].as_str().unwrap_or("?"), i + 1),
                egui::FontId::proportional(11.5), mark_c);
        }
        if empty {
            let msg = if self.job.is_some() { "Starting from the steady state..." }
                else if self.error.is_some() { "No diagram: the run failed." }
                else if self.params.is_empty() && self.setup.is_none() { "This model has no parameter to vary." }
                else { "Pick a parameter and range, then Run bifurcation." };
            let r = resp.response.rect;
            let g = ui.painter().layout(msg.into(), egui::FontId::proportional(13.0), theme.palette.text_muted, r.width() - 48.0);
            ui.painter().galley(r.center() - g.size() / 2.0, g, theme.palette.text_muted);
        }
        if resp.response.clicked() {
            if let Some(pos) = resp.response.interact_pointer_pos() {
                let hit = special.iter().enumerate()
                    .map(|(i, s)| (i, resp.transform.position_from_point(&PlotPoint::new(s["p"].as_f64().unwrap_or(f64::NAN), sy(s))).distance(pos)))
                    .filter(|(_, d)| *d < 12.0).min_by(|a, b| a.1.total_cmp(&b.1));
                self.selected = hit.map(|h| h.0);
            }
        }
    }
}

impl Workspace for Bifurcation {
    fn bridge_start(&mut self, ctx: &mut AppCtx, action: &str, args: &Value) -> Result<Option<Value>, String> {
        use crate::bridge_actions::{read, required};
        if action != "run" { return Err(format!("Unknown bifurcation action {action:?}.")); }
        self.poll();
        if self.job.is_some() { return Err("Bifurcation is already running.".into()); }
        let parameter = required(args, "parameter")?;
        let min: f64 = read(&args["min"])?;
        let max: f64 = read(&args["max"])?;
        let direction = match args["direction"].as_str().unwrap_or("both") {
            "both" => 0, "+" => 1, "-" => 2, _ => return Err("Direction must be both, + or -.".into()),
        };
        self.param = parameter.to_owned();
        (self.min, self.max) = (num(min), num(max));
        self.dir = direction;
        self.switch = args["switch"] == true;
        self.max_step = args["maxStep"].as_f64().map(num).unwrap_or_default();
        self.max_points = args["maxPoints"].as_u64().map(|n| n.to_string()).unwrap_or_default();
        self.bridge.start();
        self.run(ctx, args.clone());
        Ok(None)
    }
    fn bridge_poll(&mut self, _: &mut AppCtx, progress: &mut dyn FnMut(Value)) -> Option<Result<Value, String>> {
        self.poll();
        self.bridge.take(progress)
    }
    fn bridge_cancel(&mut self) { if let Some(job) = &self.job { job.cancel(); } }
    fn restore(&mut self, _: Option<&Value>) { self.bridge_cancel(); *self = Self::default(); }
    fn clear_results(&mut self) { self.restore(None); }
    fn running(&mut self) -> bool { self.job.as_mut().is_some_and(Job::is_running) }
    fn name(&self) -> &'static str { "bifurcation" }
    fn tab_label(&self) -> &str { "Bifurcation" }
    fn controls(&mut self, ui: &mut egui::Ui, ctx: &mut AppCtx) {
        self.refresh_setup(ctx);
        self.poll();
        self.setup_row(ui, ctx);
    }
    fn output(&mut self, ui: &mut egui::Ui, ctx: &mut AppCtx) {
        self.status(ui, ctx);
        ui.add_space(4.0);
        let (w, h) = (ui.available_width(), ui.available_height());
        if w >= 760.0 {
            let tw = (w * 0.3).clamp(240.0, 320.0); // the table keeps its Type column in view
            ui.horizontal_top(|ui| {
                ui.allocate_ui(egui::vec2(w - tw - 8.0, h), |ui| self.diagram(ui));
                ui.allocate_ui(egui::vec2(tw, h), |ui| { ui.vertical(|ui| self.table(ui)); });
            });
        } else {
            let th = (h * 0.3).clamp(90.0, 180.0);
            ui.allocate_ui(egui::vec2(w, h - th - 6.0), |ui| self.diagram(ui));
            ui.allocate_ui(egui::vec2(w, th), |ui| { ui.vertical(|ui| self.table(ui)); });
        }
    }
}
