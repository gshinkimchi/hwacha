//! One test per rate-law finding code: a minimal model that raises it and one that does not.
//! Runs without the app: `cargo test -p hwacha-validation --test rules`. Codes are listed in docs/VALIDATION.md.
use hwacha_engine::{serde_json::{self, json, Value}, Ctx};
use hwacha_validation::ratelaws;
use std::path::Path;

const VALUES: &str = "S = 10; P = 0; Vmax = 2; Km = 0.5; K = 0.5; Vr = 1; Kp = 1; k = 0.1; A = 1; B = 1; C = 0; E = 1";

/// Codes raised on `reactions` (plus VALUES), structural pass, or both passes with `behavioural`.
/// `user` is the user law layer (a folder of law JSON files).
fn codes(reactions: &str, behavioural: bool, user: &Path) -> Vec<String> {
    let ctx = Ctx::for_source(&format!("{VALUES}\n{reactions}\n")).unwrap();
    let r = ratelaws::run_with(&ctx, &json!({"behavioural": behavioural}), user).unwrap();
    r["findings"].as_array().unwrap().iter().filter_map(|f| f["evidence"]["code"].as_str().map(String::from)).collect()
}

/// `raises` must raise `code`, `clean` must not, with `laws` added as user laws.
fn rule_with(code: &str, behavioural: bool, raises: &str, clean: &str, laws: &[Value]) {
    let d = std::env::temp_dir().join(format!("hwacha-rules-{code}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    for (i, l) in laws.iter().enumerate() { std::fs::write(d.join(format!("law{i}.json")), l.to_string()).unwrap(); }
    let (bad, good) = (codes(raises, behavioural, &d), codes(clean, behavioural, &d));
    std::fs::remove_dir_all(&d).ok();
    assert!(bad.iter().any(|c| c == code), "{code} not raised by {raises:?}: {bad:?}");
    assert!(!good.iter().any(|c| c == code), "{code} raised by clean {clean:?}: {good:?}");
}

fn rule(code: &str, behavioural: bool, raises: &str, clean: &str) { rule_with(code, behavioural, raises, clean, &[]) }

const MM: &str = "J1: S -> P; Vmax*S/(Km + S)";
const MA2: &str = "J1: A + B -> C; k*A*B";

// ---- structural pass (what the app runs)

#[test] fn s001_no_law_matches() { rule("S001", false, "J1: S -> P; k*exp(-S)*sin(S)", MM) }

#[test]
fn s002_ambiguous() {
    // a second copy of Michaelis-Menten under another id: both fit exactly, so nothing is chosen
    rule_with("S002", false, MM, "J1: S -> P; k*exp(-S)*sin(S)", &[mm()]);
    assert!(!codes(MM, false, Path::new("/nonexistent")).contains(&"S002".to_string()), "S002 without the copy");
}
#[test] fn s008_exponent() { rule("S008", false, "J1: S -> P; Vmax*S/(Km + S^2)", MM) }
#[test] fn s011_unconventional_name() { rule("S011", false, "J1: S -> P; Vmax*S/(K + S)", MM) }
#[test] fn s012_wrong_number() {
    rule("S012", false, "J1: S -> P; (Vmax*S/Km - Vr*P/Kp)/(2 + S/Km + P/Kp)", "J1: S -> P; (Vmax*S/Km - Vr*P/Kp)/(1 + S/Km + P/Kp)")
}
#[test] fn s014_undefined_symbol() {
    // a reaction id inside a rate law: valid SBML (the reaction's rate) but not a species, parameter or compartment
    rule("S014", false, &format!("{MM}\nJ2: P -> ; k*J1"), &format!("{MM}\nJ2: P -> ; k*P"))
}
#[test] fn s015_no_kinetic_law() { rule("S015", false, "J1: S -> P; ", MM) }
#[test] fn s016_unreadable() { rule("S016", false, "J1: S -> P; piecewise(k*S, time > 1, 0)", MM) }
#[test] fn s003_operator_substituted() { rule("S003", false, "J1: S -> P; Vmax*S/(Km - S)", MM) }
#[test] fn s004_operand_duplicated() { rule("S004", false, "J1: S -> P; Vmax*S/(Km + Km)", MM) }
#[test] fn s005_term_missing() { rule("S005", false, "J1: A + B -> C; k*A", MA2) }
#[test] fn s006_extra_term() { rule("S006", false, "J1: S -> P; Vmax*E*S/(Km + S)", MM) }
#[test] fn s007_transposed() { rule("S007", false, "J1: S -> P; Km*S/(Vmax + S)", MM) }
#[test] fn s010_regrouped() { rule("S010", false, "J1: S -> P; Vmax*S/(Km*S + S)", MM) }
#[test] fn s013_bad_annotation() { rule("S013", false, "# @ratelaw no_such_law\nJ1: S -> P; Vmax*S/(Km + S)", MM) }
#[test] fn s017_reactant_ignored() { rule("S017", false, "J1: A + B -> C; k*A", MA2) }

// ---- behavioural pass (engine only; the app does not turn it on)

#[test] fn d000_untestable_extra_symbol() { rule("D000", true, "J1: S -> P; Vmax*E*S/(Km + S)", MM) }
#[test] fn d001_cannot_evaluate() { rule("D001", true, "J1: S -> P; Vmax*S/(Km - S)", MM) }
#[test] fn d002_goes_negative() { rule("D002", true, "J1: S -> P; Vmax*S/(Km - S)", MM) }
#[test] fn d003_wrong_direction() { rule("D003", true, "J1: S -> P; Vmax*S/(Km - S)", MM) }
#[test] fn d004_wrong_limit() { rule("D004", true, "J1: S -> P; Vmax*S/(Km + Km)", MM) }
#[test] fn d005_wrong_value_at_point() { rule("D005", true, "J1: A + B -> C; k*A", MA2) }
#[test] fn d006_numerically_different() { rule("D006", true, "J1: S -> P; Vmax*S/(Km + Km)", MM) }

#[test]
fn d007_shape_claim() {
    // no built-in law makes a shape claim (sigmoidal, symmetric, homogeneous), so a user law does
    let sym = json!({"id": "sym_ma2", "name": "Symmetric bimolecular", "version": 1, "enabled": true, "expression": "k*A*B",
        "roles": {"A": {"kind": "species", "position": "substrate"}, "B": {"kind": "species", "position": "substrate"},
                  "k": {"kind": "parameter", "positive": true}},
        "applicability": {"reactants": "2"}, "invariants": [{"type": "symmetric", "vars": ["A", "B"]}]});
    rule_with("D007", true, "# @ratelaw sym_ma2\nJ1: A + B -> C; k*A*B^2", "# @ratelaw sym_ma2\nJ1: A + B -> C; k*A*B", &[sym]);
}
#[test] fn d008_form_only() {
    rule("D008", true, "# @ratelaw michaelis_menten_irrev\nJ1: S -> P; Vmax*S/Km/(1 + S/Km)", MM)
}

#[test]
fn d101_not_finite_at_start() {
    // S = 0 and Km = 0: 0/0 at the start. The clean model starts at S = 10, Km = 0.5.
    rule("D101", true, "S = 0; Km = 0\nJ1: S -> P; Vmax*S/(Km + S)", MM);
}

// ---- law files (R codes): one broken user law each, next to a good one

fn rejected(name: &str, text: &str) -> Vec<String> {
    let d = std::env::temp_dir().join(format!("hwacha-rules-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("law.json"), text).unwrap();
    let (_, rej) = ratelaws::load_registry(&d);
    std::fs::remove_dir_all(&d).ok();
    rej.iter().map(|r| r["code"].as_str().unwrap().to_string()).collect()
}

fn mm() -> Value {
    let mut l: Value = serde_json::from_str(include_str!("../ratelaws/michaelis_menten_irrev.json")).unwrap();
    l["id"] = json!("my_mm");
    l
}

fn law_rule(code: &str, edit: impl Fn(&mut Value)) {
    assert!(rejected(&format!("{code}-ok"), &mm().to_string()).is_empty(), "the unedited law must load");
    let mut l = mm();
    edit(&mut l);
    assert_eq!(rejected(code, &l.to_string()), [code], "{l}");
}

#[test] fn r001_not_json() { assert_eq!(rejected("R001", "{not json"), ["R001"]); }
#[test] fn r002_field_missing() { law_rule("R002", |l| { l.as_object_mut().unwrap().remove("expression"); }) }
#[test] fn r003_roles_empty() { law_rule("R003", |l| l["roles"] = json!({})) }
#[test] fn r005_expression_unparsable() { law_rule("R005", |l| l["expression"] = json!("Vm * S / (Km + S")) }
#[test] fn r006_symbol_without_role() { law_rule("R006", |l| l["expression"] = json!("Vm * S / (Km + S + Q)")) }
#[test] fn r007_role_unused() { law_rule("R007", |l| l["expression"] = json!("Vm * S / (1 + S)")) }
#[test] fn r009_invariant_names_non_role() { law_rule("R009", |l| l["invariants"][0]["point"] = json!({"X": "0"})) }
#[test] fn r010_invariant_unparsable() { law_rule("R010", |l| l["invariants"][4]["equals"] = json!("Vm/")) }
#[test] fn r011_unknown_invariant() { law_rule("R011", |l| l["invariants"][0]["type"] = json!("wobbly")) }
#[test] fn r012_sampling_non_role() { law_rule("R012", |l| l["sampling"]["X"] = json!({"scale": "log", "range": ["1", "2"], "n": 2})) }
#[test] fn r013_count_not_a_count() { law_rule("R013", |l| l["applicability"]["reactants"] = json!("one")) }
#[test] fn r015_fails_own_invariants() { law_rule("R015", |l| l["invariants"][4]["equals"] = json!("Vm/3")) }

/// A rate law written with the model's function definitions, as in most BioModels files, is checked as its body.
#[test]
fn functions_are_expanded() {
    let none = Path::new("/nonexistent");
    let f = "function half(x, K)\n  x/(K + x)\nend\nfunction rate(V, s, K)\n  V*half(s, K)\nend\nfunction ma(k1, x)\n  k1*x\nend";
    let plain = |r: &str| codes(r, true, none);
    assert_eq!(plain(&format!("{f}\nJ1: S -> P; ma(k, S)")), plain("J1: S -> P; k*S"));
    assert_eq!(plain(&format!("{f}\nJ1: S -> P; rate(Vmax, S, Km)")), plain("J1: S -> P; Vmax*(S/(Km + S))"));
    assert!(plain(&format!("{f}\nJ1: S -> P; rate(Vmax, P, Km)")).contains(&"S017".to_string()));
}
