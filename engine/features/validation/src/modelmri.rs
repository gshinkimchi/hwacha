//! ModelMRI adapter: do the residuals between model and data look like noise (port of server/features/val_modelmri.py)?
//!
//! Port of the *conventional* diagnostics from davidson/modelmri (residual, autocorrelation, spectral).
//! Its persistent-homology block did not beat these in its own held-out benchmark and is left out.
//! Handler val.modelmri.run {data: {time: [...], series: {id: [...]}, sd?: {id: [...]|number}}, alpha?: 0.05}
//! simulates ctx.fresh_model() from its initial state at the data times and tests data - model per observable.
use crate::common::g;
use hwacha_engine::{Ctx, Error};
use serde_json::{json, Map, Value};
use std::time::Instant;

pub const TOOL: crate::Tool = crate::Tool {
    id: "modelmri", name: "Data residuals",
    question: "ModelMRI residual tests. Needs a data file. Simulates the model as written at your data times and tests whether data minus model looks like random noise.",
    inputs: &["model", "data"], status: "port", ported: true,
    help: &[
        "Input: a time column and one column per species, parameter or reaction (optional X_sd columns). Series that match no model id are skipped; a series needs at least 12 finite points.",
        "The model is simulated from its initial state at the data times. No parameters are fitted.",
        "Per series, residual r = data - model gets up to four tests: mean offset (z test), sign runs (Wald-Wolfowitz), autocorrelation (Ljung-Box, n/5 lags clamped to 1..10) and, with SDs, chi-square against the stated noise.",
        "alpha = 0.05, Bonferroni-split over 4 tests x series. Any failed test makes the series an error and the verdict fail.",
        "Score per series: smallest p-value x (4 x series), capped at 1. Near 1: residuals look like noise. Near 0: they do not.",
        "Also reported, not tested: NRMSE, Durbin-Watson, and for oscillating models period, amplitude and phase compared by FFT peak, 5-95% range and cross-correlation.",
    ],
};

const MIN_POINTS: usize = 12; // below this the whiteness tests have almost no power

const LIMITATIONS: [&str; 6] = [
    "The model is simulated as written (no re-fitting); a fail means 'this parameterisation does not explain the data', not that the structure is wrong.",
    "Whiteness tests assume independent measurement noise; densely sampled data with correlated instrument noise or drift will fail even for a correct model.",
    "Structural vs parameter error cannot be told apart from residuals alone: in ModelMRI's own benchmark every method, topology included, was at chance on that question.",
    "ModelMRI's topological (persistent homology) diagnostics are not included: they did not beat these conventional diagnostics in its held-out benchmark.",
    "Period, amplitude and phase comparisons are heuristics (FFT peak, 5-95% range, cross-correlation lag) and are reported as evidence, not tests.",
    "Data times are taken on the model's own clock starting at its initial state (t = 0).",
];

// ---- small numerics (scipy.stats / numpy equivalents) ----
/// Standard normal survival function.
pub(crate) fn norm_sf(z: f64) -> f64 { 0.5 * libm::erfc(z / std::f64::consts::SQRT_2) }

/// Chi-square survival function = regularised upper incomplete gamma Q(k/2, x/2) (series / continued fraction).
pub(crate) fn chi2_sf(x: f64, k: f64) -> f64 {
    let (a, x) = (k / 2.0, x / 2.0);
    if x <= 0.0 { return 1.0; }
    let lg = a * x.ln() - x - libm::lgamma(a);
    if x < a + 1.0 {
        let (mut ap, mut del) = (a, 1.0 / a);
        let mut sum = del;
        for _ in 0..10_000 { ap += 1.0; del *= x / ap; sum += del; if del.abs() < sum.abs() * 1e-16 { break; } }
        1.0 - sum * lg.exp()
    } else {
        let tiny = 1e-300;
        let (mut b, mut c, mut d) = (x + 1.0 - a, 1.0 / tiny, 1.0 / (x + 1.0 - a));
        let mut h = d;
        for i in 1..10_000 {
            let an = -(i as f64) * (i as f64 - a);
            b += 2.0;
            d = an * d + b; if d.abs() < tiny { d = tiny; }
            c = b + an / c; if c.abs() < tiny { c = tiny; }
            d = 1.0 / d;
            let del = d * c;
            h *= del;
            if (del - 1.0).abs() < 1e-16 { break; }
        }
        lg.exp() * h
    }
}

fn mean(x: &[f64]) -> f64 { x.iter().sum::<f64>() / x.len() as f64 }
fn std(x: &[f64], ddof: f64) -> f64 { let m = mean(x); (x.iter().map(|v| (v - m).powi(2)).sum::<f64>() / (x.len() as f64 - ddof)).sqrt() }
/// numpy.percentile, linear interpolation.
fn percentile(x: &[f64], q: f64) -> f64 {
    let mut s = x.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let h = q / 100.0 * (s.len() - 1) as f64;
    let (lo, f) = (h.floor() as usize, h - h.floor());
    if lo + 1 < s.len() { s[lo] + f * (s[lo + 1] - s[lo]) } else { s[lo] }
}
/// numpy.interp (x increasing).
pub(crate) fn interp(at: f64, x: &[f64], y: &[f64]) -> f64 {
    if at <= x[0] { return y[0]; }
    if at >= x[x.len() - 1] { return y[y.len() - 1]; }
    let i = x.partition_point(|&v| v <= at) - 1;
    y[i] + (at - x[i]) * (y[i + 1] - y[i]) / (x[i + 1] - x[i])
}
pub(crate) fn linspace(a: f64, b: f64, n: usize) -> Vec<f64> {
    if n == 1 { return vec![a]; }
    let step = (b - a) / (n - 1) as f64;
    (0..n).map(|i| if i == n - 1 { b } else { a + i as f64 * step }).collect()
}
/// |rfft(x, nfft)|^2, bins 0..=nfft/2. ponytail: direct DFT (O(n * nfft)), fine for a few thousand points; FFT if series get long.
fn power(x: &[f64], nfft: usize) -> Vec<f64> {
    let tw: Vec<(f64, f64)> = (0..nfft).map(|j| { let a = -2.0 * std::f64::consts::PI * j as f64 / nfft as f64; (a.cos(), a.sin()) }).collect();
    (0..=nfft / 2).map(|k| {
        let (mut re, mut im) = (0.0, 0.0);
        for (i, v) in x.iter().enumerate() { let (c, s) = tw[(k * i) % nfft]; re += v * c; im += v * s; }
        re * re + im * im
    }).collect()
}

/// Biased normalised autocorrelation, lags 0..=max_lag.
fn acf(x: &[f64], max_lag: usize) -> Vec<f64> {
    let m = mean(x);
    let x: Vec<f64> = x.iter().map(|v| v - m).collect();
    if x.is_empty() || x.iter().all(|v| *v == 0.0) { return vec![0.0; max_lag + 1]; }
    let ac: Vec<f64> = (0..=max_lag).map(|l| (0..x.len().saturating_sub(l)).map(|i| x[i] * x[i + l]).sum()).collect();
    if ac[0] > 0.0 { ac.iter().map(|v| v / ac[0]).collect() } else { vec![0.0; max_lag + 1] }
}

/// Wald-Wolfowitz runs test on residual signs. Too few runs = systematic structure.
fn runs_test(r: &[f64]) -> Value {
    let s: Vec<bool> = r.iter().filter(|v| **v != 0.0).map(|v| *v > 0.0).collect();
    let n1 = s.iter().filter(|b| **b).count();
    let (n2, n) = (s.len() - n1, s.len());
    if n1 == 0 || n2 == 0 { return json!({"runs": 1, "expected": null, "z": null, "p": if n >= MIN_POINTS { 0.0 } else { 1.0 }}); }
    let runs = 1 + s.windows(2).filter(|w| w[0] != w[1]).count();
    let (n1, n2, nf) = (n1 as f64, n2 as f64, n as f64);
    let mu = 2.0 * n1 * n2 / nf + 1.0;
    let var = (mu - 1.0) * (mu - 2.0) / (nf - 1.0);
    let z = if var > 0.0 { (runs as f64 - mu) / var.sqrt() } else { 0.0 };
    json!({"runs": runs, "expected": mu, "z": z, "p": 2.0 * norm_sf(z.abs())})
}

fn ljung_box(r: &[f64], h: usize) -> Value {
    let n = r.len() as f64;
    let rho = acf(r, h);
    let q = n * (n + 2.0) * (1..=h).map(|k| rho[k].powi(2) / (n - k as f64)).sum::<f64>();
    json!({"Q": q, "lags": h, "p": chi2_sf(q, h as f64), "acf1": rho[1]})
}

/// Dominant period and its share of non-DC power (spectrum of the linearly detrended series).
fn peak(y: &[f64], dt: f64) -> (Option<f64>, f64) {
    let n = y.len();
    let (xm, ym) = ((n - 1) as f64 / 2.0, mean(y));
    let sxx: f64 = (0..n).map(|i| (i as f64 - xm).powi(2)).sum();
    let slope = (0..n).map(|i| (i as f64 - xm) * (y[i] - ym)).sum::<f64>() / sxx;
    let x: Vec<f64> = (0..n).map(|i| y[i] - (ym + slope * (i as f64 - xm))).collect();
    let nfft = 8 * n; // zero-padding interpolates the peak location between natural bins
    let p = power(&x, nfft);
    let val = 1.0 / (nfft as f64 * dt); // as numpy.fft.rfftfreq: bin * (1 / (n d))
    let f: Vec<f64> = (0..p.len()).map(|k| k as f64 * val).collect();
    let tot: f64 = p[1..].iter().sum();
    if p.len() < 3 || tot <= 0.0 { return (None, 0.0); }
    let k = 1 + p[1..].iter().enumerate().fold(0, |b, (i, v)| if *v > p[1 + b] { i } else { b });
    let near: f64 = (0..p.len()).filter(|&i| (f[i] - f[k]).abs() <= 1.0 / (n as f64 * dt)).map(|i| p[i]).sum();
    (Some(1.0 / f[k]), near / tot)
}

/// Heuristic period / amplitude / phase comparison. Only meaningful when the model oscillates.
fn waveform(t: &[f64], y: &[f64], m: &[f64]) -> Map<String, Value> {
    let dts: Vec<f64> = t.windows(2).map(|w| w[1] - w[0]).collect();
    let (g_, y, m) = if dts.iter().all(|d| *d > 0.0) && std(&dts, 0.0) <= 0.01 * mean(&dts) { (t.to_vec(), y.to_vec(), m.to_vec()) } else {
        let g_ = linspace(t[0], t[t.len() - 1], t.len());
        let (y2, m2) = (g_.iter().map(|&a| interp(a, t, y)).collect(), g_.iter().map(|&a| interp(a, t, m)).collect());
        (g_, y2, m2)
    };
    let (dt, span) = (g_[1] - g_[0], g_[g_.len() - 1] - g_[0]);
    let mut out = Map::new();
    let amp = |v: &[f64]| percentile(v, 95.0) - percentile(v, 5.0);
    let (am, ay) = (amp(&m), amp(&y));
    out.insert("amplitudeModel".into(), json!(am));
    out.insert("amplitudeData".into(), json!(ay));
    out.insert("amplitudeRatio".into(), if am > 0.0 { json!(ay / am) } else { Value::Null });
    let (pm, sm) = peak(&m, dt);
    let (py, sy) = peak(&y, dt);
    // Oscillatory: a clear spectral peak with at least 2 full cycles inside the window.
    let Some(pm) = pm.filter(|pm| sm >= 0.3 && span / pm >= 2.0) else { out.insert("oscillatory".into(), false.into()); return out; };
    out.insert("oscillatory".into(), true.into());
    out.insert("periodModel".into(), json!(pm));
    out.insert("periodData".into(), json!(py));
    out.insert("peakShareData".into(), json!(sy));
    out.insert("periodRatio".into(), py.filter(|p| *p != 0.0).map_or(Value::Null, |p| json!(p / pm)));
    out.insert("periodResolution".into(), json!(0.5 * pm * pm / span)); // half a natural FFT bin, in period units
    let lag_max = ((pm / 2.0 / dt).round_ties_even() as i64).max(1);
    let (ym, mm) = (mean(&y), mean(&m));
    let (a, b): (Vec<f64>, Vec<f64>) = (y.iter().map(|v| v - ym).collect(), m.iter().map(|v| v - mm).collect());
    let n = a.len() as i64;
    let cc = |k: i64| -> f64 { (0.max(k)..n + 0.min(k)).map(|i| a[i as usize] * b[(i - k) as usize]).sum() };
    let lag = (-lag_max..=lag_max).fold((-lag_max, f64::NEG_INFINITY), |best, k| { let c = cc(k); if c > best.1 { (k, c) } else { best } }).0;
    out.insert("phaseLagTime".into(), json!(lag as f64 * dt)); // >0: data lags the model
    out.insert("phaseLagFraction".into(), json!(lag as f64 * dt / pm));
    out
}

/// All residual diagnostics for one observable: (evidence, failed tests, pattern messages).
fn diagnose(t: &[f64], y: &[f64], m: &[f64], alpha: f64, sd: Option<&[f64]>) -> (Map<String, Value>, Vec<String>, Vec<String>) {
    let r: Vec<f64> = y.iter().zip(m).map(|(a, b)| a - b).collect();
    let n = r.len();
    let scale = Some(std(y, 0.0)).filter(|s| *s != 0.0).unwrap_or(1.0);
    let bias = mean(&r);
    let rsd = std(&r, 1.0);
    let ss: f64 = r.iter().map(|v| v * v).sum();
    let mut ev = Map::new();
    ev.insert("n".into(), n.into());
    ev.insert("nrmse".into(), json!((ss / n as f64).sqrt() / scale));
    ev.insert("bias".into(), json!(bias));
    ev.insert("residualSd".into(), json!(rsd));
    ev.insert("durbinWatson".into(), json!(if r.iter().any(|v| *v != 0.0) { r.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum::<f64>() / ss } else { 2.0 }));
    let mut tests: Vec<(&str, f64)> = vec![];
    let se = rsd / (n as f64).sqrt();
    tests.push(("bias", if se > 0.0 { 2.0 * norm_sf((bias / se).abs()) } else if bias == 0.0 { 1.0 } else { 0.0 }));
    let runs = runs_test(&r);
    tests.push(("runs", runs["p"].as_f64().unwrap()));
    let lb = ljung_box(&r, (n / 5).clamp(1, 10));
    tests.push(("autocorrelation", lb["p"].as_f64().unwrap()));
    let mut chi = None;
    if let Some(sd) = sd {
        // points without a usable SD leave this test, not the others
        let z: Vec<f64> = r.iter().zip(sd).filter(|(_, s)| **s > 0.0).map(|(a, s)| (a / s).powi(2)).collect();
        let (c, dof) = (z.iter().sum::<f64>(), z.len());
        chi = Some((c, dof));
        ev.insert("chi2".into(), json!({"value": c, "dof": dof}));
        tests.push(("noiseLevel", chi2_sf(c, dof as f64)));
    }
    ev.insert("runs".into(), runs.clone());
    ev.insert("ljungBox".into(), lb.clone());
    ev.insert("tests".into(), tests.iter().map(|(k, p)| (k.to_string(), json!(p))).collect::<Map<_, _>>().into());
    ev.insert("waveform".into(), waveform(t, y, m).into());
    let failed: Vec<String> = tests.iter().filter(|(_, p)| *p < alpha).map(|(k, _)| k.to_string()).collect();
    let has = |k: &str| failed.iter().any(|f| f == k);
    let mut msgs = vec![];
    if has("bias") { msgs.push(format!("constant offset: mean residual {} ({} model)", g(bias, 3), if bias > 0.0 { "data above" } else { "data below" })); }
    if has("runs") && !runs["expected"].is_null() {
        msgs.push(format!("systematic residual structure: {} sign runs vs {:.1} expected for noise", runs["runs"], runs["expected"].as_f64().unwrap()));
    } else if has("runs") { msgs.push("residuals all on one side of the model".into()); }
    if has("autocorrelation") {
        msgs.push(format!("autocorrelated residuals: lag-1 ACF {:.2}, Ljung-Box p = {}", lb["acf1"].as_f64().unwrap(), g(tests[2].1, 2)));
    }
    if has("noiseLevel") { let (c, dof) = chi.unwrap(); msgs.push(format!("residuals larger than the stated SD (chi2 {} on {dof} dof)", g(c, 3))); }
    (ev, failed, msgs)
}

fn waveform_hints(w: &Map<String, Value>) -> Vec<String> {
    let f = |k: &str| w.get(k).and_then(Value::as_f64);
    let mut hints = vec![];
    if w.get("oscillatory") == Some(&Value::Bool(true)) {
        let (pd, pm) = (f("periodData").unwrap_or(f64::NAN), f("periodModel").unwrap());
        if f("periodRatio").is_some_and(|r| r != 0.0) && (pd - pm).abs() > (0.05 * pm).max(f("periodResolution").unwrap()) {
            hints.push(format!("period mismatch: data {} vs model {}", g(pd, 3), g(pm, 3)));
        }
        if f("phaseLagFraction").unwrap_or(0.0).abs() > 0.1 {
            let lt = f("phaseLagTime").unwrap();
            hints.push(format!("phase shift: data {} model by {} time units", if lt > 0.0 { "lags" } else { "leads" }, g(lt.abs(), 3)));
        }
    }
    if let Some(ar) = f("amplitudeRatio").filter(|a| *a != 0.0) {
        if ar.ln().abs() > 1.25f64.ln() { hints.push(format!("amplitude mismatch: data/model 5-95% range ratio {ar:.2}")); }
    }
    hints
}

/// NaN/inf are not valid JSON: null.
fn num(x: f64) -> Value { if x.is_finite() { json!(x) } else { Value::Null } }

/// JSON numbers or null (NaN, as numpy reads None) only.
fn floats(v: &Value) -> Result<Vec<f64>, String> {
    let a = v.as_array().ok_or_else(|| format!("expected a list, got {v}"))?;
    a.iter().map(|x| if x.is_null() { Ok(f64::NAN) } else { x.as_f64().ok_or_else(|| format!("could not convert {x} to float")) }).collect()
}

pub fn run(ctx: &Ctx, payload: &Value) -> Result<Value, Error> {
    let t0 = Instant::now();
    let rep = |verdict: &str, summary: String, findings: Vec<Value>| json!({"tool": "modelmri", "verdict": verdict, "summary": summary,
        "findings": findings, "limitations": LIMITATIONS, "runtimeSec": t0.elapsed().as_secs_f64()});
    let data = payload.get("data").filter(|d| d.is_object()).cloned().unwrap_or(json!({}));
    let alpha_total = payload.get("alpha").and_then(Value::as_f64).unwrap_or(0.05);
    let empty = json!([]);
    let t = data.get("time").filter(|v| !v.is_null()).unwrap_or(&empty);
    let parsed = floats(t).and_then(|t| {
        let s = data.get("series").and_then(Value::as_object).map(|m| m.iter().map(|(k, v)| floats(v).map(|v| (k.clone(), v))).collect::<Result<Vec<_>, _>>())
            .unwrap_or(Ok(vec![]))?;
        Ok((t, s))
    });
    let (t, series) = match parsed { Ok(x) => x, Err(e) => return Ok(rep("error", format!("Data could not be read as numbers: {e}"), vec![])) };
    if t.is_empty() || series.is_empty() { return Ok(rep("error", "No data: expected {data: {time: [...], series: {id: [...]}}}.".into(), vec![])); }
    let bad: Vec<&str> = series.iter().filter(|(_, v)| v.len() != t.len()).map(|(k, _)| k.as_str()).collect();
    if !bad.is_empty() { return Ok(rep("error", format!("Series length differs from time length for: {}.", bad.join(", ")), vec![])); }
    if t.windows(2).any(|w| !(w[1] - w[0] > 0.0)) || t[0] < 0.0 { return Ok(rep("error", "Time must be non-negative and strictly increasing.".into(), vec![])); }

    let mut rr = ctx.fresh_model()?;
    let (fl, bd) = (rr.floating_ids(), rr.boundary_ids());
    let known: Vec<String> = fl.iter().chain(&bd).cloned().chain(rr.global_parameter_ids()).chain(rr.reaction_ids()).collect();
    let mut findings: Vec<Value> = series.iter().filter(|(k, _)| !known.contains(k)).map(|(k, _)| json!({"severity": "warning",
        "message": format!("'{k}' is not a species, parameter or reaction of the model; skipped."), "where": k, "evidence": {}})).collect();
    let ids: Vec<&(String, Vec<f64>)> = series.iter().filter(|(k, _)| known.contains(k)).collect();
    if ids.is_empty() { return Ok(rep("error", "None of the data series match a model variable.".into(), findings)); }
    let times = if t[0] == 0.0 { t.clone() } else { std::iter::once(0.0).chain(t.iter().copied()).collect() };
    let sel = hwacha_engine::selectors(&rr, &std::iter::once("time".to_string()).chain(ids.iter().map(|(k, _)| k.clone())).collect::<Vec<_>>());
    let sim = (|| -> Result<hwacha_engine::Matrix, String> {
        rr.reset_all()?;
        rr.set_selections(&sel)?;
        rr.times = Some(times);
        let m = rr.simulate().cloned();
        rr.times = None;
        m
    })();
    let sim = match sim { Ok(m) => m, Err(e) => return Ok(rep("error", format!("Simulation failed: {e}"), findings)) };
    let off = sim.nr - t.len();
    let col = |j: usize| -> Vec<f64> { (off..sim.nr).map(|i| sim.get(i, j + 1)).collect() };
    if sim.data.iter().skip(off * sim.nc).any(|v| !v.is_finite()) {
        return Ok(rep("error", "Simulation produced non-finite values at the data times.".into(), findings));
    }
    let sds = data.get("sd").and_then(Value::as_object).cloned().unwrap_or_default();
    let alpha = alpha_total / (4 * ids.len()) as f64; // Bonferroni over up to 4 tests x observables
    let (mut scores, mut failed_obs, mut short) = (Map::new(), vec![], vec![]);
    for (j, (k, y)) in ids.iter().enumerate() {
        let m = col(j);
        let ok: Vec<usize> = (0..y.len()).filter(|&i| y[i].is_finite()).collect();
        let pick = |v: &[f64]| ok.iter().map(|&i| v[i]).collect::<Vec<f64>>();
        let (tk, yk, mk) = (pick(&t), pick(y), pick(&m));
        if yk.len() < MIN_POINTS {
            short.push(k.as_str());
            findings.push(json!({"severity": "info", "message": format!("{k}: only {} finite points (< {MIN_POINTS}); residual tests skipped.", yk.len()),
                                 "where": k, "evidence": {"n": yk.len()}}));
            continue;
        }
        let sd: Option<Vec<f64>> = sds.get(k).filter(|v| !v.is_null()).and_then(|v| match v {
            Value::Number(x) => Some(vec![x.as_f64().unwrap(); y.len()]),
            _ => floats(v).ok().filter(|s| s.len() == y.len() || s.len() == 1).map(|s| if s.len() == 1 { vec![s[0]; y.len()] } else { s }),
        }).map(|s| pick(&s)).filter(|s| s.iter().any(|v| *v > 0.0));
        let (mut ev, failed, msgs) = diagnose(&tk, &yk, &mk, alpha, sd.as_deref());
        let hints = waveform_hints(ev["waveform"].as_object().unwrap());
        // Score: smallest test p-value after Bonferroni (1 = indistinguishable from noise, 0 = clearly not).
        let pmin = ev["tests"].as_object().unwrap().values().map(|v| v.as_f64().unwrap()).fold(f64::INFINITY, f64::min);
        let score = (pmin * (4 * ids.len()) as f64).min(1.0);
        scores.insert(k.clone(), json!(score));
        ev.insert("score".into(), json!(score));
        ev.insert("model".into(), mk.iter().map(|v| num(*v)).collect());
        ev.insert("residual".into(), yk.iter().zip(&mk).map(|(a, b)| num(a - b)).collect());
        let ev = clean(Value::Object(ev));
        if !failed.is_empty() {
            failed_obs.push(k.as_str());
            findings.push(json!({"severity": "error", "message": format!("{k}: {}", msgs.iter().chain(&hints).cloned().collect::<Vec<_>>().join("; ")), "where": k, "evidence": ev}));
        } else {
            let h = if hints.is_empty() { String::new() } else { format!("; heuristic: {}", hints.join("; ")) };
            findings.push(json!({"severity": if hints.is_empty() { "info" } else { "warning" },
                                 "message": format!("{k}: residuals consistent with noise (NRMSE {}){h}", g(ev["nrmse"].as_f64().unwrap_or(f64::NAN), 3)),
                                 "where": k, "evidence": ev}));
        }
    }
    let tested: Vec<&str> = ids.iter().map(|(k, _)| k.as_str()).filter(|k| !short.contains(k)).collect();
    let (verdict, summary) = if !failed_obs.is_empty() { ("fail", format!("Residuals are not noise-like for {}.", failed_obs.join(", "))) }
        else if tested.is_empty() { ("inconclusive", format!("Too few data points (need >= {MIN_POINTS} per series) to test residuals.")) }
        else { ("pass", format!("Residuals look like noise for {}{}", tested.join(", "), if short.is_empty() { ".".into() } else { format!("; {} too short to test.", short.join(", ")) })) };
    let mut out = rep(verdict, summary, findings);
    out["scores"] = scores.into();
    out["alpha"] = json!(alpha_total);
    out["time"] = t.iter().map(|v| num(*v)).collect();
    Ok(out)
}

/// Non-finite floats become null (serde_json would refuse them anyway).
fn clean(v: Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(m.into_iter().map(|(k, v)| (k, clean(v))).collect()),
        Value::Array(a) => Value::Array(a.into_iter().map(clean).collect()),
        v => v,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::parity;

    /// Seeded standard normals: splitmix64 + Box-Muller.
    struct Rng(u64, Option<f64>);
    impl Rng {
        pub fn new(seed: u64) -> Rng { Rng(seed, None) }
        fn u(&mut self) -> f64 {
            self.0 = self.0.wrapping_add(0x9E3779B97F4A7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
            ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
        }
        pub fn normal(&mut self) -> f64 {
            if let Some(v) = self.1.take() { return v; }
            let (u1, u2) = (1.0 - self.u(), self.u());
            let r = (-2.0 * u1.ln()).sqrt();
            self.1 = Some(r * (std::f64::consts::TAU * u2).sin());
            r * (std::f64::consts::TAU * u2).cos()
        }
    }

    #[test]
    fn special_functions() {
        // scipy.stats.chi2.sf / norm.sf reference values
        for (x, k, want) in [(3.0, 2.0, 0.22313016014842982), (20.0, 10.0, 0.0292526880769611), (0.5, 3.0, 0.9188914116546758),
                             (200.0, 61.0, 1.0879251737280763e-16)] {
            assert!((chi2_sf(x, k) - want).abs() <= 1e-12 * want.max(1e-300) + 1e-15, "chi2_sf({x},{k}) = {}", chi2_sf(x, k));
        }
        assert!((norm_sf(1.96) - 0.024997895148220435).abs() < 1e-15);
    }

    #[test]
    fn parity() {
        // the model is integrated by the same Nitro engine; residual statistics agree to ~1e-9
        for n in ["ok", "bad", "short", "osc", "osc_ok", "nonuniform_sd", "empty"] {
            parity::check("modelmri", n, run, 1e-6, &[]);
        }
    }

    #[test]
    fn python_test_assertions() {
        // the Python test draws numpy noise; the frozen data in the fixtures is the same draw
        let r = |n: &str| { let fx = parity::fixture("modelmri", n); run(&Ctx::for_source(fx["model"].as_str().unwrap()).unwrap(), &fx["payload"]).unwrap() };
        let ok = r("ok");
        assert!(ok["verdict"] == "pass" && ok["tool"] == TOOL.id && ok["scores"]["S1"].as_f64().unwrap() > 0.0);
        let bad = r("bad");
        let msg = bad["findings"].as_array().unwrap().last().unwrap()["message"].as_str().unwrap().to_string();
        assert!(bad["verdict"] == "fail" && (msg.contains("systematic residual structure") || msg.contains("autocorrelated")), "{msg}");
        assert_eq!(r("short")["verdict"], "inconclusive");
        let osc = r("osc");
        let f = osc["findings"].as_array().unwrap();
        assert!(osc["verdict"] == "fail" && f.iter().any(|f| f["message"].as_str().unwrap().contains("period mismatch")));
        assert!(f.iter().any(|f| f["where"] == "nope" && f["severity"] == "warning"));
        assert_eq!(r("osc_ok")["verdict"], "pass");
        assert_eq!(r("nonuniform_sd")["verdict"], "pass");
        assert_eq!(r("empty")["verdict"], "error");
    }

    #[test]
    fn noise_false_fail_rate() {
        // False-fail rate on pure noise stays near alpha (Bonferroni, so at or below 0.05): <= 5 of 40.
        let fx = parity::fixture("modelmri", "short");
        let ant = fx["model"].as_str().unwrap();
        let mut rr = hwacha_engine::load(ant).unwrap();
        rr.set_selections(&["time".into(), "[S1]".into()]).unwrap();
        (rr.start, rr.end, rr.points) = (0.0, 30.0, 61);
        let m = rr.simulate().unwrap().clone();
        let t: Vec<f64> = (0..61).map(|i| m.get(i, 0)).collect();
        let ctx = Ctx::for_source(ant).unwrap();
        let fails = (0..40).filter(|&s| {
            let mut g = Rng::new(s);
            let y: Vec<f64> = (0..61).map(|i| m.get(i, 1) + 0.3 * g.normal()).collect();
            run(&ctx, &json!({"data": {"time": t, "series": {"S1": y}}})).unwrap()["verdict"] == "fail"
        }).count();
        assert!(fails <= 5, "{fails}");
        eprintln!("modelmri noise false-fail {fails}/40");
    }
}
