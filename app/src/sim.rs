//! Requests, results and the pure logic around them (scan grid, CSV, variable lists).
use hwacha_engine::serde_json::{self, json};
use hwacha_engine::{Ctx, Error, ModelInfo, ScanOptions, Session, SteadyState, SteadyStateRequest, TimeCourseRequest};
use serde::{Deserialize, Serialize};

/// The most rows a tool reply carries.
pub const MAX_ROWS: usize = 2000;
/// At most `MAX_ROWS` evenly spaced indices of `len` rows, first and last kept.
pub fn sample_indices(len: usize) -> impl Iterator<Item = usize> {
    let count = len.min(MAX_ROWS);
    (0..count).map(move |i| i * len.saturating_sub(1) / count.saturating_sub(1).max(1))
}

/// A table of numbers; column 0 is the default x axis.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Table { pub columns: Vec<String>, #[serde(deserialize_with = "nan_rows")] pub rows: Vec<Vec<f64>> }

/// Rows of numbers as saved: JSON has no NaN or infinity, so serde_json writes null, which it does not read back as f64.
fn nan_rows<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Vec<f64>>, D::Error> {
    let rows = Vec::<Vec<Option<f64>>>::deserialize(d)?;
    Ok(rows.into_iter().map(|r| r.into_iter().map(|x| x.unwrap_or(f64::NAN)).collect()).collect())
}

/// A saved steady state, its numbers read as in `nan_rows`: a species at 0 has NaN control coefficients, a rule can divide by 0.
fn nan_steady<'de, D: serde::Deserializer<'de>>(d: D) -> Result<SteadyState, D::Error> {
    use serde::de::Error;
    let mut v = serde_json::Value::deserialize(d)?;
    let mut take = |k: &str| nan_rows(std::mem::replace(&mut v[k]["values"], json!([]))).map_err(D::Error::custom);
    let m = [take("jacobian")?, take("concentrationControl")?, take("fluxControl")?, take("elasticities")?];
    let number = |v: &mut serde_json::Value| std::mem::replace(v, json!(0)).as_f64().unwrap_or(f64::NAN);
    let value = number(&mut v["value"]);
    let concentrations: Vec<f64> = v["concentrations"].as_array_mut().into_iter().flatten().map(|c| number(&mut c["value"])).collect();
    let eigen_values: Vec<_> = v["eigenValues"].as_array_mut().into_iter().flatten().map(|e| (number(&mut e[0]), number(&mut e[1]))).collect();
    let mut s: SteadyState = serde_json::from_value(v).map_err(D::Error::custom)?;
    (s.value, s.eigen_values) = (value, eigen_values);
    for (c, x) in s.concentrations.iter_mut().zip(concentrations) { c.value = x; }
    [s.jacobian.values, s.concentration_control.values, s.flux_control.values, s.elasticities.values] = m;
    Ok(s)
}

impl Table {
    pub fn column(&self, i: usize) -> impl Iterator<Item = f64> + '_ { self.rows.iter().map(move |r| r.get(i).copied().unwrap_or(f64::NAN)) }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Outcome {
    TimeCourse(Table),
    /// time course scan: columns `time`, then `S1 [k1=0.1]` ...; steady scan: column 0 is the parameter
    Scan { steady: bool, table: Table, #[serde(default)] per_value: usize },
    Steady(#[serde(deserialize_with = "nan_steady")] SteadyState),
}

impl Outcome {
    pub fn kind(&self) -> &'static str {
        match self {
            Outcome::TimeCourse(_) => "Time Course",
            Outcome::Scan { steady: false, .. } => "Time Course Parameter Scan",
            Outcome::Scan { steady: true, .. } => "Steady State Parameter Scan",
            Outcome::Steady(_) => "Steady State",
        }
    }
    pub fn table(&self) -> Option<&Table> {
        match self { Outcome::TimeCourse(t) | Outcome::Scan { table: t, .. } => Some(t), Outcome::Steady(_) => None }
    }
}

fn floating_variables(m: &ModelInfo) -> impl Iterator<Item = &String> {
    m.floating_species.iter().map(|(id, _)| id).chain(&m.rule_species)
}

/// Floating species followed by ODE state variables in model order.
pub fn default_variables(m: &ModelInfo) -> Vec<String> {
    floating_variables(m).filter(|id| !m.rate_rules.contains(id))
        .chain(&m.rate_rules).cloned().collect()
}

/// The Y Axis list, grouped as in the spec (§7.1).
pub fn variable_groups(m: &ModelInfo) -> Vec<(&'static str, Vec<String>)> {
    let ids = |v: &Vec<(String, f64)>| v.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>();
    vec![
        ("Floating Species", floating_variables(m).cloned().collect()),
        ("Boundary Species", ids(&m.boundary_species)),
        ("Rate of Changes", m.floating_species.iter().map(|(k, _)| format!("{k}'")).collect()),
        ("Parameters", ids(&m.parameters).into_iter().filter(|p| !m.rate_rules.contains(p)).collect()),
        ("ODEs", m.rate_rules.clone()),
        ("Reaction Rates", m.reactions.clone()),
    ]
}

/// Values the scan and sliders may set: (setValue name, label, model value).
pub fn settable(m: &ModelInfo) -> Vec<(String, String, f64)> {
    let mut v: Vec<_> = m.parameters.iter().map(|(k, x)| (k.clone(), k.clone(), *x)).collect();
    v.extend(m.boundary_species.iter().map(|(k, x)| (format!("init([{k}])"), k.clone(), *x)));
    v.extend(m.floating_species.iter().map(|(k, x)| (format!("init([{k}])"), format!("{k} (initial)"), *x)));
    v
}

/// The [`settable`] values a slider can start from: not one that is NaN or infinite in the model.
pub fn slidable(m: &ModelInfo) -> Vec<(String, String, f64)> { settable(m).into_iter().filter(|(_, _, v)| v.is_finite()).collect() }

/// The scan points: `count` values from `min` to `max`, linear or log spaced; or an explicit list.
pub fn scan_values(min: f64, max: f64, count: usize, log: bool) -> Result<Vec<f64>, String> {
    if !(min < max) { return Err(format!("Min must be below Max ({max})")); }
    if !(2..=1000).contains(&count) { return Err("Use a whole number, 2 to 1000 values".into()); }
    if log && min <= 0.0 { return Err("Min must be above 0 on a log scale".into()); }
    let t = |i: usize| i as f64 / (count - 1) as f64;
    Ok((0..count).map(|i| if log { (min.ln() + t(i) * (max.ln() - min.ln())).exp() } else { min + t(i) * (max - min) }).collect())
}

pub fn parse_list(s: &str) -> Result<Vec<f64>, String> {
    let v: Result<Vec<f64>, _> = s.split(|c: char| c.is_whitespace() || c == ',').filter(|x| !x.is_empty()).map(str::parse).collect();
    match v { Ok(v) if !v.is_empty() && v.iter().all(|x| x.is_finite()) => Ok(v), _ => Err("Numbers separated by spaces, e.g. 0.1 0.5 1".into()) }
}

/// CSV with a header row; names with commas or quotes are quoted.
pub fn csv(columns: &[String], rows: &[Vec<f64>]) -> String { delimited(columns, rows, ',') }

/// Tab-separated with a header row, for the clipboard: pastes into Excel, Numbers or the editor.
pub fn tsv<'a>(columns: &[String], rows: impl IntoIterator<Item = &'a Vec<f64>>) -> String { delimited(columns, rows, '\t') }

fn delimited<'a>(columns: &[String], rows: impl IntoIterator<Item = &'a Vec<f64>>, sep: char) -> String {
    let q = |s: &str| if s.contains([sep, '"', '\n']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() };
    let sep = sep.to_string();
    let mut out = columns.iter().map(|c| q(c)).collect::<Vec<_>>().join(&sep);
    out.push('\n');
    for r in rows {
        out.push_str(&r.iter().map(|v| if v.is_finite() { v.to_string() } else { String::new() }).collect::<Vec<_>>().join(&sep));
        out.push('\n');
    }
    out
}

/// Resolve an empty selection against the currently loaded model.
pub fn default_selection(ctx: &Ctx, source: &str, req: &mut TimeCourseRequest) -> Result<(), Error> {
    if req.selection_list.is_empty() {
        let info = ctx.session().load_model(Some(source))?;
        req.selection_list = default_variables(&info);
    }
    Ok(())
}

pub fn time_course(ctx: &Ctx, source: &str, req: &TimeCourseRequest) -> Result<Outcome, Error> {
    Ok(run_time_course(ctx, source, req.clone(), false, None)?.0)
}

pub(crate) fn run_time_course(ctx: &Ctx, source: &str, mut req: TimeCourseRequest, record: bool, replay: Option<&str>) -> Result<(Outcome, Option<String>), Error> {
    default_selection(ctx, source, &mut req)?;
    let (tc, saved) = if req.stochastic.is_some() {
        // Gillespie uses private models and does not need the session lock.
        (hwacha_engine::gillespie(source, &req, ctx.cancel_flag())?, None)
    } else {
        let mut session = ctx.session();
        let saved = if record && !req.reset_initial_conditions { Some(continuation(&mut session, source, replay)?) } else { None };
        (session.time_course(Some(source), &req, ctx.cancel_flag())?, saved)
    };
    Ok((Outcome::TimeCourse(Table { columns: tc.column_names, rows: tc.rows }), saved))
}

/// A continued run depends on the engine's current values, time and queued events.
/// Use RoadRunner's state format, which it reads and writes through a file.
fn continuation(session: &mut Session, source: &str, replay: Option<&str>) -> Result<String, Error> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let io = |e: std::io::Error| Error::runtime(e.to_string());
    let dir = loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("hwacha-state-{}-{n}", std::process::id()));
        match std::fs::create_dir(&path) {
            Ok(()) => break path,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io(e)),
        }
    };
    let path = dir.join("state");
    let result = (|| {
        if let Some(saved) = replay {
            std::fs::write(&path, saved).map_err(io)?;
            session.restore_state(source, &path)?;
            Ok(saved.to_string())
        } else {
            session.model(Some(source))?.save_state(&path).map_err(Error::runtime)?;
            std::fs::read_to_string(&path).map_err(io)
        }
    })();
    let _ = std::fs::remove_dir_all(dir);
    result
}

pub fn steady_state(ctx: &Ctx, source: &str, req: &SteadyStateRequest) -> Result<Outcome, Error> {
    Ok(Outcome::Steady(ctx.session().steady_state(Some(source), req)?))
}

/// One run per value; stops early (keeping what is done) when cancelled.
pub fn scan(ctx: &Ctx, source: &str, base: &TimeCourseRequest, param: &str, values: &[f64], steady: bool) -> Result<Outcome, Error> {
    let settings = crate::project::ScanSettings { parameter: param.into(), steady, ..Default::default() };
    Ok(run_scan(ctx, source, base.clone(), &settings, &Default::default(), values, false, None)?.0)
}

pub(crate) fn run_scan(ctx: &Ctx, source: &str, mut base: TimeCourseRequest, settings: &crate::project::ScanSettings, solver: &hwacha_engine::SteadyStateSettings, values: &[f64], record: bool, replay: Option<&str>) -> Result<(Outcome, Option<String>), Error> {
    default_selection(ctx, source, &mut base)?;
    let (param, steady) = (settings.parameter.as_str(), settings.steady);
    let mut session = ctx.session();
    let saved = if record && !steady && !base.reset_initial_conditions { Some(continuation(&mut session, source, replay)?) } else { None };
    let label = param.strip_prefix("init([").and_then(|s| s.strip_suffix("])")).unwrap_or(param);
    let mut table = Table::default();
    for (i, &v) in values.iter().enumerate() {
        if ctx.cancelled() { break; }
        let opt = Some(ScanOptions { varying_parameter: param.into(), varying_parameter_value: v });
        if steady {
            let req = SteadyStateRequest { variable_values: base.variable_values.clone(), parameter_scan_options: opt, solver: solver.clone() };
            let (_, pick) = session.steady_state_selected(Some(source), &req, &base.selection_list)?;
            if table.columns.is_empty() { table.columns = std::iter::once(label.to_string()).chain(pick.iter().map(|c| c.name.clone())).collect(); }
            table.rows.push(std::iter::once(v).chain(pick.iter().map(|c| c.value)).collect());
        } else {
            let req = TimeCourseRequest { parameter_scan_options: opt, ..base.clone() };
            let tc = session.time_course(Some(source), &req, ctx.cancel_flag())?;
            if table.columns.is_empty() {
                table.columns.push(tc.column_names[0].clone());
                table.rows = tc.rows.iter().map(|r| vec![r[0]]).collect();
            }
            table.columns.extend(tc.column_names[1..].iter().map(|c| format!("{c} [{label}={}]", crate::workspaces::num(v))));
            for (row, r) in table.rows.iter_mut().zip(&tc.rows) { row.extend_from_slice(&r[1..]); }
        }
        ctx.progress(json!({"done": i + 1, "total": values.len()}));
    }
    if table.rows.is_empty() { return Err(Error::runtime("Cancelled before the first scan value finished.")); }
    let per_value = if steady { 0 } else { base.selection_list.len().max(1) };
    Ok((Outcome::Scan { steady, table, per_value }, saved))
}

/// Line number of the first `(line:col)` in an engine message.
pub fn error_line(msg: &str) -> Option<usize> {
    let i = msg.find('(')?;
    let rest = &msg[i + 1..];
    let (l, rest) = rest.split_once(':')?;
    rest.split_once(')')?.0.parse::<usize>().ok()?;
    l.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_tank_defaults_in_time_course_and_scans() {
        let example = crate::project::examples().into_iter().find(|e| e.name == "Two Tank Model").unwrap();
        let source = example.text;
        let ctx = Ctx::for_source(source).unwrap();
        let req = TimeCourseRequest::default();

        let course = time_course(&ctx, source, &req).unwrap();
        assert_eq!(course.table().unwrap().columns, ["time", "h1", "h2"]);

        let scan_course = scan(&ctx, source, &req, "Q1", &[10.0], false).unwrap();
        assert_eq!(scan_course.table().unwrap().columns, ["time", "h1 [Q1=10]", "h2 [Q1=10]"]);

        let scan_steady = scan(&ctx, source, &req, "Q1", &[10.0, 20.0], true).unwrap();
        let table = scan_steady.table().unwrap();
        assert_eq!(table.columns, ["Q1", "h1", "h2"]);
        assert_eq!(table.rows.len(), 2);
        for (row, (q, h1, h2)) in table.rows.iter().zip([(10.0, 5.0, 15.0), (20.0, 10.0, 25.0)]) {
            assert_eq!(row[0], q);
            assert!((row[1] - h1).abs() < 1e-6 && (row[2] - h2).abs() < 1e-6, "{row:?}");
        }
    }

    #[test]
    fn mixed_model_defaults_and_explicit_selection() {
        let source = "J1: $X -> S; k*X\nJ2: S -> ; S\nX = 1\nS = 0\nk = 2\nz' = k - z\na' = 2*k - a\nz = 0\na = 0";
        let ctx = Ctx::for_source(source).unwrap();
        let req = TimeCourseRequest::default();
        let course = time_course(&ctx, source, &req).unwrap();
        assert_eq!(course.table().unwrap().columns, ["time", "S", "z", "a"]);

        let steady = scan(&ctx, source, &req, "k", &[2.0], true).unwrap();
        let table = steady.table().unwrap();
        assert_eq!(table.columns, ["k", "S", "z", "a"]);
        for (value, expected) in table.rows[0].iter().zip([2.0, 2.0, 2.0, 4.0]) {
            assert!((value - expected).abs() < 1e-6, "{:?}", table.rows[0]);
        }

        let req = TimeCourseRequest { selection_list: vec!["X".into(), "a".into()], ..req };
        let course = time_course(&ctx, source, &req).unwrap();
        assert_eq!(course.table().unwrap().columns, ["time", "X", "a"]);
    }

    #[test]
    fn scan_grid() {
        assert_eq!(scan_values(0.0, 1.0, 5, false).unwrap(), vec![0.0, 0.25, 0.5, 0.75, 1.0]);
        let g = scan_values(0.01, 100.0, 5, true).unwrap();
        for (a, b) in g.iter().zip([0.01, 0.1, 1.0, 10.0, 100.0]) { assert!((a - b).abs() < 1e-9 * b, "{a} vs {b}"); }
        assert!(scan_values(1.0, 1.0, 5, false).is_err());
        assert!(scan_values(0.0, 1.0, 5, true).is_err());
        assert!(scan_values(0.0, 1.0, 1, false).is_err());
        assert_eq!(parse_list("0.1 0.5, 2").unwrap(), vec![0.1, 0.5, 2.0]);
        assert!(parse_list("a b").is_err());
    }

    #[test]
    fn csv_export() {
        let s = csv(&["time".into(), "S1 [k=1,2]".into()], &[vec![0.0, 1.5], vec![1.0, f64::NAN]]);
        assert_eq!(s, "time,\"S1 [k=1,2]\"\n0,1.5\n1,\n");
        let rows = [vec![0.0, 1.5], vec![1.0, f64::NAN], vec![2.0, 1e-12]];
        assert_eq!(tsv(&["time".into(), "S1, x".into()], [&rows[0], &rows[2]]), "time\tS1, x\n0\t1.5\n2\t0.000000000001\n");
    }

    #[test]
    fn error_lines() {
        assert_eq!(error_line("ValueError: (3:17): error: bad [dcSyntaxError]"), Some(3));
        assert_eq!(error_line("ValueError: no position"), None);
    }
}
