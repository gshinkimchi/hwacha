//! Port of tests/test_server.py onto the in-process API. Run: cargo test (in engine/).
use hwacha_engine::serde_json::json;
use hwacha_engine::*;
use std::sync::atomic::AtomicBool;

const ANT: &str = "J1: X0 -> S1; k1*X0; J2: S1 -> ; k2*S1; k1 = 0.5; k2 = 0.2; X0 = 10; S1 = 0; const X0";
// compartment != 1, assignment rules (parameter + species), a rate rule and an event
const RULES: &str = "compartment C = 2; species S1 in C, S2 in C, S3 in C
J1: S1 -> S2; k1*S1; J2: S2 -> ; k2*S2
k1 = 0.5; k2 = 0.3; S1 = 10; S2 = 0
A := S1 + S2; S3 := 2*S1; p' = 0.1; p = 1
E1: at time > 5: k1 = 0.01";
const SSA: &str = "J1: S1 -> S2; k1*S1; k1 = 0.1; S1 = 40; S2 = 0";

fn tc(sel: &[&str]) -> TimeCourseRequest {
    TimeCourseRequest { start_time: 0.0, end_time: 50.0, number_of_points: 51, selection_list: sel.iter().map(|s| s.to_string()).collect(), ..Default::default() }
}
fn vv(k: &str, v: f64) -> Values { vec![(k.into(), v)] }
fn scan(k: &str, v: f64) -> Option<ScanOptions> { Some(ScanOptions { varying_parameter: k.into(), varying_parameter_value: v }) }
fn last(r: &TimeCourse) -> &Vec<f64> { r.rows.last().unwrap() }
const NO: AtomicBool = AtomicBool::new(false);

const LAG: &str = "J0: $X -> S1; k0*X\nJ1: S1 -> ; k1*S1\nX = 2; k0 = 0.5; k1 = 0.3; S1 = 1";

#[test]
fn bode_first_order_lag() {
    let mut s = Session::new();
    let request = BodeRequest { input: "k0".into(), outputs: vec!["S1".into(), "J1".into()],
                                points: 5, ..Default::default() };
    let r = s.bode(Some(LAG), &request).unwrap();
    assert_eq!(r.unstable, 0);
    assert!((r.frequency[0] - 0.003).abs() < 1e-12);
    assert!((r.frequency[4] - 30.0).abs() < 1e-12);
    assert!((r.frequency[2] - 0.3).abs() < 1e-12);
    assert!((r.magnitude_db[0][0] - r.magnitude_db[0][2] - 3.0103).abs() < 0.001);
    assert!((r.phase[0][2] + 45.0).abs() < 1e-8);
    assert!((r.magnitude_db[0][3] - r.magnitude_db[0][4] - 20.0).abs() < 0.05);
    assert!((r.phase[0][4] + 90.0).abs() < 1.0);
    let changed = s.bode(None, &BodeRequest { variable_values: vv("init([X])", 4.0), ..request.clone() }).unwrap();
    assert!((changed.magnitude[0][2] / r.magnitude[0][2] - 2.0).abs() < 1e-8);
    assert_eq!(s.bode(None, &request).unwrap().magnitude, r.magnitude);
    let invalid = BodeRequest {
        variable_values: vec![("init([X])".into(), 4.0), ("unknown_parameter".into(), 1.0)],
        ..request.clone()
    };
    assert!(s.bode(None, &invalid).is_err());
    assert_eq!(s.bode(None, &request).unwrap().magnitude, r.magnitude);
}

#[test]
fn bode_rejects_invalid_output() {
    let mut session = Session::new();
    let err = session.bode(Some(LAG), &BodeRequest {
        input: "k0".into(), outputs: vec!["X".into()], ..Default::default()
    }).unwrap_err();
    assert!(err.to_string().contains("'X' is not a floating species or reaction"));
    let model = format!("{LAG}\nspecies S2; S2' = k0 - S2; S2 = 1");
    let err = session.bode(Some(&model), &BodeRequest {
        input: "k0".into(), outputs: vec!["S2".into()], ..Default::default()
    }).unwrap_err();
    assert!(err.to_string().contains("'S2' is defined by a rate rule"), "{err}");
}

#[test]
fn bode_mass_spring_resonance() {
    let model = "R1: -> x1; u - 2*z*wn*x1 - wn^2*x2\nR2: -> x2; x1\nu = 1; z = 0.1; wn = 2; x1 = 0; x2 = 0";
    let result = Session::new().bode(Some(model), &BodeRequest {
        input: "u".into(), outputs: vec!["x2".into()], fmin: 0.02, fmax: 200.0, points: 400, ..Default::default()
    }).unwrap();
    let peak = result.magnitude[0].iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
    assert!((result.frequency[peak] - 2.0).abs() < 0.08);
    assert!(result.phase[0][0].abs() < 1.0 && (result.phase[0][399] + 180.0).abs() < 1.0);
    assert!((result.phase[0][199] + result.phase[0][200] + 180.0).abs() < 0.1);
}

#[test]
fn bode_zero_response_round_trips_through_json() {
    let mut r = Session::new().bode(Some(LAG), &BodeRequest {
        input: "k1".into(), outputs: vec!["J0".into()], ..Default::default()
    }).unwrap();
    r.magnitude[0][1] = f64::INFINITY;
    r.magnitude_db[0][1] = f64::INFINITY;
    let parsed: BodeResult = serde_json::from_value(serde_json::to_value(r).unwrap()).unwrap();
    assert_eq!(parsed.magnitude_db[0][0], f64::NEG_INFINITY);
    assert!(parsed.phase[0][0].is_nan());
    assert_eq!(parsed.magnitude[0][1], f64::INFINITY);
    assert_eq!(parsed.magnitude_db[0][1], f64::INFINITY);
}

#[test]
fn chain_time_course_and_steady_state() {
    let mut s = Session::new();
    let no = NO;
    let m = s.load_model(Some(ANT)).unwrap();
    assert_eq!(m.parameters, vec![("k1".into(), 0.5), ("k2".into(), 0.2)]);
    assert_eq!(m.floating_species, vec![("S1".into(), 0.0)]);
    assert_eq!(m.boundary_species, vec![("X0".into(), 10.0)]);
    assert_eq!(m.reactions, vec!["J1", "J2"]);

    let r = s.time_course(None, &tc(&["time", "S1", "X0", "J2", "S1'", "k1"]), &no).unwrap();
    assert_eq!(r.column_names, vec!["time", "S1", "X0", "J2", "S1'", "k1"]);
    let l = last(&r);
    assert!((l[1] - 25.0 * (1.0 - (-10f64).exp())).abs() < 1e-3, "{l:?}"); // S1(t) = 25(1 - e^{-0.2t})
    assert!(l[2] == 10.0 && (l[3] - 0.2 * l[1]).abs() < 1e-9 && l[5] == 0.5, "{l:?}");
    assert!((l[4] - (5.0 - 0.2 * l[1])).abs() < 1e-6, "{l:?}"); // S1' = J1 - J2

    let r = s.time_course(None, &TimeCourseRequest { variable_values: vv("k2", 0.5), ..tc(&["S1"]) }, &no).unwrap();
    assert!((last(&r)[1] - 10.0).abs() < 1e-3);
    let r = s.time_course(None, &TimeCourseRequest { variable_values: vv("init([X0])", 4.0), ..tc(&["S1"]) }, &no).unwrap();
    assert!((last(&r)[1] - 10.0 * (1.0 - (-10f64).exp())).abs() < 1e-3);
    let r = s.time_course(None, &TimeCourseRequest { parameter_scan_options: scan("init([S1])", 25.0), ..tc(&["S1"]) }, &no).unwrap();
    assert!((r.rows[0][1] - 25.0).abs() < 1e-9);
    // a slider moved back to default must not stay applied (dirty_init reload)
    let r = s.time_course(None, &tc(&["S1"]), &no).unwrap();
    assert_eq!(r.rows[0][1], 0.0);
    for k in [0.1, 0.2, 0.3, 0.4, 0.5] {
        let p = TimeCourseRequest { end_time: 200.0, number_of_points: 11, parameter_scan_options: scan("k2", k), ..tc(&["S1"]) };
        assert!((last(&s.time_course(None, &p, &no).unwrap())[1] - 5.0 / k).abs() < 1e-2);
    }
    // reset off continues from the last state
    let a = s.time_course(None, &TimeCourseRequest { end_time: 5.0, number_of_points: 6, ..tc(&["S1"]) }, &no).unwrap();
    let b = s.time_course(None, &TimeCourseRequest { end_time: 5.0, number_of_points: 6, reset_initial_conditions: false, ..tc(&["S1"]) }, &no).unwrap();
    assert!((b.rows[0][1] - last(&a)[1]).abs() < 1e-9);

    let ss = s.steady_state(None, &SteadyStateRequest::default()).unwrap();
    assert_eq!(ss.concentrations.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["S1", "X0"]);
    assert!((ss.concentrations[0].value - 25.0).abs() < 1e-6);
    let f = &ss.flux_control;
    let (j, c) = (f.rows.iter().position(|x| x == "J2").unwrap(), f.columns.iter().position(|x| x == "J1").unwrap());
    assert!((f.values[j][c] - 1.0).abs() < 1e-4); // J1 controls all flux in this chain
    assert!((ss.eigen_values[0].0 + 0.2).abs() < 1e-6);
    assert_eq!((ss.jacobian.rows.clone(), ss.jacobian.columns.clone(), ss.jacobian.values.clone()), (vec!["S1".into()], vec!["S1".into()], vec![vec![-0.2]]));
    let cc = &ss.concentration_control;
    assert!(cc.rows == ["S1"] && cc.columns == ["J1", "J2"] && (cc.values[0][0] - 1.0).abs() < 1e-4 && (cc.values[0][1] + 1.0).abs() < 1e-4);
    let el = &ss.elasticities;
    assert!(el.rows == ["J1", "J2"] && el.columns == ["S1"] && (el.values[1][0] - 1.0).abs() < 1e-6);
    let ss = s.steady_state(None, &SteadyStateRequest { variable_values: vv("k1", 1.0), parameter_scan_options: scan("k2", 0.5), ..Default::default() }).unwrap();
    assert!((ss.concentrations[0].value - 20.0).abs() < 1e-6);
}

/// Sliders send parameters and init(...) values together; an init value set after a parameter
/// must not reset that parameter (the init value makes roadrunner reset the model).
#[test]
fn init_value_keeps_parameters_set_with_it() {
    let mut s = Session::new();
    let values: Values = vec![("k2".into(), 0.5), ("init([X0])".into(), 20.0)];
    let r = s.time_course(Some(ANT), &TimeCourseRequest { variable_values: values, ..tc(&["S1"]) }, &NO).unwrap();
    // S1 -> k1*X0/k2 = 0.5*20/0.5 = 20 (50 if k2 were dropped)
    assert!((last(&r)[1] - 20.0).abs() < 0.1, "{:?}", last(&r));
}

#[test]
fn rules_events_compartment() {
    let mut s = Session::new();
    let m = s.load_model(Some(RULES)).unwrap();
    let mut p: Vec<_> = m.parameters.iter().map(|x| x.0.as_str()).collect();
    p.sort();
    assert_eq!(p, ["k1", "k2", "p"]);
    assert!(m.rate_rules == ["p"] && m.assignment_rules == ["A"] && m.rule_species == ["S3"], "{m:?}");
    let r = s.time_course(None, &TimeCourseRequest { end_time: 10.0, number_of_points: 11, ..tc(&["time", "S1", "S1'", "S3", "A", "p", "J1"]) }, &NO).unwrap();
    let l = last(&r);
    let (s1, ds1, s3, p_, j1) = (l[1], l[2], l[3], l[5], l[6]);
    let exact = 10.0 * (-0.25f64 * 5.0).exp() * (-0.005f64 * 5.0).exp(); // event at t=5 drops k1 to 0.01
    assert!((s1 - exact).abs() < 1e-3 && (ds1 + 0.01 * s1 / 2.0).abs() < 1e-6, "{l:?}");
    assert!((s3 - 2.0 * s1).abs() < 1e-9 && (p_ - 2.0).abs() < 1e-6 && (j1 - 0.01 * s1).abs() < 1e-9, "{l:?}");
    let e = s.time_course(None, &TimeCourseRequest { variable_values: vv("A", 1.0), ..tc(&["S1"]) }, &NO).unwrap_err();
    assert_eq!(e.to_string(), "ValueError: 'A' is set by an assignment rule; change the rule or its inputs instead.");
}

#[test]
fn gillespie() {
    let mut s = Session::new();
    let sto = |n, seed| TimeCourseRequest { end_time: 40.0, number_of_points: 9, stochastic: Some(Stochastic { replicates: n, seed }), ..tc(&["time", "S1", "S2", "J1"]) };
    let g1 = s.time_course(Some(SSA), &sto(1, 1), &NO).unwrap();
    assert_eq!(g1.rows, s.time_course(None, &sto(1, 1), &NO).unwrap().rows, "same seed must reproduce");
    assert_eq!(g1.column_names, ["time", "S1", "S2", "J1"]);
    assert_eq!(g1.rows[0][1..3], [40.0, 0.0]);
    assert!(g1.rows.iter().all(|r| r[1].fract() == 0.0 && r[1] + r[2] == 40.0));
    assert_ne!(g1.rows, s.time_course(None, &sto(1, 2), &NO).unwrap().rows, "other seed, other path");
    let g = s.time_course(None, &sto(200, 1), &NO).unwrap();
    assert_eq!(g.column_names, ["time", "S1", "S2", "J1", "S1 + sd", "S2 + sd", "S1 - sd", "S2 - sd"]);
    assert_eq!((g.replicates, g.cancelled), (Some(200), Some(false)));
    for row in &g.rows {
        let (ode, sd, t) = (40.0 * (-0.1 * row[0]).exp(), row[4] - row[1], row[0]);
        assert!((row[1] - ode).abs() < 4.0 * (40.0f64 * 0.25 / 200.0).sqrt() + 1e-9, "{row:?}");
        assert!((sd - (40.0 * (-0.1 * t).exp() * (1.0 - (-0.1 * t).exp())).sqrt()).abs() < 1.0, "{row:?}");
        assert!((row[6] - (row[1] - sd)).abs() < 1e-9);
    }
    let e = s.time_course(None, &TimeCourseRequest { reset_initial_conditions: false, ..sto(2, 1) }, &NO).unwrap_err();
    assert!(e.message.contains("Reset initial conditions"), "{e}");
    assert_eq!(s.time_course(None, &sto(0, 1), &NO).unwrap_err().to_string(), "ValueError: Replicates must be at least 1.");
    // no upper cap: past the old 1000, keeping only the asked-for traces
    let many = hwacha_engine::gillespie_with_progress(SSA, &sto(5000, 1), 3, false, &NO, &|_, _| {}).unwrap();
    assert_eq!((many.replicates, many.runs.len()), (Some(5000), 3));
    // cancel: before the first replicate -> error; from another thread mid-run -> partial result
    let yes = AtomicBool::new(true);
    assert_eq!(s.time_course(None, &sto(5, 1), &yes).unwrap_err().to_string(), "RuntimeError: Cancelled before the first replicate finished.");
    let flag = std::sync::Arc::new(AtomicBool::new(false));
    let f2 = flag.clone();
    let big = "J1: S1 -> S2; k1*S1; k1 = 0.1; S1 = 100000; S2 = 0"; // ~1e5 firings per replicate: 1000 take seconds
    let t = std::thread::spawn(move || hwacha_engine::gillespie(big, &sto(1000, 1), &f2));
    std::thread::sleep(std::time::Duration::from_millis(100));
    flag.store(true, std::sync::atomic::Ordering::Relaxed);
    let g = t.join().unwrap().unwrap();
    assert!(g.cancelled == Some(true) && g.replicates.unwrap() < 1000, "{:?}", g.replicates);
}

/// #29: individual runs come back (first `traces` of them), their mean is the reported mean, a seed
/// repeats them; with event times each run has a row per firing (S1: 40 -> 0 is 40 firings, plus the start and end rows).
#[test]
fn gillespie_runs_kept() {
    let p = TimeCourseRequest { end_time: 200.0, number_of_points: 9, stochastic: Some(Stochastic { replicates: 6, seed: 3 }), ..tc(&["S1", "S2"]) };
    let go = |traces, ev| gillespie_with_progress(SSA, &p, traces, ev, &NO, &|_, _| {}).unwrap();
    assert!(hwacha_engine::gillespie(SSA, &p, &NO).unwrap().runs.is_empty());
    let g = go(10, false);
    assert_eq!(g.runs.len(), 6);
    assert!(g.runs.iter().all(|r| r.len() == 9 && r[0].len() == 3));
    for (i, row) in g.rows.iter().enumerate() {
        for c in 0..3 {
            let m = g.runs.iter().map(|r| r[i][c]).sum::<f64>() / 6.0;
            assert!((row[c] - m).abs() < 1e-9, "row {i} col {c}: {} vs {m}", row[c]);
        }
    }
    assert_eq!(g.runs, go(10, false).runs, "same seed, same runs");
    assert_eq!(go(2, false).runs, g.runs[..2]);
    let e = go(2, true);
    assert_eq!(e.rows, g.rows, "the mean stays on the grid");
    for r in &e.runs {
        assert_eq!((r.len(), r[0][1], r.last().unwrap()[1]), (42, 40.0, 0.0), "start, a row per firing, end");
        assert!(r.windows(2).all(|w| w[1][0] > w[0][0]) && r.last().unwrap()[0] == 200.0);
    }
    assert_eq!(e.runs, go(2, true).runs);
    // species come back as amounts (molecules): concentration 10 in volume 2 is 20
    let vol = "compartment C = 2; species S1 in C; J1: S1 -> ; k*S1; k = 0.1; S1 = 10";
    assert_eq!(hwacha_engine::gillespie(vol, &TimeCourseRequest { stochastic: Some(Stochastic::default()), ..tc(&["S1"]) }, &NO).unwrap().rows[0][1], 20.0);
}

/// A run used to hang: J3's k3*S2*S2 stays positive at S2 = 1, so S2 went -1, -3, ... and the
/// propensity grew until time stopped moving. Amounts stay >= 0 now, and a real blow-up stops with a message.
#[test]
fn gillespie_no_hang() {
    let m = "J0: S2 -> S1+S2; k0*S2; J1: S0 -> S2+S0; k1*S0; J2: S1 -> S2+S2; k2*S1;
J3: S2 + S2 -> S0; k3*S2*S2; J4: S0 + S1 -> S1; k4*S0*S1; J5: S2 + S1 -> S1; k5*S2*S1;
k0 = 21.687531065174966; k1 = 216.94299320358684; k2 = 9.039435011673994;
k3 = 38.895226144954194; k4 = 5.154621647781178; k5 = 43.47092825312671; S0 = 1.0; S1 = 5.0; S2 = 9.0";
    let p = |n| TimeCourseRequest { end_time: 20.0, number_of_points: 201, stochastic: Some(Stochastic { replicates: n, seed: 1 }), ..tc(&["S0", "S1", "S2"]) };
    let g = hwacha_engine::gillespie(m, &p(8), &NO).unwrap();
    assert!(g.rows.iter().all(|r| r[1..4].iter().all(|&v| v >= 0.0)), "amounts never negative");
    let boom = "J1: S -> S + S; k*S; k = 50; S = 10"; // 10 e^(50 t): unbounded
    let e = hwacha_engine::gillespie(boom, &TimeCourseRequest { selection_list: vec!["S".into()], ..p(1) }, &NO).unwrap_err();
    assert!(e.message.contains("without bound"), "{e}");
}

#[test]
fn registry_and_ctx() {
    let reg = Registry::new(vec![hwacha_engine::handlers()]);
    let ctx = Ctx::for_source(ANT).unwrap();
    assert_eq!(reg.call("core.ping", &ctx, &json!({"x": 1})).unwrap()["echo"], json!({"x": 1}));
    assert_eq!(reg.call("model.info", &ctx, &json!(null)).unwrap()["reactions"], json!(["J1", "J2"]));
    assert_eq!(reg.call("nope", &ctx, &json!(null)).unwrap_err().to_string(), "KeyError: \"Unknown request type 'nope'\"");
    assert!(Session::new().time_course(Some("this is not antimony ->"), &tc(&["S1"]), &NO).is_err());
    let empty = Ctx::new(Default::default(), |_| {}, Default::default());
    assert_eq!(reg.call("model.info", &empty, &json!(null)).unwrap_err().to_string(), "RuntimeError: No model loaded.");
    // Job: a handler on its own thread, progress through a channel
    fn slow(ctx: &Ctx, _: &serde_json::Value) -> Result<serde_json::Value, Error> {
        ctx.progress(json!({"step": 1}));
        while !ctx.cancelled() { std::thread::yield_now(); }
        Ok(json!({"cancelled": true}))
    }
    let reg = std::sync::Arc::new(Registry::new(vec![hwacha_engine::handlers(), vec![("test.slow", slow)]]));
    let job = Job::spawn(reg, "test.slow".into(), Default::default(), json!({}));
    assert_eq!(job.progress.recv().unwrap(), json!({"step": 1}));
    job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(job.join().unwrap(), json!({"cancelled": true}));
}

#[test]
#[should_panic(expected = "duplicate handler core.ping")]
fn duplicate_handler_panics() {
    Registry::new(vec![hwacha_engine::handlers(), hwacha_engine::handlers()]);
}

/// A changed parameter reaches the initial values assigned from it (`S1 = 2*p`), as editing the text does, in every
/// kind of run; values set on states directly (a species, a rate-rule target) stay.
#[test]
fn initial_assignments_follow_changed_parameters() {
    const M: &str = "J1: S1 -> S2; k*S1; k = 0.1; S1 = 2*p; S2 = 0; p = 5; z' = 0; z = 1";
    let at0 = |values: &[(&str, f64)], stochastic: bool| {
        let r = TimeCourseRequest { start_time: 0.0, end_time: 1.0, number_of_points: 2, selection_list: vec!["S1".into(), "z".into()],
            variable_values: values.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
            stochastic: stochastic.then(Default::default), ..Default::default() };
        Session::new().time_course(Some(M), &r, &AtomicBool::new(false)).unwrap().rows[0][1..3].to_vec()
    };
    for stochastic in [false, true] {
        assert_eq!(at0(&[("p", 10.0)], stochastic), [20.0, 1.0], "stochastic: {stochastic}");
        assert_eq!(at0(&[("p", 10.0), ("S1", 7.0), ("z", 3.0)], stochastic), [7.0, 3.0], "stochastic: {stochastic}");
        assert_eq!(at0(&[("p", 10.0), ("init([S1])", 6.0)], stochastic), [6.0, 1.0], "stochastic: {stochastic}");
    }
    let ss = |values: Vec<(String, f64)>| Session::new().steady_state(Some("J: A -> B; A - B; A = 2*p; B = 0; p = 5"),
        &SteadyStateRequest { variable_values: values, ..Default::default() }).unwrap().concentrations[0].value;
    assert!((ss(vec![("p".into(), 10.0)]) - 10.0).abs() < 1e-9, "the conserved total follows p");
}

/// The engine draws a reversed or non-finite time range as one flat point, or never returns.
#[test]
fn gillespie_refuses_an_empty_time_range() {
    for (a, b) in [(5.0, 5.0), (5.0, 1.0), (0.0, f64::NAN), (0.0, f64::INFINITY)] {
        let r = TimeCourseRequest { start_time: a, end_time: b, number_of_points: 2, selection_list: vec!["S".into()],
            stochastic: Some(Default::default()), ..Default::default() };
        let e = Session::new().time_course(Some("S -> ; k*S; k = 1; S = 10"), &r, &AtomicBool::new(false)).unwrap_err();
        assert!(e.to_string().contains("end > start"), "{a}..{b}: {e}");
    }
}

/// Runs that set the same initial values again skip the model reload; the numbers stay those of a new session, also
/// when a species with an initial assignment, a parameter or another init value comes and goes.
#[test]
fn repeated_init_values_match_a_new_session() {
    const M: &str = "compartment C = 2; species A in C, B in C, $X in C; J1: X -> A; k*X*C; J2: A -> B; k*A*C; k = 0.3; X = 4; A = 2*p; B = A; p = 5; E: at time > 3: k = 1";
    let mut s = Session::new();
    s.model(Some(M)).unwrap();
    for values in [&[("init([X])", 1.0)][..], &[("init([X])", 2.0)], &[("init([X])", 2.0), ("p", 3.0)], &[("init([X])", 3.0), ("init([A])", 7.0)],
                   &[("init([A])", 8.0), ("init([X])", 3.0)], &[("init([X])", 3.0)], &[("k", 0.5)], &[("init([X])", 5.0), ("C", 4.0)], &[("init([X])", 5.0)], &[]] {
        let r = TimeCourseRequest { variable_values: values.iter().map(|(k, v)| (k.to_string(), *v)).collect(), ..tc(&["A", "B", "X", "k"]) };
        let fresh = Session::new().time_course(Some(M), &r, &NO).unwrap().rows;
        assert_eq!(s.time_course(None, &r, &NO).unwrap().rows, fresh, "{values:?}");
    }
}

/// Loading the same text again is a new load: the listed values are the model's, not those the last run ended with.
#[test]
fn a_load_of_the_same_text_is_fresh() {
    let src = "J: A -> ; k*A; A = 10; k = 1";
    let mut s = Session::default();
    let first = s.load_model(Some(src)).unwrap().floating_species;
    s.time_course(None, &TimeCourseRequest { end_time: 5.0, number_of_points: 11, selection_list: vec!["A".into()], ..Default::default() }, &Default::default()).unwrap();
    assert_eq!(s.load_model(Some(src)).unwrap().floating_species, first);
}

#[test]
fn time_unit_is_the_declared_one() {
    let unit = |line: &str| Session::new().load_model(Some(&format!("{line}\nS1 -> S2; k*S1\nk = 0.1; S1 = 10; S2 = 0\n"))).unwrap().time_unit;
    assert_eq!(unit(""), None);
    assert_eq!(unit("unit time_unit = second;").as_deref(), Some("s"));
    assert_eq!(unit("unit time_unit = 60 second;").as_deref(), Some("min"));
    assert_eq!(unit("unit time_unit = 86400 second;").as_deref(), Some("days"));
    assert_eq!(unit("unit time_unit = 90 second;").as_deref(), Some("90 s"));
    assert_eq!(unit("unit substance = 1e-9 mole;"), None);
}

#[test]
fn steady_state_after_events_and_far_from_the_start() {
    let example = |f: &str| std::fs::read_to_string(format!("{}/../app/assets/examples/{f}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let steady = |src: &str| Session::new().steady_state(Some(src), &Default::default());
    // Newton fails from the initial state; the model settles by t = 1000
    let big = steady(&example("example-big-model.ant")).unwrap();
    assert!(big.value < 1e-9 && big.notes == ["No control coefficients. MCA: singular Jacobian."], "{} {:?}", big.value, big.notes);
    assert!((big.concentrations.iter().find(|c| c.name == "S45").unwrap().value - 97.931199).abs() < 1e-4);
    // events at t = 40 and 80, then S1* = v1/k3 and P* from d[S1]/dt = 0
    let tau = steady(&example("tau-doyle-integral-controller.txt")).unwrap();
    let s1 = 0.3 / 0.23;
    let p = 0.1 * 20.0 / ((0.3 + 0.23) * s1) - 1.0;
    for (name, want) in [("S1", s1), ("P", p)] {
        let got = tau.concentrations.iter().find(|c| c.name == name).unwrap().value;
        assert!((got - want).abs() < 1e-6, "{name}: {got} {want}");
    }
    assert!(tau.notes[0].contains("settled into by t = 1e6") && tau.flux_control.rows.is_empty() && tau.eigen_values.iter().all(|e| e.0 < 0.0));
    // each try starts from the model's own parameters: k doubles once
    let once = steady("-> S; k; S -> ; S; k = 1; S = 0; at time > 5: k = 2*k").unwrap();
    assert!((once.concentrations[0].value - 2.0).abs() < 1e-6, "{:?}", once.concentrations);
    // S31 is only made: no steady state, and the message names it
    let e = steady(&example("BIOMD0000000833.ant")).unwrap_err().message;
    assert!(e.contains("No steady state") && e.contains("S31"), "{e}");
    for never in ["-> S; 1 + sin(time)\nS -> ; S\nS = 0", "-> S; 1\nS = 0; at time > 5: S = 0"] {
        assert!(steady(never).unwrap_err().message.contains("No steady state"), "{never}");
    }
    // a dose that washes out, and a decay: the state settles at 0
    for zero in ["S -> ; k*S; k = 0.5; S = 0; at time > 5: S = 10", "x = 1; x' = -x", "A -> B; k*A; B -> ; k*B; k = 0.5; A = 10; B = 0; at time > 5: A = A + 10"] {
        let s = steady(zero).unwrap();
        assert!(!s.concentrations.is_empty() && s.concentrations.iter().all(|c| c.value.abs() < 1e-9), "{zero}: {:?}", s.concentrations);
    }
    // too slow to have settled, and far below 1
    assert!(steady("S -> ; k*S; k = 1e-7; S = 1e-9; at time > 5: k = 1e-7").unwrap_err().message.contains("No steady state"));
    // only rate rules: an oscillator has none, a decay to 2 has one
    assert!(steady("x = 1; y = 0; x' = y; y' = -x").unwrap_err().message.contains("No steady state"));
    let decay = steady("x = 1; x' = 2 - x").unwrap();
    assert!(decay.concentrations.len() == 1 && (decay.concentrations[0].value - 2.0).abs() < 1e-6, "{:?}", decay.concentrations);
    // the solver lands on X = 0, which the model leaves
    let logistic = steady("X -> 2 X; X*(1 - X); X = 0.1").unwrap();
    let unstable = logistic.notes.iter().any(|n| n.contains("unstable"));
    assert_eq!(unstable, logistic.concentrations[0].value.abs() < 0.5, "{logistic:?}");
    assert!(steady("A -> B; k*A - k*B; k = 1; A = 3; B = 0").unwrap().notes.iter().all(|n| !n.contains("unstable")));
}

#[test]
fn concentration_unit_is_the_declared_one() {
    let unit = |line: &str| Session::new().load_model(Some(&format!("{line}\nS1 -> S2; k*S1\nk = 0.1; S1 = 10; S2 = 0\n"))).unwrap().concentration_unit;
    assert_eq!(unit("unit substance = 1e-3 mole;"), None);
    assert_eq!(unit("unit substance = 1e-3 mole; unit volume = litre;").as_deref(), Some("mM"));
    assert_eq!(unit("unit substance = 1e-9 mole; unit volume = 1e-3 litre;").as_deref(), Some("nmol/ml"));
    assert_eq!(unit("unit substance = item; unit volume = 1e-3 litre;").as_deref(), Some("items/ml"));
}
