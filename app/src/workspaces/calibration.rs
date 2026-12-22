//! Calibrate workspace: fit model parameters to measured data (`calib.*`, hwacha-calibration).
//! ModelFittingFMX's layout: on the left the Data / Results tabs over the parameter grid and Run
//! (`data_tab`, `results`, `params`), on the right the fit plot over the residuals (`plots`).
//! The engine does the parsing, mapping guesses, validation and fitting; these files only edit
//! the problem (docs/CONTRACTS.md, Calibration) and show results.
mod bridge_api;
mod data_tab;
mod params;
mod plots;
mod results;

use super::{AppCtx, Job, Workspace};
use egui::RichText;
use elegance::{SegmentedControl, Theme};
use hwacha_calibration::data::cell;
use hwacha_engine::serde_json::{self, Value, json};
use serde::{Deserialize, Serialize};

/// Per-experiment weighting (FMX 13.6); imported `+/-` errors take precedence where present.
const WEIGHTINGS: [(&str, &str); 4] = [("mean", "Relative (mean)"), ("meansq", "Relative (mean square)"), ("sd", "Relative (SD)"), ("uniform", "Uniform")];

#[derive(Clone, Copy, PartialEq)]
enum Tab { Data, Results }

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct ColMap { column: String, role: String, of: String, target: String, expr: String, conf: Option<f64>, reason: String, missing: u64 }
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Transform {
    exclude: std::collections::BTreeSet<usize>,
    drop_missing: bool,
}
/// One dataset. `cells` is the editable grid (the text of every body cell); `parsed` keeps the engine's reading of the file.
/// `kind`: "time" or "dose" (the first column is then the swept quantity `dose`, one steady state per row).
/// `on`: ticked in the dataset list, so in the fit. A `cond` value may be the id of a fitted parameter (FMX level 3, unknown).
/// Saved with the project; a field missing from an older file takes its default.
#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Experiment { on: bool, id: String, file: String, parsed: Value, cells: Vec<Vec<String>>, map: Vec<ColMap>, cond: Vec<(String, String)>,
                    #[serde(skip)] map_job: Option<Job>, kind: String, dose: String, weighting: String, multiplier: String,
                    #[serde(skip_serializing_if = "is_default_transform")] transform: Transform,
                    #[serde(skip_serializing_if = "Vec::is_empty")] transform_undo: Vec<Transform> }
fn is_default_transform(transform: &Transform) -> bool { *transform == Transform::default() }
impl Default for Experiment {
    fn default() -> Self {
        Experiment { on: true, id: String::new(), file: String::new(), parsed: Value::Null, cells: vec![], map: vec![], cond: vec![], map_job: None,
                     kind: "time".into(), dose: String::new(), weighting: "mean".into(), multiplier: "1".into(), transform: Default::default(), transform_undo: vec![] }
    }
}
/// `by_hand`: the user chose the scale, so bound edits no longer pick it.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct Param { id: String, fit: bool, value: String, lower: String, upper: String, log: bool, by_hand: bool, source: String }

pub struct Calibrate {
    tab: Tab,
    seen: Option<String>,
    /// Hash of the model text this frame, and of the texts the last result fits: the one it ran on and its fitted one.
    model: u64,
    fit_src: [u64; 2],
    info: Option<Job>,
    targets: Vec<String>,
    cond_keys: Vec<String>,
    exps: Vec<Experiment>,
    sel: usize,
    parsing: Vec<(String, Job)>,
    paste: String,
    paste_open: bool,
    /// The selected dataset's conditions list is open (Change…).
    cond_open: bool,
    params: Vec<Param>,
    suggested: Vec<Param>,
    suggest: Option<Job>,
    /// lm, nelder, de, pso (FMX) or a More method: trf, lbfgsb, shade, multistart.
    method: String,
    /// Global methods: polish the best member with Levenberg-Marquardt (the engine's hybrid).
    polish: bool,
    /// "Estimate noise per observable" (More methods): every experiment's weighting becomes `estimate`.
    estimate: bool,
    objective: Option<String>,
    starts: String,
    sampler: String,
    seed: String,
    maxiter: String,
    tol: String,
    population: String,
    /// The parameter panel's status line, said once (log10 reverted, a start value clamped).
    note: Option<String>,
    validate: Option<Job>,
    validated: (String, Option<Value>),
    fit: Option<Job>,
    bridge_reports: super::bridge::Reports,
    bridge_pending: bridge_api::Pending,
    trace: Vec<[f64; 2]>,
    last: Option<Value>,
    ran: Option<Value>,
    /// The running fit's problem and model hash: they become `ran` and `fit_src[0]` only with its result, so the shown
    /// result always reads with the problem it was fitted on (also in a project saved mid-fit).
    pending: Option<(Value, u64)>,
    result: Option<Value>,
    plot_exp: String,
    /// The residual plot's observables (by expression) and whether each shows; missing = shown (Residuals…).
    resid_show: std::collections::BTreeMap<String, bool>,
    /// Profile likelihood or bootstrap of the last fit: the job, its last progress, and the result as
    /// `{kind:"profile"|"bootstrap", ...}` (the parameters finished so far while it runs).
    stat: Option<Job>,
    stat_last: Option<Value>,
    stats: Option<Value>,
    /// The lower-right view shows `stats` instead of the residuals.
    lower_stats: bool,
    /// Bootstrap… replicates and kind.
    boot_n: String,
    boot_kind: String,
    script: Option<Job>,
    petab: Option<Job>,
    error: Option<String>,
}

impl Default for Calibrate {
    fn default() -> Self {
        Calibrate { tab: Tab::Data, seen: None, model: 0, fit_src: [0; 2], info: None, targets: vec![], cond_keys: vec![], exps: vec![], sel: 0, parsing: vec![],
            paste: String::new(), paste_open: false, cond_open: false, params: vec![], suggested: vec![], suggest: None, method: "lm".into(), polish: true, estimate: false, objective: None,
            starts: "20".into(), sampler: "lhs".into(), seed: "0".into(), maxiter: String::new(), tol: String::new(), population: String::new(), note: None, validate: None, validated: (String::new(), None), fit: None, bridge_reports: Default::default(), bridge_pending: Default::default(),
            trace: vec![], last: None, ran: None, pending: None, result: None, plot_exp: String::new(),
            resid_show: Default::default(), stat: None, stat_last: None, stats: None, lower_stats: false, boot_n: "200".into(), boot_kind: "nonparametric".into(), script: None, petab: None, error: None }
    }
}

fn hash(t: &str) -> u64 { use std::hash::{Hash, Hasher}; let mut h = std::collections::hash_map::DefaultHasher::new(); t.hash(&mut h); h.finish() }
fn f(v: &Value) -> f64 { v.as_f64().unwrap_or(f64::NAN) }
fn s(v: &Value) -> String { v.as_str().unwrap_or("").to_string() }
fn parse_num(t: &str) -> Option<f64> { t.trim().parse::<f64>().ok().filter(|v| v.is_finite()) }
/// A number as text that reads back as the same number: a rounded one would reach the fit and the model.
fn exact(v: f64) -> String { if v == 0.0 || !v.is_finite() || (1e-4..1e6).contains(&v.abs()) { v.to_string() } else { format!("{v:e}") } }
/// Observable id from a header: identifier-safe.
fn obs_id(c: &str) -> String {
    let mut o: String = c.chars().map(|ch| if ch.is_ascii_alphanumeric() || ch == '_' { ch } else { '_' }).collect();
    if o.starts_with(|ch: char| ch.is_ascii_digit()) { o.insert(0, '_'); }
    if o.is_empty() { "obs".into() } else { o }
}
fn exp_id(file: &str, n: usize) -> String {
    let stem = file.rsplit(['/', '\\']).next().unwrap_or(file).split('.').next().unwrap_or("");
    let id = obs_id(stem);
    if id == "obs" || stem.is_empty() { format!("exp{n}") } else { id }
}
/// The grid's text from a parsed table: the file's own text, or the engine's number where the text does not read as one
/// (decimal commas) or there is no text (PEtab).
fn cells_of(p: &Value) -> Vec<Vec<String>> {
    p["rows"].as_array().into_iter().flatten().enumerate().map(|(i, r)| r.as_array().into_iter().flatten().enumerate().map(|(j, v)| {
        let t = s(&p["cells"][i][j]);
        if v.is_number() && !matches!(cell(&t), Ok(Some(_))) { v.to_string() } else { t }
    }).collect()).collect()
}
/// The name in the model's first `model` line (Antimony).
fn model_name(ant: &str) -> String {
    ant.lines().find_map(|l| l.trim().strip_prefix("model ")).map(|r| r.trim().trim_start_matches('*').split(['(', ' ']).next().unwrap_or("").to_string())
        .filter(|n| !n.is_empty()).unwrap_or_else(|| "untitled".into())
}
/// The response with an accessible name of its own (a field whose label sits beside it, not in it).
fn named(r: egui::Response, role: egui::Role, name: &str) -> egui::Response { r.widget_info(|| egui::WidgetInfo::labeled(role, r.enabled(), name)); r }
fn muted(ui: &egui::Ui, t: impl Into<String>) -> RichText { RichText::new(t.into()).color(Theme::current(ui.ctx()).palette.text_muted) }

impl Default for Param {
    fn default() -> Self { Param { id: String::new(), fit: true, value: String::new(), lower: String::new(), upper: String::new(), log: false, by_hand: false, source: "user".into() } }
}

impl Param {
    fn from(v: &Value) -> Param {
        Param { id: s(&v["id"]), fit: v["fit"] != false, value: exact(f(&v["value"])), lower: exact(f(&v["lower"])), upper: exact(f(&v["upper"])),
                log: v["scale"] == "log10", by_hand: false, source: v["boundSource"].as_str().unwrap_or("user").into() }
    }
    /// The row's own problem, in words (the engine's validation covers the rest).
    fn issue(&self) -> Option<&'static str> {
        if !self.fit { return parse_num(&self.value).is_none().then_some("start value is not a number"); }
        let (v, lo, hi) = (parse_num(&self.value), parse_num(&self.lower), parse_num(&self.upper));
        match (v, lo, hi) {
            (None, _, _) => Some("start value is not a number"),
            (_, None, _) | (_, _, None) => Some("bounds must be numbers"),
            (Some(v), Some(lo), Some(hi)) if lo >= hi => { let _ = v; Some("lower must be below upper") }
            (_, Some(lo), _) if self.log && lo <= 0.0 => Some("log10 scale needs lower > 0"),
            (Some(v), Some(lo), Some(hi)) if v < lo || v > hi => Some("start value is outside the bounds"),
            _ => None,
        }
    }
    fn json(&self) -> Value {
        let n = |t: &str| parse_num(t).map_or(Value::Null, |v| json!(v));
        json!({"id": self.id, "value": n(&self.value), "lower": n(&self.lower), "upper": n(&self.upper),
               "scale": if self.log { "log10" } else { "lin" }, "fit": self.fit, "boundSource": self.source})
    }
}

impl Experiment {
    /// A contract experiment (PEtab import) as a wide table: time, each observable, its sd column.
    fn from_problem(e: &Value, notes: &Value) -> Experiment {
        let obs: Vec<(String, Value)> = e["observables"].as_object().map_or(vec![], |o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
        let (mut cols, mut info, mut map) = (vec![json!("time")], vec![json!({"name": "time", "role": "time", "base": "time"})], vec![]);
        let cm = |column: String, role: &str, of: &str, expr: String| ColMap { column, role: role.into(), of: of.into(), target: expr.clone(), expr, conf: None, reason: String::new(), missing: 0 };
        for (k, o) in &obs {
            cols.push(json!(k));
            info.push(json!({"name": k, "role": "measurement", "base": k}));
            map.push(cm(k.clone(), "measurement", "", s(&o["expr"])));
            if !o["sd"].is_null() {
                cols.push(json!(format!("{k}_sd")));
                info.push(json!({"name": format!("{k}_sd"), "role": "sd", "of": k, "base": format!("{k}_sd")}));
                map.push(cm(format!("{k}_sd"), "sd", k, String::new()));
            }
        }
        let rows: Vec<Value> = e["time"].as_array().into_iter().flatten().enumerate().map(|(i, t)| {
            let mut r = vec![t.clone()];
            for (_, o) in &obs { r.push(o["values"][i].clone()); if !o["sd"].is_null() { r.push(o["sd"][i].clone()); } }
            json!(r)
        }).collect();
        let cond = e["conditions"].as_object().map_or(vec![], |c| c.iter().map(|(k, v)| (k.clone(), exact(f(v)))).collect());
        let parsed = json!({"columns": cols, "rows": rows, "layout": "wide", "timeColumn": "time", "columnInfo": info, "notes": notes});
        Experiment { on: true, id: s(&e["id"]), file: "PEtab".into(), cells: cells_of(&parsed), parsed, map, cond, map_job: None, kind: "time".into(), dose: String::new(),
                     weighting: "mean".into(), multiplier: "1".into(), transform: Default::default(), transform_undo: vec![] }
    }

    fn columns(&self) -> Vec<String> { self.parsed["columns"].as_array().into_iter().flatten().map(s).collect() }
    /// The independent column: time, or for dose response the first column.
    fn indep(&self) -> Option<usize> {
        if self.kind == "dose" { return (!self.columns().is_empty()).then_some(0) }
        self.parsed["timeColumn"].as_str().and_then(|t| self.columns().iter().position(|c| c == t))
    }
    fn read(&self, i: usize, j: usize) -> Option<(f64, Option<f64>)> { cell(self.cells.get(i).and_then(|r| r.get(j)).map_or("", |t| t)).ok().flatten() }
    /// Each unreadable cell in a mapped column or one that also holds numbers, as calib.parseData reports them: (row, column index, message).
    fn cell_errors(&self) -> Vec<(usize, usize, String)> {
        let cols = self.columns();
        (0..cols.len()).filter(|&j| self.map.iter().any(|m| m.column == cols[j] && !m.target.is_empty()) || (0..self.cells.len()).any(|i| self.read(i, j).is_some()))
            .flat_map(|j| self.cells.iter().enumerate().filter_map(move |(i, r)| cell(r.get(j).map_or("", |t| t)).err().map(|m| (i, j, m)))).collect()
    }

    /// The contract experiment: wide tables only, rows without an independent value left out. Values and inline `+/-` errors
    /// come from the grid; a column with no inline error takes its sd from its sd column, if any.
    fn json(&self, estimate: bool) -> Value {
        let cols = self.columns();
        let x = self.indep();
        let at = |c: &str| cols.iter().position(|x| x == c);
        let mapped: Vec<_> = self.map.iter().filter(|m| !m.target.is_empty() && !["time", "sd", "se"].contains(&m.role.as_str()))
            .filter_map(|m| at(&m.column)).collect();
        let keep: Vec<usize> = (0..self.cells.len()).filter(|&i| {
            !self.transform.exclude.contains(&i) && x.is_some_and(|j| self.read(i, j).is_some())
                && (!self.transform.drop_missing || mapped.iter().all(|&j| self.read(i, j).is_some()))
        }).collect();
        let num = |v: Option<f64>| v.map_or(Value::Null, |v| json!(v));
        let col = |j: usize| keep.iter().map(|&i| num(self.read(i, j).map(|c| c.0))).collect::<Vec<_>>();
        let mut obs = serde_json::Map::new();
        for m in self.map.iter().filter(|m| !m.target.is_empty() && !["time", "sd", "se"].contains(&m.role.as_str())) {
            let Some(j) = at(&m.column).filter(|j| Some(*j) != x) else { continue };
            let base = self.parsed["columnInfo"].as_array().into_iter().flatten().find(|c| c["name"] == m.column.as_str()).map(|c| s(&c["base"])).unwrap_or_default();
            let sdc = self.map.iter().find(|x| (x.role == "sd" || x.role == "se") && x.of == base).and_then(|x| at(&x.column));
            let inline = keep.iter().any(|&i| self.read(i, j).is_some_and(|c| c.1.is_some()));
            let sd = if inline { Some(keep.iter().map(|&i| num(self.read(i, j).and_then(|c| c.1).or_else(|| sdc.and_then(|k| self.read(i, k)).map(|c| c.0)))).collect()) }
                     else { sdc.map(col) };
            let expr = if m.expr.trim().is_empty() { m.target.clone() } else { m.expr.trim().to_string() };
            obs.insert(obs_id(&m.column), json!({"expr": expr, "values": col(j), "sd": sd}));
        }
        let cond: serde_json::Map<String, Value> = self.cond.iter().map(|(k, v)| (k.clone(), parse_num(v).map_or(json!(v), |x| json!(x)))).collect();
        let mut e = json!({"id": self.id, "conditions": cond, "time": x.map(col), "observables": obs, "kind": self.kind,
                           "weighting": if estimate { "estimate" } else { self.weighting.as_str() }, "multiplier": parse_num(&self.multiplier).map_or(json!(self.multiplier), |m| json!(m))});
        if self.kind == "dose" { e["dose"] = json!(self.dose); }
        e
    }
}

impl Calibrate {
    fn problem(&self) -> Value {
        let n = |t: &str| parse_num(t).map_or(Value::Null, |v| json!(v));
        let hybrid = self.polish && params::global(&self.method);
        let mut problem = json!({"experiments": self.exps.iter().filter(|e| e.on).map(|e| e.json(self.estimate)).collect::<Vec<_>>(), "parameters": self.params.iter()
                   // an unknown condition's parameter goes with its dataset: none if that dataset is unticked
                   .filter(|p| p.source != "condition" || self.exps.iter().any(|e| e.on && e.cond.iter().any(|(_, v)| *v == p.id)))
                   // a ticked dose response's swept quantity is set per row by its data: a parameter row would overwrite it
                   .filter(|p| !self.exps.iter().any(|e| e.on && e.kind == "dose" && e.dose == p.id)).map(Param::json).collect::<Vec<_>>(),
               // FMX's polished global methods are the engine's hybrid: the global stage, then lm
               "method": if hybrid { "hybrid" } else { self.method.as_str() },
               "options": {"starts": parse_num(&self.starts).unwrap_or(20.0) as u64, "sampler": self.sampler, "seed": parse_num(&self.seed).unwrap_or(0.0) as u64,
                           "maxiter": n(&self.maxiter), "tol": n(&self.tol), "population": n(&self.population),
                           "local": if hybrid { "lm" } else { "trf" }, "global": if hybrid { json!(self.method) } else { Value::Null }}});
        if let Some(objective) = &self.objective {
            problem["objective"] = json!(objective);
            if let Some(experiments) = problem["experiments"].as_array_mut() {
                for experiment in experiments {
                    experiment.as_object_mut().unwrap().remove("weighting");
                }
            }
        }
        problem
    }

    /// What blocks Run before validation: the first unreadable cell, as "<dataset> row R column C: <message>" (R from 1),
    /// or a shown run option that is not a number (empty is the default).
    fn cell_error(&self) -> Option<String> {
        let (global, multi) = (params::global(&self.method), self.method == "multistart");
        self.exps.iter().filter(|e| e.on).find_map(|e| e.cell_errors().into_iter().find(|(i, _, _)| !e.transform.exclude.contains(i)).map(|(i, j, m)| format!("{} row {} column {}: {m}", e.id, i + 1, e.columns()[j])))
            .or_else(|| [("Max iterations", &self.maxiter, true), ("Tolerance", &self.tol, true), ("Population size", &self.population, global), ("Starts", &self.starts, multi), ("Seed", &self.seed, global || multi)]
                .into_iter().find(|(_, t, shown)| *shown && !t.trim().is_empty() && parse_num(t).is_none()).map(|(n, ..)| format!("{n} must be a number")))
    }

    /// The model text changed since the last fit (and is not the fitted model applied).
    fn stale(&self) -> bool { self.result.is_some() && !self.fit_src.contains(&self.model) }

    /// Background results, every frame.
    fn poll(&mut self, ctx: &mut AppCtx) {
        self.model = hash(ctx.antimony());
        if self.seen.as_deref() != Some(ctx.antimony()) {
            self.seen = Some(ctx.antimony().to_string());
            self.info = Some(ctx.spawn("model.info", json!({})));
            self.suggest = Some(ctx.spawn("calib.suggestParameters", json!({})));
        }
        if let Some(Some(r)) = self.info.as_mut().map(Job::take) {
            self.info = None;
            if let Ok(v) = r {
                let ids = |k: &str| v[k].as_array().into_iter().flatten().map(s).collect::<Vec<_>>();
                self.targets = [ids("floating"), ids("boundary"), ids("parameters"), ids("reactions")].concat();
                self.cond_keys = ids("floating").iter().map(|x| format!("init([{x}])")).chain(ids("boundary")).chain(ids("parameters")).collect();
            }
        }
        if let Some(Some(r)) = self.suggest.as_mut().map(Job::take) {
            self.suggest = None;
            match r {
                Ok(v) => {
                    self.follow_model(v["parameters"].as_array().into_iter().flatten().map(|v| { let mut p = Param::from(v); p.rescale(); p }).collect());
                }
                // a half-typed model: the rows wait for the next one that loads
                Err(e) => if self.params.is_empty() { ctx.error(e) },
            }
        }
        let mut done = vec![];
        for (i, (_, job)) in self.parsing.iter_mut().enumerate() { if let Some(r) = job.take() { done.push((i, r)); } }
        for (i, r) in done.into_iter().rev() {
            let (file, _) = self.parsing.remove(i);
            match r {
                Ok(v) => self.add_experiment(ctx, file, v),
                Err(e) => ctx.error(format!("{file}: {e}")),
            }
        }
        for e in &mut self.exps {
            if let Some(Some(r)) = e.map_job.as_mut().map(Job::take) {
                e.map_job = None;
                for (m, g) in e.map.iter_mut().zip(r.ok().and_then(|v| v["mappings"].as_array().cloned()).unwrap_or_default()) {
                    if let Some(t) = g["target"].as_str().filter(|t| *t != "time") { m.target = t.into(); }
                    m.conf = g["confidence"].as_f64();
                    m.reason = s(&g["reason"]);
                }
            }
        }
        // engine validation of the problem as edited (one request at a time; re-sent on change)
        if let Some(Some(r)) = self.validate.as_mut().map(Job::take) {
            self.validate = None;
            self.validated.1 = Some(r.unwrap_or_else(|e| json!({"ok": false, "errors": [e], "warnings": []})));
        }
        let key = self.problem().to_string();
        // the rows are about to follow an edited model: no run before they do
        if self.suggest.is_some() { self.validated = Default::default(); }
        else if self.validate.is_none() && key != self.validated.0 && !self.exps.is_empty() && !self.params.is_empty() {
            self.validated = (key, None);
            self.validate = Some(ctx.spawn("calib.validate", json!({"problem": self.problem()})));
        }
        if let Some(Some(r)) = self.petab.as_mut().map(Job::take) {
            self.petab = None;
            match r {
                Ok(v) => {
                    for e in v["problem"]["experiments"].as_array().into_iter().flatten() { self.exps.push(Experiment::from_problem(e, &v["notes"])); }
                    self.params = v["problem"]["parameters"].as_array().into_iter().flatten().map(Param::from).collect();
                    self.suggested.clear(); // of the model before: these rows are not edits of them
                    self.estimate = v["problem"]["objective"] == "gauss_nll";
                    ctx.propose_model("PEtab model", s(&v["antimony"]));
                }
                Err(e) => ctx.error(format!("PEtab: {e}")),
            }
        }
        if let Some(Some(r)) = self.script.as_mut().map(Job::take) {
            self.script = None;
            match r {
                Ok(v) => self.save(ctx, "Python", "py", "calibration_fit.py", s(&v["python"])),
                Err(e) => ctx.error(e),
            }
        }
        if let Some(job) = &mut self.stat {
            for p in job.progress.try_iter() {
                if let Some(st) = &mut self.stats {
                    // a profile's finished parameter, with the threshold and optimum to draw it against
                    for k in ["threshold", "fOpt"] { if !p[k].is_null() { st[k] = p[k].clone(); } }
                    if let Some(a) = st["params"].as_array_mut().filter(|_| !p["partial"].is_null()) { a.push(p["partial"].clone()); }
                }
                self.stat_last = Some(p);
            }
            if let Some(r) = job.take() {
                self.stat = None;
                match r {
                    Ok(mut v) => { v["kind"] = self.stats.as_ref().map_or(Value::Null, |st| st["kind"].clone()); self.stats = Some(v); }
                    // the parameters finished so far stay; the error says why the rest are missing
                    Err(e) => { if let Some(st) = &mut self.stats { st["error"] = json!(e); } ctx.error(e) }
                }
            }
        }
        if let Some(job) = &mut self.fit {
            for p in job.progress.try_iter() {
                self.bridge_reports.progress(&p);
                if f(&p["best"]).is_finite() { self.trace.push([f(&p["evals"]), f(&p["best"])]); }
                self.last = Some(p);
            }
            if let Some(r) = job.take() {
                self.bridge_reports.finish(&r);
                self.fit = None;
                match r {
                    Ok(v) => {
                        // FMX: the fitted values become the start values; Reset parameters brings back the pre-fit ones
                        for q in v["parameters"].as_array().into_iter().flatten() {
                            if let Some(p) = self.params.iter_mut().find(|p| p.id == s(&q["id"])) { p.value = exact(f(&q["estimate"])); }
                        }
                        if let Some((p, m)) = self.pending.take() { (self.ran, self.fit_src[0]) = (Some(p), m); }
                        self.fit_src[1] = hash(&s(&v["antimony"])); self.result = Some(v);
                        // a profile or bootstrap belongs to the fit it started from: a new fit replaces them
                        (self.stats, self.lower_stats) = (None, false); self.tab = Tab::Results; self.error = None;
                    }
                    Err(e) => { self.pending = None; self.error = Some(e); }
                }
            }
        }
    }

    /// New suggestions after a model edit. What still reads as suggested follows the model; what the user typed stays.
    fn follow_model(&mut self, new: Vec<Param>) {
        // the model text holds 15 digits of a fitted value
        let same = |a: &str, b: &str| match (parse_num(a), parse_num(b)) { (Some(a), Some(b)) => (a - b).abs() <= 1e-12 * a.abs().max(b.abs()), _ => a == b };
        let old = std::mem::replace(&mut self.suggested, new.clone());
        if self.params.is_empty() { self.params = new; return; }
        if old.is_empty() { return; } // rows from a file, or saved without their suggestions
        self.params.retain(|p| p.source == "condition" || new.iter().any(|n| n.id == p.id) || !old.iter().any(|o| o.id == p.id));
        for n in new {
            match (self.params.iter_mut().find(|p| p.id == n.id), old.iter().find(|o| o.id == n.id)) {
                (Some(p), Some(o)) => {
                    if same(&p.value, &o.value) { p.value = n.value; }
                    if same(&p.lower, &o.lower) && same(&p.upper, &o.upper) { (p.lower, p.upper) = (n.lower, n.upper); p.rescale(); }
                }
                (None, None) => self.params.push(n),
                _ => {}
            }
        }
    }

    fn start_fit(&mut self, ctx: &AppCtx) {
        let problem = self.problem();
        self.fit = Some(ctx.spawn("calib.fit", json!({"problem": problem})));
        (self.trace, self.last, self.error, self.note, self.pending) = (vec![], None, None, None, Some((problem, self.model)));
    }

    fn fitted_model(&self) -> Result<(String, String), String> {
        let result = self.result.as_ref().ok_or("No fit yet.")?;
        if self.stale() { return Err(results::STALE.into()); }
        let status = s(&result["status"]);
        let label = if status == "converged" { "Fitted parameters".to_owned() } else { format!("Fitted parameters (warning: the fit ended {status})") };
        Ok((label, s(&result["antimony"])))
    }

    fn suggested_parameters(&self) -> Vec<Param> {
        self.suggested.iter().cloned().chain(self.params.iter().filter(|p| p.source == "condition").cloned()).collect()
    }

    fn export_json(&self, result: &Value) -> String {
        serde_json::to_string_pretty(&json!({"problem": self.ran, "result": result,
            "engine": concat!("hwacha ", env!("CARGO_PKG_VERSION"))})).unwrap_or_default()
    }

    fn remove_condition_parameters(&mut self, experiment: &Experiment) {
        for (_, parameter) in &experiment.cond {
            if !self.exps.iter().any(|other| other.cond.iter().any(|(_, value)| value == parameter)) {
                self.params.retain(|p| p.source != "condition" || p.id != *parameter);
            }
        }
    }

    /// Profile (`kind` "profile") or bootstrap the last fit from its estimate; `extra` adds request fields.
    fn start_stats(&mut self, ctx: &AppCtx, kind: &str, extra: Value) {
        let Some(r) = &self.result else { return };
        let est: serde_json::Map<String, Value> = r["parameters"].as_array().into_iter().flatten().map(|p| (s(&p["id"]), p["estimate"].clone())).collect();
        let mut q = json!({"problem": self.ran, "estimate": est});
        for (k, v) in extra.as_object().into_iter().flatten() { q[k] = v.clone(); }
        self.stat = Some(ctx.spawn(&format!("calib.{kind}"), q));
        (self.stat_last, self.stats, self.lower_stats) = (None, Some(json!({"kind": kind, "params": []})), true);
    }

    fn add_experiment(&mut self, ctx: &AppCtx, file: String, parsed: Value) {
        let info = parsed["columnInfo"].as_array().cloned().unwrap_or_default();
        let map = info.iter().map(|c| ColMap { column: s(&c["name"]), role: s(&c["role"]), of: s(&c["of"]), target: String::new(), expr: String::new(),
                                               conf: None, reason: String::new(), missing: c["missing"].as_u64().unwrap_or(0) }).collect();
        let mut id = exp_id(&file, self.exps.len() + 1);
        while self.exps.iter().any(|e| e.id == id) { id.push('_'); }
        let map_job = Some(ctx.spawn("calib.suggestMapping", json!({"columns": info})));
        self.exps.push(Experiment { on: true, id, file, cells: cells_of(&parsed), parsed, map, cond: vec![], map_job, kind: "time".into(), dose: String::new(),
                                    weighting: "mean".into(), multiplier: "1".into(), transform: Default::default(), transform_undo: vec![] });
        self.sel = self.exps.len() - 1;
    }

    fn import(&mut self, ctx: &AppCtx) {
        let Some(files) = rfd::FileDialog::new().add_filter("Data tables", &["csv", "tsv", "tab", "txt", "json"]).pick_files() else { return };
        for p in files {
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            match std::fs::read_to_string(&p) {
                Ok(text) => self.parsing.push((name.clone(), ctx.spawn("calib.parseData", json!({"text": text, "filename": name})))),
                Err(e) => ctx.error(format!("{name}: {e}")),
            }
        }
    }

    fn save(&self, ctx: &AppCtx, kind: &str, ext: &str, name: &str, body: String) {
        let Some(path) = rfd::FileDialog::new().add_filter(kind, &[ext]).set_file_name(name).save_file() else { return };
        if let Err(e) = std::fs::write(&path, body) {
            ctx.error(format!("Not saved: {e}"));
        }
    }

    /// experiment,observable,kind,time,value (kind: fit | data)
    fn csv(&self, r: &Value) -> String {
        let mut out = String::from("experiment,observable,kind,time,value\n");
        let q = |t: &str| if t.contains([',', '"', '\n']) { format!("\"{}\"", t.replace('"', "\"\"")) } else { t.to_string() };
        for (e, tr) in r["trajectories"].as_object().into_iter().flatten() {
            let exp = self.ran.as_ref().and_then(|p| p["experiments"].as_array()?.iter().find(|x| x["id"] == e.as_str()).cloned()).unwrap_or(Value::Null);
            for (o, v) in tr.as_object().into_iter().flatten().filter(|(k, _)| *k != "time" && *k != "error") {
                for (t, y) in tr["time"].as_array().into_iter().flatten().zip(v.as_array().into_iter().flatten()) { out += &format!("{},{},fit,{},{}\n", q(e), q(o), t, y); }
                for (t, y) in exp["time"].as_array().into_iter().flatten().zip(exp["observables"][o]["values"].as_array().into_iter().flatten()) {
                    if !y.is_null() { out += &format!("{},{},data,{},{}\n", q(e), q(o), t, y); }
                }
            }
        }
        out
    }
}

impl Workspace for Calibrate {
    fn bridge_start(&mut self, ctx: &mut AppCtx, action: &str, args: &Value) -> Result<Option<Value>, String> {
        self.bridge_begin(ctx, action, args)
    }
    fn bridge_poll(&mut self, ctx: &mut AppCtx, progress: &mut dyn FnMut(Value)) -> Option<Result<Value, String>> {
        self.bridge_next(ctx, progress)
    }
    fn bridge_cancel(&mut self) { self.stop_bridge(); }
    fn running(&mut self) -> bool { [&mut self.fit, &mut self.stat].into_iter().flatten().any(Job::is_running) }
    fn stop(&mut self) { for job in [&self.fit, &self.stat].into_iter().flatten() { job.cancel(); } }
    fn name(&self) -> &'static str { "calibration" }
    fn tab_label(&self) -> &str { "Calibrate" }
    /// FMX's layout needs the width: the Model pane narrows, as for Pathway.
    fn wide(&self) -> bool { true }
    fn request(&self) -> Option<Value> { Some(self.problem()) }
    /// Everything set up here, by field name, and the last fit; `fit_src` keeps the result current only for the same model text.
    /// ponytail: DefaultHasher may change between Rust releases, so a rebuilt app can show a saved fit as stale (safe side).
    fn state(&self) -> Option<Value> {
        macro_rules! keep { ($($f:ident),*) => { json!({$(stringify!($f): self.$f),*}) } }
        Some(keep!(exps, sel, params, suggested, method, polish, estimate, objective, starts, sampler, seed, maxiter, tol, population, boot_n, boot_kind, plot_exp, resid_show, ran, result, fit_src))
    }
    fn restore(&mut self, state: Option<&Value>) {
        self.stop_bridge();
        *self = Calibrate::default();
        let Some(v) = state else { return };
        // each field on its own: one that does not read keeps its default
        macro_rules! load { ($($f:ident),*) => { $(if let Some(x) = v.get(stringify!($f)).and_then(|x| serde_json::from_value(x.clone()).ok()) { self.$f = x; })* } }
        load!(exps, sel, params, suggested, method, polish, estimate, objective, starts, sampler, seed, maxiter, tol, population, boot_n, boot_kind, plot_exp, resid_show, ran, result, fit_src);
        self.sel = self.sel.min(self.exps.len().saturating_sub(1));
    }
    /// Polls the jobs; the bar above the panels says what the problem is.
    fn controls(&mut self, ui: &mut egui::Ui, ctx: &mut AppCtx) {
        self.poll(ctx);
        let fitted = self.params.iter().filter(|p| p.fit).count();
        let state = if self.fit.is_some() { "fitting" } else if self.stale() { "model changed since this fit" } else if self.result.is_some() { "fitted" } else { "not fitted yet" };
        ui.label(muted(ui, format!("{} experiment(s)  ·  {fitted} of {} parameters fitted  ·  {}  ·  {state}", self.exps.len(), self.params.len(), self.method)));
    }
    fn output(&mut self, ui: &mut egui::Ui, ctx: &mut AppCtx) {
        // the window's height, not this tab's: on the first frame the tab may not be laid out yet, and egui keeps the size
        let (w, h) = (ui.available_width(), ui.ctx().content_rect().height());
        // egui keeps each panel's size in its memory: the splitters stay where they were dragged
        egui::Panel::left("cal_left").resizable(true).default_size(w * 0.58).min_size(320.0).max_size(w - 320.0).show(ui, |ui| {
            egui::Panel::bottom("cal_params").resizable(true).default_size(h * 0.22).min_size(160.0).show(ui, |ui| params::show(self, ui, ctx));
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                let mut t = self.tab as usize;
                ui.horizontal(|ui| {
                    ui.add(SegmentedControl::new(&mut t, ["Data", "Results"]).id_salt("cal_tab"));
                    if t == 0 { ui.add_space(8.0); data_tab::model_line(ui, ctx); }
                });
                self.tab = if t == 0 { Tab::Data } else { Tab::Results };
                ui.add_space(6.0);
                match self.tab { Tab::Data => data_tab::show(self, ui, ctx), Tab::Results => results::show(self, ui, ctx) }
            });
        });
        egui::CentralPanel::default().frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(8, 4))).show(ui, |ui| plots::show(self, ui, ctx));
    }
}

#[cfg(test)]
mod tests {
    use super::{Calibrate, Workspace};

    /// The residual plot's choices save in a fixed (sorted) order: an unchanged project writes the same file.
    #[test]
    fn resid_show_saves_sorted() {
        let mut c = Calibrate::default();
        for k in ["S2", "S1", "B", "A", "Z", "M"] { c.resid_show.insert(k.into(), true); }
        let keys: Vec<String> = c.state().unwrap()["resid_show"].as_object().unwrap().keys().cloned().collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);
    }

    /// A profile that ends in an error keeps the parameters it finished.
    #[test]
    fn stats_error_keeps_partials() {
        use super::{AppCtx, json};
        let runner = crate::jobs::Runner::new(egui::Context::default());
        let mut c = Calibrate::default();
        c.stats = Some(json!({"kind": "profile", "params": [{"id": "k1"}]}));
        c.stat = Some(runner.spawn(|_| Err(hwacha_engine::Error::runtime("boom"))));
        let (theme, mut proposal) = (elegance::Theme::current(&runner.egui), None);
        let mut ctx = AppCtx { antimony: "", theme: &theme, proposal: &mut proposal, runner: &runner, time_course: Default::default(), model_info: None, graph: None, graph_settings: None, edit_model: false, model_edit: None, editor_history: (false, false), export_sbml: false };
        while c.stat.is_some() { c.poll(&mut ctx); std::thread::sleep(std::time::Duration::from_millis(5)); }
        assert_eq!(c.stats.expect("stats kept")["params"][0]["id"], "k1");
    }
}
