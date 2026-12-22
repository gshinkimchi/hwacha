use hwacha_engine::serde_json::{json, Value};
use hwacha_engine::{Ctx, Session};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

fn call(src: &str, p: Value) -> Result<Value, String> {
    let ctx = Ctx::for_source(src).map_err(|e| e.to_string())?;
    let (_, h) = hwacha_bifurcation::handlers()[0];
    h(&ctx, &p).map_err(|e| e.to_string())
}

fn specials<'a>(r: &'a Value, kind: &str) -> Vec<&'a Value> {
    r["special"].as_array().unwrap().iter().filter(|s| s["kind"] == kind).collect()
}

fn close(got: f64, want: f64, tol: f64, what: &str) {
    assert!((got - want).abs() <= tol, "{what}: got {got}, expected {want} (tolerance {tol:e})");
}

/// du/dt = k + u − u³ written as a reaction: an S-shaped, bistable curve with folds at
/// k = ±2/(3√3), u = ∓1/√3, fold coefficient a = ½ F_uu = −3u.
pub const CUBIC: &str = "J1: -> x; k + x - x^3\nk = 0; x = 1.5\n";

#[test]
fn bistable_folds_at_closed_form() {
    let r = call(CUBIC, json!({"parameter": "k", "min": -1, "max": 1})).unwrap();
    let folds = specials(&r, "fold");
    assert_eq!(folds.len(), 2, "two folds: {:#}", r["special"]);
    let kf = 2.0 / (3.0 * 3f64.sqrt());
    for f in folds {
        let (k, u) = (f["p"].as_f64().unwrap(), f["u"][0].as_f64().unwrap());
        close(k.abs(), kf, 1e-8, "fold location |k|");
        close(u, -k.signum() / 3f64.sqrt(), 1e-6, "fold state");
        close(f["a"].as_f64().unwrap(), -3.0 * u, 1e-3, "fold coefficient a");
        assert_eq!(f["cuspSuspected"], false);
        assert_eq!(f["label"], "LP");
    }
    // the middle branch between the folds is unstable, the outer ones stable
    for b in r["branches"].as_array().unwrap() {
        for p in b["points"].as_array().unwrap() {
            let u = p["u"][0].as_f64().unwrap();
            if u.abs() < 0.5 { assert_eq!(p["stable"], false, "{p}") } else if u.abs() > 0.65 { assert_eq!(p["stable"], true, "{p}") }
        }
    }
    assert_eq!(r["bifurcata"]["schema"], "bifurcata/1");
    assert_eq!(r["cancelled"], false);
}

/// Brusselator, a = 1: supercritical Hopf at b = 1 + a² = 2, ω = a, l1 = −1/2 (Kuznetsov).
pub const BRUSSELATOR: &str = "J0: -> X; a\nJ1: X -> Y; b*X\nJ2: X -> ; X\nJ3: 2X + Y -> 3X; X^2*Y\na = 1; b = 1; X = 1; Y = 1\n";

#[test]
fn brusselator_hopf() {
    let r = call(BRUSSELATOR, json!({"parameter": "b", "min": 0.5, "max": 3})).unwrap();
    let h = specials(&r, "hopf");
    assert_eq!(h.len(), 1, "{:#}", r["special"]);
    let h = h[0];
    close(h["p"].as_f64().unwrap(), 2.0, 1e-7, "Hopf b");
    close(h["omega"].as_f64().unwrap(), 1.0, 1e-6, "omega");
    close(h["l1"].as_f64().unwrap(), -0.5, 1e-4, "l1 (Kuznetsov)");
    close(h["l1MatCont"].as_f64().unwrap(), -0.5, 1e-4, "l1 MatCont = l1*omega");
    assert_eq!(h["classification"], "supercritical");
    assert_eq!(r["species"], json!(["X", "Y"]));
    close(h["u"][1].as_f64().unwrap(), 2.0, 1e-6, "Y = b/a at the Hopf");
}

/// A ⇌ B conserves A + B = 1: unreduced, every point would be singular. B = k1/(k1+k2).
#[test]
fn conserved_moiety_reduced_and_rebuilt() {
    let src = "J1: A -> B; k1*A\nJ2: B -> A; k2*B\nA = 1; B = 0; k1 = 1; k2 = 1\n";
    let r = call(src, json!({"parameter": "k1", "min": 0.2, "max": 3})).unwrap();
    assert_eq!(r["species"], json!(["A", "B"]));
    assert_eq!(r["bifurcata"]["model"]["independentCount"], 1, "one independent species");
    let mut n = 0;
    for b in r["branches"].as_array().unwrap() {
        assert_eq!(b["stop"], "parameterBound", "{b:#}");
        for p in b["points"].as_array().unwrap() {
            let (k1, a, bb) = (p["p"].as_f64().unwrap(), p["u"][0].as_f64().unwrap(), p["u"][1].as_f64().unwrap());
            close(a + bb, 1.0, 1e-9, "A + B");
            close(bb, k1 / (k1 + 1.0), 1e-8, "B");
            close(p["eig"][0][0].as_f64().unwrap(), -(k1 + 1.0), 1e-5, "eigenvalue −(k1+k2)");
            n += 1;
        }
    }
    assert!(n > 20);
    assert!(r["special"].as_array().unwrap().is_empty());
}

#[test]
fn cancel_returns_partial() {
    let mut s = Session::new();
    s.model(Some(BRUSSELATOR)).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (frames, points) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (c, f, pts) = (cancel.clone(), frames.clone(), points.clone());
    let ctx = Ctx::new(Arc::new(Mutex::new(s)), move |v| {
        pts.fetch_add(v["points"].as_array().unwrap().len(), Ordering::Relaxed);
        if f.fetch_add(1, Ordering::Relaxed) == 9 { c.store(true, Ordering::Relaxed) }
    }, cancel);
    let (_, h) = hwacha_bifurcation::handlers()[0];
    let r = h(&ctx, &json!({"parameter": "b", "min": 0.5, "max": 3})).unwrap();
    assert_eq!(r["cancelled"], true);
    let b = r["branches"].as_array().unwrap();
    assert_eq!(b.len(), 1, "the second direction never starts");
    assert_eq!(b[0]["stop"], "userAborted");
    assert_eq!(b[0]["points"].as_array().unwrap().len(), 10);
    assert_eq!(points.load(Ordering::Relaxed), 10, "every point was streamed once");
    assert_eq!(r["bifurcata"]["branches"][0]["terminationReason"], "userAborted");
}

#[test]
fn errors_are_honest() {
    let e = |src: &str, p: Value| call(src, p).unwrap_err();
    let p = json!({"parameter": "k", "min": 0, "max": 2});
    assert!(e(CUBIC, json!({"parameter": "nope", "min": 0, "max": 1})).contains("no parameter 'nope'"));
    assert!(e("J1: -> x; k - x\nk = 1\nq := 2*k\nx = 0\n", json!({"parameter": "q", "min": 0, "max": 3})).contains("assignment rule"));
    assert!(e("k = 1\n", p.clone()).contains("no floating species"));
    assert!(e("J1: -> x; k\nk = 1; x = 0\n", p.clone()).contains("No steady state found"), "{}", e("J1: -> x; k\nk = 1; x = 0\n", p.clone()));
    // x' and y' conserve x + y, but no reaction says so
    let hidden = e("x' = -k*x + y\ny' = k*x - y\nk = 1; x = 1; y = 1\n", json!({"parameter": "k", "min": 0.5, "max": 2}));
    assert!(hidden.contains("singular") && hidden.contains("conserve"), "{hidden}");
    assert!(e(CUBIC, json!({"parameter": "k", "min": 1, "max": 2})).contains("outside the range"));
    assert!(e(CUBIC, json!({"parameter": "k", "min": 2, "max": 1})).contains("range is empty"));
}

#[test]
fn branch_switching_at_transcritical() {
    // du/dt = k u − u²: BP at k = 0 where u = 0 and u = k cross
    let src = "J1: -> u; k*u - u^2\nk = -1; u = 0\n";
    let r = call(src, json!({"parameter": "k", "min": -1, "max": 1, "switch": true})).unwrap();
    let bp = specials(&r, "branchPoint");
    assert!(!bp.is_empty(), "{:#}", r["special"]);
    close(bp[0]["p"].as_f64().unwrap(), 0.0, 1e-7, "BP at k = 0");
    let kids: Vec<&Value> = r["branches"].as_array().unwrap().iter().filter(|b| !b["parentId"].is_null()).collect();
    assert!(!kids.is_empty(), "switched: {}", r["switchFailures"]);
    for p in kids.iter().flat_map(|b| b["points"].as_array().unwrap()) {
        close(p["u"][0].as_f64().unwrap(), p["p"].as_f64().unwrap(), 1e-7, "the switched branch is u = k");
    }
}

#[test]
#[ignore]
fn dump_for_cli_crosscheck() {
    for (src, p, f) in [(BRUSSELATOR, json!({"parameter": "b", "min": 0.5, "max": 3}), "bruss"), (CUBIC, json!({"parameter": "k", "min": -1, "max": 1}), "cubic")] {
        let r = call(src, p).unwrap();
        std::fs::write(format!("{}/{f}.hwacha.json", std::env::var("XCHECK").unwrap()), r["bifurcata"].to_string()).unwrap();
    }
}

#[test]
fn setup_lists_parameters_and_block() {
    let src = "/*\n[bifurcation]\nparameter: k\nmin: -1\nmax: 1\n*/\nJ1: -> x; k + x - x^3\nk = 0.5; x = 1.5\nq := 2*k\n";
    let ctx = Ctx::for_source(src).unwrap();
    let (_, h) = hwacha_bifurcation::handlers()[1];
    let r = h(&ctx, &json!({})).unwrap();
    assert_eq!(r["parameters"], json!([{"id": "k", "value": 0.5}]), "q is set by a rule: not offered");
    assert_eq!(r["species"], json!(["x"]));
    assert_eq!(r["block"], json!({"parameter": "k", "range": [-1.0, 1.0]}));
}

/// A boundary species is a parameter to continuation: offered by setup and varied by run.
#[test]
fn boundary_species_as_parameter() {
    let src = "J1: $Xo -> x; Xo + x - x^3\nXo = 0; x = 1.5\n";
    let ctx = Ctx::for_source(src).unwrap();
    let (_, h) = hwacha_bifurcation::handlers()[1];
    assert_eq!(h(&ctx, &json!({})).unwrap()["parameters"], json!([{"id": "Xo", "value": 0.0}]));
    let r = call(src, json!({"parameter": "Xo", "min": -1, "max": 1})).unwrap();
    let folds = specials(&r, "fold");
    assert_eq!(folds.len(), 2, "{:#}", r["special"]);
    for f in folds { close(f["p"].as_f64().unwrap().abs(), 2.0 / (3.0 * 3f64.sqrt()), 1e-8, "fold |Xo|"); }
}

/// In a compartment of volume 2 a boundary species is varied by its concentration, as the model text and the species
/// axis give it: S = 2 X, from X = 4.
#[test]
fn boundary_species_parameter_is_a_concentration() {
    let src = "compartment C = 2; species S in C, $X in C; J1: X -> S; k1*X*C; J2: S -> ; k2*S*C; k1 = 1; k2 = 0.5; X = 4; S = 0";
    let (_, setup) = hwacha_bifurcation::handlers()[1];
    let s = setup(&Ctx::for_source(src).unwrap(), &json!({})).unwrap();
    assert!(s["parameters"].as_array().unwrap().contains(&json!({"id": "X", "value": 4.0})), "{s}");
    let r = call(src, json!({"parameter": "X", "min": 1, "max": 5})).unwrap();
    assert_eq!(r["start"], 4.0);
    for p in r["branches"].as_array().unwrap().iter().flat_map(|b| b["points"].as_array().unwrap()) {
        close(p["u"][0].as_f64().unwrap(), 2.0 * p["p"].as_f64().unwrap(), 1e-6, "S");
    }
}

/// A zero step repeated the start point up to maxPoints; a negative one swapped the directions.
#[test]
fn max_step_must_be_positive() {
    for s in [0.0, -1.0] {
        let e = call(CUBIC, json!({"parameter": "k", "min": -1, "max": 1, "maxStep": s})).unwrap_err();
        assert!(e.contains("maxStep must be positive"), "{e}");
    }
}
