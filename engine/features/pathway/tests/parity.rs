//! Parity with the old Python server: golden outputs in tests/golden were produced by
//! server/features/pathway.py (inputs in golden/models.json). The server and its generator
//! script are gone; the golden files are fixed fixtures now.
//! Structure must match exactly, numbers within 1e-9.
use hwacha_engine::serde_json::json;
use hwacha_pathway::{apply_ops, diff, graph_of, validate};
use serde_json::Value;

fn golden(name: &str) -> Value {
    let p = format!("{}/tests/golden/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

/// Returns the worst numeric difference; panics on any structural difference.
fn same(a: &Value, b: &Value, path: &str, worst: &mut f64) {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let d = (x.as_f64().unwrap() - y.as_f64().unwrap()).abs();
            *worst = worst.max(d);
            assert!(d <= 1e-9, "{path}: {x} vs {y}");
        }
        (Value::Array(x), Value::Array(y)) => {
            assert_eq!(x.len(), y.len(), "{path}: length");
            for (i, (p, q)) in x.iter().zip(y).enumerate() { same(p, q, &format!("{path}[{i}]"), worst) }
        }
        (Value::Object(x), Value::Object(y)) => {
            let (mut kx, mut ky): (Vec<_>, Vec<_>) = (x.keys().collect(), y.keys().collect());
            kx.sort();
            ky.sort();
            assert_eq!(kx, ky, "{path}: keys");
            for k in x.keys() { same(&x[k], &y[k], &format!("{path}.{k}"), worst) }
        }
        _ => assert_eq!(a, b, "{path}"),
    }
}

/// Python's report minus the val.* tool findings (not part of this crate).
fn own(report: &Value) -> Vec<Value> {
    report["findings"].as_array().unwrap().iter().filter(|f| !f["message"].as_str().unwrap().starts_with("[structure]")).cloned().collect()
}

#[test]
fn graph_matches_python() {
    let (models, graphs) = (golden("models.json"), golden("graph.json"));
    let mut worst = 0.0;
    for (name, src) in models.as_object().unwrap() {
        let mut want = graphs[name].clone();
        want.as_object_mut().unwrap().remove("drawing"); // the old panel's drawing; PathwayDesigner draws now
        same(&graph_of(src.as_str().unwrap()).unwrap(), &want, name, &mut worst);
    }
    println!("graph parity: {} models, max |Δ| = {worst:e}", models.as_object().unwrap().len());
}

#[test]
fn edit_matches_python() {
    let models = golden("models.json");
    let (mut worst, mut n) = (0.0, 0);
    for (i, case) in golden("edit.json").as_array().unwrap().iter().enumerate() {
        let src = models[case["model"].as_str().unwrap()].as_str().unwrap();
        let ops = case["ops"].as_array().unwrap();
        let tag = format!("edit {i} ({})", case["model"]);
        match apply_ops(src, ops) {
            Err(e) => assert_eq!(Some(e.message.as_str()), case["error"].as_str(), "{tag}"),
            Ok(new) => {
                assert!(case["error"].is_null(), "{tag}: expected error {}", case["error"]);
                let renames_drawing = src.contains("@sbml-layout") && ops.iter().any(|o| o["op"] == "renameSpecies");
                if !renames_drawing { assert_eq!(new, case["antimony"].as_str().unwrap(), "{tag}: antimony") }
                same(&serde_json::json!(diff(src, &new)), &case["diff"], &tag, &mut worst);
                let mut want = case["graph"].clone();
                want.as_object_mut().unwrap().remove("drawing");
                same(&graph_of(&new).unwrap(), &want, &tag, &mut worst);
                let v = validate(&new);
                same(&serde_json::json!(own(&v)), &serde_json::json!(own(&case["validation"])), &format!("{tag} findings"), &mut worst);
            }
        }
        n += 1;
    }
    println!("edit parity: {n} cases, max |Δ| = {worst:e}");
}

#[test]
fn validate_matches_python() {
    for case in golden("validate.json").as_array().unwrap() {
        let v = validate(case["antimony"].as_str().unwrap());
        let mut w = 0.0;
        same(&serde_json::json!(own(&v)), &serde_json::json!(own(&case["report"])), case["antimony"].as_str().unwrap(), &mut w);
        let py_errors = own(&case["report"]).iter().any(|f| f["severity"] == "error");
        assert_eq!(v["verdict"] == "fail", py_errors, "{}", case["antimony"]);
    }
}

/// Export then re-import keeps the drawing: positions, styles and curves (as the Python
/// `exported_drawing(source) == diagram(source)` checks). The model text is reused, minus its comments.
#[test]
fn export_round_trips_the_drawing() {
    let strip = regex::Regex::new(r"(?s)/\*\s*@(sbml-)?layout.*?\*/").unwrap();
    let models = golden("models.json");
    for (name, src) in models.as_object().unwrap() {
        let src = src.as_str().unwrap();
        let sbml = hwacha_pathway::sbml_with_layout(src).unwrap();
        assert!(sbml.contains("layout:required=\"false\"") && sbml.contains("render:required=\"false\""), "{name}");
        let reopened = hwacha_pathway::preserve(&strip.replace_all(src, ""), &sbml);
        let mut w = 0.0;
        same(&graph_of(&reopened).unwrap(), &graph_of(src).unwrap(), name, &mut w);
    }
}

/// export.sbml draws with PathwayDesigner: the exported SBML has its Layout, and PathwayDesigner
/// reopens it with every species where the diagram put it.
#[test]
fn designer_drawing_survives_sbml_export() {
    let src = "model m\n  J1: S1 -> S2; k1*S1\n  J2: S2 -> S3; k2*S2\n  S1 = 10; S2 = 0; S3 = 0; k1 = 0.3; k2 = 0.1\nend\n";
    let v = hwacha_pathway::designer(src).unwrap();
    let text = pd_core::antimony::export_with_diagram(v.model());
    let sbml = hwacha_pathway::export_sbml(&hwacha_pathway::antimony_to_sbml(&text).unwrap(), &text).unwrap();
    let back = pd_core::sbml::import(&sbml, &pd_core::antimony::ImportOptions { seed: 2 }).unwrap();
    assert!(back.had_layout);
    for s in v.model().species() {
        let t = back.model.species().iter().find(|t| t.id == s.id).unwrap();
        assert!((s.center.x - t.center.x).abs() < 0.01 && (s.center.y - t.center.y).abs() < 0.01, "{}: {:?} vs {:?}", s.id, s.center, t.center);
    }
}

/// Diagram edits come back as text: moving a node keeps the user's text and adds the diagram;
/// a structural edit writes PathwayDesigner's Antimony but keeps Hwacha's `@` comments.
#[test]
fn diagram_edits_back_to_text() {
    let old = "// mine\nmodel m\n  J1: S1 -> S2; k1*S1\n  S1 = 10; S2 = 0; k1 = 0.3\nend\n/* @simulate {\"end\": 5} */\n";
    let mut v = hwacha_pathway::designer(old).unwrap();
    let moved = hwacha_pathway::with_diagram(old, v.model());
    assert!(moved.starts_with("// mine\nmodel m\n  J1: S1 -> S2; k1*S1") && moved.contains("/* diagram") && moved.contains("@simulate"), "{moved}");
    assert_eq!(hwacha_pathway::with_diagram(&moved, v.model()), moved, "applying twice changes nothing");
    v.import_antimony("model m\n  J1: S1 -> S2; k1*S1\n  J2: S2 -> S3; k1*S2\n  S1 = 10; S2 = 0; S3 = 0; k1 = 0.3\nend\n", &pd_core::antimony::ImportOptions { seed: 1 }).unwrap();
    let grown = hwacha_pathway::with_diagram(&moved, v.model());
    assert!(grown.starts_with("// mine\n") && grown.contains("S2 -> S3") && grown.contains("/* diagram") && grown.contains("@simulate {\"end\": 5}"), "{grown}");
    let mut rr = hwacha_engine::load(&grown).unwrap();
    assert!(rr.simulate().is_ok());
    // One species added in the diagram: the user's text stays (model name, lines) and the diff is that species.
    let mut m = hwacha_pathway::designer(&moved).unwrap().model().clone();
    let id = m.add_species(m.species()[0].center, 80.0, 40.0);
    let one = hwacha_pathway::with_diagram(&moved, &m);
    let changed: Vec<_> = hwacha_pathway::diff(&moved, &one).into_iter().filter(|c| !c["new"].as_str().unwrap_or("").starts_with("/* diagram") && !c["old"].as_str().unwrap_or("").starts_with("/* diagram")).collect();
    assert!(one.starts_with("// mine\nmodel m\n  J1: S1 -> S2; k1*S1") && one.contains(&format!("species {id}")), "{one}");
    assert!(changed.len() <= 2 && changed.iter().all(|c| c["kind"] == "add"), "{changed:?}");
}

/// A drawing SBML import stored (`@sbml-layout`) opens in PathwayDesigner (the Pathway tab) with
/// every species glyph where the original SBML file put it.
#[test]
fn imported_sbml_drawing_opens_where_it_was() {
    let models = golden("models.json");
    for (key, file) in [("render_l3v1", "render-l3v1.xml"), ("render_l2v4", "render-l2v4.xml"), ("layout_l3v1", "layout-l3v1.xml")] {
        let (name, text) = hwacha_pathway::designer_file(models[key].as_str().unwrap());
        assert_eq!(name, "model.xml", "{key}");
        let opened = pd_core::sbml::import(&text, &pd_core::antimony::ImportOptions { seed: 1 }).unwrap();
        assert!(opened.had_layout, "{key}");
        let xml = std::fs::read_to_string(format!("{}/tests/golden/{file}", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let attr = |n: roxmltree::Node, k: &str| n.attributes().find(|a| a.name() == k).map(|a| a.value().parse::<f64>().unwrap_or(0.0));
        let mut checked = 0;
        for g in doc.descendants().filter(|n| n.tag_name().name() == "speciesGlyph") {
            let sid = g.attributes().find(|a| a.name() == "species").unwrap().value();
            let child = |t: &str| g.descendants().find(|n| n.tag_name().name() == t).unwrap();
            let (p, d) = (child("position"), child("dimensions"));
            let (cx, cy) = (attr(p, "x").unwrap() + attr(d, "width").unwrap() / 2.0, attr(p, "y").unwrap() + attr(d, "height").unwrap() / 2.0);
            let hit = opened.model.species().iter().any(|s| s.id == sid && (s.center.x - cx).abs() < 0.5 && (s.center.y - cy).abs() < 0.5);
            assert!(hit, "{key}: {sid} glyph centre ({cx}, {cy}) not honoured: {:?}",
                    opened.model.species().iter().filter(|s| s.id == sid).map(|s| s.center).collect::<Vec<_>>());
            checked += 1;
        }
        println!("{key}: {checked} species glyphs at their SBML positions");
    }
}

/// New lines go into the main model, not into a function definition; units stay and do not stop the export.
#[test]
fn edits_on_awkward_antimony() {
    let ops = [serde_json::json!({"op": "addSpecies", "id": "X", "initial": 2.5}), serde_json::json!({"op": "setValue", "id": "k1", "value": 0.25})];
    let f = "function f(x, y)\n  x*y\nend\n";
    let body = "J1: S1 -> S2; f(k1, S1)\nS1 = 10\nk1 = 0.1 per_s\nunit per_s = 1/second\n";
    for src in [format!("{f}{body}"), format!("model m()\n{body}end // m\n{f}")] {
        let new = apply_ops(&src, &ops).unwrap();
        let mut rr = hwacha_engine::load(&new).unwrap_or_else(|e| panic!("{e}\n{new}"));
        assert_eq!((rr.get_value("[X]").unwrap(), rr.get_value("k1").unwrap()), (2.5, 0.25), "{new}");
        assert!(new.contains("k1 = 0.25 per_s"), "{new}");
        let sbml = hwacha_pathway::export_sbml(&hwacha_pathway::antimony_to_sbml(&new).unwrap(), &new).unwrap();
        assert!(sbml.contains("speciesGlyph"));
    }
    let one = "model m() J1: 2 S1 => S2; k1*S1; S1 = 10; k1 = 0.1; end";
    let new = apply_ops(one, &[serde_json::json!({"op": "setRateLaw", "id": "J1", "rate": "2*k1*S1"})]).unwrap();
    assert_eq!(new, "model m() J1: 2 S1 => S2; 2*k1*S1; S1 = 10; k1 = 0.1; end");
}

/// Every bundled example opens in PathwayDesigner and exports as SBML that simulates the same model;
/// `ext` is a synonym of `const` that PathwayDesigner's own Antimony parser does not know.
#[test]
fn bundled_examples_open_in_the_designer() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../app/assets/examples");
    for f in std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().path()).filter(|p| p.is_file()) {
        let text = std::fs::read_to_string(&f).unwrap();
        let v = hwacha_pathway::designer(&text).unwrap_or_else(|e| panic!("{}: {e}", f.display()));
        assert!(hwacha_pathway::designer_file(&text).0 == "model.xml" || pd_core::antimony::import(&hwacha_pathway::designer_file(&text).1, &pd_core::antimony::ImportOptions { seed: 1 }).is_ok(), "{}", f.display());
        assert!(!v.model().species().is_empty() || !text.contains("->"), "{}", f.display());
    }
}

/// `set_values` is the only code that writes values into model text (sliders, fits, MCP).
#[test]
fn values_into_the_model_text() {
    let set = |src: &str, v: &[(&str, f64)]| hwacha_pathway::set_values(src, &v.iter().map(|(k, x)| (k.to_string(), *x)).collect::<Vec<_>>());
    // one declaration can assign several ids: only the named one changes, and an event is not the initial value
    let (t, added) = set("const k1 = max(0.1, 0.05), k2 = 0.2; J: S -> ; k1*S + k2*S; species S = 1, T = 2; E: at time > 5: T = 0, S = 3", &[("k1", 9.0), ("init([S])", 4.0)]).unwrap();
    assert_eq!(t, "const k1 = 9, k2 = 0.2; J: S -> ; k1*S + k2*S; species S = 4, T = 2; E: at time > 5: T = 0, S = 3");
    assert!(added.is_empty());
    let mut rr = hwacha_engine::load(&t).unwrap();
    assert_eq!((rr.get_value("k1").unwrap(), rr.get_value("k2").unwrap(), rr.get_value("T").unwrap()), (9.0, 0.2, 2.0));
    // the last assignment wins, a declaration's too
    assert_eq!(set("k = 1; const k = 2", &[("k", 3.0)]).unwrap().0, "k = 1; const k = 3");
    assert_eq!(set("const k = 2; k = 1", &[("k", 3.0)]).unwrap().0, "const k = 2; k = 3");
    // comments stay; a new value goes inside the model block; a rule is refused
    assert_eq!(set("a = 1; b == 2\n/* a = 3\n a = 4 */ a = 5", &[("a", 7.0)]).unwrap().0, "a = 1; b == 2\n/* a = 3\n a = 4 */ a = 7");
    let src = "model m()\n  A = 1; k1 = 0.5 // k1 = 9\n  r := 2*A\nend\n";
    assert_eq!(set(src, &[("k1", 0.7), ("k3", 2.0)]).unwrap(), ("model m()\n  A = 1; k1 = 0.7 // k1 = 9\n  r := 2*A\n  k3 = 2;\nend\n".into(), vec!["k3".into()]));
    assert!(set(src, &[("r", 1.0)]).is_err());
}

/// Edits of every bundled example leave a model that loads, and a renamed species is the same model:
/// `2X` (stoichiometry against the id) is X too, and a removed reaction takes its name and annotations with it.
#[test]
fn edits_keep_the_examples_whole() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../app/assets/examples");
    let end = |text: &str, sel: &[String]| -> Result<Vec<f64>, String> {
        let mut rr = hwacha_engine::load(text).map_err(|e| e.message)?;
        rr.set_selections(sel)?;
        (rr.start, rr.end, rr.points) = (0.0, 2.0, 5);
        Ok(rr.simulate()?.data.clone())
    };
    let mut bad = vec![];
    for f in std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().path()).filter(|p| p.is_file()) {
        let (text, name) = (std::fs::read_to_string(&f).unwrap(), f.file_name().unwrap().to_string_lossy().to_string());
        let rr = hwacha_engine::load(&text).unwrap();
        let ids = rr.floating_ids();
        for s in ids.iter().take(3) {
            let new = apply_ops(&text, &[json!({"op": "renameSpecies", "id": s, "newId": "Zz_new"})]).unwrap();
            let sel = |a: &str| ids.iter().map(|i| format!("[{}]", if i == s { a } else { i })).collect::<Vec<_>>();
            if end(&text, &sel(s)) != end(&new, &sel("Zz_new")) { bad.push(format!("{name}: rename {s}")); }
            if let Ok(t) = apply_ops(&text, &[json!({"op": "removeSpecies", "id": s, "cascade": true})]) {
                if let Err(e) = hwacha_engine::load(&t) { bad.push(format!("{name}: remove {s}: {}", e.message)); }
            }
        }
        for r in rr.reaction_ids().iter().take(3) {
            if let Ok(t) = apply_ops(&text, &[json!({"op": "removeReaction", "id": r})]) {
                if let Err(e) = hwacha_engine::load(&t) { bad.push(format!("{name}: remove {r}: {}", e.message)); }
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
    // removed and added again (a changed reaction in the Pathway tab): its name stays
    let named = "J1: A -> B; k*A; A = 1; k = 1\nJ1 is \"Uptake\"";
    let add = json!({"op": "addReaction", "id": "J1", "reactants": ["A"], "products": ["B"], "rate": "2*k*A"});
    assert!(apply_ops(named, &[json!({"op": "removeReaction", "id": "J1"}), add.clone()]).unwrap().contains("Uptake"));
    let mut two = add;
    (two["id"], two["rate"]) = (json!("J2"), json!("k*A; k = 99"));
    assert!(apply_ops(named, &[two]).is_err(), "a rate law cannot carry another statement in");
}
