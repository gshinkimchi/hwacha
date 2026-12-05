//! Calibrate's Results tab (FMX 6.5, 11.2): export, profile likelihood and bootstrap, the fit's status, the fitted
//! table, the correlation grid and a copyable report.
use super::{Calibrate, f, muted, named, parse_num, s};
use crate::app::CopyFeedback;
use crate::workspaces::{AppCtx, num};
use egui::{RichText, Role};
use elegance::{Badge, BadgeTone, Button, Callout, CalloutTone, Select, TextInput, Theme, glyphs};
use hwacha_engine::serde_json::{self, Value, json};

/// Why a stale result's actions are off.
pub(super) const STALE: &str = "Model changed since this fit: fit it again first";

/// The engine's refusal of the Python script for `ran` (calib.script checks the problem before it reads the model), if any.
fn script_refusal(ran: &Value) -> Option<String> {
    let (_, h) = hwacha_calibration::handlers().into_iter().find(|h| h.0 == "calib.script")?;
    // ponytail: writes the whole script each frame the Results tab paints (a string copy); cache per fit if it shows
    h(&hwacha_engine::Ctx::new(Default::default(), |_| {}, Default::default()), &json!({"problem": ran})).err().map(|e| e.message)
}

pub(super) fn show(c: &mut Calibrate, ui: &mut egui::Ui, ctx: &mut AppCtx) {
    let Some(r) = c.result.clone() else { ui.label(muted(ui, "No fit yet. Run one below; the result appears here.")); return };
    egui::ScrollArea::both().id_salt("cal_results").auto_shrink([false, false]).show(ui, |ui| {
        if c.stale() {
            Callout::new(CalloutTone::Warning).title("Model changed since this fit").body("The model text is not the one this fit ran on. Run again to fit the current model.").tinted().show(ui, |_| {});
            ui.add_space(4.0);
        }
        actions(c, ui, ctx, &r);
        uncertainty(c, ui, ctx);
        ui.add_space(4.0);
        report(c, ui, &r);
    });
}

/// Export (Apply to model sits over the parameter grid).
fn actions(c: &mut Calibrate, ui: &mut egui::Ui, ctx: &mut AppCtx, r: &Value) {
    ui.horizontal_wrapped(|ui| {
        if ui.add(Button::new("Export JSON").outline()).on_hover_text("Problem, result and engine version").clicked() {
            let body = serde_json::to_string_pretty(&json!({"problem": c.ran, "result": r, "engine": concat!("hwacha ", env!("CARGO_PKG_VERSION"))})).unwrap_or_default();
            c.save(ctx, "JSON", "json", "calibration.json", body);
        }
        if ui.add(Button::new("Export CSV").outline()).on_hover_text("Fitted trajectories and data, long format").clicked() {
            c.save(ctx, "CSV", "csv", "calibration.csv", c.csv(r));
        }
        let why = c.ran.as_ref().and_then(script_refusal);
        if ui.add(Button::new("Export Python script").outline().enabled(c.script.is_none()).disabled_reason(why))
            .on_hover_text("A standalone script that repeats this fit with tellurium_nitro and scipy, for your own Python. Hwacha does not run it.").clicked() {
            c.script = Some(ctx.spawn("calib.script", json!({"problem": c.ran})));
        }
    });
}

/// [Profile likelihood…] [Bootstrap…], and while one runs its progress and Cancel. Results go to the lower-right view.
fn uncertainty(c: &mut Calibrate, ui: &mut egui::Ui, ctx: &mut AppCtx) {
    ui.horizontal_wrapped(|ui| {
        let why = if c.fit.is_some() { Some("A fit is running") } else if c.stat.is_some() { Some("Wait for the profile or bootstrap, or cancel it") }
            else if c.stale() { Some(STALE) } else { None };
        let can = why.is_none();
        if ui.add(Button::new("Profile likelihood…").outline().enabled(can).disabled_reason(why))
            .on_hover_text("Moves each fitted parameter away from its estimate, refitting the others, until the fit is significantly worse (95%)").clicked() {
            c.start_stats(ctx, "profile", json!({}));
        }
        // the menu stays open while its fields are edited
        let menu = egui::containers::menu::MenuButton::new("Bootstrap…")
            .config(egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside));
        ui.add_enabled_ui(can, |ui| menu.ui(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Replicates");
                let n = named(ui.add(TextInput::new(&mut c.boot_n).desired_width(70.0).id_salt("cal_boot_n")), Role::TextInput, "Replicates");
                if whole(&c.boot_n).is_none() {
                    ui.painter().rect_stroke(n.rect, 2.0, egui::Stroke::new(1.5, Theme::current(ui.ctx()).palette.red), egui::StrokeKind::Inside);
                    n.on_hover_text("Replicates must be a whole number, 1 or more");
                }
            });
            ui.add(Select::strings("cal_boot_kind", &mut c.boot_kind, ["nonparametric", "parametric"]).label("Kind"))
                .on_hover_text("nonparametric: resample the residuals; parametric: simulate new noise at the fitted sigma");
            let n = whole(&c.boot_n);
            if ui.add(Button::new("Start bootstrap").enabled(n.is_some())).clicked() {
                c.start_stats(ctx, "bootstrap", json!({"n": n.unwrap_or(200.0) as u64, "kind": c.boot_kind}));
                ui.close();
            }
        }).0.on_hover_text(why.unwrap_or("Refits many resampled data sets: percentile intervals for every fitted parameter")).on_disabled_hover_text(why.unwrap_or_default()));
        if let Some(j) = &c.stat {
            ui.spinner();
            let l = c.stat_last.clone().unwrap_or(Value::Null);
            let (done, total) = (f(&l["done"]) as u64, f(&l["total"]) as u64);
            let kind = c.stats.as_ref().map_or(String::new(), |st| s(&st["kind"]));
            ui.label(RichText::new(if kind == "profile" { format!("Profile {done} of {total} {}", s(&l["param"])) } else { format!("Bootstrap {done} of {total}") }).monospace());
            let stop = named(ui.add(Button::new("Cancel").outline()), Role::Button, "Cancel statistics").on_hover_text("Stops and keeps what has finished");
            if crate::jobs::stop_clicked(&stop) { j.cancel(); }
        }
    });
}

/// A replicate count: a whole number, 1 or more.
fn whole(t: &str) -> Option<f64> { parse_num(t).filter(|n| *n >= 1.0 && n.fract() == 0.0) }

fn report(c: &Calibrate, ui: &mut egui::Ui, r: &Value) {
    let status = s(&r["status"]);
    let (tone, title) = match status.as_str() {
        "converged" => (CalloutTone::Success, "Converged"),
        "maxiter" => (CalloutTone::Warning, "Stopped: iteration/evaluation limit reached"),
        "cancelled" => (CalloutTone::Warning, "Cancelled: partial result"),
        _ => (CalloutTone::Danger, "Failed"),
    };
    let caveat = if status == "converged" { "The optimizer's own tests were met; this is not a proof of the best possible answer. " } else { "" };
    Callout::new(tone).title(title).body(format!("{caveat}{}", s(&r["message"]))).multiline().tinted().show(ui, |_| {});
    ui.add_space(4.0);
    // the estimates first: they are what a fit is for
    let init: Vec<(String, Value)> = c.ran.as_ref().and_then(|p| p["parameters"].as_array().cloned()).unwrap_or_default().into_iter().map(|p| (s(&p["id"]), p)).collect();
    egui::Grid::new("cal_est").num_columns(5).spacing([14.0, 4.0]).striped(true).show(ui, |ui| {
        for h in ["Parameter", "Initial", "Fitted", "±", ""] { ui.label(muted(ui, h).small()); }
        ui.end_row();
        for p in r["parameters"].as_array().into_iter().flatten() {
            let id = s(&p["id"]);
            let q = init.iter().find(|x| x.0 == id).map(|x| &x.1);
            ui.label(RichText::new(&id).monospace());
            ui.label(q.map_or(String::new(), |q| num(f(&q["value"]))));
            ui.label(RichText::new(num(f(&p["estimate"]))).monospace().strong());
            ui.label(RichText::new(p["se"].as_f64().map_or("not available".into(), |se| format!("{se:.2e}"))).monospace())
                .on_hover_text("Standard error, in model units (log10: value · ln 10 · σ, really a multiplicative interval)");
            if p["atBound"] == true {
                ui.add(Badge::new("at bound", BadgeTone::Warning)).on_hover_text("The estimate sits on a bound: the best value may lie outside. Widen it and fit again.");
            } else { ui.label(""); }
            ui.end_row();
        }
    });
    ui.add_space(6.0);
    ui.label(RichText::new("Correlation").strong());
    corr_grid(ui, r);
    ui.add_space(6.0);
    let text = report_text(c, r);
    ui.horizontal(|ui| {
        ui.label(RichText::new("Report").strong());
        let copy = CopyFeedback::new(ui, "fit_report");
        let button = if copy.visible(ui) { Button::icon_text(glyphs::CHECK, "Copied") } else { Button::new("Copy") };
        if ui.add(button.outline()).on_hover_text("Copy the report as text").clicked() {
            ui.ctx().copy_text(text.clone());
            copy.copied(ui.ctx());
        }
    });
    ui.add(egui::Label::new(RichText::new(text).monospace()).selectable(true).extend());
}

/// The fitted ids' correlation matrix, each cell tinted by |r|.
fn corr_grid(ui: &mut egui::Ui, r: &Value) {
    let ids: Vec<String> = r["parameters"].as_array().into_iter().flatten().map(|p| s(&p["id"])).collect();
    let n = ids.len();
    let Some(m) = r["corr"].as_array().filter(|m| m.len() == n * n && n > 0) else { ui.label(muted(ui, "not available for this method; use bootstrap")); return };
    let tint = Theme::current(ui.ctx()).palette.blue;
    egui::Grid::new("cal_corr").spacing([2.0, 2.0]).show(ui, |ui| {
        ui.label("");
        for id in &ids { ui.label(muted(ui, id.as_str()).monospace().small()); }
        ui.end_row();
        for (i, id) in ids.iter().enumerate() {
            ui.label(muted(ui, id.as_str()).monospace().small());
            for v in (0..n).map(|j| m[i * n + j].as_f64()) {
                egui::Frame::new().fill(v.map_or(egui::Color32::TRANSPARENT, |v| tint.gamma_multiply(v.abs() as f32 * 0.55))).inner_margin(egui::Margin::symmetric(6, 2))
                    .show(ui, |ui| ui.label(RichText::new(v.map_or("–".into(), |v| format!("{v:>5.2}"))).monospace()))
                    .response.on_hover_text("|r| near 1: these two parameters can trade off against each other and are hard to tell apart from these data");
            }
            ui.end_row();
        }
    });
}

/// The report as text (FMX 11.2): statistics, per observable, the correlation matrix, then any profile or bootstrap.
fn report_text(c: &Calibrate, r: &Value) -> String {
    let v = |k: &str| r[k].as_f64().map(num);
    // chi-square only with imported sds (null otherwise); estimated noise has no SSR AIC, so the likelihood's AIC, AICc, BIC
    let lik = r["objective"] == "gauss_nll";
    let [aic, aicc] = if lik { [("AIC (lik.)", v("aic")), ("AICc (lik.)", v("aicc"))] } else { [("AIC", v("ssr_aic")), ("AICc", v("ssr_aicc"))] };
    let rows = [("SSR", v("ssr")), ("chi-square", v("chi2")), ("RMSE", v("rmse")), ("R²", v("r2")), aic, aicc, ("BIC (lik.)", v("bic").filter(|_| lik)),
        ("iterations", r["iterations"].as_u64().map(|n| n.to_string())), ("converged", r["converged"].as_bool().map(|b| if b { "yes" } else { "no" }.into())),
        ("evaluations", r["nEvals"].as_u64().map(|n| n.to_string())), ("runtime", r["runtimeSec"].as_f64().map(|t| format!("{t:.2} s"))),
        ("condition no.", v("conditionNumber")), ("noise", r["noise"].as_str().map(String::from))];
    let mut out: Vec<String> = rows.into_iter().filter_map(|(k, x)| Some(format!("{k:<14}{}", x?))).collect();
    for (e, obs) in r["byObservable"].as_object().into_iter().flatten() {
        for (o, q) in obs.as_object().into_iter().flatten() { out.push(format!("{e}.{o}  R² {}  RMSE {}", num(f(&q["r2"])), num(f(&q["rmse"])))); }
    }
    let log = c.ran.as_ref().and_then(|p| p["parameters"].as_array().cloned()).unwrap_or_default().iter().any(|p| p["fit"] != false && p["scale"] == "log10");
    if log { out.push("log10 parameters: the interval is multiplicative; ± shown in model units".into()); }
    let ids: Vec<String> = r["parameters"].as_array().into_iter().flatten().map(|p| s(&p["id"])).collect();
    let n = ids.len();
    out.push(String::new());
    // covariance on the fit scales: each row says its parameter's scale
    if let Some(m) = r["cov"].as_array().filter(|m| m.len() == n * n && n > 0) {
        let scale = |id: &str| c.ran.as_ref().and_then(|p| p["parameters"].as_array()?.iter().find(|q| q["id"] == id).map(|q| s(&q["scale"]))).filter(|x| x == "log10").unwrap_or("linear".into());
        out.push("covariance in fit space: log10 for log10 rows, model units for linear rows".into());
        out.push(format!("{:<18}{}", "", ids.iter().map(|i| format!("{i:>12}")).collect::<String>()));
        for (i, id) in ids.iter().enumerate() {
            out.push(format!("{:<18}{}", format!("{id} ({})", scale(id)), (0..n).map(|j| m[i * n + j].as_f64().map_or(format!("{:>12}", "–"), |x| format!("{x:>12.3e}"))).collect::<String>()));
        }
        out.push(String::new());
    }
    match r["corr"].as_array().filter(|m| m.len() == n * n && n > 0) {
        Some(m) => {
            out.push("correlation".into());
            out.push(format!("{:<10}{}", "", ids.iter().map(|i| format!("{i:>10}")).collect::<String>()));
            for (i, id) in ids.iter().enumerate() {
                out.push(format!("{id:<10}{}", (0..n).map(|j| m[i * n + j].as_f64().map_or(format!("{:>10}", "–"), |x| format!("{x:>10.3}"))).collect::<String>()));
            }
        }
        None => out.push("correlation: not available for this method; use bootstrap".into()),
    }
    if let Some(st) = &c.stats {
        out.push(String::new());
        out.push(if st["kind"] == "profile" { "profile likelihood (95%)" } else { "bootstrap (95% percentile intervals)" }.into());
        out.extend(verdicts(st));
    }
    out.join("\n")
}

/// One line per profiled or bootstrapped parameter, in words: identifiable or open on which side and why; or the
/// bootstrap's median and interval.
pub(super) fn verdicts(st: &Value) -> Vec<String> {
    let val = |x: &Value| x.as_f64().map_or("–".into(), num);
    let why = |e: &str| match e { "bound" => "reached its bound", "maxPoints" => "point limit reached", "failed" => "refits failed", x => x }.to_string();
    let mut out: Vec<String> = st["params"].as_array().into_iter().flatten().map(|p| {
        let id = s(&p["id"]);
        if st["kind"] == "profile" {
            if p["identifiable"] == true { return format!("{id}: identifiable, {} to {}", val(&p["lower"]), val(&p["upper"])); }
            let open: Vec<String> = [("lower", "endLower"), ("upper", "endUpper")].iter().filter(|(_, k)| p[*k] != "threshold")
                .map(|(side, k)| format!("open on the {side} side ({})", why(p[*k].as_str().unwrap_or("")))).collect();
            format!("{id}: not identifiable, {}; interval {} to {}", open.join(" and "), val(&p["lower"]), val(&p["upper"]))
        } else {
            let k = p["values"].as_array().map_or(0, Vec::len);
            if k == 0 { format!("{id}: no replicate reached a minimum") }
            else { format!("{id}: median {}, 95% interval {} to {} ({k} replicates)", val(&p["median"]), val(&p["lower"]), val(&p["upper"])) }
        }
    }).collect();
    if st["kind"] == "bootstrap" && f(&st["nFailed"]) > 0.0 { out.push(format!("{} replicate(s) failed or ran out of evaluations", f(&st["nFailed"]))); }
    if !st["better"].is_null() { out.push("a profile point beats the estimate: the fit did not reach the optimum; fit again".into()); }
    if st["status"] == "cancelled" { out.push("cancelled: only the part that finished is shown".into()); }
    if let Some(e) = st["error"].as_str() { out.push(format!("stopped with an error: {e}; only the part that finished is shown")); }
    out
}

#[cfg(test)]
mod tests {
    use egui_kittest::{Harness, kittest::Queryable};
    use hwacha_engine::serde_json::json;

    #[test]
    fn stats_error_says_so() {
        let st = json!({"kind": "profile", "params": [], "error": "boom"});
        assert!(super::verdicts(&st).iter().any(|l| l.contains("stopped with an error: boom")));
    }

    /// Estimated noise (gauss_nll): the engine has no SSR AIC there, so the report gives the likelihood's AIC, AICc and BIC.
    #[test]
    fn gauss_nll_report_uses_likelihood_aic() {
        let r = json!({"objective": "gauss_nll", "ssr": 22.0, "ssr_aic": null, "ssr_aicc": null, "aic": -40.5, "aicc": -39.25, "bic": -36.75, "parameters": []});
        let t = super::report_text(&super::super::Calibrate::default(), &r);
        for l in ["AIC (lik.)    -40.5", "AICc (lik.)   -39.25", "BIC (lik.)    -36.75"] { assert!(t.contains(l), "{l} is missing:\n{t}"); }
    }

    /// No correlation matrix from the engine (its fisher failed): the grid says so. A real fit seldom gets here (the
    /// Jacobian at the estimate must be non-finite), so the result is built by hand.
    #[test]
    fn corr_not_available_message() {
        let r = json!({"parameters": [{"id": "k1"}, {"id": "k2"}], "corr": null});
        let h = Harness::new_ui(|ui| super::corr_grid(ui, &r));
        assert!(h.query_by_label("not available for this method; use bootstrap").is_some());
        let r = json!({"parameters": [{"id": "k1"}, {"id": "k2"}], "corr": [1.0, -0.5, -0.5, 1.0]});
        let h = Harness::new_ui(|ui| super::corr_grid(ui, &r));
        assert!(h.query_by_label("not available for this method; use bootstrap").is_none() && h.query_all_by_label("-0.50").count() == 2);
    }
}
