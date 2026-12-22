//! Port of server/tests/test_validation.py: structural checks and the val.* collector.
use hwacha_engine::{serde_json::{json, Value}, Ctx, Registry, Session};
use std::sync::{Arc, Mutex};

const MODEL: &str = "
J1: S1 -> S2; k1*S1
J2: S2 -> ; k2*S2
J3: X -> S3; k3*S4
J4: Z -> W; kz*Z
J5: A -> B; -kn
S1=10; S2=0; S3=0; S4=0; X=1; Z=0; W=0; A=1; B=0
k1=0.1; k2=0.2; k3=1; kz=1; kn=1; kunused=5
";

#[test]
fn collector() {
    let reg = Registry::new(vec![hwacha_validation::handlers()]);
    let events = Arc::new(Mutex::new(vec![]));
    let mut s = Session::new();
    s.model(Some(MODEL)).unwrap();
    let ev = events.clone();
    let ctx = Ctx::new(Arc::new(Mutex::new(s)), move |d| ev.lock().unwrap().push(d), Arc::default());

    let r = reg.call("val.structure.run", &ctx, &json!({"timeEnd": 10})).unwrap();
    let place = |sev: &str, w: &str| r["findings"].as_array().unwrap().iter().any(|f| f["severity"] == sev && f["where"] == w);
    assert!(place("info", "species S1") && place("warning", "species S3") && place("warning", "species W"));
    assert!(place("warning", "reaction J4") && place("info", "parameter kunused") && !place("info", "parameter k1"));
    assert!(place("error", "species B") && r["verdict"] == "fail");

    let tools = reg.call("val.tools", &ctx, &json!({})).unwrap()["tools"].as_array().unwrap().clone();
    assert!(tools.iter().any(|t| t["id"] == "structure") && tools.iter().any(|t| t["id"] == "ratelaws"));
    let out = reg.call("val.runAll", &ctx, &json!({"tools": ["structure", "nope"]})).unwrap();
    let verdicts: Vec<&Value> = out["reports"].as_array().unwrap().iter().map(|x| &x["verdict"]).collect();
    assert_eq!(verdicts, [&json!("fail"), &json!("error")]);
    assert_eq!(events.lock().unwrap().last().unwrap(), &json!({"done": 2, "total": 2}));
    let every = reg.call("val.runAll", &ctx, &json!({})).unwrap()["reports"].as_array().unwrap().len();
    assert_eq!(every, tools.len());

    let data = json!({"time": [0, 1, 2, 3, 4, 5, 6, 7], "series": {"S1": [10, 9, 8.2, 7.4, 6.7, 6.1, 5.5, null]}, "sd": {"S1": vec![0.1; 8]}});
    let with = reg.call("val.runAll", &ctx, &json!({"data": data})).unwrap();
    for x in with["reports"].as_array().unwrap() {
        assert!(["pass", "fail", "inconclusive", "error"].contains(&x["verdict"].as_str().unwrap()), "{x}");
    }
}

fn call(name: &str, src: &str, p: Value) -> Value {
    hwacha_validation::handlers().into_iter().find(|h| h.0 == name).unwrap().1(&Ctx::for_source(src).unwrap(), &p).unwrap()
}

/// A model with rate rules only has no reaction rates, so none that are not finite.
#[test]
fn no_reactions_is_not_a_bad_rate() {
    let r = call("val.structure.run", "p' = 1 - p; p = 0", json!({}));
    assert_eq!(r["findings"], json!([]), "{r}");
}

/// One missing SD drops that point from the noise-level test, not the test.
#[test]
fn a_missing_sd_keeps_the_noise_test() {
    let t: Vec<f64> = (0..20).map(f64::from).collect();
    let y: Vec<f64> = t.iter().map(|t| 10.0 * (-0.1 * t).exp() + if t % 3.0 == 0.0 { 0.1 } else { -0.05 }).collect();
    let sd: Vec<Value> = (0..20).map(|i| if i == 3 { Value::Null } else { json!(0.001) }).collect();
    let r = call("val.modelmri.run", "J1: S -> ; k*S; S = 10; k = 0.1", json!({"data": {"time": t, "series": {"S": y}, "sd": {"S": sd}}}));
    let e = &r["findings"][0]["evidence"];
    assert!(e["chi2"]["dof"] == 19 && r["findings"][0]["message"].as_str().unwrap().contains("larger than the stated SD"), "{}", r["findings"][0]["message"]);
}

/// A conserved moiety has a zero eigenvalue; with fast rates its rounding noise passed 1e-12 and gave "stiff, ratio 1e16".
#[test]
fn a_conserved_moiety_is_not_stiff() {
    let m = "J1: A -> B; 1e6*A; J2: B -> C; 1.7e6*B; J3: C -> A; 2.3e6*C; J4: C -> D; 1e6*C; J5: D -> A; 1.7e6*D; A = 10; B = 1; C = 1; D = 0.3";
    let stiff = |m: &str| call("val.structure.run", m, json!({}))["findings"].to_string().contains("Stiff");
    assert!(!stiff(m) && stiff(&format!("{m}; J6: X -> ; X; X = 1")));
}

/// A reversible reaction also makes its reactants, and a species set by a rule is not constant.
#[test]
fn reversible_reactions_and_rule_species() {
    let messages = |src: &str| call("val.structure.run", src, json!({}))["findings"].as_array().unwrap().iter()
        .map(|f| f["message"].as_str().unwrap().to_string()).filter(|m| !m.contains("zero flux")).collect::<Vec<_>>();
    let rest = "k1 = 1; k2 = 1; A = 0; B = 0; C = 5";
    assert_eq!(messages(&format!("J1: A -> B; k1*A - k2*B; J2: B -> C; k1*B - k2*C; {rest}")), Vec::<String>::new());
    assert_eq!(messages(&format!("J1: $A -> B; k1*A - k2*B; J2: B -> C; k1*B - k2*C; {rest}")), Vec::<String>::new());
    // the same without the way back
    let m = messages(&format!("J1: A -> B; k1*A; J2: B -> C; k2*B; {rest}"));
    assert!(m.contains(&"Reaction J2 can never fire: a reactant is unreachable.".into()) && m.iter().any(|m| m.starts_with("C is produced but never")), "{m:?}");
    let m = messages(&format!("species T; T := A + C; J1: A -> C; k1*A - k2*C; J2: B -> A; k1*B - k2*A; {rest}"));
    assert_eq!(m, Vec::<String>::new());
    // looking for the way back leaves the boundary species as they were: there is a flux
    let r = call("val.structure.run", "J1: $X -> S; k*X; J2: S -> ; S; X = 5; S = 0; k = 1", json!({}));
    assert_eq!(r["findings"], json!([]), "{r}");
}
