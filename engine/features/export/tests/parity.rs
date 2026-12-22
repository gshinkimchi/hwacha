//! Parity with the old Python export.py / annotate.py (goldens in fixtures/*.py.*, made by the bundled CPython),
//! plus SBML round-trip simulation and OMEX entry round-trip.
use hwacha_engine::serde_json::{self, json, Value};
use hwacha_engine::{Ctx, RoadRunner};
use hwacha_export::{annotate, handlers, omex_bytes, parse_metadata, sbml_of, sedml_of, OMEX_FILES};
use std::io::Read;

const F: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/");
fn fx(n: &str) -> String { std::fs::read_to_string(format!("{F}{n}")).unwrap() }
fn call(name: &str, ctx: &Ctx, p: Value) -> Result<Value, hwacha_engine::Error> {
    handlers().into_iter().find(|(n, _)| *n == name).unwrap().1(ctx, &p)
}
const DRAW: [&str; 2] = ["http://www.sbml.org/sbml/level3/version1/layout/version1", "http://www.sbml.org/sbml/level3/version1/render/version1"];

/// Element tree as lines: expanded name, sorted attributes, trimmed text. Layout/Render are skipped
/// (the Rust export does not write the drawing yet).
fn shape(xml: &str) -> Vec<String> {
    fn walk(n: roxmltree::Node, depth: usize, out: &mut Vec<String>) {
        if DRAW.contains(&n.tag_name().namespace().unwrap_or("")) { return; }
        let mut a: Vec<String> = n.attributes().filter(|a| !DRAW.contains(&a.namespace().unwrap_or("")))
            .map(|a| format!("{{{}}}{}={}", a.namespace().unwrap_or(""), a.name(), a.value())).collect();
        a.sort();
        let text: String = n.children().filter(|c| c.is_text()).map(|c| c.text().unwrap().trim()).collect();
        out.push(format!("{}{{{}}}{} {} {}", " ".repeat(depth), n.tag_name().namespace().unwrap_or(""), n.tag_name().name(), a.join(" "), text));
        for c in n.children().filter(|c| c.is_element()) { walk(c, depth + 1, out); }
    }
    let d = roxmltree::Document::parse(xml).unwrap();
    let mut out = vec![];
    walk(d.root_element(), 0, &mut out);
    out
}
fn same(a: &str, b: &str, what: &str) {
    let (a, b) = (shape(a), shape(b));
    if let Some(i) = (0..a.len().max(b.len())).find(|&i| a.get(i) != b.get(i)) {
        panic!("{what} differs at element {i}:\n rust:   {:?}\n python: {:?}", a.get(i), b.get(i));
    }
}

fn run(rr: &mut RoadRunner, sel: &[String], tc: &Value) -> Vec<f64> {
    rr.set_selections(sel).unwrap();
    (rr.start, rr.end, rr.points) = (tc["startTime"].as_f64().unwrap(), tc["endTime"].as_f64().unwrap(), tc["numberOfPoints"].as_u64().unwrap() as usize);
    rr.simulate().unwrap().data.clone()
}
fn max_diff(a: &[f64], b: &[f64]) -> f64 { assert_eq!(a.len(), b.len()); a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f64::max) }

#[test]
fn sbml_sedml_omex_parity_and_round_trip() {
    for m in ["m1", "m2"] {
        let (src, tc): (String, Value) = (fx(&format!("{m}.ant")), serde_json::from_str(&fx(&format!("{m}.tc.json"))).unwrap());
        let ctx = Ctx::for_source(&src).unwrap();
        let sbml = call("export.sbml", &ctx, json!({})).unwrap()["sbml"].as_str().unwrap().to_string();
        let py_sbml = fx(&format!("{m}.py.xml"));
        same(&sbml, &py_sbml, &format!("{m} SBML"));
        let draw = |x: &str| roxmltree::Document::parse(x).unwrap().descendants()
            .filter(|n| DRAW.contains(&n.tag_name().namespace().unwrap_or(""))).map(|n| format!("{}#{}", n.tag_name().name(), n.attribute("id").unwrap_or(""))).collect::<Vec<_>>();
        let (rd, pd) = (draw(&sbml), draw(&py_sbml));
        println!("{m}: SBML model part matches Python ({} elements); drawing elements rust {} / python {}, same tags+ids: {}",
                 shape(&sbml).len(), rd.len(), pd.len(), rd == pd);
        assert!(!rd.is_empty(), "{m}: exported SBML has no Layout/Render");

        let sedml = call("export.sedml", &ctx, tc.clone()).unwrap()["sedml"].as_str().unwrap().to_string();
        same(&sedml, &fx(&format!("{m}.py.sedml")), &format!("{m} SED-ML"));

        // round trip: exported SBML (and Python's) reload and simulate like the original
        let sel: Vec<String> = std::iter::once("time".into())
            .chain(tc["selections"].as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string())).collect();
        let orig = run(&mut hwacha_engine::load(&src).unwrap(), &sel, &tc);
        for (who, xml) in [("rust", &sbml), ("python", &py_sbml)] {
            let mut rr = RoadRunner::new();
            rr.load_sbml(xml, None).unwrap();
            let d = max_diff(&orig, &run(&mut rr, &sel, &tc));
            println!("{m}: {who} SBML reloaded, max abs diff vs original over {} values = {d:e}", orig.len());
            assert!(d < 1e-9, "{m} {who} round trip diff {d}");
        }

        // OMEX: manifest, each entry round-trips, and matches the Python archive's entries
        let open = |b: Vec<u8>| zip::ZipArchive::new(std::io::Cursor::new(b)).unwrap();
        let entry = |z: &mut zip::ZipArchive<std::io::Cursor<Vec<u8>>>, n: &str| { let mut s = String::new(); z.by_name(n).unwrap().read_to_string(&mut s).unwrap(); s };
        let b64 = call("export.omex", &ctx, tc.clone()).unwrap();
        assert_eq!(b64["files"], json!(OMEX_FILES));
        let (mut z, mut pz) = (open(omex_bytes(&ctx, &tc).unwrap()), open(std::fs::read(format!("{F}{m}.py.omex")).unwrap()));
        assert_eq!(hwacha_export::base64(&omex_bytes(&ctx, &tc).unwrap()), b64["omex"].as_str().unwrap());
        let mut names: Vec<_> = z.file_names().map(String::from).collect();
        names.sort();
        assert_eq!(names, ["manifest.xml", "model.xml", "simulation.sedml"]);
        let man = entry(&mut z, "manifest.xml");
        let d = roxmltree::Document::parse(&man).unwrap();
        let locs: Vec<_> = d.root_element().children().filter(|c| c.is_element()).map(|c| (c.attribute("location").unwrap(), c.attribute("master"))).collect();
        assert_eq!(locs, [(".", None), ("./model.xml", None), ("./simulation.sedml", Some("true"))]);
        assert_eq!(entry(&mut z, "model.xml"), sbml_of(&ctx).unwrap());
        assert_eq!(entry(&mut z, "simulation.sedml"), ctx.with_model(|rr| sedml_of(rr, &tc)).unwrap());
        for n in OMEX_FILES { same(&entry(&mut z, n), &entry(&mut pz, n), &format!("{m} omex {n}")); }
    }
}

/// Script text equals the old Python's; syntax checked by the old interpreter only when it is installed.
#[test]
fn python_script_parity() {
    let py = std::env::var("HOME").map(|h| format!("{h}/Library/Application Support/Hwacha/python.off/bin/python3")).unwrap_or_default();
    for m in ["m1", "m2"] {
        let ctx = Ctx::for_source(&fx(&format!("{m}.ant"))).unwrap();
        let tc: Value = serde_json::from_str(&fx(&format!("{m}.tc.json"))).unwrap();
        let code = call("export.python", &ctx, tc).unwrap()["python"].as_str().unwrap().to_string();
        assert_eq!(code, fx(&format!("{m}.py.py")), "{m} script");
        if !std::path::Path::new(&py).exists() { println!("{m}: py_compile SKIPPED (no old interpreter at {py})"); continue; }
        let f = std::env::temp_dir().join(format!("hwacha_export_{m}_{}.py", std::process::id()));
        std::fs::write(&f, &code).unwrap();
        let out = std::process::Command::new(&py).args(["-m", "py_compile"]).arg(&f).output().unwrap();
        let _ = std::fs::remove_file(&f);
        assert!(out.status.success(), "{m}: {}", String::from_utf8_lossy(&out.stderr));
        println!("{m}: script equals Python's ({} bytes), py_compile OK", code.len());
    }
    use hwacha_engine::py_float;
    assert_eq!([0.0, 5.0, 1e-5, 1e-4, 1e16, 123456789012345.6, -2.5e-7].map(py_float),
               ["0.0", "5.0", "1e-05", "0.0001", "1e+16", "123456789012345.6", "-2.5e-07"]);
}

#[test]
fn python_gillespie_event_times() {
    let ctx = Ctx::for_source(&fx("m1.ant")).unwrap();
    let script = call("export.python", &ctx, json!({
        "startTime": 0.0, "endTime": 2.0, "numberOfPoints": 400, "selections": ["S1", "S2"],
        "stochastic": {"seed": u64::MAX - 1, "repeats": 3, "fixedGrid": false},
        "values": [["k1", 0.4]]
    })).unwrap();
    let code = script["python"].as_str().unwrap();
    for line in ["r.timeCourseSelections = ['time', \"S1\", \"S2\"]", "r[\"init(k1)\"] = 0.4",
        "for i in range(3):\n    r.reset()", "seed = (18446744073709551614 + i) % (2**64)",
        "r.setSeed(seed)", "r.gillespie(0.0, 2.0)"] {
        assert!(code.contains(line), "{code}");
    }
}

/// The script repeats what the app shows: a rate of change (Y Axis, "Rate of Changes"), the sliders' values, and
/// by default the ODE states of a model with rate rules only (Two Tank Model) as `simulate` does.
#[test]
fn python_time_course_selections_and_values() {
    let ctx = Ctx::for_source("J1: A -> B; k*A; A = 1; k = 1").unwrap();
    let script = |p: Value| call("export.python", &ctx, p).map(|v| v["python"].as_str().unwrap().to_string());
    let code = script(json!({"selections": ["A", "A'", "J1"], "values": [["k", 3], ["init([A])", 2]]})).unwrap();
    assert!(code.contains("['time', '[A]', \"[A]'\", 'J1']"), "{code}");
    assert!(code.contains("r[\"init(k)\"] = 3.0\nr[\"init([A])\"] = 2.0\nr.reset()\nresult = r.simulate("), "{code}");
    // those lines, run by the engine, give the run made with the sliders at k = 3, A = 2
    let mut rr = hwacha_engine::load("J1: A -> B; k*A; A = 1; k = 1").unwrap();
    rr.set_value("init(k)", 3.0).unwrap();
    rr.set_value("init([A])", 2.0).unwrap();
    rr.reset().unwrap();
    rr.set_selections(&["time".to_string(), "[A]".into()]).unwrap();
    (rr.start, rr.end, rr.points) = (0.0, 1.0, 2);
    assert!((rr.simulate().unwrap().data[3] - 2.0 * (-3f64).exp()).abs() < 1e-5);
    assert!(script(json!({"selections": ["nope"]})).unwrap_err().message.contains("nope"));
    let ctx = Ctx::for_source("h1' = 1 - h1; h1 = 0").unwrap();
    let code = call("export.python", &ctx, json!({})).unwrap()["python"].as_str().unwrap().to_string();
    assert!(code.contains("['time', 'h1']"), "{code}");
    assert_eq!(call("export.sedml", &ctx, json!({})).unwrap()["sedml"].as_str().unwrap().matches("<curve ").count(), 1);
}

#[test]
fn sedml_details_and_errors() {
    let ctx = Ctx::for_source(&fx("m1.ant")).unwrap();
    let tc = json!({"startTime": 0, "endTime": 5, "numberOfPoints": 51, "selections": ["S1", "S2", "J1"]});
    let s = call("export.sedml", &ctx, tc.clone()).unwrap()["sedml"].as_str().unwrap().to_string();
    assert!(s.contains("outputEndTime=\"5.0\" numberOfSteps=\"50\"") && s.contains("reaction[@id='J1']") && s.contains("urn:sedml:symbol:time"));
    assert_eq!(s.matches("<curve ").count(), 3);
    let e = call("export.sedml", &ctx, json!({"selections": ["nope"]})).unwrap_err();
    assert!(e.message.contains("SED-ML cannot target it"), "{e}");
    assert!(call("export.sedml", &ctx, json!({"numberOfPoints": 1})).is_err());
    // default selections: floating species
    let d = call("export.sedml", &ctx, json!({})).unwrap()["sedml"].as_str().unwrap().matches("<curve ").count();
    assert_eq!(d, 2);
}

#[test]
fn antimony_and_csv() {
    let ctx = Ctx::for_source(&fx("m1.ant")).unwrap();
    assert_eq!(call("export.antimony", &ctx, json!({})).unwrap()["antimony"], fx("m1.ant"));
    let c = call("export.csv", &ctx, json!({"columnNames": ["time", "[S1]", "a,b"], "rows": [[0.0, 10.0, 1.5], [0.5, null, 2e-7]]})).unwrap();
    assert_eq!(c["csv"], "time,[S1],\"a,b\"\n0,10,1.5\n0.5,NaN,0.0000002");
}

#[test]
fn metadata_matches_python() {
    let golden: Value = serde_json::from_str(&fx("MetadataDemo.py.json")).unwrap();
    assert_eq!(parse_metadata(&fx("MetadataDemo.ant")), golden);
    let sp = parse_metadata("/* @simulate: { time_start = 0, timeend = 50, solver = cvode }\n@plot: { type = line+marker, y = S1 } */");
    assert_eq!(sp["blocks"][0]["properties"], json!({"timestart": 0, "timeend": 50, "solver": "cvode"}));
    assert_eq!(sp["blocks"][1]["properties"]["type"], "line+marker");
    let bad = parse_metadata("/* @simulate: { timeend: } */");
    assert_eq!(bad["blocks"], json!([]));
    assert_eq!(bad["diagnostics"][0]["severity"], "error");
    let ctx = Ctx::for_source(&fx("m1.ant")).unwrap();
    assert_eq!(call("export.metadataParse", &ctx, json!({"text": "/* @plot: {x: [1, -2.5e3, #1f77b4]} */"})).unwrap()["blocks"][0]["properties"],
               json!({"x": [1, -2500.0, "#1f77b4"]}));
}

fn fake(url: &str, q: &[(&str, &str)]) -> Result<Value, String> {
    let qv = q.iter().find(|(k, _)| *k == "q" || *k == "query").unwrap().1;
    if qv == "down" { return Err("no route".into()); }
    if url.contains("uniprot") {
        return Ok(json!({"results": [{"primaryAccession": "P19367", "organism": {"scientificName": "Homo sapiens"},
                         "proteinDescription": {"recommendedName": {"fullName": {"value": "Hexokinase-1"}}}}]}));
    }
    Ok(json!({"response": {"docs": [{"obo_id": "CHEBI:17234", "label": "glucose", "exact_synonyms": ["Glc"]}, {"obo_id": "GO:0000001", "label": "stray"}]}}))
}

#[test]
fn annotate_offline() {
    use annotate::*;
    assert_eq!(normalize("chebi", "CHEBI_17234").unwrap(), "http://identifiers.org/CHEBI:17234");
    assert_eq!(normalize("go", "GO:0006096").unwrap(), "http://identifiers.org/GO:0006096");
    assert_eq!(normalize("uniprot", "P19367").unwrap(), "http://identifiers.org/uniprot:P19367");
    assert!(normalize("chebi", "GO:1").is_err() && normalize("uniprot", "p1").is_err());
    let r = search_with(fake, "glucose", "chebi").unwrap();
    assert_eq!(r["results"].as_array().unwrap().len(), 1);
    assert_eq!(r["results"][0]["uri"], "http://identifiers.org/CHEBI:17234");
    let u = search_with(fake, "hexokinase", "uniprot").unwrap();
    assert_eq!(u["results"][0], json!({"uri": "http://identifiers.org/uniprot:P19367", "label": "Hexokinase-1 (Homo sapiens)", "db": "uniprot"}));
    let d = search_with(fake, "down", "chebi").unwrap();
    assert_eq!((d["results"].clone(), d["offline"].clone()), (json!([]), json!(true)));
    assert!(search_with(fake, "x", "pdb").is_err());

    let sp = species_names(&["glucose".into(), "S1".into(), "Glc_ext".into()],
                           r#"<sbml><species id="glucose" compartment="c"/><species id="S1"/><species name="Glc" id="Glc_ext"/></sbml>"#);
    let sent = std::sync::Mutex::new(vec![]);
    let s = suggest_with(|n| { sent.lock().unwrap().push(n.to_string()); search_with(fake, n, "chebi") }, &sp).unwrap();
    let by = |id: &str| s["suggestions"].as_array().unwrap().iter().find(|x| x["species"] == id).unwrap().clone();
    assert_eq!(by("S1")["candidates"], json!([]));
    assert!(by("S1")["note"].as_str().unwrap().contains("generic"));
    assert_eq!((by("glucose")["candidates"][0]["confidence"].clone(), by("glucose")["candidates"][0]["reason"].clone()), (json!(0.9), json!("exact label match")));
    assert_eq!(by("Glc_ext")["name"], "Glc");
    assert_eq!(by("Glc_ext")["candidates"][0]["reason"], "exact synonym match");
    assert!(s["method"].as_str().unwrap().contains("heuristic") && s["offline"] == false);
    let mut q = sent.into_inner().unwrap();
    q.sort();
    assert_eq!(q, ["Glc", "glucose"]);
}

/// One live call; prints SKIPPED when EBI is unreachable (offline is then reported, not faked).
#[test]
fn annotate_live() {
    let _ = rustls_rustcrypto::provider().install_default(); // the app does this in main
    let r = annotate::search("glucose", "chebi").unwrap();
    if r["offline"] == true { println!("annotate live SKIPPED (offline: {})", r["error"]); return; }
    assert!(r["results"].as_array().unwrap().iter().any(|x| x["uri"] == "http://identifiers.org/CHEBI:17234"), "{r}");
    println!("annotate live OK: {} results", r["results"].as_array().unwrap().len());
}

#[test]
fn omex_contains_the_annotated_sbml() {
    let source = r#"model example()
  species ATP; ATP = 1;
  ATP identity "https://identifiers.org/CHEBI:15422";
  ATP.sboTerm = 247;
  model notes "Example notes";
  model creator1.familyName "Curator";
end
"#;
    let ctx = Ctx::for_source(source).unwrap();
    let sbml = sbml_of(&ctx).unwrap();
    let bytes = omex_bytes(&ctx, &json!({})).unwrap();
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut model = String::new();
    archive.by_name("model.xml").unwrap().read_to_string(&mut model).unwrap();
    assert_eq!(model, sbml);
    assert!(sbml.contains("meta_ATP") && sbml.contains("CHEBI:15422"));
    assert!(sbml.contains("Example notes") && sbml.contains("Curator"));
}

/// The SED-ML names the solver settings the user changed, and only those.
#[test]
fn sedml_carries_changed_solver_settings() {
    let ctx = hwacha_engine::Ctx::for_source("J: A -> ; k*A; A = 10; k = 1").unwrap();
    let sedml = |p| { let f = hwacha_export::handlers().into_iter().find(|h| h.0 == "export.sedml").unwrap().1; f(&ctx, &p).unwrap()["sedml"].as_str().unwrap().to_string() };
    let mut set = hwacha_engine::serde_json::to_value(hwacha_engine::IntegratorSettings::default()).unwrap();
    assert!(!sedml(json!({"integrator": set})).contains("algorithmParameter"));
    set["relativeTolerance"] = json!(1e-9);
    let text = sedml(json!({"integrator": set}));
    assert_eq!(text.matches("<algorithmParameter ").count(), 1, "{text}");
    assert!(text.contains(r#"kisaoID="KISAO:0000209" name="relative_tolerance" value="1e-09""#), "{text}");
}
