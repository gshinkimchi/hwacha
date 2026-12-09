//! `hwacha mcp` end to end: the real binary as a child process, JSON-RPC over its stdin/stdout.
use hwacha_engine::serde_json::{self, json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

const ANT: &str = "J1: X0 -> S1; k1*X0; J2: S1 -> ; k2*S1; k1 = 0.5; k2 = 0.2; X0 = 10; S1 = 0; const X0";
/// dx/dt = k + x − x³: folds at k = ±2/(3√3)
const CUBIC: &str = "J1: -> x; k + x - x^3\nk = 0; x = 1.5\n";

struct Mcp { child: Child, stdin: ChildStdin, lines: Receiver<String>, notes: Vec<Value> }

impl Mcp {
    fn send(&mut self, v: Value) { writeln!(self.stdin, "{v}").unwrap(); self.stdin.flush().unwrap(); }
    fn rpc(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        self.reply(id)
    }
    fn reply(&mut self, id: u64) -> Value {
        loop {
            let m: Value = serde_json::from_str(&self.lines.recv_timeout(Duration::from_secs(120)).unwrap()).unwrap();
            if m.get("method").is_some() { self.notes.push(m); continue; }
            assert_eq!(m["id"], id, "{m}");
            return m;
        }
    }
    /// tools/call -> (isError, structuredContent or text)
    fn tool(&mut self, id: u64, name: &str, args: Value) -> (bool, Value) {
        let r = self.rpc(id, "tools/call", json!({"name": name, "arguments": args}))["result"].clone();
        let body = r.get("structuredContent").cloned().unwrap_or_else(|| r["content"][0]["text"].clone());
        (r["isError"].as_bool().unwrap(), body)
    }
    fn ok(&mut self, id: u64, name: &str, args: Value) -> Value {
        let (err, v) = self.tool(id, name, args);
        assert!(!err, "{name}: {v}");
        v
    }
}

/// The real binary as a server rooted at a fresh temp dir; its app project store lives under it too.
fn start(tag: &str) -> (Mcp, std::path::PathBuf) { start_with(tag, &[]) }

fn start_with(tag: &str, extra: &[&str]) -> (Mcp, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!("hwacha-mcp-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_hwacha")).args(["mcp", "--root"]).arg(&root).args(extra).env("HWACHA_DATA", root.join("data"))
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let (tx, lines) = channel();
    std::thread::spawn(move || for l in BufReader::new(stdout).lines() { if tx.send(l.unwrap()).is_err() { break } });
    (Mcp { child, stdin, lines, notes: vec![] }, root)
}

#[test]
fn ode_defaults_in_mcp_runs() {
    let (mut m, root) = start("ode-defaults");
    let source = include_str!("../assets/examples/Two-Tank-Model.ant");
    m.ok(1, "load_model", json!({"antimony": source}));

    let course = m.ok(2, "simulate", json!({"selections": []}));
    assert_eq!(course["columnNames"], json!(["time", "h1", "h2"]));

    let course_scan = m.ok(3, "parameter_scan", json!({"mode": "time_course", "parameter": "Q1", "values": [10]}));
    assert_eq!(course_scan["results"][0]["columnNames"], json!(["time", "h1", "h2"]));

    let steady_scan = m.ok(4, "parameter_scan", json!({"parameter": "Q1", "values": [10]}));
    let values = steady_scan["results"][0]["concentrations"].as_object().unwrap();
    assert_eq!(values.len(), 2);
    assert!((values["h1"].as_f64().unwrap() - 5.0).abs() < 1e-6);
    assert!((values["h2"].as_f64().unwrap() - 15.0).abs() < 1e-6);

    drop(m.stdin);
    assert!(m.child.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn mcp_over_stdio() {
    let (mut m, root) = start("main");

    let init = m.rpc(1, "initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}));
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    m.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    assert_eq!(m.rpc(2, "ping", json!({}))["result"], json!({}));

    let tools = m.rpc(3, "tools/list", json!({}))["result"]["tools"].as_array().unwrap().clone();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for n in ["load_model", "simulate", "steady_state", "mca", "parameter_scan", "val_run_all", "bifurcation_run", "model_info", "export_sbml"] {
        assert!(names.contains(&n), "{n} missing: {names:?}");
    }
    assert!(!names.iter().any(|n| n.starts_with("ai_") || n.starts_with("script") || n.starts_with("app_")), "{names:?}");
    for t in &tools { // a required argument the schema does not define makes the tool uncallable
        let s = &t["inputSchema"];
        assert_eq!(s["type"], "object");
        let props = s["properties"].as_object();
        for r in s["required"].as_array().into_iter().flatten() { assert!(props.is_some_and(|p| p.contains_key(r.as_str().unwrap())), "{t}"); }
    }

    // errors: no model loaded, unknown tool, path outside the root
    let (err, msg) = m.tool(4, "steady_state", json!({}));
    assert!(err && msg.as_str().unwrap().contains("No model loaded"), "{msg}");
    assert_eq!(m.rpc(5, "tools/call", json!({"name": "nope"}))["error"]["code"], -32602);
    let (err, msg) = m.tool(6, "load_model", json!({"path": "../../etc/hosts"}));
    assert!(err && msg.as_str().unwrap().contains("outside"), "{msg}");

    // S1(t) = 25 (1 - e^{-0.2 t}), steady state 25, C^{J2}_{J1} = 1
    assert_eq!(m.ok(7, "load_model", json!({"antimony": ANT}))["parameters"], json!({"k1": 0.5, "k2": 0.2}));
    let sim = m.ok(8, "simulate", json!({"end": 50, "points": 51, "selections": ["time", "S1"]}));
    assert_eq!(sim["columnNames"], json!(["time", "S1"]));
    let last = sim["rows"][50][1].as_f64().unwrap();
    assert!((last - 25.0 * (1.0 - (-10f64).exp())).abs() < 1e-3, "{last}");
    let big = m.ok(9, "simulate", json!({"end": 50, "points": 10001}));
    assert_eq!(big["rows"].as_array().unwrap().len(), 2000);
    assert_eq!(big["rows"][1999][0], 50.0);
    assert!(big["note"].as_str().unwrap().contains("Downsampled from 10001"));
    let ss = m.ok(10, "steady_state", json!({}));
    assert!((ss["concentrations"][0]["value"].as_f64().unwrap() - 25.0).abs() < 1e-6, "{ss}");
    let fcc = &m.ok(11, "mca", json!({}))["fluxControl"];
    let (r, c) = (fcc["rows"].as_array().unwrap().iter().position(|x| x == "J2").unwrap(), fcc["columns"].as_array().unwrap().iter().position(|x| x == "J1").unwrap());
    assert!((fcc["values"][r][c].as_f64().unwrap() - 1.0).abs() < 1e-4, "{fcc}");
    let r = m.rpc(12, "tools/call", json!({"name": "parameter_scan", "arguments": {"parameter": "k2", "values": [0.2, 0.5]}, "_meta": {"progressToken": "scan"}}));
    let s1: Vec<f64> = r["result"]["structuredContent"]["results"].as_array().unwrap().iter().map(|x| x["concentrations"]["S1"].as_f64().unwrap()).collect();
    assert!((s1[0] - 25.0).abs() < 1e-6 && (s1[1] - 10.0).abs() < 1e-6, "{s1:?}");
    assert!(m.notes.iter().any(|n| n["method"] == "notifications/progress" && n["params"]["progressToken"] == "scan"));

    // validation: one tool through val.runAll
    let v = m.ok(13, "val_run_all", json!({"tools": ["structure"]}));
    assert_eq!(v["reports"][0]["tool"], "structure", "{v}");
    assert!(v["reports"][0]["verdict"].is_string());

    // proposals never change the loaded model; files only with write:true, under the root
    let p = m.ok(14, "propose_parameter_update", json!({"parameters": {"k1": 0.75}}));
    assert!(p["antimony"].as_str().unwrap().contains("k1 = 0.75") && p.get("written").is_none());
    assert_eq!(m.ok(15, "get_model", json!({}))["antimony"], ANT);
    m.ok(16, "propose_parameter_update", json!({"parameters": {"k1": 0.75}, "write": true}));
    assert!(root.join("model_proposed.ant").exists());

    // cancel: a long time-course scan stops early and returns the points done. No sleep before the cancel:
    // how many points fit in a fixed wait depends on the machine, and a fast one fills the reply size cap first.
    let scan = json!({"parameter": "k2", "start": 0.1, "stop": 1, "steps": 1000, "mode": "time_course", "points": 20000, "end": 1000});
    m.send(json!({"jsonrpc": "2.0", "id": 17, "method": "tools/call", "params": {"name": "parameter_scan", "arguments": scan}}));
    assert_eq!(m.rpc(18, "ping", json!({}))["result"], json!({})); // answered while the scan runs
    m.send(json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 17}}));
    let r = m.reply(17)["result"]["structuredContent"].clone();
    assert_eq!(r["cancelled"], true, "{}", r["note"]);
    assert!(r["results"].as_array().unwrap().len() < 1000);

    // the same scan left to run stops at the reply size cap with the points done, not an error
    let r = m.ok(22, "parameter_scan", scan);
    assert_eq!(r["truncated"], true, "{}", r["note"]);
    let n = r["results"].as_array().unwrap().len();
    assert!(n > 0 && n < 1000 && r["note"].as_str().unwrap().contains(&format!("after {n} of 1000")), "{}", r["note"]);

    // bifurcation: folds of the cubic at |k| = 2/(3√3)
    m.ok(19, "load_model", json!({"antimony": CUBIC}));
    let b = m.ok(20, "bifurcation_run", json!({"parameter": "k", "min": -1, "max": 1}));
    let folds: Vec<f64> = b["special"].as_array().unwrap().iter().filter(|s| s["kind"] == "fold").map(|s| s["p"].as_f64().unwrap().abs()).collect();
    assert_eq!(folds.len(), 2, "{}", b["special"]);
    for k in folds { assert!((k - 2.0 / (3.0 * 3f64.sqrt())).abs() < 1e-8, "{k}"); }
    // a boundary species is a bifurcation parameter, and the run takes a step size (#19)
    m.ok(23, "load_model", json!({"antimony": "J1: $Xo -> x; Xo + x - x^3\nXo = 0; x = 1.5\n"}));
    assert_eq!(m.ok(24, "bifurcation_setup", json!({}))["parameters"], json!([{"id": "Xo", "value": 0.0}]));
    assert!(m.ok(25, "bifurcation_run", json!({"parameter": "Xo", "min": -1, "max": 1, "maxStep": 0.05}))["branches"].as_array().is_some_and(|b| !b.is_empty()));

    assert_eq!(m.rpc(21, "initialize", json!({"protocolVersion": "2099-01-01"}))["result"]["protocolVersion"], "2025-06-18");
    drop(m.stdin);
    assert!(m.child.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(&root);
}

/// A client that sends load_model and simulate without waiting must get the simulation, every time.
/// Before the fix each tools/call ran on its own thread, so simulate could run first: "No model loaded."
#[test]
fn simulate_right_after_load() {
    for i in 0..30u64 { // a fresh server each time, as a client starting up sends its first calls
        let (mut m, root) = start("pipe");
        m.rpc(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
        let (a, b) = (10, 11);
        m.send(json!({"jsonrpc": "2.0", "id": a, "method": "tools/call", "params": {"name": "load_model", "arguments": {"antimony": ANT}}}));
        m.send(json!({"jsonrpc": "2.0", "id": b, "method": "tools/call", "params": {"name": "simulate", "arguments": {"end": 50, "points": 51}}}));
        let mut got = std::collections::HashMap::new();
        while got.len() < 2 {
            let r: Value = serde_json::from_str(&m.lines.recv_timeout(Duration::from_secs(120)).unwrap()).unwrap();
            got.insert(r["id"].as_u64().unwrap(), r);
        }
        let sim = &got[&b]["result"];
        assert_eq!(sim["isError"], false, "run {i}: {sim}");
        assert_eq!(sim["structuredContent"]["columnNames"], json!(["time", "S1"]));
        assert_eq!(sim["structuredContent"]["rows"].as_array().unwrap().len(), 51);
        drop(m.stdin);
        assert!(m.child.wait().unwrap().success());
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// Every app action has a tool, and each area returns real results.
#[test]
fn mcp_covers_the_app() {
    let (mut m, root) = start("cover");
    m.rpc(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    let tools = m.rpc(2, "tools/list", json!({}))["result"]["tools"].as_array().unwrap().clone();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for n in ["load_model", "get_model", "inspect_model", "list_examples", "load_example", "biomodels_search", "load_biomodel",
              "list_projects", "open_project", "save_project", "simulate", "steady_state", "mca", "parameter_scan", "export_file",
              "bifurcation_setup", "bifurcation_run", "import_dataset", "calib_suggest_parameters", "run_local_fit", "get_fit_results",
              "propose_parameter_update", "val_tools", "val_run_all", "val_ratelaws_run", "val_structure_run", "val_modelmri_run",
              "pathway_graph", "pathway_edit", "export_sbml", "export_python", "export_csv"] {
        assert!(names.contains(&n), "{n} missing: {names:?}");
    }

    // SBML round trip: export to a file under the root, load it back (as Import File does), simulate
    m.ok(3, "load_model", json!({"antimony": ANT}));
    let w = m.ok(4, "export_file", json!({"kind": "sbml", "path": "out/model.xml"}));
    assert!(w["written"].as_str().unwrap().ends_with("out/model.xml") && root.join("out/model.xml").exists(), "{w}");
    let info = m.ok(5, "load_model", json!({"path": "out/model.xml"}));
    assert_eq!(info["parameters"]["k2"], 0.2, "{info}");
    let sim = m.ok(6, "simulate", json!({"end": 50, "points": 51, "selections": ["time", "S1"], "csv": "out/run.csv"}));
    assert!((sim["rows"][50][1].as_f64().unwrap() - 25.0 * (1.0 - (-10f64).exp())).abs() < 1e-3, "{sim}");
    assert_eq!(std::fs::read_to_string(root.join("out/run.csv")).unwrap().lines().count(), 52);
    for (kind, file) in [("python", "out/m.py"), ("omex", "out/m.omex"), ("sedml", "out/m.sedml"), ("antimony", "out/m.ant")] {
        m.ok(7, "export_file", json!({"kind": kind, "path": file}));
        assert!(std::fs::metadata(root.join(file)).unwrap().len() > 0, "{kind}");
    }

    // variable list and slider names, as the Y Axis and slider panels show them
    let v = m.ok(8, "inspect_model", json!({}));
    assert_eq!(v["variables"]["Floating Species"], json!(["S1"]), "{v}");
    assert!(v["settable"].as_array().unwrap().iter().any(|s| s["name"] == "init([X0])"), "{v}");

    // loading the same text again starts from its initial values, not the state the last run left
    assert_eq!(m.ok(30, "load_model", json!({"path": "out/model.xml"}))["floatingSpecies"]["S1"], 0.0);

    // examples with their presets
    let ex = m.ok(9, "list_examples", json!({}));
    assert_eq!(ex["examples"].as_array().unwrap().len(), 30);
    let jw = m.ok(10, "load_example", json!({"name": "Jana Wolf Glycolytic Model"}));
    assert_eq!(jw["preset"], json!({"start": 0.0, "end": 5.0, "points": 500}), "{jw}");
    assert_eq!(m.ok(11, "simulate", json!({"end": 5, "points": 500}))["rows"].as_array().unwrap().len(), 500);

    // steady state and validation on the same model
    m.ok(12, "load_model", json!({"antimony": ANT}));
    assert!((m.ok(13, "steady_state", json!({}))["concentrations"][0]["value"].as_f64().unwrap() - 25.0).abs() < 1e-6);
    let rl = m.ok(14, "val_ratelaws_run", json!({}));
    assert!(rl["verdict"].is_string(), "{rl}");
    let st = m.ok(15, "val_structure_run", json!({}));
    assert!(st["verdict"].is_string(), "{st}");

    // projects: save the loaded model to the app's store, list it, open it back
    let p = m.ok(16, "save_project", json!({"name": "From MCP"}));
    let id = p["id"].as_str().unwrap().to_string();
    assert!(m.ok(17, "list_projects", json!({}))["projects"].as_array().unwrap().iter().any(|x| x["id"] == id.as_str()));
    m.ok(18, "load_example", json!({"name": "Simple Three Step Pathway"}));
    let o = m.ok(19, "open_project", json!({"id": id}));
    assert_eq!(o["model"]["parameters"], json!({"k1": 0.5, "k2": 0.2}), "{o}");
    assert_eq!(m.ok(20, "get_model", json!({}))["antimony"], ANT);

    // writes stay under the root
    let (err, msg) = m.tool(21, "export_file", json!({"kind": "sbml", "path": "../x.xml"}));
    assert!(err && msg.as_str().unwrap().contains("outside"), "{msg}");

    drop(m.stdin);
    assert!(m.child.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(&root);
}

/// --safe (the in-app assistant): the tool list is exactly what the assistant auto-allows; files are only ever new.
#[cfg(feature = "assistant")]
#[test]
fn mcp_safe_mode_and_png() {
    let (mut m, root) = start_with("safe", &["--safe"]);
    let names: Vec<String> = m.rpc(1, "tools/list", json!({}))["result"]["tools"].as_array().unwrap().iter()
        .map(|t| t["name"].as_str().unwrap().to_string()).collect();
    let mut want: Vec<String> = hwacha_ai::HWACHA_TOOLS.iter().map(|s| s.to_string()).collect();
    let mut got = names.clone();
    (want.sort(), got.sort());
    assert_eq!(got, want, "classify every new MCP tool in hwacha_ai::HWACHA_TOOLS (safe) or mcp::UNSAFE");

    m.ok(2, "load_model", json!({"antimony": ANT}));
    let png = |v: &Value| std::fs::read(v["written"].as_str().unwrap()).unwrap();
    let is_png = |b: &[u8]| b.starts_with(b"\x89PNG\r\n\x1a\n") && b.len() > 1000;
    let w = m.ok(3, "export_png", json!({"path": "figures/tc.png", "title": "S1", "end": 20}));
    assert!(w["written"].as_str().unwrap().starts_with(root.canonicalize().unwrap().to_str().unwrap()) && is_png(&png(&w)), "{w}");
    assert!(is_png(&png(&m.ok(4, "export_png", json!({"kind": "pathway", "path": "figures/net.png"})))));
    assert!(is_png(&png(&m.ok(5, "export_png", json!({"path": "figures/scan.png", "x": [1, 2, 3], "series": {"J": [1, 4, 9]}})))));
    assert!(is_png(&png(&m.ok(5, "export_png", json!({"kind": "interaction", "path": "figures/im.png", "point": "initial"})))));
    // no path: the image comes back in the reply as an MCP image block, no file written
    let r = m.rpc(5, "tools/call", json!({"name": "export_png", "arguments": {"end": 20}}))["result"].clone();
    let img = r["content"].as_array().unwrap().iter().find(|c| c["type"] == "image").expect("image block").clone();
    assert_eq!(img["mimeType"], "image/png");
    assert!(img["data"].as_str().unwrap().starts_with("iVBORw0KGgo") && r["structuredContent"].get("_png").is_none() && r["structuredContent"].get("written").is_none(), "{r}");
    let g = m.ok(5, "interaction_graph", json!({"point": {"time": 1.0}, "orbit": {"end": 5, "points": 20}}));
    assert!(g["nodes"].as_array().is_some_and(|n| !n.is_empty()) && g["edges"][0]["signConstancy"].is_string() && g["loops"].is_array(), "{g}");
    // never over an existing file, never outside the root, only .png
    let (err, msg) = m.tool(6, "export_png", json!({"path": "figures/tc.png"}));
    assert!(err && msg.as_str().unwrap().contains("exists"), "{msg}");
    std::fs::write(root.join("model.ant"), ANT).unwrap();
    let (err, _) = m.tool(7, "export_file", json!({"kind": "antimony", "path": "model.ant"}));
    assert!(err && std::fs::read_to_string(root.join("model.ant")).unwrap() == ANT);
    let (err, msg) = m.tool(8, "export_png", json!({"path": "../out.png"}));
    assert!(err && msg.as_str().unwrap().contains("outside"), "{msg}");
    assert!(m.tool(9, "export_png", json!({"path": "x.txt"})).0);
    assert_eq!(m.rpc(10, "tools/call", json!({"name": "save_project", "arguments": {}}))["error"]["code"], -32602, "hidden in safe mode");

    drop(m.stdin);
    assert!(m.child.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(&root);
}

/// Profile likelihood and bootstrap are tools with their own schemas, for the assistant too.
#[test]
fn mcp_lists_profile_and_bootstrap() {
    let (mut m, root) = start("profboot");
    m.rpc(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    let tools = m.rpc(2, "tools/list", json!({}))["result"]["tools"].as_array().unwrap().clone();
    for n in ["calib_profile", "calib_bootstrap"] {
        let t = tools.iter().find(|t| t["name"] == n).unwrap_or_else(|| panic!("{n} missing"));
        assert_eq!(t["inputSchema"]["required"], json!(["problem", "estimate"]), "{t}");
        assert!(!t["description"].as_str().unwrap().starts_with("Hwacha handler"), "{t}");
        #[cfg(feature = "assistant")]
        assert!(hwacha_ai::HWACHA_TOOLS.contains(&n), "{n} is safe");
    }
    drop(m.stdin);
    assert!(m.child.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(&root);
}
