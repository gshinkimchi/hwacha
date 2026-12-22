//! #41 acceptance table: edges, self-loops and feedback loops at the steady state.
use hwacha_engine::{interaction_map, InteractionRequest};

const MODEL: &str = "
S2 -> S1+S2; k0*S2;
S0 -> S2+S0; k1*S0;
S1 -> S2+S2; k2*S1;
S2 + S2 -> S0; k3*S2*S2;
S0 + S1 -> S1; k4*S0*S1;
S2 + S1 -> S1; k5*S2*S1;
k0 = 21.687531065174966; k1 = 216.94299320358684; k2 = 9.039435011673994;
k3 = 38.895226144954194; k4 = 5.154621647781178; k5 = 43.47092825312671;
S0 = 1.0; S1 = 5.0; S2 = 9.0;
";

#[test]
fn acceptance_table() {
    let m = interaction_map(MODEL, &InteractionRequest { orbit: Some((0.0, 10.0, 200)), ..Default::default() }, &Default::default()).unwrap();
    let edge = |s: &str, t: &str| m.edges.iter().find(|e| e.source == s && e.target == t);
    for (s, t, v) in [("S0", "S2", 216.9), ("S2", "S0", 310.0), ("S2", "S1", 21.7), ("S1", "S0", -64.6), ("S1", "S2", -155.2),
                      ("S0", "S0", -49.3), ("S1", "S1", -9.0), ("S2", "S2", -1035.7)] {
        let e = edge(s, t).unwrap_or_else(|| panic!("no edge {s} -> {t}"));
        assert!((e.value - v).abs() <= 0.005 * v.abs(), "{s} -> {t}: {} vs {v}", e.value);
        assert_eq!(e.sign, v.signum() as i8);
    }
    assert!(edge("S0", "S1").is_none());
    assert_eq!(m.edges.len(), 8);
    // S1 -> S2 = 2 k2 - k5 S2: J3 (+) and J6 (-)
    let c = &edge("S1", "S2").unwrap().contributing_reactions;
    assert!(c.iter().any(|c| c.sign == 1) && c.iter().any(|c| c.sign == -1), "{c:?}");
    let mut loops: Vec<(Vec<&str>, i8)> = m.loops.iter().map(|l| (l.species.iter().map(String::as_str).collect(), l.sign)).collect();
    loops.sort();
    // S0 <-> S2 (+), S2 -> S1 -> S2 (-), S2 -> S1 -> S0 -> S2 (-), each from its first species in the engine's order
    assert_eq!(loops, vec![(vec!["S2", "S0"], 1), (vec!["S2", "S1"], -1), (vec!["S2", "S1", "S0"], -1)]);
    assert!(m.jacobian.starts_with("reduced"), "{}", m.jacobian);
    assert!(m.edges.iter().all(|e| e.sign_constancy != "unchecked"));

    // a conserved moiety: the reduced Jacobian keeps one species, and says which one it left out
    let m = interaction_map("J1: S1 -> S2; k1*S1; J2: S2 -> S1; k2*S2; k1 = 1; k2 = 2; S1 = 10; S2 = 0", &Default::default(), &Default::default()).unwrap();
    assert_eq!(m.nodes.len(), 1);
    assert!(m.jacobian.contains("left out"), "{}", m.jacobian);
    assert!((m.edges[0].value + 3.0).abs() < 1e-9, "{:?}", m.edges); // d(S1')/dS1 with S2 = T - S1: -(k1 + k2)
}

/// An event on the orbit changes k; the map at the initial point still uses the model's own k.
#[test]
fn orbit_events_do_not_leak_into_the_point() {
    let m = "J1: S -> ; k*S; k = 1; S = 10; E: at time > 2: k = 5";
    let r = InteractionRequest { point: hwacha_engine::Point::Initial, orbit: Some((0.0, 5.0, 6)), ..Default::default() };
    let v = interaction_map(m, &r, &Default::default()).unwrap().edges[0].value;
    assert!((v + 1.0).abs() < 1e-9, "{v}");
}
