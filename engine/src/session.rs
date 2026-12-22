//! Port of `Session` in server/nitro_server.py: one model, rebuilt only when the Antimony text changes,
//! plus loadModel / timeCourse (ODE and Gillespie) / steadyState with the same rules and messages.
//! Non-finite numbers stay NaN/inf in these structs (the GUI shows a gap).
use crate::Error;
use roadrunner_nitro::rr::{Matrix, RoadRunner, Value};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

/// Ordered (id, value) pairs: model order matters to the GUI, so no HashMap.
pub type Values = Vec<(String, f64)>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanOptions { pub varying_parameter: String, pub varying_parameter_value: f64 }

/// The ODE integrator's tuning settings (roadrunner's cvode names). Defaults are the library's own.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct IntegratorSettings {
    pub relative_tolerance: f64,
    pub absolute_tolerance: f64,
    /// false: the non-stiff solver
    pub stiff: bool,
    pub maximum_bdf_order: u32,
    /// per output interval
    pub maximum_num_steps: u32,
    /// 0: no limit
    pub maximum_time_step: f64,
    /// 0: no limit
    pub minimum_time_step: f64,
    /// 0: estimated
    pub initial_time_step: f64,
}
impl Default for IntegratorSettings {
    fn default() -> Self {
        let s = roadrunner_nitro::rr::Solver::integrator("cvode").expect("cvode integrator");
        IntegratorSettings {
            relative_tolerance: s.num("relative_tolerance"), absolute_tolerance: s.num("absolute_tolerance"),
            stiff: s.num("stiff") != 0.0, maximum_bdf_order: s.num("maximum_bdf_order") as u32,
            maximum_num_steps: s.num("maximum_num_steps") as u32, maximum_time_step: s.num("maximum_time_step"),
            minimum_time_step: s.num("minimum_time_step"), initial_time_step: s.num("initial_time_step"),
        }
    }
}
impl IntegratorSettings {
    /// Set every value on `rr`'s integrator (a session reuses its model, so unset values must not linger).
    pub fn apply(&self, rr: &mut RoadRunner) -> Result<(), Error> {
        let i = rr.integrator_mut();
        for (k, v) in [
            ("relative_tolerance", Value::Double(self.relative_tolerance)), ("absolute_tolerance", Value::Double(self.absolute_tolerance)),
            ("stiff", Value::Bool(self.stiff)), ("maximum_bdf_order", Value::Int(self.maximum_bdf_order as i64)),
            ("maximum_num_steps", Value::Int(self.maximum_num_steps as i64)), ("maximum_time_step", Value::Double(self.maximum_time_step)),
            ("minimum_time_step", Value::Double(self.minimum_time_step)), ("initial_time_step", Value::Double(self.initial_time_step)),
        ] { i.set(k, v).map_err(Error::value)?; }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Stochastic { pub replicates: usize, pub seed: u64 }
impl Default for Stochastic { fn default() -> Self { Stochastic { replicates: 1, seed: 0 } } }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeCourseRequest {
    pub start_time: f64,
    pub end_time: f64,
    pub number_of_points: usize,
    /// UI names: bare species = concentration, "S1'" = d[S1]/dt, anything else a roadrunner selector
    pub selection_list: Vec<String>,
    #[serde(default = "yes")]
    pub reset_initial_conditions: bool,
    /// setValue names: "init([S1])" or a parameter id
    #[serde(default)]
    pub variable_values: Values,
    #[serde(default)]
    pub parameter_scan_options: Option<ScanOptions>,
    #[serde(default)]
    pub stochastic: Option<Stochastic>,
    /// ODE runs only (Gillespie ignores it)
    #[serde(default)]
    pub integrator: IntegratorSettings,
}
fn yes() -> bool { true }
impl Default for TimeCourseRequest {
    fn default() -> Self {
        TimeCourseRequest { start_time: 0.0, end_time: 10.0, number_of_points: 101, selection_list: vec![], reset_initial_conditions: true,
                            variable_values: vec![], parameter_scan_options: None, stochastic: None, integrator: Default::default() }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SteadyStateRequest { pub variable_values: Values, pub parameter_scan_options: Option<ScanOptions>, pub solver: SteadyStateSettings }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BodeRequest {
    pub input: String,
    pub outputs: Vec<String>,
    pub fmin: f64,
    pub fmax: f64,
    pub points: usize,
    pub hz: bool,
    pub variable_values: Values,
    pub solver: SteadyStateSettings,
}

impl Default for BodeRequest {
    fn default() -> Self {
        Self { input: String::new(), outputs: vec![], fmin: 0.0, fmax: 0.0, points: 200,
               hz: false, variable_values: vec![], solver: Default::default() }
    }
}

/// Frequency response, with one row per output and one column per frequency.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BodeResult {
    pub input: String,
    pub outputs: Vec<String>,
    pub frequency: Vec<f64>,
    pub hz: bool,
    #[serde(with = "bode_matrix")]
    pub magnitude: Vec<Vec<f64>>,
    #[serde(with = "bode_matrix")]
    pub magnitude_db: Vec<Vec<f64>>,
    #[serde(with = "bode_matrix")]
    pub phase: Vec<Vec<f64>>,
    pub unstable: usize,
}

// JSON has no number literals for infinite gain or undefined phase. Preserve them as strings.
mod bode_matrix {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Deserialize, Serialize)]
    #[serde(untagged)]
    enum Value {
        Number(f64),
        Special(Special),
    }

    #[derive(Deserialize, Serialize)]
    enum Special {
        NaN,
        #[serde(rename = "-Infinity")]
        NegativeInfinity,
        Infinity,
    }

    pub(super) fn serialize<S: Serializer>(matrix: &[Vec<f64>], serializer: S) -> Result<S::Ok, S::Error> {
        let values: Vec<Vec<_>> = matrix.iter().map(|row| row.iter().map(|&value| match value {
            f64::NEG_INFINITY => Value::Special(Special::NegativeInfinity),
            f64::INFINITY => Value::Special(Special::Infinity),
            v if v.is_nan() => Value::Special(Special::NaN),
            v => Value::Number(v),
        }).collect()).collect();
        values.serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Vec<f64>>, D::Error> {
        Ok(Vec::<Vec<Value>>::deserialize(deserializer)?.into_iter().map(|row| row.into_iter().map(|value| match value {
            Value::Special(Special::NegativeInfinity) => f64::NEG_INFINITY,
            Value::Special(Special::Infinity) => f64::INFINITY,
            Value::Special(Special::NaN) => f64::NAN,
            Value::Number(v) => v,
        }).collect()).collect())
    }
}

/// The steady-state solver and its relative tolerance (roadrunner's names; the tolerance applies to nleq1/nleq2,
/// the newton solvers have none). Defaults are the chosen solver's own. The library's other steady-state
/// settings are left at their defaults: when a solve fails, its own last-resort solver runs whatever they say.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct SteadyStateSettings {
    /// one of roadrunner_nitro's STEADY_STATE_SOLVERS
    pub solver: String,
    pub relative_tolerance: f64,
}
impl Default for SteadyStateSettings {
    /// nleq2: roadrunner's default steady-state solver
    fn default() -> Self { SteadyStateSettings::for_solver("nleq2") }
}
impl SteadyStateSettings {
    /// `solver`'s own defaults (nleq2's for an unknown name).
    pub fn for_solver(solver: &str) -> Self {
        use roadrunner_nitro::rr::Solver;
        let nleq2 = Solver::steady_state("nleq2").unwrap();
        let s = Solver::steady_state(solver).unwrap_or_else(|| nleq2.clone());
        let rtol = if s.name.starts_with("nleq") { &s } else { &nleq2 };
        SteadyStateSettings { solver: s.name.to_string(), relative_tolerance: rtol.num("relative_tolerance") }
    }
    /// whether `relative_tolerance` applies (the nleq solvers)
    pub fn has_tolerance(&self) -> bool { self.solver.starts_with("nleq") }
    /// Choose the solver on `rr` and set its tolerance (a session reuses its model).
    pub fn apply(&self, rr: &mut RoadRunner) -> Result<(), Error> {
        rr.set_steady_state_solver(&self.solver).map_err(Error::value)?;
        if self.has_tolerance() {
            rr.steady_state_solver_mut().set("relative_tolerance", Value::Double(self.relative_tolerance)).map_err(Error::value)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub floating_species: Values,
    pub boundary_species: Values,
    pub reactions: Vec<String>,
    pub parameters: Values,
    /// COPASI shows rate-rule parameters as "ODEs"; rule-defined values are read-only
    pub rate_rules: Vec<String>,
    pub assignment_rules: Vec<String>,
    pub rule_species: Vec<String>,
    /// The unit of time the model declares (`unit time_unit = 60 second` gives "min"); None: it declares none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_unit: Option<String>,
    /// The unit of the species' concentrations ("mM", "nmol/ml"), when the model declares substance and volume and
    /// Hwacha shows every species as a concentration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concentration_unit: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeCourse {
    pub column_names: Vec<String>,
    pub rows: Vec<Vec<f64>>,
    /// Gillespie only: replicates finished, base seed, stopped early
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replicates: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cancelled: Option<bool>,
    /// Gillespie only, when asked for: the first runs one by one, rows in the columns before the sd ones
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<Vec<Vec<f64>>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NamedMatrix { pub rows: Vec<String>, pub columns: Vec<String>, pub values: Vec<Vec<f64>> }

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Named { pub name: String, pub value: f64 }

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteadyState {
    pub value: f64,
    /// What the reader must know: the state was found by simulation, or why the control coefficients are missing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    pub concentrations: Vec<Named>,
    /// (real, imaginary)
    pub eigen_values: Vec<(f64, f64)>,
    pub jacobian: NamedMatrix,
    pub concentration_control: NamedMatrix,
    pub flux_control: NamedMatrix,
    pub elasticities: NamedMatrix,
}

/// te.loada: Antimony -> SBML (pure-Rust parser) -> RoadRunner.
pub fn load(source: &str) -> Result<RoadRunner, Error> {
    let loaded = antimony::parse(source);
    if loaded.has_errors() { return Err(Error::value(loaded.diagnostics.to_string())); }
    let mut rr = RoadRunner::new();
    rr.load_sbml(&antimony::sbml::write_sbml(&loaded.document), None)?;
    Ok(rr)
}

/// Antimony's `time_unit`, as a short name. Only one unit of seconds is a time; others give None.
fn time_unit(sbml: &str) -> Option<String> {
    if !sbml.contains("\"time_unit\"") { return None; } // most models: no second read of the SBML
    let model = sbml_io::read(sbml).ok()?.document.model?;
    let [u] = model.unit_definitions.iter().find(|d| d.id == "time_unit")?.units.as_slice() else { return None };
    if u.kind != "second" || u.exponent.unwrap_or(1.0) != 1.0 { return None; }
    let seconds = u.multiplier.unwrap_or(1.0) * 10f64.powi(u.scale.unwrap_or(0));
    let named = [(1e-6, "µs"), (1e-3, "ms"), (1.0, "s"), (60.0, "min"), (3600.0, "h"), (86400.0, "days")];
    Some(named.iter().find(|n| (seconds / n.0 - 1.0).abs() < 1e-9).map_or_else(|| format!("{seconds} s"), |n| n.1.into()))
}

/// Antimony's `substance` over `volume`, as a short name: moles and items, in litres. Other units give None.
fn concentration_unit(sbml: &str) -> Option<String> {
    if !(sbml.contains("\"substance\"") && sbml.contains("\"volume\"")) { return None; }
    let model = sbml_io::read(sbml).ok()?.document.model?;
    let one = |id: &str| {
        let [u] = model.unit_definitions.iter().find(|d| d.id == id)?.units.as_slice() else { return None };
        (u.exponent.unwrap_or(1.0) == 1.0).then(|| (u.kind.clone(), u.multiplier.unwrap_or(1.0) * 10f64.powi(u.scale.unwrap_or(0))))
    };
    let ((substance, n), (volume, v)) = (one("substance")?, one("volume")?);
    let prefix = |x: f64| [(1.0, ""), (1e-3, "m"), (1e-6, "µ"), (1e-9, "n"), (1e-12, "p"), (1e-15, "f")].iter().find(|p| (x / p.0 - 1.0).abs() < 1e-9).map(|p| p.1);
    if !matches!(volume.as_str(), "litre" | "liter") { return None; }
    let per = prefix(v)?;
    match substance.as_str() {
        "mole" if per.is_empty() => Some(format!("{}M", prefix(n)?)),
        "mole" => Some(format!("{}mol/{per}l", prefix(n)?)),
        "item" if n == 1.0 => Some(format!("items/{per}l")),
        _ => None,
    }
}

/// The ids that the model's assignment rules set.
pub fn assignment_rule_ids(rr: &RoadRunner) -> Vec<String> {
    rr.get_sbml().and_then(|sbml| roadrunner_nitro::sbml::edit::get_assignment_rule_ids(&sbml)).unwrap_or_default()
}

/// Species set by assignment rules: roadrunner lists them neither as floating nor boundary.
pub fn rule_species(rr: &RoadRunner) -> Vec<String> {
    let (params, comps) = (rr.global_parameter_ids(), rr.compartment_ids());
    assignment_rule_ids(rr).into_iter().filter(|s| !params.contains(s) && !comps.contains(s)).collect()
}

/// Python's repr(float), for the scripts Hwacha writes: fixed for exponents -4..16, else `1e-05` / `1e+16`.
pub fn py_float(x: f64) -> String {
    if !x.is_finite() { return if x.is_nan() { "nan".into() } else if x > 0.0 { "inf".into() } else { "-inf".into() }; }
    let s = format!("{x:e}");
    let (m, e) = s.split_once('e').unwrap();
    let e: i32 = e.parse().unwrap();
    if (-4..16).contains(&e) { format!("{x:?}") } else { format!("{m}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs()) }
}

/// UI names -> roadrunner selectors. Bare species = concentration; "S1'" = d[S1]/dt like COPASI's S1.Rate.
pub fn selectors(rr: &RoadRunner, names: &[String]) -> Vec<String> {
    let species = species(rr);
    names.iter().map(|s| match s.strip_suffix('\'') {
        _ if species.contains(s) => format!("[{s}]"),
        Some(b) if species.contains(&b.to_string()) => format!("[{b}]'"),
        _ => s.clone(),
    }).collect()
}

/// The one-name form of [`selectors`].
pub fn selector(rr: &RoadRunner, name: &str) -> String { selectors(rr, &[name.to_string()]).remove(0) }

/// A selector's amount form: `[S1]` -> `S1` (to roadrunner a bare species id is the amount). Others are unchanged.
pub fn amount(selector: &str) -> &str { selector.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(selector) }

fn species(rr: &RoadRunner) -> Vec<String> { let mut s = rr.floating_ids(); s.extend(rr.boundary_ids()); s }

/// Apply variableValues and the scan point to `rr`, setting initial conditions first. `reset`: the run starts from the
/// initial state, so initial assignments (`S1 = 2*p`) are evaluated again with the new values.
pub(crate) fn apply(rr: &mut RoadRunner, values: &Values, scan: &Option<ScanOptions>, reset: bool) -> Result<(), Error> {
    let mut items = values.clone();
    if let Some(s) = scan {
        items.retain(|(k, _)| *k != s.varying_parameter);
        items.push((s.varying_parameter.clone(), s.varying_parameter_value));
    }
    // Setting an init(...) value makes roadrunner reset the model, which drops any parameter set
    // before it: set the init values first (stable sort keeps the rest in order).
    items.sort_by_key(|(name, _)| !name.starts_with("init("));
    let rules = if items.is_empty() { vec![] } else { assignment_rule_ids(rr) };
    for (name, v) in &items {
        if rules.contains(name) {
            return Err(Error::value(format!("'{name}' is set by an assignment rule; change the rule or its inputs instead.")));
        }
        rr.set_value(name, *v)?;
    }
    if reset {
        rr.reset()?;
        // the reset also puts back species and rate-rule targets set by their own id
        for (name, v) in items.iter().filter(|(name, _)| !name.starts_with("init(")) { rr.set_value(name, *v)?; }
    }
    Ok(())
}

pub(crate) fn rows(m: &Matrix) -> Vec<Vec<f64>> { (0..m.nr).map(|i| m.data[i * m.nc..(i + 1) * m.nc].to_vec()).collect() }

fn named(m: Matrix) -> NamedMatrix { NamedMatrix { values: rows(&m), rows: m.rows, columns: m.cols } }

fn grid(rr: &mut RoadRunner, p: &TimeCourseRequest, sel: &[String]) -> Result<Vec<Vec<f64>>, Error> {
    let s = selectors(rr, sel);
    rr.set_selections(&s)?;
    (rr.start, rr.end, rr.points) = (p.start_time, p.end_time, p.number_of_points);
    Ok(rows(rr.simulate()?))
}

#[derive(Default)]
pub struct Session {
    source: Option<String>,
    rr: Option<RoadRunner>,
    /// init(...) names set since the model was loaded ("" after a restored state: anything may differ)
    dirty_init: Vec<String>,
}

impl Session {
    pub fn new() -> Session { Session::default() }

    pub fn source(&self) -> Option<&str> { self.source.as_deref() }

    /// Restore a saved engine state for a continued run. The next reset reloads the source
    /// because the state file can include initial conditions changed by sliders.
    pub fn restore_state(&mut self, source: &str, path: &std::path::Path) -> Result<(), Error> {
        self.model(Some(source))?.load_state(path).map_err(Error::runtime)?;
        self.dirty_init.push(String::new());
        Ok(())
    }

    /// The model, (re)loaded when `source` is given and differs from the current text.
    pub fn model(&mut self, source: Option<&str>) -> Result<&mut RoadRunner, Error> {
        if let Some(s) = source.filter(|s| Some(*s) != self.source.as_deref()) {
            self.rr = Some(load(s)?);
            self.source = Some(s.to_string());
            self.dirty_init.clear();
        }
        self.rr.as_mut().ok_or_else(|| Error::runtime("No model loaded."))
    }

    /// resetAll keeps init(...) values set earlier, so a slider moved back to its default would stay applied:
    /// reload the model instead. Not when the coming run sets the same species again (a scan or a drag over an
    /// initial value): the reload is most of the time of such a point.
    fn reset(&mut self, values: &Values, scan: &Option<ScanOptions>) -> Result<&mut RoadRunner, Error> {
        let again = |n: &String| n.starts_with("init([")
            && (values.iter().any(|(k, _)| k == n) || scan.as_ref().is_some_and(|s| s.varying_parameter == *n));
        if !self.dirty_init.iter().all(again) {
            self.rr = Some(load(self.source.as_deref().unwrap())?);
            self.dirty_init.clear();
        } else {
            self.model(None)?.reset_all()?;
        }
        self.model(None)
    }

    fn apply(&mut self, values: &Values, scan: &Option<ScanOptions>, reset: bool) -> Result<(), Error> {
        // Even if a later setter fails, the initial values may already have changed.
        for name in values.iter().map(|(name, _)| name).chain(scan.iter().map(|s| &s.varying_parameter)) {
            if name.starts_with("init(") && !self.dirty_init.contains(name) { self.dirty_init.push(name.clone()); }
        }
        apply(self.model(None)?, values, scan, reset)
    }

    /// Load `source` fresh and list its ids and values. The same text again is also a new load: the kept model holds the
    /// state of its last run. None lists the kept model as it is.
    pub fn load_model(&mut self, source: Option<&str>) -> Result<ModelInfo, Error> {
        if let Some(s) = source {
            self.rr = Some(load(s)?);
            self.source = Some(s.to_string());
            self.dirty_init.clear();
        }
        let rr = self.model(None)?;
        let rules = assignment_rule_ids(rr);
        let vals = |rr: &mut RoadRunner, ids: Vec<String>, conc: bool| -> Result<Values, Error> {
            ids.into_iter().filter(|s| !rules.contains(s))
                .map(|s| Ok((s.clone(), rr.get_value(&if conc { format!("[{s}]") } else { s })?))).collect()
        };
        let (f, b, p) = (rr.floating_ids(), rr.boundary_ids(), rr.global_parameter_ids());
        let (fl, bd, pa) = (vals(rr, f, true)?, vals(rr, b, true)?, vals(rr, p, false)?);
        let sbml = rr.get_sbml().unwrap_or_default();
        Ok(ModelInfo {
            floating_species: fl, boundary_species: bd, parameters: pa,
            reactions: rr.reaction_ids(),
            rate_rules: rr.rate_rule_ids(),
            assignment_rules: rr.global_parameter_ids().into_iter().filter(|p| rules.contains(p)).collect(),
            rule_species: rule_species(rr),
            time_unit: time_unit(&sbml),
            concentration_unit: concentration_unit(&sbml),
        })
    }

    /// Stochastic requests run [`gillespie`] on private models; to keep a shared session free meanwhile,
    /// call `gillespie(session.source(), ..)` yourself outside its lock (as the Python server did).
    pub fn time_course(&mut self, source: Option<&str>, p: &TimeCourseRequest, cancel: &AtomicBool) -> Result<TimeCourse, Error> {
        self.model(source)?;
        if p.stochastic.is_some() {
            return gillespie(self.source.as_deref().unwrap(), p, cancel);
        }
        if p.reset_initial_conditions { self.reset(&p.variable_values, &p.parameter_scan_options)?; }
        self.apply(&p.variable_values, &p.parameter_scan_options, p.reset_initial_conditions)?;
        p.integrator.apply(self.model(None)?)?;
        let sel = time_first(&p.selection_list);
        let rows = grid(self.model(None)?, p, &sel)?;
        Ok(TimeCourse { column_names: sel, rows, ..Default::default() })
    }

    /// The model at its steady state, |d[S]/dt| there, and the simulated time that led to it (None: the solver alone).
    fn solve_steady_state(&mut self, source: Option<&str>, p: &SteadyStateRequest) -> Result<(&mut RoadRunner, f64, Option<f64>), Error> {
        self.model(source)?;
        self.reset(&p.variable_values, &p.parameter_scan_options)?;
        self.apply(&p.variable_values, &p.parameter_scan_options, true)?;
        let rr = self.model(None)?;
        p.solver.apply(rr)?;
        let (value, settled) = find_steady_state(rr)?;
        Ok((rr, value, settled))
    }

    /// Solve a scan point and read the selected species and ODE states at equilibrium.
    pub fn steady_state_selected(&mut self, source: Option<&str>, p: &SteadyStateRequest, selection: &[String]) -> Result<(f64, Vec<Named>), Error> {
        let (rr, value, _) = self.solve_steady_state(source, p)?;
        let mut available = species(rr);
        available.extend(rule_species(rr));
        available.extend(rr.rate_rule_ids());
        let names: Vec<_> = selection.iter().filter(|id| available.contains(id)).cloned().collect();
        let keys = selectors(rr, &names);
        let selected = names.into_iter().zip(keys).map(|(name, key)| Ok(Named { name, value: rr.get_value(&key)? })).collect::<Result<_, Error>>()?;
        Ok((value, selected))
    }

    pub fn steady_state(&mut self, source: Option<&str>, p: &SteadyStateRequest) -> Result<SteadyState, Error> {
        let (rr, value, settled) = self.solve_steady_state(source, p)?;
        let (nf, nr) = (rr.floating_ids().len(), rr.reaction_ids().len());
        let mca = nf > 0 && nr > 0;
        let eigen_values = if nf > 0 { rr.full_eigenvalues()? } else { vec![] };
        let jacobian = if nf > 0 { named(rr.full_jacobian()?) } else { NamedMatrix::default() };
        let mut notes = vec![];
        if let Some(t) = settled {
            notes.push(format!("No solver applies to this model (events, time in its rates, or only rate rules). This is the state it settled into by t = {t:e}."));
        }
        // rounding noise of a conserved moiety's zero eigenvalue is not growth
        let top = eigen_values.iter().fold(0.0f64, |m, e| m.max(e.0.hypot(e.1)));
        if eigen_values.iter().any(|e| e.0 > 1e-8 * top) {
            notes.push("This steady state is unstable (an eigenvalue has a positive real part): a simulation moves away from it.".into());
        }
        // a singular Jacobian (or events) has no control coefficients: the concentrations still stand
        let (concentration_control, flux_control) = if !mca { Default::default() } else {
            match rr.cc_matrix(true).and_then(|c| Ok((named(c), named(rr.fcc_matrix(true)?)))) {
                Ok(m) => m,
                Err(e) => { notes.push(format!("No control coefficients. {e}.")); Default::default() }
            }
        };
        let elasticities = if mca { named(rr.elasticity_matrix(true)?) } else { NamedMatrix::default() };
        // COPASI lists every species (floating, boundary, rule-defined) in its steady-state table
        let sp = species(rr);
        let mut keys: Vec<(String, String)> = sp.iter().map(|s| (s.clone(), format!("[{s}]"))).collect();
        keys.extend(rule_species(rr).into_iter().filter(|s| !sp.contains(s)).map(|s| (s.clone(), s)));
        for id in rr.rate_rule_ids() { if !keys.iter().any(|(k, _)| *k == id) { keys.push((id.clone(), id)); } }
        let concentrations = keys.into_iter().map(|(name, k)| Ok(Named { name, value: rr.get_value(&k)? })).collect::<Result<_, Error>>()?;
        Ok(SteadyState { value, notes, concentrations, eigen_values, jacobian, concentration_control, flux_control, elasticities })
    }

    pub fn bode(&mut self, source: Option<&str>, p: &BodeRequest) -> Result<BodeResult, Error> {
        self.model(source)?;
        self.reset(&p.variable_values, &None)?;
        self.apply(&p.variable_values, &None, true)?;
        let rr = self.model(None)?;
        let rate_rules = rr.rate_rule_ids();
        if let Some(output) = p.outputs.iter().find(|name| rate_rules.contains(name)) {
            return Err(Error::value(format!("Bode plot: '{output}' is defined by a rate rule")));
        }
        p.solver.apply(rr)?;
        let b = rr.bode(&p.input, &p.outputs, p.fmin, p.fmax, p.points, p.hz).map_err(Error::value)?;
        if !b.frequency.iter().all(|f| f.is_finite() && *f > 0.0)
            || !b.frequency.windows(2).all(|pair| pair[0] < pair[1]) {
            return Err(Error::value("The frequency range could not be sampled at the requested number of points."));
        }
        Ok(BodeResult { input: b.input, outputs: b.outputs, frequency: b.frequency, hz: b.hz,
                        magnitude: b.magnitude, magnitude_db: b.magnitude_db, phase: b.phase, unstable: b.unstable })
    }
}

/// The steady state from the initial state: (|d[S]/dt| there, the time it took to settle when only that shows it).
/// Where the solver finds none, the model is followed in time and the solver starts again from there. A model with events
/// or time in its rates has no solver: it is steady when its state at t = 1e5 and 1e6 is the same and hardly changes.
pub fn find_steady_state(rr: &mut RoadRunner) -> Result<(f64, Option<f64>), Error> {
    let (species, rules) = (rr.floating_ids(), rr.rate_rule_ids());
    // without floating species the solver has nothing to solve and accepts any state of the rate rules
    let solves = !species.is_empty() || rules.is_empty();
    if solves { if let Ok(value) = rr.steady_state() { return Ok((value, None)); } }
    let names: Vec<String> = species.iter().chain(rules.iter().filter(|r| !species.contains(r))).cloned().collect();
    let sel: Vec<String> = selectors(rr, &names).into_iter().chain(selectors(rr, &names.iter().map(|n| format!("{n}'")).collect::<Vec<_>>())).collect();
    // reset() keeps the parameters that an event changed on the way
    let rules = assignment_rule_ids(rr);
    let parameters = rr.global_parameter_ids().into_iter().filter(|p| !rules.contains(p)).map(|p| Ok((rr.get_value(&p)?, p))).collect::<Result<Vec<_>, Error>>()?;
    // a change far below the integrator's absolute tolerance is noise: a state that settles at 0 never stops changing
    let noise = 1e-3 * rr.integrator().num("absolute_tolerance");
    let (mut before, mut why) = (vec![], String::new());
    for end in [1e2, 1e3, 1e4, 1e5, 1e6] {
        for (v, p) in &parameters { rr.set_value(p, *v)?; }
        rr.reset()?;
        (rr.start, rr.end, rr.points, rr.times) = (0.0, end, 2, None);
        if let Err(e) = rr.simulate() {
            if why.is_empty() { why = format!("the simulation stopped before t = {end:e}: {e}"); }
            break;
        }
        let state = sel.iter().map(|s| rr.get_value(s)).collect::<Result<Vec<f64>, _>>()?;
        let (x, rate) = state.split_at(names.len());
        let top = x.iter().fold(0.0, |m: f64, v| m.max(v.abs()));
        let scale = |i: usize| x[i].abs() + 1e-9 * top;
        let near = |y: &[f64], tol: f64, floor: f64| y.len() == x.len() && x.iter().zip(y).enumerate().all(|(i, (a, b))| (a - b).abs() <= tol * scale(i) + floor);
        // a singular Jacobian has a continuum of steady states: only the one that the model runs into is the answer
        if let (true, Ok(value)) = (solves, rr.steady_state()) {
            let y = sel[..names.len()].iter().map(|s| rr.get_value(s)).collect::<Result<Vec<f64>, _>>()?;
            if near(&y, 1e-3, 0.0) { return Ok((value, None)); }
        }
        let same = near(&before, 1e-6, noise);
        let drift = |i: usize| rate[i].abs() * end / (1e-6 * scale(i) + noise);
        let Some(i) = (0..x.len()).max_by(|a, b| drift(*a).total_cmp(&drift(*b))) else { break };
        if end == 1e6 && same && drift(i) <= 1.0 {
            return Ok((rate.iter().map(|r| r * r).sum::<f64>().sqrt(), Some(end)));
        }
        why = format!("at t = {end:e}, {} still changes by {:.3e} per unit of time", names[i], rate[i]);
        before = x.to_vec();
    }
    Err(Error::runtime(format!("No steady state found: {why}. The model may not have one.")))
}

fn time_first(names: &[String]) -> Vec<String> {
    std::iter::once("time".to_string()).chain(names.iter().filter(|s| *s != "time").cloned()).collect()
}

/// Reaction firings allowed in one output interval of one run (~1 s of engine time). More means a
/// species grows without bound, and the run would never reach the end time.
/// ponytail: a fixed cap, a setting if a real model needs more.
pub const MAX_FIRINGS_PER_INTERVAL: i64 = 10_000_000;

/// Gillespie SSA on a fixed grid, by the engine's ensemble (`gillespie_runs`); species in amounts. n > 1 returns the mean plus
/// "X + sd" / "X - sd" species columns. On cancel it stops and returns the replicates done so far.
pub fn gillespie(source: &str, p: &TimeCourseRequest, cancel: &AtomicBool) -> Result<TimeCourse, Error> {
    gillespie_with_progress(source, p, 0, false, cancel, &|_, _| {})
}

/// [`gillespie`], calling `progress(done, total)` after each batch of replicates, and keeping the first
/// `traces` runs in `runs`: on the grid, or with `event_times` a row per reaction firing (the engine's
/// variable-step Gillespie on the same seeds; the mean stays on the grid).
pub fn gillespie_with_progress(source: &str, p: &TimeCourseRequest, traces: usize, event_times: bool, cancel: &AtomicBool,
                               progress: &dyn Fn(usize, usize)) -> Result<TimeCourse, Error> {
    let st = p.stochastic.clone().unwrap_or_default();
    let (n, seed) = (st.replicates, st.seed);
    if n == 0 { return Err(Error::value("Replicates must be at least 1.")); }
    if !p.reset_initial_conditions {
        return Err(Error::value("Stochastic runs start from the initial conditions; turn on 'Reset initial conditions'."));
    }
    // the engine checks the points but not the range: NaN never returns, a reversed one is a flat line
    if !(p.end_time > p.start_time && (p.end_time - p.start_time).is_finite()) {
        return Err(Error::value("need end > start and at least 2 points"));
    }
    let sel = time_first(&p.selection_list);
    let mut g = load(source)?;
    apply(&mut g, &p.variable_values, &p.parameter_scan_options, true)?;
    // species as amounts (molecule counts), what Gillespie counts: a bare id is the amount, [S1] the concentration
    let s: Vec<String> = selectors(&g, &sel).iter().map(|x| amount(x).to_string()).collect();
    g.set_selections(&s)?;
    // a rate like k*S*S stays positive at S = 1: without this, S2 + S2 -> .. took S to -1, -3, .. and
    // the growing rate froze time. Blocking such a firing is the same process with that rate 0 there.
    let gi = g.integrator_named("gillespie").unwrap();
    gi.set("nonnegative", Value::Bool(true))?;
    gi.set("maximum_num_steps", Value::Int(MAX_FIRINGS_PER_INTERVAL))?;
    // The engine's ensemble (run i: seed + i, all cores) has no cancel hook: call it a core-count
    // chunk at a time and check between chunks.
    // Replicate i keeps its old stream: rr.simulate after set_seed(s) draws from s + 0x9E37_79B9_7F4A_7C15
    // (the engine's run_seed), gillespie_runs from base + i.
    let (chunk, base) = (std::thread::available_parallelism().map_or(1, |c| c.get()), seed.wrapping_add(0x9E37_79B9_7F4A_7C15));
    let (nrow, ncol) = (p.number_of_points, sel.len());
    // Mean and sd stream in (Welford), so memory is the kept traces, not the replicate count.
    let (mut runs, mut k): (Vec<Vec<Vec<f64>>>, usize) = (vec![], 0);
    let (mut mean, mut m2) = (vec![vec![0.0; ncol]; nrow], vec![vec![0.0; ncol]; nrow]);
    while k < n && !cancel.load(Ordering::Relaxed) {
        let m = chunk.min(n - k);
        let y = g.gillespie_runs(m, p.start_time, p.end_time, nrow, Some(base.wrapping_add(k as u64)))?;
        if y.iter().any(|v| v.is_nan()) {
            return Err(Error::runtime(format!("A run was stopped: it fired more than {MAX_FIRINGS_PER_INTERVAL} reactions in one output \
                interval (a species grows without bound) or a rate went non-finite. Try a shorter End time, or check the rate laws.")));
        }
        for run in y.chunks(nrow * ncol) {
            k += 1;
            for (r, row) in run.chunks(ncol).enumerate() {
                for (c, &x) in row.iter().enumerate() {
                    let d = x - mean[r][c];
                    mean[r][c] += d / k as f64;
                    m2[r][c] += d * (x - mean[r][c]);
                }
            }
            if runs.len() < traces { runs.push(run.chunks(ncol).map(<[f64]>::to_vec).collect()); }
        }
        progress(k, n);
    }
    if k == 0 { return Err(Error::runtime("Cancelled before the first replicate finished.")); }
    let sp = species(&g);
    let mut cols = sel.clone();
    let mut out = mean.clone();
    if k > 1 {
        let idx: Vec<usize> = (0..ncol).filter(|&c| sp.contains(&sel[c])).collect();
        cols.extend(idx.iter().map(|&c| format!("{} + sd", sel[c])));
        cols.extend(idx.iter().map(|&c| format!("{} - sd", sel[c])));
        for (r, row) in out.iter_mut().enumerate() {
            let sd: Vec<f64> = idx.iter().map(|&c| (m2[r][c] / (k - 1) as f64).sqrt()).collect();
            row.extend(idx.iter().zip(&sd).map(|(&c, s)| mean[r][c] + s));
            row.extend(idx.iter().zip(&sd).map(|(&c, s)| mean[r][c] - s));
        }
    }
    if event_times {
        // run i again with the engine's own seeding: rr.gillespie after set_seed(seed + i) draws from base + i
        for (i, r) in runs.iter_mut().enumerate() {
            g.reset()?;
            g.set_seed(seed.wrapping_add(i as u64))?;
            *r = rows(g.gillespie(p.start_time, p.end_time, None)?);
        }
    }
    Ok(TimeCourse { column_names: cols, rows: out, replicates: Some(k), seed: Some(seed), cancelled: Some(k < n), runs })
}
