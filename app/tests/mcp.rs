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
    let mut child = Command::new(env!("CARGO_BIN_EXE_hwacha")).args(["mcp", "--root"]).arg(&root).args(extra).env("HWACHA_DATA", root.join("data")).env("HWACHA_BRIDGE_DIR", root.join("bridge"))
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
    assert!(!names.iter().any(|n| n.starts_with("ai_") || n.starts_with("script")), "{names:?}");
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

#[test]
fn mcp_bifurcation_png() {
    let (mut m, root) = start_with("bifurcation-png", &["--safe"]);
    m.ok(1, "load_model", json!({"antimony": CUBIC}));
    let mut args = json!({"kind": "bifurcation", "parameter": "k", "min": -1, "max": 1});
    let reply = m.rpc(2, "tools/call", json!({"name": "export_png", "arguments": args}));
    let r = &reply["result"];
    assert_eq!(r["isError"], false, "{r}");
    let content = r["content"].as_array().unwrap();
    let img = content.iter().find(|c| c["type"] == "image").expect("image block");
    assert_eq!(img["mimeType"], "image/png");
    assert!(img["data"].as_str().unwrap().starts_with("iVBORw0KGgo"));
    let summary: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(summary["parameter"], "k");
    assert_eq!(summary["y"], "x");
    let special = summary["special"].as_array().unwrap();
    assert_eq!(special.len(), 2, "{special:?}");
    for s in special {
        assert_eq!(s["label"], "LP");
        assert_eq!(s["kind"], "fold");
        let k = s["p"].as_f64().unwrap();
        assert!((k.abs() - 2.0 / (3.0 * 3f64.sqrt())).abs() < 1e-8, "{k}");
        assert!(s["y"].is_number() && s["stable"].is_boolean(), "{s}");
    }
    assert!(special[0]["p"].as_f64().unwrap() * special[1]["p"].as_f64().unwrap() < 0.0);
    let branches = summary["branches"].as_array().unwrap();
    assert!(!branches.is_empty() && branches.iter().all(|b| b["stop"].is_string() && b.get("points").is_none()), "{summary}");
    assert!(summary.get("written").is_none());

    args["path"] = json!("figures/bifurcation.png");
    args["y"] = json!("x");
    args["title"] = json!("Cubic bifurcation");
    let written = m.ok(3, "export_png", args);
    let path = root.canonicalize().unwrap().join("figures/bifurcation.png");
    assert_eq!(written["written"], path.to_str().unwrap());
    assert!(std::fs::read(path).unwrap().starts_with(b"\x89PNG\r\n\x1a\n"));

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

const APP_TOOLS: &[&str] = &[
    "app_status", "app_projects_list", "app_projects_create", "app_projects_open",
    "app_projects_rename", "app_projects_delete", "app_projects_close", "app_model_get",
    "app_model_set", "app_model_undo", "app_examples_list", "app_examples_load",
    "app_biomodels_search", "app_biomodels_open", "app_ui_show", "app_ui_labels",
    "app_screenshot", "app_ui_screenshot", "app_click", "app_ui_click", "app_sim_time_course",
    "app_sim_steady_state", "app_sim_scan", "app_sim_stochastic", "app_sliders_set",
    "app_sliders_reset", "app_sliders_copy_to_model", "app_history_list", "app_history_restore",
    "app_history_delete", "app_export", "app_calibrate_import", "app_calibrate_data",
    "app_calibrate_parameters", "app_calibrate_run", "app_calibrate_apply", "app_calibrate_export",
    "app_validate_run", "app_pathway_graph", "app_pathway_edit", "app_pathway_apply",
    "app_pathway_discard", "app_bifurcation_run", "app_analyze_run", "app_annotate_run",
    "app_annotate_apply", "app_plot3d_set", "app_graph_options",
];

#[test]
fn app_tools_listed() {
    let (mut m, root) = start("app-tools");
    let result = m.rpc(1, "tools/list", json!({}));
    let tools = result["result"]["tools"].as_array().unwrap();
    let listed: Vec<_> = tools.iter().filter(|tool| tool["name"].as_str().unwrap().starts_with("app_")).collect();
    assert_eq!(listed.len(), APP_TOOLS.len());
    for name in APP_TOOLS {
        let tool = listed.iter().find(|tool| tool["name"] == *name).unwrap_or_else(|| panic!("{name} missing"));
        assert!(tool["description"].as_str().unwrap().ends_with(" Runs in the open Hwacha window; the user sees it happen."));
        assert_eq!(tool["inputSchema"]["properties"]["timeoutSec"]["default"], 120);
    }
    drop(m.stdin);
    assert!(m.child.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(root);

    let (mut m, root) = start_with("app-safe", &["--safe"]);
    let result = m.rpc(1, "tools/list", json!({}));
    let tools = result["result"]["tools"].as_array().unwrap();
    assert!(!tools.iter().any(|tool| tool["name"].as_str().unwrap().starts_with("app_")));
    let error = m.rpc(2, "tools/call", json!({"name":"app_status", "arguments": {}}));
    assert_eq!(error["error"]["code"], -32602);
    drop(m.stdin);
    assert!(m.child.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn app_tools_say_not_open() {
    let (mut m, root) = start("app-closed");
    for (id, name) in APP_TOOLS.iter().enumerate() {
        let (error, result) = m.tool(id as u64 + 1, name, json!({}));
        assert!(error, "{name}: {result}");
        assert_eq!(result, hwacha::bridge::NOT_OPEN, "{name}");
    }
    drop(m.stdin);
    assert!(m.child.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn app_screenshot_is_image_block() {
    assert_app_screenshot("app-screenshot", None::<egui_kittest::wgpu::WgpuTestRenderer>);
}

#[test]
fn app_screenshot_encodes_renderer_pixels() {
    struct SolidFrame;

    impl egui_kittest::TestRenderer for SolidFrame {
        fn handle_delta(&mut self, delta: &mut egui::TexturesDelta) { delta.clear(); }

        fn render(&mut self, _: &egui::Context, _: &egui::FullOutput) -> Result<image::RgbaImage, String> {
            Ok(image::RgbaImage::from_pixel(1360, 860, image::Rgba([17, 34, 51, 255])))
        }
    }

    assert_app_screenshot("app-screenshot-pixels", Some(SolidFrame));
}

fn assert_app_screenshot(tag: &str, renderer: Option<impl egui_kittest::TestRenderer + 'static>) {
    use egui_kittest::Harness;
    use hwacha::HwachaApp;
    let dir = std::env::temp_dir().join(format!("hwacha-mcp-{tag}-unused-{}", std::process::id()));
    let app = HwachaApp::new(egui::Context::default(), Some(dir.clone()));
    let builder = Harness::builder().with_size(egui::vec2(1360.0, 860.0)).with_pixels_per_point(1.0);
    let real = renderer.is_none();
    let builder = if let Some(renderer) = renderer { builder.renderer(renderer) } else { builder };
    let mut h = builder.build_ui_state(|ui, app: &mut HwachaApp| app.show(ui), app);
    if real { h.render().expect("Screenshot renderer unavailable"); }
    let (mut m, root) = start(tag);
    let mut app = HwachaApp::new(h.ctx.clone(), Some(root.join("app")));
    app.start_bridge(&root.join("bridge")).unwrap();
    *h.state_mut() = app;

    let client = std::thread::spawn(move || {
        let result = m.rpc(1, "tools/call", json!({"name":"app_screenshot", "arguments":{"view":"window","timeoutSec":10}}));
        drop(m.stdin);
        assert!(m.child.wait().unwrap().success());
        result
    });
    while !client.is_finished() {
        h.step();
        std::thread::sleep(Duration::from_millis(2));
    }
    let result = client.join().unwrap();
    assert_eq!(result["result"]["isError"], false, "{result}");
    let content = result["result"]["content"].as_array().unwrap();
    let image = content.iter().find(|block| block["type"] == "image" && block["mimeType"] == "image/png").unwrap();
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let pixels = image::load_from_memory(&STANDARD.decode(image["data"].as_str().unwrap()).unwrap()).unwrap().to_rgba8();
    assert_eq!(result["result"]["structuredContent"]["width"], pixels.width());
    assert_eq!(result["result"]["structuredContent"]["height"], pixels.height());
    if !real { assert_eq!(pixels.get_pixel(600, 400).0, [17, 34, 51, 255]); }
    drop(h);
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn app_bridge_forwards_progress_and_cancel() {
    let (mut m, root) = start("app-cancel");
    let server = hwacha::bridge::Server::start(&root.join("bridge")).unwrap();
    let scan = json!({"parameter": "k1", "min": 0, "max": 1, "count": 3, "timeoutSec": 10});
    let mut typo = scan.clone();
    typo["stedy"] = json!(true);
    let (err, msg) = m.tool(9, "app_sim_scan", typo);
    assert!(err && msg.as_str().unwrap().contains("'stedy'") && server.try_next().is_none(), "{msg}");
    m.send(json!({"jsonrpc":"2.0", "id": 1, "method":"tools/call",
        "params":{"name":"app_sim_scan", "arguments": scan, "_meta":{"progressToken":"app-run"}}}));
    let deadline = std::time::Instant::now() + Duration::from_secs(30); // only reached on failure; 5 s was short on a busy machine
    let call = loop {
        if let Some(call) = server.try_next() { break call; }
        assert!(std::time::Instant::now() < deadline, "scan did not reach the bridge");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(call.action, "sim.scan");
    call.progress(json!({"done": 1, "total": 3}));
    let progress: Value = serde_json::from_str(&m.lines.recv_timeout(Duration::from_secs(5)).unwrap()).unwrap();
    assert_eq!(progress["method"], "notifications/progress");
    assert_eq!(progress["params"]["progressToken"], "app-run");
    assert!(progress["params"]["message"].as_str().unwrap().contains("\"done\":1"));
    m.send(json!({"jsonrpc":"2.0", "method":"notifications/cancelled", "params":{"requestId":1}}));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !call.cancelled() {
        assert!(std::time::Instant::now() < deadline, "cancel did not reach the bridge");
        std::thread::sleep(Duration::from_millis(5));
    }
    call.reply(Err("Cancelled.".into()));
    assert_eq!(m.reply(1)["result"]["isError"], true);
    drop(m.stdin);
    assert!(m.child.wait().unwrap().success());
    drop(server);
    let _ = std::fs::remove_dir_all(root);
}

/// Every argument is checked against the tool's own schema: a wrong, missing or misspelled one is an error, never a default.
#[test]
fn bad_arguments_are_errors() {
    let (mut m, root) = start("args");
    m.ok(1, "load_model", json!({"antimony": ANT}));
    for (i, (name, args, says)) in [
        ("load_example", json!({"id": "X"}), "'name'"),
        ("simulate", json!({"points": -5}), "points"), ("simulate", json!({"end": "20"}), "end"),
        ("simulate", json!({"point": 5}), "'point'"), ("simulate", json!({"selections": "S1"}), "selections"),
        ("simulate", json!({"values": [1]}), "values"), ("simulate", json!([1]), "arguments"),
        ("parameter_scan", json!({"parameter": "k1", "start": 0, "stop": 1, "steps": 1}), "steps"),
        ("parameter_scan", json!({"parameter": "k1", "values": [1], "mode": "steady"}), "mode"),
        ("get_fit_results", json!({"fit_id": -1}), "fit_id"), ("export_sedml", json!({"selections": "S1"}), "selections"),
        ("interaction_graph", json!({"orbit": {"points": 1}}), "points"), ("open_project", json!({"id": "../settings"}), "project id"),
    ].into_iter().enumerate() {
        let (err, msg) = m.tool(i as u64 + 2, name, args.clone());
        assert!(err && msg.as_str().unwrap().contains(says), "{name} {args}: {msg}");
    }
    // 5.0 is an integer, null is "not given"
    assert_eq!(m.ok(20, "simulate", json!({"points": 5.0, "end": null}))["rows"].as_array().unwrap().len(), 5);
    // a scan where no point works is an error; one failing point is a row of the result
    for (id, args, says) in [(21, json!({"parameter": "k1", "values": [1], "selections": ["J1"]}), "J1"), (23, json!({"parameter": "nope", "values": [1, 2]}), "nope")] {
        let (err, msg) = m.tool(id, "parameter_scan", args);
        assert!(err && msg.as_str().unwrap().contains(says), "{msg}");
    }
    // a proposal from a fit holds what the fit used: the estimate and the value that was fixed
    let time: Vec<f64> = (0..6).map(f64::from).collect();
    let data: Vec<f64> = time.iter().map(|t| 10.0 * 0.4 / 0.3 * (1.0 - (-0.3 * t).exp())).collect();
    let fit = m.ok(24, "run_local_fit", json!({"problem": {"experiments": [{"id": "e", "time": time, "observables": {"y": {"expr": "[S1]", "values": data}}}],
        "parameters": [{"id": "k1", "value": 0.5, "lower": 0.01, "upper": 10, "scale": "log10"}, {"id": "k2", "value": 0.3, "fit": false}]}}));
    let proposed = m.ok(25, "propose_parameter_update", json!({}));
    assert_eq!(proposed["antimony"], fit["antimony"], "{proposed}");
    assert!(proposed["antimony"].as_str().unwrap().contains("k2 = 0.3"), "{proposed}");
    // the model's values, not where the last run ended
    assert_eq!(m.ok(22, "inspect_model", json!({}))["floatingSpecies"]["S1"], 0.0);
    let _ = std::fs::remove_dir_all(root);
}

/// A bad line gets an answer (a client waits for one) and the server goes on; a reply from the client gets none.
#[test]
fn malformed_requests_are_answered() {
    let (mut m, root) = start("rpc");
    for (line, code) in [(&b"\xff\xfe{}"[..], -32700), (b"5", -32600), (b"[]", -32600), (br#"{"id": 7}"#, -32600)] {
        m.stdin.write_all(line).unwrap();
        m.stdin.write_all(b"\n").unwrap();
        let reply: Value = serde_json::from_str(&m.lines.recv_timeout(Duration::from_secs(10)).unwrap()).unwrap();
        assert_eq!(reply["error"]["code"], code, "{reply}");
    }
    m.send(json!({"jsonrpc": "2.0", "id": 3, "result": {}}));
    assert_eq!(m.rpc(4, "ping", json!({}))["result"], json!({}));
    let _ = std::fs::remove_dir_all(root);
}

/// A link under the root to a file that does not exist yet outside it must not be written through.
#[cfg(unix)]
#[test]
fn dangling_link_stays_confined() {
    let (mut m, root) = start("link");
    let outside = root.with_extension("outside");
    std::os::unix::fs::symlink(&outside, root.join("out.ant")).unwrap();
    m.ok(1, "load_model", json!({"antimony": ANT}));
    let (err, msg) = m.tool(2, "export_file", json!({"kind": "antimony", "path": "out.ant"}));
    assert!(err && msg.as_str().unwrap().contains("outside the allowed root") && !outside.exists(), "{msg}");
    let _ = std::fs::remove_dir_all(root);
}

/// A model sees only the schema: it must name each operation and the fields that make it work.
#[test]
fn pathway_edit_schema_is_enough_to_use_it() {
    let (mut m, _root) = start("edit-ops");
    m.tool(1, "load_model", json!({"antimony": "J1: S1 -> S2; k1*S1\nS1 = 10; S2 = 0; k1 = 0.1\n"}));
    let list = m.rpc(2, "tools/list", json!({}));
    let tool = list["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "pathway_edit").unwrap().clone();
    let item = &tool["inputSchema"]["properties"]["ops"]["items"]["properties"];
    let ops = [json!({"op": "addSpecies", "id": "S3", "initial": 1, "boundary": false}),
        json!({"op": "addReaction", "id": "J2", "reactants": "2 S2", "products": ["S3"], "reversible": false, "rate": "k1*S2"}),
        json!({"op": "setRateLaw", "id": "J2", "rate": "k1*S2^2"}), json!({"op": "setValue", "id": "k1", "value": 0.3}),
        json!({"op": "annotate", "id": "S1", "uri": "http://identifiers.org/chebi/CHEBI:17234", "qualifier": "is"}),
        json!({"op": "unannotate", "id": "S1", "uri": "http://identifiers.org/chebi/CHEBI:17234"}),
        json!({"op": "setLayout", "positions": {"S1": {"x": 0, "y": 0}}}), json!({"op": "renameSpecies", "id": "S1", "newId": "G"}),
        json!({"op": "removeReaction", "id": "J2"}), json!({"op": "removeSpecies", "id": "S3", "cascade": true})];
    let mut named: Vec<_> = item["op"]["enum"].as_array().unwrap().clone();
    for op in &ops {
        named.retain(|n| *n != op["op"]);
        for k in op.as_object().unwrap().keys() { assert!(item[k].is_object(), "{k} is not in the schema"); }
    }
    assert!(named.is_empty(), "not tried: {named:?}");
    let (err, r) = m.tool(3, "pathway_edit", json!({"ops": ops}));
    assert!(!err && r["antimony"].as_str().unwrap().contains("k1 = 0.3"), "{r}");
    let (err, r) = m.tool(4, "pathway_edit", json!({"ops": [{"op": "addReaction", "reactants": "S2", "products": "", "rate": "k1*S2"}]}));
    assert!(!err && r["antimony"].as_str().unwrap().contains("J2: S2 -> "), "no name given: {r}");
}

/// A call runs on the model that was loaded when it was sent, also when the client loads the next one at once.
#[test]
fn calls_keep_their_model() {
    let (mut m, root) = start("keep-model");
    let send = |m: &mut Mcp, id: u64, name: &str, args: Value| m.send(json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": args}}));
    let mut got = std::collections::HashMap::new();
    for i in 0..40u64 {
        let model = format!("S{i} -> ; k*S{i}; S{i} = 1; k = 1");
        send(&mut m, 2 * i, "load_model", json!({"antimony": model}));
        send(&mut m, 2 * i + 1, "simulate", json!({"points": 5}));
    }
    while got.len() < 80 {
        let r: Value = serde_json::from_str(&m.lines.recv_timeout(Duration::from_secs(120)).unwrap()).unwrap();
        got.insert(r["id"].as_u64().unwrap(), r);
    }
    for i in 0..40u64 { assert_eq!(got[&(2 * i + 1)]["result"]["structuredContent"]["columnNames"][1], format!("S{i}")); }
    // a load that fails leaves the model
    assert!(m.tool(100, "load_model", json!({"antimony": "S -> ; ; k*"})).0);
    assert_eq!(m.ok(101, "simulate", json!({"points": 5}))["columnNames"][1], "S39");
    let _ = std::fs::remove_dir_all(root);
}

/// A client that ends with a call still running leaves no server behind.
#[cfg(unix)]
#[test]
fn server_ends_with_its_client() {
    let root = std::env::temp_dir().join(format!("hwacha-mcp-orphan-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let call = |id: u64, name: &str, args: Value| json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let long = json!({"parameter": "init([Glucose])", "start": 1, "stop": 2, "steps": 1000, "mode": "time_course", "points": 20000, "end": 500}); // over 25 s
    std::fs::write(root.join("calls"), format!("{}\n{}\n", call(1, "load_example", json!({"name": "Jana Wolf Glycolytic Model"})), call(2, "parameter_scan", long))).unwrap();
    let out = Command::new("sh").args(["-c", "\"$0\" mcp --root . < calls > replies 2> log & echo $!; until [ -s replies ]; do sleep 0.1; done; sleep 0.5; kill -0 $! && echo running", env!("CARGO_BIN_EXE_hwacha")])
        .current_dir(&root).env("HWACHA_DATA", root.join("data")).env("HWACHA_BRIDGE_DIR", root.join("bridge")).output().unwrap();
    let out = String::from_utf8(out.stdout).unwrap();
    let (pid, state) = out.trim().split_once('\n').expect("the run must outlast its client");
    assert_eq!(state, "running");
    let alive = || Command::new("kill").args(["-0", pid]).stderr(Stdio::null()).status().unwrap().success();
    for _ in 0..50 { if !alive() { break; } std::thread::sleep(Duration::from_millis(100)); }
    let left = alive();
    if left { let _ = Command::new("kill").arg(pid).status(); }
    assert!(!left, "the server still runs");
    let _ = std::fs::remove_dir_all(root);
}
