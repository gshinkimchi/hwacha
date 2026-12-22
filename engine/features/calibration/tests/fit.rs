//! Port of tests/test_calibration.py (minus calib.script and the Python batch-engine parity), plus a
//! recovery test for every method: each must recover known parameters from noise-free synthetic data.
use hwacha_calibration::{handlers, run_fit, sigmas, validate_problem, COND_MAX, FINE_POINTS};
use hwacha_engine::{load, serde_json::{json, Value}, Ctx, Session};
use std::sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex};

const ANT: &str = "model m()
  J1: S1 -> S2; k1*S1;
  J2: S2 -> ; k2*S2;
  S1 = 10; S2 = 0;
  k1 = 0.3; // rate constant
  k2 = 0.1;
end";

fn synth(src: &str, params: &[(&str, f64)], cond: &[(&str, f64)], t: &[f64], sel: &[&str]) -> Vec<Vec<f64>> {
    let mut rr = load(src).unwrap();
    // at the engine fitting core's accuracy (rtol 1e-8): RoadRunner's default 1e-6 leaves ~2e-5 relative error in
    // the data, which a fit with exact sensitivities reproduces as a ~1e-6 error in the estimates
    rr.integrator_mut().set("relative_tolerance", hwacha_engine::roadrunner_nitro::rr::Value::Double(1e-10)).unwrap();
    rr.reset_all().unwrap();
    for (k, v) in cond.iter().chain(params) { rr.set_value(k, *v).unwrap(); }
    rr.set_selections(&sel.iter().map(|s| format!("[{s}]")).collect::<Vec<_>>()).unwrap();
    rr.times = Some(t.to_vec());
    let m = rr.simulate().unwrap();
    (0..sel.len()).map(|j| (0..m.nr).map(|i| m.get(i, j)).collect()).collect()
}

fn t() -> Vec<f64> { (0..21).map(|i| i as f64).collect() }
const TRUE: [(&str, f64); 2] = [("k1", 0.5), ("k2", 0.2)];

fn exp(id: &str, cond: &[(&str, f64)], sel: &[&str], src: &str, truth: &[(&str, f64)]) -> Value {
    let y = synth(src, truth, cond, &t(), sel);
    let obs: serde_json::Map<String, Value> = sel.iter().zip(y).map(|(s, v)| (s.to_string(), json!({"expr": s, "values": v, "sd": null}))).collect();
    json!({"id": id, "conditions": cond.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<serde_json::Map<_, _>>(), "time": t(), "observables": obs})
}
use hwacha_engine::serde_json;

fn params(start: &[(&str, f64)]) -> Value {
    json!(start.iter().map(|(k, v)| json!({"id": k, "value": v, "lower": 1e-3, "upper": 10, "scale": "log10", "fit": true, "boundSource": "user"})).collect::<Vec<_>>())
}

fn fit_ctx(problem: &Value, ctx: &Ctx) -> Value {
    let f = handlers().into_iter().find(|h| h.0 == "calib.fit").unwrap().1;
    f(ctx, &json!({"problem": problem})).unwrap()
}
fn fit(problem: &Value) -> Value { fit_ctx(problem, &Ctx::for_source(ANT).unwrap()) }

fn est(r: &Value) -> Vec<(String, f64)> { r["parameters"].as_array().unwrap().iter().map(|p| (p["id"].as_str().unwrap().into(), p["estimate"].as_f64().unwrap())).collect() }
fn close(r: &Value, truth: &[(&str, f64)], tol: f64) -> bool {
    let e = est(r);
    truth.iter().all(|(k, v)| e.iter().any(|(id, x)| id == k && ((x - v) / v).abs() < tol))
}

fn base() -> Value {
    json!({"experiments": [exp("e1", &[], &["S1", "S2"], ANT, &TRUE)], "parameters": params(&[("k1", 0.35), ("k2", 0.3)]), "objective": "sse", "method": "trf"})
}

#[test]
fn local_trf_recovers_with_cis_and_antimony() {
    let r = fit(&base());
    assert!(close(&r, &TRUE, 1e-3) && r["status"] == "converged" && r["nFailures"] == 0, "{}", r["message"]);
    for p in r["parameters"].as_array().unwrap() {
        let (lo, e, hi) = (p["ci95"][0].as_f64().unwrap(), p["estimate"].as_f64().unwrap(), p["ci95"][1].as_f64().unwrap());
        assert!(lo < e && e < hi);
    }
    assert!(r["conditionNumber"].as_f64().unwrap() < COND_MAX && r["rmse"].as_f64().unwrap() < 1e-5);
    assert!(r["trajectories"]["e1"]["time"].as_array().unwrap().len() >= FINE_POINTS);
    let a = r["antimony"].as_str().unwrap();
    assert!(a.contains("k1 = 0.5") && a.contains("// rate constant"), "{a}");
    assert!((load(a).unwrap().get_value("k2").unwrap() - 0.2).abs() < 1e-4);
}

#[test]
fn every_method_recovers_known_parameters() {
    // local methods from a perturbed start; global ones and multistart from far away
    for m in ["lbfgsb", "nelder", "lm"] {
        let mut p = base();
        p["method"] = json!(m);
        let r = fit(&p);
        assert!(close(&r, &TRUE, 1e-2), "{m}: {:?} {}", est(&r), r["message"]);
    }
    for (m, opts) in [("de", json!({"seed": 1})), ("pso", json!({"seed": 1})), ("shade", json!({"seed": 1})), ("hybrid", json!({"seed": 0, "maxiter": 60})),
                      ("multistart", json!({"starts": 8, "sampler": "lhs", "seed": 2})), ("multistart", json!({"starts": 8, "sampler": "random", "seed": 2}))] {
        let mut p = base();
        p["parameters"] = params(&[("k1", 8.0), ("k2", 0.002)]);
        p["method"] = json!(m);
        p["options"] = opts;
        let r = fit(&p);
        assert!(close(&r, &TRUE, 1e-2), "{m}: {:?} {}", est(&r), r["message"]);
        assert!(r["message"].as_str().unwrap().contains("not guaranteed"), "{}", r["message"]);
    }
}

#[test]
fn multistart_far_starts_sobol() {
    let mut p = base();
    p["parameters"] = params(&[("k1", 8.0), ("k2", 0.002)]);
    p["method"] = json!("multistart");
    p["options"] = json!({"starts": 8, "sampler": "sobol", "seed": 1});
    let r = fit(&p);
    assert!(close(&r, &TRUE, 1e-3) && r["starts"].as_array().unwrap().len() == 8, "{}", r["message"]);
    assert!(r["message"].as_str().unwrap().contains("not guaranteed"));
}

#[test]
fn multi_experiment_hybrid_gauss_nll() {
    let p = json!({"experiments": [exp("e1", &[], &["S1"], ANT, &TRUE), exp("e2", &[("init([S1])", 4.0)], &["S2"], ANT, &TRUE)],
                   "parameters": params(&[("k1", 1.0), ("k2", 1.0)]), "objective": "gauss_nll", "method": "hybrid", "options": {"seed": 0, "maxiter": 60}});
    let r = fit(&p);
    assert!(close(&r, &TRUE, 1e-2) && !r["aic"].is_null(), "{:?} {}", est(&r), r["message"]);
    // the weighted SSR is N at the sigma estimates, so its AIC is 2K whatever the fit: only the likelihood's AIC is kept
    assert!(r["ssr_aic"].is_null() && r["ssr_aicc"].is_null(), "{} {}", r["ssr_aic"], r["ssr_aicc"]);
    assert_eq!(r["residuals"].as_object().unwrap().keys().collect::<Vec<_>>(), ["e1", "e2"]);
}

#[test]
fn non_identifiable_product_gets_no_ci() {
    const NI: &str = "J1: S1 -> ; k1*k2*S1; S1 = 10; k1 = 1; k2 = 1;";
    let p = json!({"experiments": [exp("e1", &[], &["S1"], NI, &[("k1", 0.5), ("k2", 0.4)])], "parameters": params(&[("k1", 1.0), ("k2", 1.0)]), "objective": "sse", "method": "trf"});
    let r = fit_ctx(&p, &Ctx::for_source(NI).unwrap());
    let pr: f64 = est(&r).iter().map(|e| e.1).product();
    assert!((pr - 0.2).abs() < 1e-3 && r["parameters"].as_array().unwrap().iter().all(|p| p["ci95"].is_null()), "{r}");
    assert!(r["conditionNumber"].is_null() || (r["conditionNumber"].as_f64().unwrap() > COND_MAX && r["message"].as_str().unwrap().contains("ill-conditioned")));
}

/// Fisher singular along k1 and k2 (only k1 k2 is seen): both identifiable false, se null, their cov rows and columns null.
#[test]
fn unidentifiable_fisher_nulls_se_and_cov() {
    const NI: &str = "J1: S1 -> ; k1*k2*S1; S1 = 10; k1 = 1; k2 = 1;";
    let mut e = exp("e1", &[], &["S1"], NI, &[("k1", 0.5), ("k2", 0.4)]);
    let v: Vec<f64> = e["observables"]["S1"]["values"].as_array().unwrap().iter().enumerate().map(|(i, x)| x.as_f64().unwrap() + 0.05 * (1.3 * i as f64).sin()).collect();
    e["observables"]["S1"]["values"] = json!(v);
    let p = json!({"experiments": [e], "parameters": params(&[("k1", 1.0), ("k2", 1.0)]), "objective": "sse", "method": "trf"});
    let r = fit_ctx(&p, &Ctx::for_source(NI).unwrap());
    for q in r["parameters"].as_array().unwrap() { assert!(q["identifiable"] == false && q["se"].is_null(), "{q}"); }
    assert!(r["cov"].as_array().unwrap().iter().all(Value::is_null), "{}", r["cov"]);
    assert_eq!(fit(&noisy_base())["parameters"][0]["identifiable"], true);
}

/// A species with only substance units in a compartment of volume 2: `[S]` (concentration data) is amount / volume on
/// the engine, fitted with its exact sensitivities.
#[test]
fn has_only_substance_units_fits() {
    const HOSU: &str = "compartment C = 2; substanceOnly species S in C; J1: S -> ; k1*S; S = 10; k1 = 0.3;";
    let p = json!({"experiments": [exp("e", &[], &["S"], HOSU, &[("k1", 0.5)])], "parameters": params(&[("k1", 0.3)]), "objective": "sse", "method": "trf"});
    let r = fit_ctx(&p, &Ctx::for_source(HOSU).unwrap());
    assert!(r["status"] == "converged" && r["nFailures"] == 0 && close(&r, &[("k1", 0.5)], 1e-3), "{:?} {}", est(&r), r["message"]);
    assert!(r["message"].as_str().unwrap().contains("exact forward sensitivities") && r["derivatives"] == "sensitivities", "{}", r["message"]);
}

#[test]
fn failures_are_counted_and_rejected() {
    let mut p = base();
    p["experiments"][0]["observables"] = json!({"x": {"expr": "1/(S1-10)", "values": vec![1.0; 21], "sd": null}});
    // the engine rejects points it cannot evaluate, derivative-free nelder too
    for m in ["trf", "nelder"] {
        p["method"] = json!(m);
        let r = fit(&p);
        assert!(r["nFailures"].as_u64().unwrap() > 0 && r["message"].as_str().unwrap().contains("failed (simulation error or undefined observable) and were rejected"), "{m}: {}", r["message"]);
    }
}

#[test]
fn cancel_returns_partial_best() {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut s = Session::new();
    s.model(Some(ANT)).unwrap();
    let (c2, events) = (cancel.clone(), Arc::new(Mutex::new(0)));
    let ev = events.clone();
    let ctx = Ctx::new(Arc::new(Mutex::new(s)), move |_| { *ev.lock().unwrap() += 1; c2.store(true, Ordering::Relaxed); }, cancel);
    let mut p = base();
    p["method"] = json!("multistart");
    p["parameters"] = params(&[("k1", 8.0), ("k2", 0.002)]);
    p["options"] = json!({"starts": 50, "seed": 0});
    let r = fit_ctx(&p, &ctx);
    assert!(r["status"] == "cancelled" && r["cancelled"] == true && r["starts"].as_array().unwrap().len() < 50, "{}", r["status"]);
    assert!(*events.lock().unwrap() > 0 && !r["parameters"].as_array().unwrap().is_empty());
}

#[test]
fn review_fixes() {
    let pk2 = json!([{"id": "k1", "value": 0.3, "lower": 1e-3, "upper": 10, "scale": "log10", "fit": true, "boundSource": "user"}, {"id": "k2", "value": 0.2, "fit": false}]);
    // condition leak: experiment b must start from the model's S1 = 10, not a's init 3
    let (ea, eb) = (exp("a", &[("init([S1])", 3.0)], &["S1"], ANT, &TRUE), exp("b", &[], &["S1"], ANT, &TRUE));
    let r = fit(&json!({"experiments": [ea, eb.clone()], "parameters": pk2, "objective": "sse", "method": "trf"}));
    assert!(r["trajectories"]["b"]["S1"][0] == 10.0 && r["cost"].as_f64().unwrap() < 1e-12, "{}", r["cost"]);
    // failed at the estimate is never "converged"
    let mut bad = exp("a", &[], &["S1"], ANT, &TRUE);
    bad["observables"]["S1"]["expr"] = json!("log(S1-100)");
    let r = fit(&json!({"experiments": [bad], "parameters": pk2, "objective": "sse", "method": "trf"}));
    assert!(r["status"] == "failed" && !r["message"].as_str().unwrap().contains("identifiable"), "{}", r["message"]);
    // sse with sd still reports CIs
    let mut esd = exp("a", &[], &["S1"], ANT, &TRUE);
    let v: Vec<f64> = esd["observables"]["S1"]["values"].as_array().unwrap().iter().enumerate().map(|(i, x)| x.as_f64().unwrap() + 0.05 * (1.3 * i as f64).sin()).collect();
    esd["observables"]["S1"]["values"] = json!(v);
    esd["observables"]["S1"]["sd"] = json!(vec![0.05; 21]);
    let r = fit(&json!({"experiments": [esd], "parameters": pk2, "objective": "sse", "method": "trf"}));
    assert!(!r["parameters"][0]["ci95"].is_null() && !r["conditionNumber"].is_null(), "{}", r["message"]);
    let r = fit(&json!({"experiments": [eb], "parameters": pk2, "objective": "gauss_nll", "method": "multistart", "options": {"starts": 2, "local": "trf"}}));
    assert!(r["message"].as_str().unwrap().contains("replaced by lbfgsb"), "{}", r["message"]);
    let (errs, _) = validate_problem(&json!({"experiments": [exp("a", &[("k1", 0.0)], &["S1"], ANT, &TRUE)], "parameters": pk2, "objective": "sse", "method": "trf"}), &mut load(ANT).unwrap());
    assert!(errs.iter().any(|e| e.contains("overwrite the condition")), "{errs:?}");
}

#[test]
fn ultra_global_search() {
    let src = "A -> B; k1*A; B -> C; k2*B; k1 = 0.2; k2 = 0.6; A = 10; B = 0; C = 0";
    let tt = [0.0, 1.0, 2.0, 4.0, 6.0, 10.0, 15.0];
    let b = synth(src, &[("k1", 0.5), ("k2", 0.15)], &[], &tt, &["B"]).remove(0);
    let p = json!({"experiments": [{"id": "e", "conditions": {}, "time": tt, "observables": {"B": {"expr": "B", "values": b, "sd": null}}}],
        "parameters": [{"id": "k1", "value": 0.2, "lower": 1e-3, "upper": 10, "scale": "log10", "fit": true, "boundSource": "user"},
                       {"id": "k2", "value": 0.6, "lower": 1e-3, "upper": 10, "scale": "log10", "fit": true, "boundSource": "user"}],
        "objective": "sse", "method": "ultra", "options": {"starts": 8, "sampler": "sobol", "seed": 0, "maxiter": 300, "local": "trf"}});
    let r = run_fit(&p, src, load(src).unwrap(), None).unwrap();
    // B alone cannot tell k1 from k2 (the curve is symmetric in them): either ordering is a correct recovery
    let mut e: Vec<f64> = est(&r).iter().map(|x| (x.1 * 1000.0).round() / 1000.0).collect();
    e.sort_by(f64::total_cmp);
    assert_eq!(e, [0.15, 0.5], "{}", r["message"]);
    let m = r["message"].as_str().unwrap();
    assert!(m.contains("ultra:") && m.contains("global optimality not guaranteed"), "{m}");
}

/// Timing of one representative fit (printed; run with --release --nocapture): multistart, 20 trf starts,
/// two experiments, from far starts.
#[test]
fn timing_representative() {
    let mut p = json!({"experiments": [exp("e1", &[], &["S1", "S2"], ANT, &TRUE), exp("e2", &[("init([S1])", 4.0)], &["S2"], ANT, &TRUE)],
                       "parameters": params(&[("k1", 8.0), ("k2", 0.002)]), "objective": "sse", "method": "multistart",
                       "options": {"starts": 20, "sampler": "lhs", "seed": 3}});
    for m in ["multistart", "trf"] {
        p["method"] = json!(m);
        let t0 = std::time::Instant::now();
        let r = fit(&p);
        println!("timing {m}: {:.4} s wall, runtimeSec {}, nEvals {}, cost {}", t0.elapsed().as_secs_f64(), r["runtimeSec"], r["nEvals"], r["cost"]);
        assert!(close(&r, &TRUE, 1e-3) || m == "trf", "{m}: {}", r["message"]);
    }
}

#[test]
fn cancel_mid_fit_through_the_engine_callback() {
    // a single engine trf: its Residuals::cancel hook sees the cancel flag the first progress frame sets
    let cancel = Arc::new(AtomicBool::new(false));
    let mut s = Session::new();
    s.model(Some(ANT)).unwrap();
    let c2 = cancel.clone();
    let ctx = Ctx::new(Arc::new(Mutex::new(s)), move |_| c2.store(true, Ordering::Relaxed), cancel);
    let mut p = base();
    p["parameters"] = params(&[("k1", 8.0), ("k2", 0.002)]);
    let r = fit_ctx(&p, &ctx);
    assert!(r["status"] == "cancelled" && r["cancelled"] == true && r["nEvals"].as_u64().unwrap() < 5, "{} {}", r["status"], r["nEvals"]);
    assert!(r["parameters"].as_array().unwrap().iter().all(|p| p["estimate"].as_f64().unwrap().is_finite()));
}

#[test]
fn events_and_rules_fit_with_sensitivities() {
    const EV: &str = "model m()\n  J1: S1 -> ; k1*S1;\n  S1 = 10; k1 = 0.3;\n  y := 2*S1;\n  E1: at time > 5: S1 = S1 + 5;\nend";
    let y: Vec<f64> = synth(EV, &[("k1", 0.5)], &[], &t(), &["S1"]).remove(0).iter().map(|v| 2.0 * v).collect();
    let p = json!({"experiments": [{"id": "e", "conditions": {}, "time": t(), "observables": {"y": {"expr": "y", "values": y, "sd": null}}}],
                   "parameters": [{"id": "k1", "value": 0.3, "lower": 1e-3, "upper": 10, "scale": "log10"}], "objective": "sse", "method": "trf"});
    let r = fit_ctx(&p, &Ctx::for_source(EV).unwrap());
    assert!(close(&r, &[("k1", 0.5)], 1e-4) && r["derivatives"] == "sensitivities", "{:?} {}", est(&r), r["message"]);
}

#[test]
fn information_criteria_include_aicc() {
    let r = fit(&base());
    let (aic, aicc) = (r["aic"].as_f64().unwrap(), r["aicc"].as_f64().unwrap());
    // n = 42 points, k = 3 (k1, k2, the pooled sigma of sse): AICc = AIC + 2k(k+1)/(n-k-1)
    assert!((aicc - aic - 24.0 / 38.0).abs() < 1e-9, "{aic} {aicc}");
    let mut p = base();
    p["method"] = json!("lm");
    assert!(fit(&p)["aicc"].as_f64().is_some());
}

#[test]
fn petab_import() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/petab/problem.yaml");
    let f = handlers().into_iter().find(|h| h.0 == "calib.importPetab").unwrap().1;
    let r = f(&Ctx::for_source(ANT).unwrap(), &json!({"path": path})).unwrap();
    let pr = &r["problem"];
    let ids: Vec<&str> = pr["experiments"].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["c1", "c1_rep2", "c2"]);
    assert_eq!(pr["experiments"][2]["conditions"], json!({"init([S1])": 4.0}));
    assert_eq!(pr["parameters"].as_array().unwrap().len(), 2, "sd_B is a noise parameter, not a model parameter");
    assert!(pr["experiments"][0]["observables"]["obsB"]["sd"].is_null() && pr["experiments"][0]["observables"]["obsA"]["sd"][0] == 0.05);
    let ant = r["antimony"].as_str().unwrap();
    let ctx = Ctx::for_source(ant).unwrap();
    let (errs, _) = validate_problem(pr, &mut load(ant).unwrap());
    assert!(errs.is_empty(), "{errs:?}");
    let r = fit_ctx(pr, &ctx);
    assert!(close(&r, &[("k1", 0.5), ("k2", 0.2)], 5e-2) && !r["sigma"]["c1"]["obsB"].is_null(), "{:?} {}", est(&r), r["message"]);
    println!("petab fit: {:?} cost {} sigma {} aicc {} | {}", est(&r), r["cost"], r["sigma"], r["aicc"], r["message"]);
}

#[test]
fn lm_and_nelder_run_on_engine() {
    let trf = est(&fit(&base()));
    let want: Vec<(&str, f64)> = trf.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    for m in ["lm", "nelder"] {
        let mut p = base();
        p["method"] = json!(m);
        let r = fit(&p);
        assert!(r["status"] == "converged" && close(&r, &want, 1e-3), "{m}: {:?} {}", est(&r), r["message"]);
        if m == "lm" { assert_eq!(r["derivatives"], "sensitivities"); }
    }
}

#[test]
fn dual_annealing_refused() {
    let f = handlers().into_iter().find(|h| h.0 == "calib.validate").unwrap().1;
    let mut p = base();
    p["method"] = json!("dual_annealing");
    let r = f(&Ctx::for_source(ANT).unwrap(), &json!({"problem": p})).unwrap();
    assert!(r["ok"] == false && r["errors"].as_array().unwrap().iter().any(|e| e == "dual_annealing was removed; use de or pso"), "{r}");
}

#[test]
fn hybrid_polishes_with_lm() {
    let mut p = base();
    p["parameters"] = params(&[("k1", 8.0), ("k2", 0.002)]);
    p["method"] = json!("hybrid");
    p["options"] = json!({"seed": 0, "maxiter": 60, "local": "lm"});
    let r = fit(&p);
    assert!(r["status"] == "converged" && close(&r, &TRUE, 1e-3), "{:?} {}", est(&r), r["message"]);
}

/// FMX's Particle Swarm with "Polish with Levenberg-Marquardt": hybrid with `options.global` pso.
#[test]
fn hybrid_pso_then_lm() {
    let mut p = base();
    p["parameters"] = params(&[("k1", 8.0), ("k2", 0.002)]);
    p["method"] = json!("hybrid");
    p["options"] = json!({"seed": 0, "maxiter": 60, "local": "lm", "global": "pso", "population": 30, "tol": 1e-10});
    let r = fit(&p);
    assert!(r["status"] == "converged" && close(&r, &TRUE, 1e-3), "{:?} {}", est(&r), r["message"]);
    assert_eq!((&r["starts"][0]["stage"], &r["starts"][1]["stage"]), (&json!("pso"), &json!("lm")), "{}", r["starts"]);
    assert!(r["message"].as_str().unwrap().starts_with("particle swarm"), "{}", r["message"]);
}

#[test]
fn cell_parses_error_and_missing() {
    use hwacha_calibration::data::cell;
    assert_eq!(cell(""), Ok(None));
    assert_eq!(cell("2.5"), Ok(Some((2.5, None))));
    assert_eq!(cell("2.5 +/- 0.3"), Ok(Some((2.5, Some(0.3)))));
    assert_eq!(cell("2.5±0.3"), Ok(Some((2.5, Some(0.3)))));
    assert_eq!(cell("abc"), Err("not a number: 'abc'".to_string()));
    assert_eq!(cell(" 1e-3 +/- 2e-4 "), Ok(Some((1e-3, Some(2e-4)))));
}

#[test]
fn parse_data_reports_bad_cells() {
    let h = handlers().into_iter().find(|x| x.0 == "calib.parseData").unwrap().1;
    let r = h(&Ctx::for_source(ANT).unwrap(), &json!({"text": "t,S1\n0,1\n1,abc\n2,1.2 +/-", "format": "csv"})).unwrap();
    assert_eq!(r["cells"], json!([["0", "1"], ["1", "abc"], ["2", "1.2 +/-"]]));
    let e = r["errors"].as_array().unwrap();
    assert_eq!(e.len(), 2, "{e:?}");
    assert_eq!((e[0]["row"].clone(), e[0]["column"].clone()), (json!(1), json!("S1")));
    assert_eq!((e[1]["row"].clone(), e[1]["column"].clone()), (json!(2), json!("S1")));
    assert_eq!(e[0]["message"], json!("not a number: 'abc'"));
    let r = h(&Ctx::for_source(ANT).unwrap(), &json!({"text": "t,S1\n0,1 +/- 0.1\n1,\n2,2±0.2", "format": "csv"})).unwrap();
    assert_eq!(r["rows"], json!([[0.0, 1.0], [1.0, null], [2.0, 2.0]]));
    assert_eq!(r["errors"], json!([]));
}

/// A long label column parses in linear time (it was scanned once per cell).
#[test]
fn parse_data_label_column_linear() {
    let h = handlers().into_iter().find(|x| x.0 == "calib.parseData").unwrap().1;
    let text: String = std::iter::once("t,name\n".to_string()).chain((0..40000).map(|i| format!("{i},x{i}\n"))).collect();
    let t0 = std::time::Instant::now();
    let r = h(&Ctx::for_source(ANT).unwrap(), &json!({"text": text, "format": "csv"})).unwrap();
    assert!(r["errors"] == json!([]) && t0.elapsed().as_secs_f64() < 1.0, "{:?}", t0.elapsed());
}

#[test]
fn empty_column_is_validation_error() {
    let mut e = exp("a", &[], &["S1"], ANT, &TRUE);
    e["observables"]["S1"]["values"] = json!(vec![Value::Null; t().len()]);
    let (errs, _) = validate_problem(&json!({"experiments": [e], "parameters": params(&[("k1", 0.3)]), "objective": "sse", "method": "trf"}), &mut load(ANT).unwrap());
    assert!(errs.iter().any(|m| m == "a: column 'S1' has no values"), "{errs:?}");
}

fn noisy(id: &str, amp: f64) -> Value {
    let mut e = exp(id, &[], &["S1", "S2"], ANT, &TRUE);
    for (j, s) in ["S1", "S2"].iter().enumerate() {
        let v: Vec<f64> = e["observables"][s]["values"].as_array().unwrap().iter().enumerate()
            .map(|(i, x)| x.as_f64().unwrap() + amp * (1.3 * i as f64 + j as f64).sin()).collect();
        e["observables"][s]["values"] = json!(v);
    }
    e
}

fn one_obs(values: Value, extra: Value) -> Value {
    let mut e = json!({"id": "e", "time": [0, 1, 2], "observables": {"S1": {"values": values}}});
    for (k, v) in extra.as_object().unwrap() { e[k] = v.clone(); }
    json!({"experiments": [e], "parameters": params(&[("k1", 0.3)])})
}

#[test]
fn relative_mean_weights() {
    assert_eq!(sigmas(&one_obs(json!([2, 4, 6]), json!({}))).unwrap(), vec![vec![4.0; 3]]);
    assert_eq!(sigmas(&one_obs(json!([0, 0, null]), json!({"weighting": "mean"}))).unwrap(), vec![vec![1.0; 3]]);
}

/// A point without its own sd (null) takes the weighting's sigma; an explicit sd <= 0 is still an error.
#[test]
fn partial_sd_falls_back_to_weighting() {
    let mut p = one_obs(json!([2, 4, 6]), json!({"weighting": "mean"}));
    p["experiments"][0]["observables"]["S1"]["sd"] = json!([0.5, null, null]);
    assert_eq!(sigmas(&p).unwrap(), vec![vec![0.5, 4.0, 4.0]]);
    let ctx = Ctx::for_source(ANT).unwrap();
    let r = call("calib.validate", &ctx, json!({"problem": p}));
    assert!(r["ok"] == true, "{r}");
    p["experiments"][0]["observables"]["S1"]["sd"] = json!([0, null, null]);
    let r = call("calib.validate", &ctx, json!({"problem": p}));
    assert!(r["errors"].as_array().unwrap().iter().any(|e| e.as_str().unwrap().contains("sd must be positive")), "{r}");
}

/// Estimate noise with sd on some points only: its own message, not the positive-sd one.
#[test]
fn estimate_partial_sd_message() {
    let mut p = one_obs(json!([2, 4, 6]), json!({"weighting": "estimate"}));
    p["experiments"][0]["observables"]["S1"]["sd"] = json!([0.5, null, null]);
    let r = call("calib.validate", &Ctx::for_source(ANT).unwrap(), json!({"problem": p}));
    assert!(r["errors"].as_array().unwrap().iter().any(|e| e == "e/S1: Estimate noise needs every point's sd or none"), "{r}");
}

#[test]
fn multiplier_scales_sigma() {
    assert_eq!(sigmas(&one_obs(json!([2, 4, 6]), json!({"multiplier": 4}))).unwrap(), vec![vec![2.0; 3]]);
}

#[test]
fn old_objective_maps() {
    let mut a = base();
    a["experiments"] = json!([noisy("e1", 0.05)]);
    let mut b = a.clone();
    b.as_object_mut().unwrap().remove("objective");
    b["experiments"][0]["weighting"] = json!("uniform");
    let (ra, rb) = (fit(&a), fit(&b));
    assert!((ra["cost"].as_f64().unwrap() - rb["cost"].as_f64().unwrap()).abs() < 1e-12, "{} {}", ra["cost"], rb["cost"]);
    assert_eq!(sigmas(&a).unwrap(), vec![vec![1.0; 21]; 2]);
}

#[test]
fn imported_sd_not_rescaled() {
    // the same sigma 0.05, imported (a true SD) or as uniform weights x multiplier 400 (relative, rescaled)
    let mut a = base();
    let mut e = noisy("e1", 0.2);
    for s in ["S1", "S2"] { e["observables"][s]["sd"] = json!(vec![0.05; 21]); }
    e["weighting"] = json!("uniform"); // explicit: imported sd takes precedence (an old sse payload ignores it)
    a["experiments"] = json!([e]);
    let mut b = base();
    let mut e = noisy("e1", 0.2);
    e["weighting"] = json!("uniform");
    e["multiplier"] = json!(400);
    b["experiments"] = json!([e]);
    let (ra, rb) = (fit(&a), fit(&b));
    let half = |r: &Value, j: usize| { let c = r["parameters"][j]["ci95"].as_array().unwrap(); (c[1].as_f64().unwrap() / c[0].as_f64().unwrap()).log10() };
    let s = (rb["cost"].as_f64().unwrap() / (42.0 - 2.0)).sqrt();
    assert!(s > 2.0, "{s}");
    for j in 0..2 { assert!((half(&rb, j) / half(&ra, j) - s).abs() < 1e-6 * s, "{} {} {s}", half(&ra, j), half(&rb, j)); }
}

#[test]
fn share_sums_to_100() {
    let mut p = base();
    p["experiments"] = json!([noisy("a", 0.05), noisy("b", 0.2)]);
    let r = fit(&p);
    let sh = r["share"].as_object().unwrap();
    assert_eq!(sh.len(), 2);
    assert!((sh.values().map(|v| v.as_f64().unwrap()).sum::<f64>() - 100.0).abs() < 1e-9, "{sh:?}");
}

#[test]
fn script_refuses_relative() {
    let f = handlers().into_iter().find(|h| h.0 == "calib.script").unwrap().1;
    let mut p = base();
    p["experiments"][0]["weighting"] = json!("mean");
    let e = f(&Ctx::for_source(ANT).unwrap(), &json!({"problem": p})).unwrap_err();
    assert!(e.message.contains("the Python script cannot express relative weighting"), "{}", e.message);
    assert!(f(&Ctx::for_source(ANT).unwrap(), &json!({"problem": base()})).is_ok());
}

#[test]
fn old_sse_ignores_sd() {
    let mut a = base();
    let mut e = noisy("e1", 0.05);
    a["experiments"] = json!([e.clone()]);
    for s in ["S1", "S2"] { e["observables"][s]["sd"] = json!(vec![0.01; 21]); }
    let mut b = base();
    b["experiments"] = json!([e]);
    let (ra, rb) = (fit(&a), fit(&b));
    assert!(ra["cost"] == rb["cost"] && rb["objective"] == "sse", "{} {} {}", ra["cost"], rb["cost"], rb["objective"]);
}

#[test]
fn mixed_imported_and_relative_scale() {
    // A: imported sd 0.05 (z ~ 1); B: mean weights (z << 1). The scale comes from B's relative residuals only.
    let mut ea = noisy("a", 0.05);
    for s in ["S1", "S2"] { ea["observables"][s]["sd"] = json!(vec![0.05; 21]); }
    ea["weighting"] = json!("mean");
    let mut eb = noisy("b", 0.2);
    eb["weighting"] = json!("mean");
    let mut p = base();
    p.as_object_mut().unwrap().remove("objective");
    p["experiments"] = json!([ea, eb]);
    let r = fit(&p);
    let sig = sigmas(&p).unwrap();
    let ssr_b: f64 = ["S1", "S2"].iter().enumerate().flat_map(|(j, s)| r["residuals"]["b"][s].as_array().unwrap().iter().zip(&sig[2 + j])
        .map(|(x, sd)| (x.as_f64().unwrap() / sd).powi(2)).collect::<Vec<_>>()).sum();
    let want = (ssr_b / (42.0 - 2.0)).sqrt();
    let got = r["noiseScale"].as_f64().unwrap();
    assert!((got - want).abs() < 1e-9 * want, "{got} {want}");
}

/// Shares on the objective's footing: b's relative residuals over the noise scale, a's sd-weighted ones as they are.
#[test]
fn share_mixed_like_for_like() {
    let mut ea = noisy("a", 0.05);
    for s in ["S1", "S2"] { ea["observables"][s]["sd"] = json!(vec![0.05; 21]); }
    let mut eb = noisy("b", 0.2);
    eb["weighting"] = json!("mean");
    let mut p = base();
    p.as_object_mut().unwrap().remove("objective");
    p["experiments"] = json!([ea, eb]);
    let r = fit(&p);
    let (sig, scale) = (sigmas(&p).unwrap(), r["noiseScale"].as_f64().unwrap());
    let z2 = |e: &str, k: usize| -> f64 { ["S1", "S2"].iter().enumerate().flat_map(|(j, s)| r["residuals"][e][s].as_array().unwrap().iter().zip(&sig[k + j])
        .map(|(x, sd)| (x.as_f64().unwrap() / sd).powi(2)).collect::<Vec<_>>()).sum() };
    let (a, b) = (z2("a", 0), z2("b", 2) / (scale * scale));
    let got = r["share"]["a"].as_f64().unwrap();
    assert!((got - 100.0 * a / (a + b)).abs() < 1e-9, "{got} {}", 100.0 * a / (a + b));
}

/// chi-square sums the squared sd-weighted residuals of the imported-sd measurements only (a's), not b's relative ones.
#[test]
fn chi2_over_imported_sd_only() {
    let mut ea = noisy("a", 0.05);
    for s in ["S1", "S2"] { ea["observables"][s]["sd"] = json!(vec![0.05; 21]); }
    let mut eb = noisy("b", 0.2);
    eb["weighting"] = json!("mean");
    let mut p = base();
    p.as_object_mut().unwrap().remove("objective");
    p["experiments"] = json!([ea, eb]);
    let r = fit(&p);
    let want: f64 = ["S1", "S2"].iter().flat_map(|s| r["residuals"]["a"][s].as_array().unwrap().clone()).map(|x| (x.as_f64().unwrap() / 0.05).powi(2)).sum();
    let got = r["chi2"].as_f64().unwrap_or_else(|| panic!("chi2 {}", r["chi2"]));
    assert!((got - want).abs() <= 1e-9 * want, "{got} {want}");
}

/// A negative start on a log10 parameter (log10 is NaN) starts at the lower bound, as a start of 0 (log10 -inf) does.
#[test]
fn negative_log10_start_takes_lower() {
    let mut p = base();
    p["parameters"][0]["value"] = json!(-1.0);
    let r = fit(&p);
    let init = r["parameters"][0]["initial"].as_f64().unwrap_or_else(|| panic!("initial {}", r["parameters"][0]["initial"]));
    assert!((init - 1e-3).abs() < 1e-12, "{init}");
}

const DOSE: &str = "$X -> S; Vm*X/(Km+X); S -> ; kd*S; Vm=2; Km=1; kd=1; X=1; S=0";

fn dose_problem(doses: &[f64], vm: f64) -> Value {
    // steady state S = Vm X / ((Km + X) kd), Km = kd = 1
    let y: Vec<f64> = doses.iter().map(|x| vm * x / (1.0 + x)).collect();
    json!({"experiments": [{"id": "d", "kind": "dose", "dose": "X", "time": doses, "observables": {"S": {"values": y}}}],
           "parameters": [{"id": "Vm", "value": 1.0, "lower": 0.01, "upper": 100, "scale": "log10", "fit": true}], "method": "trf"})
}

#[test]
fn dose_response_recovers_vmax() {
    let doses = [0.1, 0.5, 1.0, 2.0, 5.0, 10.0];
    let r = fit_ctx(&dose_problem(&doses, 3.0), &Ctx::for_source(DOSE).unwrap());
    assert!((est(&r)[0].1 - 3.0).abs() < 1e-4, "{r}");
    let tr = &r["trajectories"]["d"];
    let (d, s) = (tr["dose"].as_array().unwrap(), tr["S"].as_array().unwrap());
    assert!(d.len() == 200 && s.len() == 200 && d[0] == 0.1 && d[199] == 10.0, "{tr}");
    assert!((s[199].as_f64().unwrap() - 3.0 * 10.0 / 11.0).abs() < 1e-4, "{tr}");
}

/// Doses spanning >= 100x from above 0: the curve's grid is log-spaced, so low doses are resolved.
#[test]
fn dose_curve_log_grid() {
    let r = fit_ctx(&dose_problem(&[0.01, 0.1, 1.0, 10.0], 3.0), &Ctx::for_source(DOSE).unwrap());
    let d: Vec<f64> = r["trajectories"]["d"]["dose"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    let q = 1000f64.powf(1.0 / 199.0);
    assert!(d.len() == 200 && d[0] == 0.01 && d[199] == 10.0 && d.windows(2).all(|w| (w[1] / w[0] - q).abs() < 1e-9), "{:?}", &d[..3]);
}

/// An experiment id with `__dose` / `__curve` could clash with a dose row's engine condition `<exp>__dose<i>`: refused.
#[test]
fn dose_reserved_experiment_id() {
    let mut p = dose_problem(&[1.0, 2.0], 3.0);
    let mut e = p["experiments"][0].clone();
    e["id"] = json!("d__dose0");
    p["experiments"].as_array_mut().unwrap().push(e);
    let (errs, _) = validate_problem(&p, &mut load(DOSE).unwrap());
    assert!(errs.iter().any(|m| m == "experiment id 'd__dose0' contains '__dose' or '__curve', reserved for dose-response rows"), "{errs:?}");
}

#[test]
fn dose_no_steady_state_names_dose() {
    // the sink saturates at Vm = 2: no steady state once the inflow X exceeds it
    let src = "$X -> S; X; S -> ; Vm*S/(1+S); Vm=2; X=1; S=0";
    let mut p = dose_problem(&[0.5, 1.0, 5.0], 1.0);
    p["parameters"][0]["value"] = json!(2.0);
    let f = handlers().into_iter().find(|h| h.0 == "calib.fit").unwrap().1;
    let e = f(&Ctx::for_source(src).unwrap(), &json!({"problem": p})).unwrap_err();
    assert!(e.message.contains("d: no steady state at X = 5"), "{}", e.message);
}

/// A dose row whose simulation fails (an event loop at t = 0) is not reported as "no steady state".
#[test]
fn dose_simulation_failure_not_steady_state() {
    let src = "$X -> S; X; S -> ; Vm*S; Vm=2; X=1; S=0; Y=1; E1: at (Y > 0.5), t0=false: Y = 0; E2: at (Y < 0.5), t0=false: Y = 1";
    let mut p = dose_problem(&[0.5, 1.0, 5.0], 1.0);
    p["parameters"][0]["value"] = json!(2.0);
    let f = handlers().into_iter().find(|h| h.0 == "calib.fit").unwrap().1;
    let m = match f(&Ctx::for_source(src).unwrap(), &json!({"problem": p})) { Ok(r) => r["message"].to_string(), Err(e) => e.message };
    assert!(!m.contains("no steady state"), "{m}");
}

#[test]
fn script_refuses_dose() {
    let f = handlers().into_iter().find(|h| h.0 == "calib.script").unwrap().1;
    let mut p = dose_problem(&[1.0, 2.0], 3.0);
    p["objective"] = json!("sse");
    let e = f(&Ctx::for_source(DOSE).unwrap(), &json!({"problem": p})).unwrap_err();
    assert!(e.message.contains("the Python script cannot express dose-response data"), "{}", e.message);
}

fn noisy_base() -> Value {
    let mut p = base();
    p["experiments"] = json!([noisy("e1", 0.05)]);
    p
}

#[test]
fn fmx_stats_match_formulas() {
    // old sse payload: uniform weights, sigma 1, so weighted residuals are the raw residuals
    let p = noisy_base();
    let r = fit(&p);
    let n = r["nPoints"].as_f64().unwrap();
    let (mut ssr, mut ys) = (0.0, vec![]);
    for s in ["S1", "S2"] {
        for (res, y) in r["residuals"]["e1"][s].as_array().unwrap().iter().zip(p["experiments"][0]["observables"][s]["values"].as_array().unwrap()) {
            ssr += res.as_f64().unwrap().powi(2);
            ys.push(y.as_f64().unwrap());
        }
    }
    let mean = ys.iter().sum::<f64>() / n;
    let sst: f64 = ys.iter().map(|y| (y - mean).powi(2)).sum();
    let k = 3.0;
    let aic = n * (ssr / n).ln() + 2.0 * k;
    let rel = |a: f64, b: f64| (a - b).abs() <= 1e-12 * b.abs().max(1e-300);
    let got = |f: &str| r[f].as_f64().unwrap_or_else(|| panic!("{f}: {}", r[f]));
    assert!(rel(got("ssr"), ssr), "{} {ssr}", r["ssr"]);
    assert!(rel(got("ssr_aic"), aic), "{} {aic}", r["ssr_aic"]);
    assert!(rel(got("ssr_aicc"), aic + 2.0 * k * (k + 1.0) / (n - k - 1.0)), "{}", r["ssr_aicc"]);
    assert!(rel(got("r2"), 1.0 - ssr / sst), "{} {}", r["r2"], 1.0 - ssr / sst);
    // relative weights only: no measurement error is known, so no chi-square
    assert!(r["chi2"].is_null() && r["iterations"].as_u64().unwrap() > 0 && r["converged"] == true, "{r}");
    assert!(r["byObservable"]["e1"]["S2"]["r2"].as_f64().unwrap() > 0.9 && r["byObservable"]["e1"]["S1"]["rmse"].as_f64().is_some(), "{}", r["byObservable"]);
    assert!(r["parameters"][0]["initial"] == 0.35 || (r["parameters"][0]["initial"].as_f64().unwrap() - 0.35).abs() < 1e-12);
}

#[test]
fn log10_se_delta_method() {
    let r = fit(&noisy_base());
    let cov = r["cov"].as_array().unwrap();
    for j in 0..2 {
        let p = &r["parameters"][j];
        let want = p["estimate"].as_f64().unwrap() * 10f64.ln() * cov[j * 2 + j].as_f64().unwrap().sqrt();
        let se = p["se"].as_f64().unwrap();
        assert!((se - want).abs() <= 1e-12 * want, "{se} {want}");
    }
}

#[test]
fn corr_diag_is_one() {
    let r = fit(&noisy_base());
    let c = r["corr"].as_array().unwrap();
    assert_eq!(c.len(), 4);
    for j in 0..2 { assert!((c[j * 2 + j].as_f64().unwrap() - 1.0).abs() < 1e-12, "{c:?}"); }
}

#[test]
fn aicc_null_small_n() {
    let y = synth(ANT, &TRUE, &[], &[0.0, 1.0, 2.0], &["S2"]).remove(0);
    let p = json!({"experiments": [{"id": "e", "time": [0, 1, 2], "observables": {"S2": {"values": y}}, "weighting": "uniform"}],
                   "parameters": params(&[("k1", 0.35), ("k2", 0.3)]), "method": "trf"});
    let r = fit(&p);
    assert!(r["ssr_aicc"].is_null() && r["ssr_aic"].is_f64() && r["nPoints"] == 3, "{r}");
}

fn call(name: &str, ctx: &Ctx, payload: Value) -> Value {
    let f = handlers().into_iter().find(|h| h.0 == name).unwrap().1;
    f(ctx, &payload).unwrap()
}

/// noisy_base fitted: the problem and its estimate {id: value}
fn fitted() -> (Value, Value) {
    let p = noisy_base();
    let e: serde_json::Map<String, Value> = est(&fit(&p)).into_iter().map(|(k, v)| (k, json!(v))).collect();
    (p, Value::Object(e))
}

#[test]
fn profile_closed_for_identifiable() {
    let (p, e) = fitted();
    let r = call("calib.profile", &Ctx::for_source(ANT).unwrap(), json!({"problem": p, "estimate": e, "params": ["k1"]}));
    let q = &r["params"][0];
    let (lo, x, hi) = (q["lower"].as_f64().unwrap(), e["k1"].as_f64().unwrap(), q["upper"].as_f64().unwrap());
    assert!(q["id"] == "k1" && q["identifiable"] == true && lo < x && x < hi, "{r}");
    assert!(r["threshold"].as_f64().unwrap() > 1.9 && q["points"].as_array().unwrap().len() > 2, "{r}");
}

#[test]
fn profile_open_for_unidentifiable() {
    let src = ANT.replace("end", "  k3 = 1;\nend");
    let (mut p, mut e) = fitted();
    p["parameters"] = params(&[("k1", 0.35), ("k2", 0.3), ("k3", 1.0)]);
    e["k3"] = json!(1.0);
    let r = call("calib.profile", &Ctx::for_source(&src).unwrap(), json!({"problem": p, "estimate": e, "params": ["k3"]}));
    let q = &r["params"][0];
    assert!(q["identifiable"] == false && (q["endLower"] == "bound" || q["endUpper"] == "bound"), "{r}");
}

/// Cancel set once k1's profile arrives: status cancelled, only k1 returned.
#[test]
fn profile_cancel_keeps_finished() {
    let (p, e) = fitted();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut s = Session::new();
    s.model(Some(ANT)).unwrap();
    let c2 = cancel.clone();
    let ctx = Ctx::new(Arc::new(Mutex::new(s)), move |m: Value| if m.get("partial").is_some() { c2.store(true, Ordering::Relaxed) }, cancel);
    let r = call("calib.profile", &ctx, json!({"problem": p, "estimate": e}));
    assert!(r["status"] == "cancelled" && r["params"].as_array().unwrap().len() == 1 && r["params"][0]["id"] == "k1", "{r}");
}

/// Every profile progress frame carries the result's threshold and fOpt.
#[test]
fn profile_frames_carry_threshold_and_fopt() {
    let (p, e) = fitted();
    let mut s = Session::new();
    s.model(Some(ANT)).unwrap();
    let frames = Arc::new(Mutex::new(vec![]));
    let fr = frames.clone();
    let ctx = Ctx::new(Arc::new(Mutex::new(s)), move |m: Value| fr.lock().unwrap().push(m), Arc::new(AtomicBool::new(false)));
    let r = call("calib.profile", &ctx, json!({"problem": p, "estimate": e, "params": ["k1"]}));
    let f = frames.lock().unwrap();
    assert!(f.len() == 2 && f.iter().all(|m| m["threshold"] == r["threshold"] && m["fOpt"] == r["fOpt"] && r["fOpt"].is_f64()), "{f:?} {r}");
}

#[test]
fn bootstrap_interval_contains_estimate() {
    let (p, e) = fitted();
    let r = call("calib.bootstrap", &Ctx::for_source(ANT).unwrap(), json!({"problem": p, "estimate": e, "n": 50, "seed": 1}));
    for q in r["params"].as_array().unwrap() {
        let x = e[q["id"].as_str().unwrap()].as_f64().unwrap();
        assert!(q["lower"].as_f64().unwrap() <= x && x <= q["upper"].as_f64().unwrap(), "{r}");
    }
    assert_eq!(r["params"][0]["values"].as_array().unwrap().len() + r["nFailed"].as_u64().unwrap() as usize, 50);
}

#[test]
fn bootstrap_cancel_keeps_partial() {
    let (p, e) = fitted();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut s = Session::new();
    s.model(Some(ANT)).unwrap();
    let c2 = cancel.clone();
    let ctx = Ctx::new(Arc::new(Mutex::new(s)), move |m: Value| if m["done"].as_u64() >= Some(5) { c2.store(true, Ordering::Relaxed) }, cancel);
    let r = call("calib.bootstrap", &ctx, json!({"problem": p, "estimate": e, "n": 50}));
    let n = r["params"][0]["values"].as_array().unwrap().len();
    assert!(r["status"] == "cancelled" && (5..50).contains(&n), "{} {n}", r["status"]);
}

/// An unknown condition (FMX level 3): exp b starts from init([S1]) = b_S1, a problem parameter not in the model, fitted.
#[test]
fn condition_parameter_is_estimated() {
    let mut b = exp("b", &[("init([S1])", 6.0)], &["S1", "S2"], ANT, &TRUE);
    b["conditions"]["init([S1])"] = json!("b_S1");
    let mut ps = params(&[("k1", 0.35), ("k2", 0.3), ("b_S1", 3.0)]);
    ps[2]["upper"] = json!(100);
    let p = json!({"experiments": [exp("a", &[("init([S1])", 10.0)], &["S1", "S2"], ANT, &TRUE), b], "parameters": ps, "method": "trf"});
    let mut rr = load(ANT).unwrap();
    let (errors, _) = validate_problem(&p, &mut rr);
    assert!(errors.is_empty(), "{errors:?}");
    let r = fit(&p);
    assert!(close(&r, &[("k1", 0.5), ("k2", 0.2), ("b_S1", 6.0)], 1e-3), "{:?} {}", est(&r), r["message"]);
    assert!(r["parameters"][2]["se"].is_number(), "{}", r["parameters"][2]);
    assert!(!r["antimony"].as_str().unwrap().contains("b_S1"), "a condition parameter is not a model value");
    assert_eq!(r["trajectories"]["b"]["S1"][0].as_f64().map(|v| (v - 6.0).abs() < 1e-3), Some(true), "{}", r["trajectories"]["b"]["S1"][0]);
    // a string that names no problem parameter
    let mut bad = p.clone();
    bad["experiments"][1]["conditions"]["init([S1])"] = json!("nope");
    let (errors, _) = validate_problem(&bad, &mut rr);
    assert!(errors.contains(&"b: condition init([S1]) = 'nope' is not a number or a problem parameter".to_string()), "{errors:?}");
    // a problem parameter not in the model and not used by any condition
    let mut unused = p.clone();
    unused["experiments"][1]["conditions"]["init([S1])"] = json!(6.0);
    let (errors, _) = validate_problem(&unused, &mut rr);
    assert!(errors.contains(&"parameter 'b_S1' is not in the model".to_string()), "{errors:?}");
}

#[test]
fn data_files_from_spreadsheets() {
    use hwacha_calibration::data::parse_data;
    let ctx = Ctx::for_source("J: EGF -> EGFR1; k*EGF; k = 1; S = 2; EGF = 1; EGFR1 = 0").unwrap();
    let rows = |text: &str| { let r = parse_data(&ctx, &json!({"text": text, "filename": "d.csv"})).unwrap(); (r["columns"].clone(), r["rows"].clone(), r["timeColumn"].clone()) };
    let want = (json!(["time", "S1"]), json!([[0.0, 10.5], [1.0, 7.25]]), json!("time"));
    assert_eq!(rows("time\tS1\n0\t10.5\n1\t7.25\n"), want, "tabs in a .csv file");
    assert_eq!(rows("time\tS1\n0\t10,5\n1\t7,25\n"), want, "tabs and decimal commas");
    assert_eq!(rows("time;S1\n0,0;10,5\n1,0;7,25\n"), want, "more decimal commas than semicolons");
    assert_eq!(rows("time;S1\n0;10,5 ± 0,3\n1;7,25 ± 0,2\n"), want, "errors with decimal commas");
    let r = parse_data(&ctx, &json!({"text": "time;S1\n0;10,5 ± 0,3\n"})).unwrap();
    assert_eq!(hwacha_calibration::data::cell(r["cells"][0][1].as_str().unwrap()), Ok(Some((10.5, Some(0.3)))), "the error stays readable");
    assert_eq!(rows("sep=;\r\ntime;S1\r\n0;10,5\r\n1;7,25\r\n"), want, "Excel's sep line");
    assert_eq!(rows("# made by numpy\n# time,S1\n0,10.5\n1,7.25\n"), want, "column names in a comment");
    assert_eq!(rows("# time,S1\ntime,S1\n0,10.5\n1,7.25\n"), want, "a header of its own wins");
    assert_eq!(rows("time,\"S1\"\n0,10.5\n1,7.25\n"), want);
    assert_eq!(rows("time,\"S1; total\"\n0,1\n").0, json!(["time", "S1; total"]));
    assert_eq!(rows("S,time\n3,0\n4,1\n").2, "time", "S is a species when there is a time column");
    let r = parse_data(&ctx, &json!({"text": r#"{"columns": ["time", "S1"], "rows": [{"S1": 10.5, "time": 0}, {"time": 1, "S1": 7.25}]}"#})).unwrap();
    assert_eq!(r["rows"], want.1);
    let map = handlers().into_iter().find(|h| h.0 == "calib.suggestMapping").unwrap().1;
    let m = map(&ctx, &json!({"columns": ["EGFR1 (nM)", "EGF_r2", "EGF rep1"]})).unwrap();
    assert_eq!(m["mappings"].as_array().unwrap().iter().map(|m| m["target"].as_str().unwrap()).collect::<Vec<_>>(), ["EGFR1", "EGF", "EGF"]);
}

/// A species named S before the time column is not the time (s, h are also unit names).
#[test]
fn time_column_wins_over_a_species_named_s() {
    let f = handlers().into_iter().find(|h| h.0 == "calib.parseData").unwrap().1;
    let col = |text: &str| f(&Ctx::for_source(ANT).unwrap(), &json!({"text": text})).unwrap()["timeColumn"].clone();
    assert_eq!(col("S,H,time\n10,1,0\n7,1,1\n5,1,2"), "time");
    assert_eq!(col("s,S1\n0,10\n1,7\n2,5"), "s", "alone, s is seconds");
}

/// In PEtab a species with only substance units is its amount: in a compartment of volume 2 its observable is not the
/// concentration. The amounts, so the data and k1 = 0.5, are those of the fixture's volume 1.
#[test]
fn petab_substance_units_are_amounts() {
    let dir = std::env::temp_dir().join(format!("hwacha-petab-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let from = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/petab/");
    for f in ["conditions.tsv", "measurements.tsv", "observables.tsv", "parameters.tsv", "problem.yaml", "model.xml"] {
        let t = std::fs::read_to_string(format!("{from}{f}")).unwrap();
        let t = match f {
            "conditions.tsv" => "conditionId\tconditionName\nc1\tdefault\n".into(),
            "measurements.tsv" => t.lines().filter(|l| !l.contains("\tc2\t")).map(|l| format!("{l}\n")).collect(),
            "model.xml" => t.replace("size=\"1\"", "size=\"2\"").replace("initialConcentration", "initialAmount")
                .replace("hasOnlySubstanceUnits=\"false\"", "hasOnlySubstanceUnits=\"true\""),
            _ => t,
        };
        std::fs::write(dir.join(f), t).unwrap();
    }
    let f = handlers().into_iter().find(|h| h.0 == "calib.importPetab").unwrap().1;
    let r = f(&Ctx::for_source(ANT).unwrap(), &json!({"path": dir.join("problem.yaml")})).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let q = fit_ctx(&r["problem"], &Ctx::for_source(r["antimony"].as_str().unwrap()).unwrap());
    assert!(close(&q, &[("k1", 0.5), ("k2", 0.2)], 5e-2), "{:?} rmse {}", est(&q), q["rmse"]);
}

/// The fitted model text has to give the fit again: a parameter fixed at another value than the model's goes into it too.
#[test]
fn fitted_text_keeps_the_fixed_values() {
    let ctx = hwacha_engine::Ctx::for_source("J1: S1 -> S2; k1*S1\nJ2: S2 -> ; k2*S2\nS1 = 10; S2 = 0\nk1 = 0.5; k2 = 0.1; k3 = 7\n").unwrap();
    let time: Vec<f64> = (0..11).map(f64::from).collect();
    let s2: Vec<f64> = time.iter().map(|t| 10.0 * 0.8 / (0.25 - 0.8) * ((-0.8 * t).exp() - (-0.25 * t).exp())).collect();
    let problem = json!({"experiments": [{"id": "e", "time": time, "observables": {"y": {"expr": "[S2]", "values": s2}}}],
        // k1 has no "fit": the default is fitted, and its start value must not replace the estimate
        "parameters": [{"id": "k1", "value": 0.6, "lower": 0.01, "upper": 10.0, "scale": "log10"},
                       {"id": "k2", "value": 0.25, "fit": false}, {"id": "k3", "value": 7.0, "fit": false}]});
    let fit = handlers().into_iter().find(|(n, _)| *n == "calib.fit").unwrap().1;
    let r = fit(&ctx, &json!({"problem": problem})).unwrap();
    let k1 = r["parameters"][0]["estimate"].as_f64().unwrap();
    assert!((k1 - 0.8).abs() < 1e-3, "{k1}");
    let text = r["antimony"].as_str().unwrap();
    assert!(text.contains("k2 = 0.25") && text.contains("k3 = 7\n") && !text.contains("k1 = 0.6"), "{text}");
    assert_eq!(r["modelValues"], json!({"k1": k1, "k2": 0.25}));
}
