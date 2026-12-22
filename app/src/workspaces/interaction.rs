//! Analyze workspace: the signed interaction map and frequency response at steady state.
mod bode;

use super::{AppCtx, Job, Workspace, num};
use egui::{Pos2, Sense, Stroke, Vec2};
use elegance::{Accent, Button, Callout, CalloutTone, Checkbox, SegmentedControl, TextInput, Theme};
use hwacha_engine::{InteractionMap, InteractionRequest, Point};
use serde::{Deserialize, Serialize};

#[derive(Default)]
pub struct Interaction {
    method: Method,
    bridge_method: Option<Method>,
    map: MapPanel,
    bode: bode::BodePanel,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Method {
    #[default]
    Map,
    FrequencyResponse,
}

impl Method {
    const ALL: [Self; 2] = [Self::Map, Self::FrequencyResponse];

    fn label(self) -> &'static str {
        match self { Self::Map => "Interaction map", Self::FrequencyResponse => "Frequency response" }
    }

    fn title(self) -> &'static str {
        match self { Self::Map => self.label(), Self::FrequencyResponse => "Frequency response (Bode plot)" }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Map => "Which species activate or inhibit which, from the Jacobian.",
            Self::FrequencyResponse => "How an output follows a small sinusoidal change in an input, at the steady state.",
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct AnalyzeState {
    method: Method,
    frequency_response: bode::Settings,
}

impl Workspace for Interaction {
    fn bridge_start(&mut self, ctx: &mut AppCtx, action: &str, args: &serde_json::Value) -> Result<Option<serde_json::Value>, String> {
        if action != "run" { return Err(format!("Unknown analysis action {action:?}.")); }
        let method = match crate::bridge_actions::required(args, "kind")?.to_ascii_lowercase().as_str() {
            "map" | "interaction map" | "interactionmap" => {
                self.map.poll();
                if self.map.job.is_some() { return Err("An interaction map is already running.".into()); }
                self.map.start(ctx);
                Method::Map
            }
            "frequencyresponse" | "frequency response" | "bode" => {
                self.bode.bridge_run(ctx)?;
                Method::FrequencyResponse
            }
            _ => return Err("Choose Interaction map or Frequency response.".into()),
        };
        self.method = method;
        self.bridge_method = Some(method);
        Ok(None)
    }
    fn bridge_poll(&mut self, ctx: &mut AppCtx, _: &mut dyn FnMut(serde_json::Value)) -> Option<Result<serde_json::Value, String>> {
        let result = match self.bridge_method? {
            Method::Map => {
                self.map.poll();
                if self.map.job.is_some() { return None; }
                if let Some(error) = &self.map.error {
                    Err(error.clone())
                } else {
                    serde_json::to_value(&self.map.map).map_err(|e| e.to_string())
                }
            }
            Method::FrequencyResponse => self.bode.bridge_result(ctx.runner.egui.cumulative_frame_nr())?,
        };
        self.bridge_method = None;
        Some(result)
    }
    fn bridge_cancel(&mut self) {
        match self.bridge_method.take() {
            Some(Method::Map) => self.map.job = None,
            Some(Method::FrequencyResponse) => self.bode.bridge_stop(),
            None => {}
        }
    }
    fn running(&mut self) -> bool { self.map.job.is_some() || self.bode.running() }
    fn stop(&mut self) { self.map.job = None; self.bode.bridge_stop(); }
    fn name(&self) -> &'static str { "analyze" }
    fn tab_label(&self) -> &str { "Analyze" }

    fn controls(&mut self, ui: &mut egui::Ui, ctx: &mut AppCtx) {
        self.bode.refresh_model(ctx);
        let mut index = self.method as usize;
        ui.add(SegmentedControl::new(&mut index, Method::ALL.map(Method::label)).fill().id_salt("analyze_method"));
        self.method = Method::ALL[index];
        ui.separator();
        crate::panels::section(ui, self.method.title());
        ui.label(egui::RichText::new(self.method.description()).small().color(ctx.theme().palette.text_muted));
        ui.add_space(6.0);
        match self.method {
            Method::Map => self.map.controls(ui, ctx),
            Method::FrequencyResponse => self.bode.controls(ui, ctx),
        }
    }

    fn output(&mut self, ui: &mut egui::Ui, ctx: &mut AppCtx) {
        ui.strong(self.method.title());
        ui.separator();
        match self.method {
            Method::Map => self.map.output(ui, ctx),
            Method::FrequencyResponse => self.bode.output(ui, ctx),
        }
    }

    fn state(&self) -> Option<serde_json::Value> {
        serde_json::to_value(AnalyzeState {
            method: self.method,
            frequency_response: self.bode.settings.clone(),
        }).ok()
    }

    fn restore(&mut self, state: Option<&serde_json::Value>) {
        let saved: AnalyzeState = state.and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
        *self = Self::default();
        self.method = saved.method;
        self.bode.settings = saved.frequency_response;
    }
    // the frequency response clears itself when the model text changes
    fn clear_results(&mut self) { (self.map.job, self.map.map, self.map.error) = (None, None, None); }
}

struct MapPanel {
    point: usize,
    time: String,
    orbit: bool,
    self_loops: bool,
    scaled: bool,
    job: Option<Job<InteractionMap>>,
    map: Option<InteractionMap>,
    /// The model text the map was made from.
    src: String,
    /// node positions, 0..1 in the canvas
    pos: Vec<Pos2>,
    picked: Option<usize>,
    error: Option<String>,
}

impl Default for MapPanel {
    fn default() -> Self {
        Self { point: 0, time: "10".into(), orbit: false, self_loops: true, scaled: false, job: None, map: None, src: String::new(), pos: vec![], picked: None, error: None }
    }
}

fn arrow(s: i8) -> &'static str { if s > 0 { "→" } else { "⊣" } }

impl MapPanel {
    fn poll(&mut self) {
        if let Some(r) = self.job.as_mut().and_then(Job::take) {
            self.job = None;
            match r {
                Ok(m) => {
                    let n = m.nodes.len().max(1) as f32;
                    self.pos = (0..m.nodes.len()).map(|i| { let a = i as f32 / n * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
                                                            Pos2::new(0.5 + 0.38 * a.cos(), 0.5 + 0.38 * a.sin()) }).collect();
                    (self.map, self.picked, self.error) = (Some(m), None, None);
                }
                Err(e) => self.error = Some(e),
            }
        }
    }
    fn start(&mut self, ctx: &AppCtx) {
        let tc = &ctx.time_course;
        let req = InteractionRequest {
            variable_values: tc.variable_values.clone(),
            point: [Point::SteadyState, Point::Initial, Point::Time(self.time.trim().parse().unwrap_or(0.0))][self.point],
            orbit: self.orbit.then_some((tc.start_time, tc.end_time, tc.number_of_points)),
        };
        let src = ctx.antimony().to_string();
        self.src = src.clone();
        self.error = None;
        self.job = Some(ctx.runner.spawn(move |c| hwacha_engine::interaction_map(&src, &req, c.cancel_flag())));
    }
    fn controls(&mut self, ui: &mut egui::Ui, ctx: &mut AppCtx) {
        self.poll();
        ui.label("Evaluate the Jacobian at");
        ui.add(SegmentedControl::new(&mut self.point, ["Steady state", "Initial", "Time"]).fill().id_salt("im_point"));
        if self.point == 2 { ui.add(TextInput::new(&mut self.time).label("Time").desired_width(90.0).id_salt("im_time")); }
        let tc = &ctx.time_course;
        ui.add(Checkbox::new(&mut self.orbit, "Check signs along the time course"))
            .on_hover_text(format!("Evaluate J at each point of the Time Course panel's run ({} to {}, {} points). Edges whose sign changes are dashed.",
                                   tc.start_time, tc.end_time, tc.number_of_points));
        ui.add(Checkbox::new(&mut self.self_loops, "Show self-loops"));
        ui.add(Checkbox::new(&mut self.scaled, "Edge width by |J| X(source) / X(target)"));
        let time = self.time.trim().parse::<f64>().ok().filter(|t| t.is_finite() && *t >= 0.0);
        let why = (self.point == 2 && time.is_none()).then(|| "Time must be a number, 0 or more".to_string());
        if self.job.is_some() {
            if crate::jobs::stop_clicked(&ui.add(Button::new("Stop").accent(Accent::Red))) { self.job = None; }
            ui.spinner();
        } else if crate::jobs::run_clicked(&ui.add(Button::new("Make Interaction Map").accent(Accent::Green).enabled(why.is_none()).disabled_reason(why))) {
            self.start(ctx);
        }
        let Some(m) = &self.map else { return };
        let muted = Theme::current(ui.ctx()).palette.text_muted;
        ui.label(egui::RichText::new(format!("{} at the {}. Symbolic signs are not shown: the engine gives J numerically.", m.jacobian, m.point)).color(muted).small());
        ui.separator();
        ui.strong(format!("Feedback loops ({}{})", if m.loops.len() >= hwacha_engine::MAX_LOOPS { "first " } else { "" }, m.loops.len()));
        ui.label(egui::RichText::new("Gain = product of the J entries. Loops of different lengths are not directly comparable. Click to highlight.").color(muted).small());
        egui::ScrollArea::vertical().id_salt("im_loops").show(ui, |ui| {
            for (k, l) in m.loops.iter().enumerate() {
                let path = l.species.iter().chain(l.species.first()).cloned().collect::<Vec<_>>().join(" → ");
                let text = format!("{} {path}   gain {}", if l.sign > 0 { "(+)" } else { "(−)" }, num(l.gain_product));
                if ui.selectable_label(self.picked == Some(k), text).clicked() { self.picked = if self.picked == Some(k) { None } else { Some(k) }; }
            }
        });
    }

    fn output(&mut self, ui: &mut egui::Ui, ctx: &AppCtx) {
        if let Some(e) = &self.error { Callout::new(CalloutTone::Danger).title("Interaction map failed").body(e.clone()).tinted().show(ui, |_| {}); }
        let Some(m) = &self.map else { ui.label("Press Make Interaction Map in the control panel."); return };
        super::stale_note(ui, self.job.is_none() && self.src != ctx.antimony(), "Make Interaction Map");
        let pal = Theme::current(ui.ctx()).palette;
        let (resp, painter) = ui.allocate_painter(ui.available_size(), Sense::hover());
        let rect = resp.rect;
        let at = |p: Pos2| rect.min + Vec2::new(p.x * rect.width(), p.y * rect.height());
        const R: f32 = 22.0;
        // drag nodes
        for (i, p) in self.pos.iter_mut().enumerate() {
            let r = ui.interact(egui::Rect::from_center_size(at(*p), Vec2::splat(2.0 * R)), ui.scope_id().with(("im_node", i)), Sense::drag());
            if r.dragged() { *p += r.drag_delta() / rect.size(); *p = p.clamp(Pos2::ZERO, Pos2::new(1.0, 1.0)); }
        }
        let idx = |s: &str| m.nodes.iter().position(|n| n.name == s).unwrap_or(0);
        let on_loop = |a: usize, b: usize| self.picked.and_then(|k| m.loops.get(k)).is_some_and(|l| {
            let c: Vec<usize> = l.species.iter().map(|s| idx(s)).collect();
            (0..c.len()).any(|q| c[q] == a && c[(q + 1) % c.len()] == b)
        });
        let max = m.edges.iter().map(|e| e.scaled).filter(|v| v.is_finite()).fold(0.0f64, f64::max);
        let hover = resp.hover_pos();
        let mut tip = None;
        for e in &m.edges {
            let (a, b) = (idx(&e.source), idx(&e.target));
            if a == b && !self.self_loops { continue; }
            let col = if e.sign > 0 { pal.success } else { pal.danger };
            let hl = on_loop(a, b);
            let w = if self.scaled && max > 0.0 && e.scaled.is_finite() { 1.0 + 6.0 * (e.scaled / max) as f32 } else { 2.0 } + if hl { 2.0 } else { 0.0 };
            let col = if self.picked.is_some() && !hl { col.gamma_multiply(0.3) } else { col };
            let st = Stroke::new(w, col);
            let (p, q) = (at(self.pos[a]), at(self.pos[b]));
            let near;
            if a == b {
                let c = p + Vec2::new(0.0, -R - 9.0);
                painter.circle_stroke(c, 9.0, st);
                near = hover.is_some_and(|h| (h.distance(c) - 9.0).abs() < 5.0);
            } else {
                // offset to the right of the direction, so a pair of opposite edges stays apart
                let d = (q - p).normalized();
                let off = Vec2::new(-d.y, d.x) * 5.0;
                let (s, t) = (p + d * R + off, q - d * (R + 2.0) + off);
                if e.sign_constancy == "changes" { painter.extend(egui::Shape::dashed_line(&[s, t], st, 6.0, 4.0)); } else { painter.line_segment([s, t], st); }
                let n = Vec2::new(-d.y, d.x) * 7.0;
                if e.sign > 0 {
                    painter.add(egui::Shape::convex_polygon(vec![t, t - d * 11.0 + n, t - d * 11.0 - n], col, Stroke::NONE));
                } else {
                    painter.line_segment([t + n, t - n], Stroke::new(w.max(2.5), col));
                }
                near = hover.is_some_and(|h| { let v = h - s; let u = v.dot(t - s) / (t - s).length_sq(); (0.0..=1.0).contains(&u) && (s + (t - s) * u).distance(h) < 6.0 });
            }
            if near { tip = Some(e); }
        }
        for (i, nd) in m.nodes.iter().enumerate() {
            let c = at(self.pos[i]);
            painter.circle(c, R, pal.card, Stroke::new(1.5, pal.text_muted));
            painter.text(c, egui::Align2::CENTER_CENTER, &nd.name, egui::FontId::proportional(13.0), pal.text);
        }
        if let Some(e) = tip {
            let what = match e.sign_constancy.as_str() { "changes" => ", changes sign along the time course", "always_positive" | "always_negative" => ", same sign along the time course", _ => "" };
            let rx: Vec<String> = e.contributing_reactions.iter().map(|c| format!("{} ({})", c.reaction, if c.sign > 0 { "+" } else { "−" })).collect();
            let text = format!("J = {}   scaled = {}{what}\nReactions: {}", num(e.value), num(e.scaled),
                               if rx.is_empty() { "-".into() } else { rx.join(", ") });
            resp.on_hover_ui_at_pointer(|ui| {
                ui.monospace(format!("{} {} {}", e.source, arrow(e.sign), e.target)); // the text font has no ⊣
                ui.label(text);
            });
        }
    }
}
