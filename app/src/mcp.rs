//! `hwacha mcp [--root DIR]`: an MCP server (JSON-RPC 2.0, newline-delimited, stdio) over the app's
//! registry, in process. The app tools use an authenticated localhost connection to the open window.
//! The contract is docs/MCP.md. stdout carries only protocol; logs go to stderr.
mod app_bridge;
mod tools;
use hwacha_engine::serde_json::{self, json, Map, Value};
use hwacha_engine::{gillespie, Ctx, Error, Registry, Session, SteadyStateRequest, Stochastic, TimeCourseRequest, Values};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Component, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const PROTOCOL: &str = "2025-06-18";
const SUPPORTED: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
/// arbitrary code / agent spawning: never exposed
const EXCLUDED: [&str; 2] = ["script.", "ai."];
/// chars of tool-result JSON; Claude Code drops a server on a stdout line over 16 MB (the reply carries it twice)
const MAX_RESULT: usize = 4_000_000;
use hwacha::sim::MAX_ROWS;
/// tools that replace the session's model: run on the reader thread, in request order
const LOADS: [&str; 4] = ["load_model", "load_example", "load_biomodel", "open_project"];
/// hidden with --safe: save_project writes the app's project store (with id it replaces a saved project's model, outside
/// the proposal flow); calib_import_petab reads any path on disk, past the root
const UNSAFE: &[&str] = &["save_project", "calib_import_petab", "app_*"];

fn unsafe_tool(name: &str) -> bool {
    UNSAFE.iter().any(|rule| match rule.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => name == *rule,
    })
}

type Run = Box<dyn Fn(&Server, &Value, &Ctx) -> Result<Value, Error> + Send + Sync>;
struct Tool { name: String, desc: String, schema: Value, run: Run }

/// A clone is one call's view: it keeps the model that was loaded when the call arrived.
#[derive(Clone)]
struct Server {
    reg: Arc<Registry>,
    root: PathBuf,
    /// never overwrite a file (the in-app assistant)
    safe: bool,
    session: Arc<Mutex<Session>>,
    tools: Arc<Vec<Tool>>,
    running: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    fits: Arc<Mutex<Vec<Value>>>,
    protocol: Arc<Mutex<String>>,
}

pub fn serve(root: PathBuf, safe: bool) {
    let parent = parent_id();
    let root = root.canonicalize().unwrap_or(root);
    let reg = hwacha::registry::build();
    let mut tools = tools::tools(&reg);
    if safe { tools.retain(|t| !unsafe_tool(&t.name)); }
    let mut s = Server { reg: Arc::new(reg), root, safe, session: Arc::default(), tools: Arc::new(tools), running: Arc::default(), fits: Arc::default(),
                         protocol: Arc::new(Mutex::new(PROTOCOL.into())) };
    eprintln!("[hwacha mcp] root={} tools={}", s.root.display(), s.tools.len());
    let mut threads = vec![];
    for line in std::io::stdin().lock().split(b'\n') { // bytes: a line that is not UTF-8 is a parse error, not the end
        let Ok(line) = line else { break };
        if line.trim_ascii().is_empty() { continue; }
        let msg: Value = match serde_json::from_slice(&line) {
            Ok(m) => m,
            Err(e) => { send(&json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("Parse error: {e}")}})); continue; }
        };
        for m in match msg { Value::Array(a) if !a.is_empty() => a, m => vec![m] } {
            // long jobs on a thread: ping and cancel still work. Tools that replace the model run here, in order,
            // so a call sent after them sees the new model (else a pipelined simulate could beat load_model).
            if m["method"] == "tools/call" && m.get("id").is_some() && !LOADS.contains(&m["params"]["name"].as_str().unwrap_or_default()) {
                s.running.lock().unwrap().insert(m["id"].to_string(), Arc::default()); // before the cancel can arrive
                let s = s.clone();
                threads.retain(|t: &std::thread::JoinHandle<()>| !t.is_finished());
                threads.push(std::thread::spawn(move || s.dispatch(m)));
            } else if m["method"] == "tools/call" {
                // a fresh session: calls still running keep theirs (their own model, and no wait here for its lock)
                let old = std::mem::take(&mut s.session);
                s.dispatch(m);
                if s.source().is_err() { s.session = old; } // nothing was loaded
            } else {
                s.dispatch(m);
            }
        }
    }
    // stdin closed: finish in-flight calls, unless the client that would read the replies has ended
    while threads.iter().any(|t| !t.is_finished()) && parent_id() == parent { std::thread::sleep(std::time::Duration::from_millis(20)); }
}

/// The process that started this one; it changes when that one ends. ponytail: always 0 on Windows, which has no such rule.
fn parent_id() -> u32 {
    #[cfg(unix)]
    return std::os::unix::process::parent_id();
    #[cfg(not(unix))]
    0
}

fn send(v: &Value) {
    let mut out = std::io::stdout().lock(); // one line per message, never interleaved
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

impl Server {
    fn dispatch(&self, m: Value) {
        let (Some(method), id) = (m["method"].as_str(), m.get("id").cloned()) else {
            if m.get("result").or(m.get("error")).is_none() { // a reply from the client needs no answer
                send(&json!({"jsonrpc": "2.0", "id": m["id"], "error": {"code": -32600, "message": "Invalid Request: a request is an object with a method."}}));
            }
            return;
        };
        let r = self.handle(method, &m["params"], id.as_ref());
        let Some(id) = id else { return };
        send(&match r {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err((code, message)) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}),
        });
    }

    fn handle(&self, method: &str, p: &Value, id: Option<&Value>) -> Result<Value, (i64, String)> {
        match method {
            "initialize" => {
                let asked = p["protocolVersion"].as_str().filter(|v| SUPPORTED.contains(v)).unwrap_or(PROTOCOL);
                *self.protocol.lock().unwrap() = asked.into();
                Ok(json!({"protocolVersion": asked, "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "hwacha", "title": "Hwacha", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": format!("Load a model with load_model (Antimony or SBML, text or a file under the project root), load_example, load_biomodel or open_project, then simulate, \
                        analyse (steady_state, mca, parameter_scan, bifurcation_run), validate or calibrate. Model edits come back \
                        as proposals; files are written only under the root and only with write:true.{}", if self.safe { "" } else {
                            " To work in the open Hwacha window, call app_status first and use the app tools."
                        })}))
            }
            "ping" => Ok(json!({})),
            "notifications/cancelled" => {
                if let Some(c) = self.running.lock().unwrap().get(&p["requestId"].to_string()) { c.store(true, Ordering::Relaxed); }
                Ok(Value::Null)
            }
            _ if method.starts_with("notifications/") => Ok(Value::Null),
            "tools/list" => Ok(json!({"tools": self.tools.iter().map(|t| json!({"name": t.name, "description": t.desc, "inputSchema": t.schema})).collect::<Vec<_>>()})),
            "tools/call" => self.call(p, id.cloned().unwrap_or(Value::Null)),
            _ => Err((-32601, format!("Method not found: {method}"))),
        }
    }

    fn call(&self, p: &Value, id: Value) -> Result<Value, (i64, String)> {
        let name = p["name"].as_str().unwrap_or_default();
        let key = id.to_string();
        let Some(tool) = self.tools.iter().find(|t| t.name == name) else {
            self.running.lock().unwrap().remove(&key);
            return Err((-32602, format!("Unknown tool: {name}")));
        };
        let cancel = self.running.lock().unwrap().entry(key.clone()).or_default().clone();
        let token = p["_meta"]["progressToken"].clone();
        let count = AtomicU64::new(0);
        let ctx = Ctx::new(self.session.clone(), move |data: Value| {
            if token.is_null() { return; }
            let n = count.fetch_add(1, Ordering::Relaxed) + 1;
            let msg: String = data.to_string().chars().take(2000).collect();
            send(&json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {"progressToken": token, "progress": n, "message": msg}}));
        }, cancel);
        let mut args = if p["arguments"].is_null() { json!({}) } else { p["arguments"].clone() };
        // an app tool with no window open answers that first
        let closed = name.starts_with(app_bridge::PREFIX) && !hwacha::bridge::bridge_dir().join("bridge.json").exists();
        let checked = if closed { Ok(()) } else { check(&tool.schema, &mut args, "arguments") };
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| checked.and_then(|()| (tool.run)(self, &args, &ctx))))
            .unwrap_or_else(|_| Err(Error::runtime("The tool panicked.")))
            .and_then(|mut v| {
                // an image result: sent as an MCP image block, not as text
                let png = v.as_object_mut().and_then(|o| o.remove("_png"));
                let text = v.to_string();
                if text.len() > MAX_RESULT {
                    return Err(Error::value(format!("The result is {:.1} MB, over the {} MB one reply can carry (MCP clients drop the \
                        connection on larger messages). Ask for less: fewer selections, points or replicates.", text.len() as f64 / 1e6, MAX_RESULT / 1_000_000)));
                }
                Ok((v, text, png))
            });
        self.running.lock().unwrap().remove(&key);
        Ok(match out {
            Ok((v, text, png)) => {
                let mut r = json!({"content": [{"type": "text", "text": text}], "isError": false});
                if let Some(data) = png { r["content"].as_array_mut().unwrap().push(json!({"type": "image", "data": data, "mimeType": "image/png"})); }
                if v.is_object() && self.protocol.lock().unwrap().as_str() >= "2025-06-18" { r["structuredContent"] = v; }
                r
            }
            Err(e) => {
                eprintln!("[hwacha mcp] {name}: {e}");
                let message = if name.starts_with(app_bridge::PREFIX) { e.message } else { e.to_string() };
                json!({"content": [{"type": "text", "text": message}], "isError": true})
            }
        })
    }

    /// `p` resolved under the root (symlinks included); anything outside is refused.
    fn path(&self, p: &str) -> Result<PathBuf, Error> {
        let out = || Error::new("PermissionError", format!("'{p}' is outside the allowed root {}", self.root.display()));
        let q = self.root.join(p);
        if q.components().any(|c| c == Component::ParentDir) { return Err(out()); }
        let mut a = q.as_path();
        // not exists(): a link to a missing file outside the root would pass as a new file here, and the write follow it
        while a.symlink_metadata().is_err() { a = a.parent().ok_or_else(out)?; }
        let rest = q.strip_prefix(a).unwrap(); // empty when q exists: join("") would add a trailing '/' (ENOTDIR on a file)
        let real = a.canonicalize().map_err(|_| out())?;
        let real = if rest.as_os_str().is_empty() { real } else { real.join(rest) };
        if real.starts_with(&self.root) { Ok(real) } else { Err(out()) }
    }

    fn write(&self, p: &str, body: impl AsRef<[u8]>) -> Result<String, Error> { self.put(p, body, self.safe) }

    /// Write under the root; `fresh`: only a new file, never over an existing one.
    fn put(&self, p: &str, body: impl AsRef<[u8]>, fresh: bool) -> Result<String, Error> {
        let q = self.path(p)?;
        let io = |e: std::io::Error| Error::new("OSError", format!("{}: {e}", q.display()));
        if let Some(d) = q.parent() { std::fs::create_dir_all(d).map_err(io)?; }
        let mut o = std::fs::OpenOptions::new();
        if fresh { o.create_new(true) } else { o.create(true).truncate(true) };
        o.write(true).open(&q).and_then(|mut f| f.write_all(body.as_ref())).map_err(io)?;
        Ok(q.display().to_string())
    }

    /// A PNG figure in the reply, and optionally in a new file.
    fn png(&self, a: &Value, ctx: &Ctx) -> Result<Value, Error> {
        let path = match a["path"].as_str() {
            Some(p) if !p.to_lowercase().ends_with(".png") => return Err(Error::value("path must end in .png.")),
            p => p,
        };
        let mut out = json!({});
        let bytes = if a["kind"] == "bifurcation" {
            let run = self.reg.call("bifurcation.run", ctx, a)?;
            let species = run["species"].as_array().filter(|s| !s.is_empty()).ok_or_else(|| Error::runtime("The run returned no state variables."))?;
            let y = a["y"].as_str().unwrap_or_else(|| species[0].as_str().unwrap_or_default());
            let yi = species.iter().position(|s| s == y).ok_or_else(|| Error::value(format!("The run has no state variable '{y}'.")))?;
            let parameter = run["parameter"].as_str().unwrap_or_default();
            let branches = run["branches"].as_array().map_or(&[][..], Vec::as_slice);
            let special = run["special"].as_array().map_or(&[][..], Vec::as_slice);
            out = json!({"parameter": parameter, "y": y,
                "special": special.iter().map(|s| json!({"label": s["label"], "kind": s["kind"], "p": s["p"], "y": s["u"][yi], "stable": s["stable"]})).collect::<Vec<_>>(),
                "branches": branches.iter().map(|b| json!({"id": b["id"], "stop": b["stop"]})).collect::<Vec<_>>()});
            let svg = bifurcation_svg(a["title"].as_str().unwrap_or(""), parameter, y, yi, branches, special);
            pd_export::svg_to_pixmap(&svg).and_then(|p| p.encode_png().map_err(|e| pd_export::ExportError(e.to_string())))
        } else if a["kind"] == "interaction" {
            pd_export::svg_to_pixmap(&interaction_svg(&self.interaction(a, ctx)?)).and_then(|p| p.encode_png().map_err(|e| pd_export::ExportError(e.to_string())))
        } else if a["kind"] == "pathway" {
            let mut m = pd_core::antimony::import(&self.source()?, &pd_core::antimony::ImportOptions { seed: 1 })
                .map_err(|d| Error::value(d.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ")))?;
            if !m.had_layout { pd_core::layout::LayoutRun::new(&m.model, Default::default(), 1).finish(&mut m.model); } // as the designer does on open
            pd_export::model_to_png(&m.model, pd_export::DEFAULT_DPI, pd_export::Shown::ALL)
        } else {
            let (x, series, xl) = match a["series"].as_object() {
                Some(m) => {
                    let nums = |v: &Value| v.as_array().map(|a| a.iter().map(|x| x.as_f64().unwrap_or(f64::NAN)).collect::<Vec<_>>());
                    let x = nums(&a["x"]).ok_or_else(|| Error::value("series needs x, an array of numbers."))?;
                    let s: Vec<(String, Vec<f64>)> = m.iter().map(|(k, v)| (k.clone(), nums(v).unwrap_or_default())).collect();
                    (x, s, a["xLabel"].as_str().unwrap_or("x").to_string())
                }
                None => {
                    let tc = self.simulate(a, ctx)?;
                    let (cols, rows) = (tc["columnNames"].as_array().cloned().unwrap_or_default(), tc["rows"].as_array().cloned().unwrap_or_default());
                    let col = |i: usize| rows.iter().map(|r| r[i].as_f64().unwrap_or(f64::NAN)).collect::<Vec<_>>();
                    let name = |i: usize| cols[i].as_str().unwrap_or_default().to_string();
                    if cols.is_empty() { return Err(Error::runtime("The time course returned no columns.")); }
                    (col(0), (1..cols.len()).map(|i| (name(i), col(i))).collect(), a["xLabel"].as_str().map_or_else(|| name(0), String::from))
                }
            };
            let svg = plot_svg(a["title"].as_str().unwrap_or(""), &xl, a["yLabel"].as_str().unwrap_or(""), &x, &series);
            pd_export::svg_to_pixmap(&svg).and_then(|p| p.encode_png().map_err(|e| pd_export::ExportError(e.to_string())))
        }.map_err(|e| Error::runtime(e.to_string()))?;
        // the image goes back in the reply (one render, no file to read back); a file only when path is given
        out["_png"] = json!(base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &bytes));
        if let Some(path) = path { out["written"] = json!(self.put(path, bytes, true)?); }
        Ok(out)
    }

    /// Load Antimony, or SBML (`sbml` or text starting with `<`) converted as File > Import does.
    fn load_text(&self, text: &str, sbml: bool) -> Result<Value, Error> {
        let (text, notes) = if sbml || text.trim_start().starts_with('<') {
            let imp = hwacha_sbml_import::sbml_to_antimony(text).map_err(Error::value)?;
            (imp.antimony, imp.warnings)
        } else { (text.to_string(), vec![]) };
        let mut v = self.info(Some(&text))?;
        if !notes.is_empty() { v["importNotes"] = json!(notes); }
        Ok(v)
    }

    /// The app's project store (`HWACHA_DATA` overrides the OS data dir, for tests).
    fn store(&self) -> hwacha::project::Store { hwacha::project::Store::new(std::env::var_os("HWACHA_DATA").map(PathBuf::from)) }

    fn session(&self) -> std::sync::MutexGuard<'_, Session> { self.session.lock().unwrap_or_else(|e| e.into_inner()) }

    fn source(&self) -> Result<String, Error> { self.session().source().map(String::from).ok_or_else(|| Error::runtime("No model loaded.")) }

    /// The loaded model's ids and values as its text gives them: the session's own hold the state after the last run.
    fn model_info(&self) -> Result<hwacha_engine::ModelInfo, Error> { Session::default().load_model(Some(&self.source()?)) }

    fn info(&self, text: Option<&str>) -> Result<Value, Error> {
        let info = match text {
            Some(_) => self.session().load_model(text)?,
            None => self.model_info()?,
        };
        let mut v = serde_json::to_value(info)?;
        for k in ["floatingSpecies", "boundarySpecies", "parameters"] { // id -> value, as the Python server returned
            v[k] = Value::Object(v[k].as_array().into_iter().flatten().map(|p| (p[0].as_str().unwrap_or_default().to_string(), p[1].clone())).collect());
        }
        Ok(v)
    }

    fn simulate(&self, a: &Value, ctx: &Ctx) -> Result<Value, Error> {
        let points = a["points"].as_u64().unwrap_or(101) as usize;
        if !(2..=100_000).contains(&points) { return Err(Error::value("points must be between 2 and 100000.")); }
        let stochastic = a["stochastic"].as_bool().unwrap_or(false).then(|| Stochastic {
            replicates: a["replicates"].as_u64().unwrap_or(1) as usize, seed: a["seed"].as_u64().unwrap_or(0) });
        let mut req = TimeCourseRequest { start_time: a["start"].as_f64().unwrap_or(0.0), end_time: a["end"].as_f64().unwrap_or(10.0), number_of_points: points,
            variable_values: values(&a["values"])?, reset_initial_conditions: a["reset"].as_bool().unwrap_or(true), stochastic, ..Default::default() };
        let tc = {
            let mut session = self.session();
            req.selection_list = simulation_selection(&mut session, &a["selections"])?;
            if req.stochastic.is_some() {
                let source = session.source().ok_or_else(|| Error::runtime("No model loaded."))?.to_owned();
                drop(session); // Gillespie runs on private models.
                gillespie(&source, &req, ctx.cancel_flag())?
            } else {
                session.time_course(None, &req, ctx.cancel_flag())?
            }
        };
        let mut v = serde_json::to_value(&tc)?;
        if let Some(p) = a["csv"].as_str() { v["written"] = json!(self.write(p, hwacha::sim::csv(&tc.column_names, &tc.rows))?); }
        let n = tc.rows.len();
        if n > MAX_ROWS { // evenly spaced, first and last kept
            let rows: Vec<&Vec<f64>> = hwacha::sim::sample_indices(n).map(|i| &tc.rows[i]).collect();
            v["note"] = json!(format!("Downsampled from {n} to {MAX_ROWS} evenly spaced rows (first and last kept); ask for fewer points for the full grid."));
            v["rows"] = json!(rows);
        }
        Ok(v)
    }

    /// interaction_graph: the signed map at `point`, with `orbit` {start, end, points} if given.
    fn interaction(&self, a: &Value, ctx: &Ctx) -> Result<hwacha_engine::InteractionMap, Error> {
        let o = &a["orbit"];
        let req = hwacha_engine::InteractionRequest {
            variable_values: values(&a["values"])?,
            point: if a["point"].is_null() { Default::default() } else { serde_json::from_value(a["point"].clone())? },
            orbit: o.is_object().then(|| (o["start"].as_f64().unwrap_or(0.0), o["end"].as_f64().unwrap_or(10.0), o["points"].as_u64().unwrap_or(200) as usize)),
        };
        hwacha_engine::interaction_map(&self.source()?, &req, ctx.cancel_flag())
    }

    fn steady(&self, a: &Value) -> Result<Value, Error> {
        let req = SteadyStateRequest { variable_values: values(&a["values"])?, ..Default::default() };
        Ok(serde_json::to_value(self.session().steady_state(None, &req)?)?)
    }

    fn scan(&self, a: &Value, ctx: &Ctx) -> Result<Value, Error> {
        let p = a["parameter"].as_str().ok_or_else(|| Error::value("parameter is required."))?;
        let xs: Vec<f64> = match a["values"].as_array().filter(|v| !v.is_empty()) {
            Some(v) => v.iter().map(|x| x.as_f64().ok_or_else(|| Error::value("values must be numbers."))).collect::<Result<_, _>>()?,
            None => {
                let (Some(lo), Some(hi)) = (a["start"].as_f64(), a["stop"].as_f64()) else { return Err(Error::value("Give values or start/stop.")) };
                let n = a["steps"].as_u64().unwrap_or(11).clamp(2, 1000) as usize;
                if a["log"].as_bool().unwrap_or(false) {
                    if lo <= 0.0 || hi <= 0.0 { return Err(Error::value("A log scan needs start and stop > 0.")); }
                    (0..n).map(|i| lo * (hi / lo).powf(i as f64 / (n - 1) as f64)).collect()
                } else { (0..n).map(|i| lo + (hi - lo) * i as f64 / (n - 1) as f64).collect() }
            }
        };
        let tc = a["mode"] == "time_course";
        let (mut out, mut bytes, mut failed) = (vec![], 0, vec![]);
        for (i, &x) in xs.iter().enumerate() {
            if ctx.cancelled() { return Ok(json!({"parameter": p, "results": out, "cancelled": true})); }
            // the reply has a size cap: stop at it and return the points done, instead of failing the whole scan at the end
            if bytes > MAX_RESULT * 9 / 10 {
                return Ok(json!({"parameter": p, "results": out, "cancelled": false, "truncated": true,
                    "note": format!("Stopped after {i} of {} values: more would exceed the {} MB reply limit. Ask for fewer points, selections or values.",
                        xs.len(), MAX_RESULT / 1_000_000)}));
            }
            let vals = json!({p: x});
            let r = if tc {
                self.simulate(&json!({"end": a["end"].as_f64().unwrap_or(10.0), "points": a["points"].as_u64().unwrap_or(101), "selections": a["selections"], "values": vals}), ctx)
            } else {
                (|| {
                    let mut session = self.session();
                    let selection = simulation_selection(&mut session, &a["selections"])?;
                    let req = SteadyStateRequest { variable_values: values(&vals)?, ..Default::default() };
                    let (value, selected) = session.steady_state_selected(None, &req, &selection)?;
                    if let Some(s) = selection.iter().find(|s| !selected.iter().any(|c| c.name == **s)) {
                        return Err(Error::value(format!("selection '{s}' is not a species or ODE state; a steady-state scan returns only those.")));
                    }
                    let concentrations: Map<_, _> = selected.into_iter().map(|c| (c.name, json!(c.value))).collect();
                    Ok(json!({"value": value, "concentrations": concentrations}))
                })()
            };
            let mut row = json!({"x": x});
            match r { // one failing point is reported, not hidden
                Ok(Value::Object(m)) => row.as_object_mut().unwrap().extend(m),
                Ok(other) => row["result"] = other,
                Err(e) => { row["error"] = json!(e.to_string()); failed.push(e); }
            }
            bytes += row.to_string().len();
            out.push(row);
            ctx.progress(json!({"done": i + 1, "total": xs.len()}));
        }
        // no point worked (an unknown parameter, no steady state): that is an error, not a result
        if failed.len() == out.len() { if let Some(e) = failed.into_iter().next() { return Err(e); } }
        Ok(json!({"parameter": p, "results": out, "cancelled": false}))
    }

    fn propose(&self, a: &Value) -> Result<Value, Error> {
        let src = self.source()?;
        let params: Vec<(String, f64)> = match a["parameters"].as_object().filter(|m| !m.is_empty()) {
            Some(_) => values(&a["parameters"])?,
            None => {
                // the fixed values that the fit used too, and no parameter that only a condition has
                values(&self.fit(&a["fit_id"])?["result"]["modelValues"])?
            }
        };
        let (new, missing) = hwacha_pathway::set_values(&src, &params)?;
        let mut out = json!({"antimony": new, "parameters": params.iter().map(|(k, v)| (k.clone(), json!(v))).collect::<Map<_, _>>(),
                             "notFound": missing, "diff": hwacha_pathway::diff(&src, &new)});
        if a["write"].as_bool().unwrap_or(false) { out["written"] = json!(self.write(a["path"].as_str().unwrap_or("model_proposed.ant"), &new)?); }
        Ok(out)
    }

    fn fit(&self, id: &Value) -> Result<Value, Error> {
        let fits = self.fits.lock().unwrap();
        let i = match id.as_u64() { Some(i) => i as usize, None => fits.len().checked_sub(1).ok_or_else(|| Error::new("LookupError", "No fit has run in this session."))? };
        let f = fits.get(i).ok_or_else(|| Error::new("LookupError", format!("No fit {i} in this session.")))?;
        Ok(json!({"fit_id": i, "problem": f["problem"], "result": f["result"], "wallSec": f["wallSec"]}))
    }
}

fn strings(v: &Value) -> Option<Vec<String>> {
    v.as_array().filter(|a| !a.is_empty()).map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect())
}

fn simulation_selection(session: &mut Session, requested: &Value) -> Result<Vec<String>, Error> {
    match strings(requested).filter(|s| !s.is_empty()) {
        Some(selection) => Ok(selection),
        None => Ok(hwacha::sim::default_variables(&session.load_model(None)?)),
    }
}

fn values(v: &Value) -> Result<Values, Error> {
    v.as_object().into_iter().flatten()
        .map(|(k, x)| x.as_f64().map(|x| (k.clone(), x)).ok_or_else(|| Error::value(format!("values.{k} must be a number."))))
        .collect()
}

/// `v` against the tool's own input schema, so a wrong, missing or misspelled argument is an error, not a default.
/// Covers the keywords `tools` uses. A null named argument counts as absent, and 50.0 is an integer (made one here).
fn check(schema: &Value, v: &mut Value, at: &str) -> Result<(), Error> {
    let bad = |what: String| Err(Error::value(format!("{at} {what}")));
    let known = || schema["properties"].as_object().filter(|n| !n.is_empty())
        .map_or("It takes none.".into(), |n| format!("Known: {}.", n.keys().cloned().collect::<Vec<_>>().join(", ")));
    if let Some(options) = schema["oneOf"].as_array() {
        if options.iter().any(|o| check(o, &mut v.clone(), at).is_ok()) { return Ok(()); }
        return bad(format!("is not valid: {}", schema["description"].as_str().unwrap_or_default()));
    }
    if let Some(options) = schema["enum"].as_array() {
        if !options.contains(v) { return bad(format!("must be one of {}, not {v}.", options.iter().map(Value::to_string).collect::<Vec<_>>().join(", "))); }
    }
    let types: Vec<&str> = schema["type"].as_array().map_or_else(|| schema["type"].as_str().into_iter().collect(), |a| a.iter().filter_map(Value::as_str).collect());
    if types.contains(&"integer") && let Some(x) = v.as_f64().filter(|x| v.is_f64() && x.fract() == 0.0 && x.abs() < 9e15) { *v = json!(x as i64); }
    let fits = |t: &&str| match *t {
        "integer" => v.is_i64() || v.is_u64(), "number" => v.is_number(), "string" => v.is_string(), "boolean" => v.is_boolean(),
        "array" => v.is_array(), "null" => v.is_null(), _ => v.is_object(),
    };
    if !types.is_empty() && !types.iter().any(fits) { return bad(format!("must be of type {}, not {}.", types.join(" or "), v.to_string().chars().take(80).collect::<String>())); }
    if let Some(x) = v.as_f64() {
        if let Some(lo) = schema["minimum"].as_f64().filter(|lo| x < *lo) { return bad(format!("must be at least {lo}, not {v}.")); }
        if let Some(hi) = schema["maximum"].as_f64().filter(|hi| x > *hi) { return bad(format!("must be at most {hi}, not {v}.")); }
    }
    match v {
        Value::Array(a) if schema["items"].is_object() => for (i, x) in a.iter_mut().enumerate() { check(&schema["items"], x, &format!("{at}[{i}]"))?; },
        Value::Object(m) => {
            let named = schema["properties"].as_object();
            for k in schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                if m.get(k).is_none_or(Value::is_null) { return bad(format!("must include '{k}'. {}", known())); }
            }
            for (k, x) in m {
                if let Some(s) = named.and_then(|n| n.get(k)) {
                    if !x.is_null() { check(s, x, k)?; }
                } else if schema["additionalProperties"] == false {
                    return bad(format!("cannot include '{k}'. {}", known()));
                } else if schema["additionalProperties"].is_object() {
                    check(&schema["additionalProperties"], x, &format!("{at}.{k}"))?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Text as glyph outlines (resvg here draws no fonts).
fn plot_text(s: &str, size: f64, x: f64, y: f64, anchor: f64) -> String {
    format!(r##"<path fill="#222" d="{}"/>"##, pd_core::text::text_path(s, size, x - anchor * pd_core::text::text_width(s, size), y))
}

fn plot_range(v: impl Iterator<Item = f64>, pad: f64) -> (f64, f64) {
    let (lo, hi) = v.filter(|x| x.is_finite()).fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), x| (a.min(x), b.max(x)));
    let (lo, hi) = if !lo.is_finite() { (0.0, 1.0) } else if hi - lo <= 1e-9 * hi.abs().max(lo.abs()) {
        let d = if hi == 0.0 { 0.5 } else { 0.5 * hi.abs() };
        (lo - d, hi + d)
    } else { (lo, hi) };
    (lo - pad * (hi - lo), hi + pad * (hi - lo))
}

/// A tick label with the digits that tell it from the next one, `step` away.
fn plot_num(v: f64, step: f64) -> String {
    let digits = 2 - step.log10().floor() as i32;
    if v.abs() < 1e-6 * step { return "0".into(); }
    if digits > 6 || v.abs() >= 1e6 { return format!("{v:.*e}", (digits + v.abs().log10().floor() as i32).max(0) as usize); }
    let s = format!("{v:.*}", digits.max(0) as usize);
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').into() } else { s }
}

/// Opening SVG with axes, coordinate transforms and the first legend entry's origin.
fn plot_frame(title: &str, xl: &str, yl: &str, (x0, x1): (f64, f64), (y0, y1): (f64, f64))
    -> (String, impl Fn(f64) -> f64, impl Fn(f64) -> f64, (f64, f64)) {
    let (w, h, l, r, t, b) = (960.0, 600.0, 90.0, 190.0, 50.0, 70.0);
    let px = move |v: f64| l + (v - x0) / (x1 - x0) * (w - l - r);
    let py = move |v: f64| h - b - (v - y0) / (y1 - y0) * (h - t - b);
    let mut o = format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}"><rect width="{w}" height="{h}" fill="#fff"/>"##);
    o += &format!(r##"<rect x="{l}" y="{t}" width="{}" height="{}" fill="none" stroke="#444"/>"##, w - l - r, h - t - b);
    for i in 0..=5 {
        let f = i as f64 / 5.0;
        let (xv, yv) = (x0 + f * (x1 - x0), y0 + f * (y1 - y0));
        o += &format!(r##"<path stroke="#ddd" d="M{0} {t}V{1}M{l} {2}H{3}"/>"##, px(xv), h - b, py(yv), w - r);
        o += &plot_text(&plot_num(xv, (x1 - x0) / 5.0), 13.0, px(xv), h - b + 20.0, 0.5);
        o += &plot_text(&plot_num(yv, (y1 - y0) / 5.0), 13.0, l - 8.0, py(yv) + 4.0, 1.0);
    }
    o += &plot_text(title, 18.0, (l + w - r) / 2.0, t - 18.0, 0.5);
    o += &plot_text(xl, 15.0, (l + w - r) / 2.0, h - 22.0, 0.5);
    o += &format!(r##"<g transform="rotate(-90 22 {0})">{1}</g>"##, (t + h - b) / 2.0, plot_text(yl, 15.0, 22.0, (t + h - b) / 2.0, 0.5));
    (o, px, py, (w - r + 14.0, t + 10.0))
}

fn plot_svg(title: &str, xl: &str, yl: &str, x: &[f64], series: &[(String, Vec<f64>)]) -> String {
    const COLORS: [&str; 10] = ["#1f77b4", "#ff7f0e", "#2ca02c", "#d62728", "#9467bd", "#8c564b", "#e377c2", "#7f7f7f", "#bcbd22", "#17becf"];
    let (mut o, px, py, (lx, ly)) = plot_frame(title, xl, yl, plot_range(x.iter().copied(), 0.0),
        plot_range(series.iter().flat_map(|(_, v)| v.iter().copied()), 0.04));
    for (i, (name, ys)) in series.iter().enumerate() {
        let c = COLORS[i % COLORS.len()];
        let d: String = x.iter().zip(ys).filter(|(a, b)| a.is_finite() && b.is_finite())
            .enumerate().map(|(j, (a, b))| format!("{}{:.2} {:.2}", if j == 0 { 'M' } else { 'L' }, px(*a), py(*b))).collect();
        o += &format!(r##"<path fill="none" stroke="{c}" stroke-width="2" d="{d}"/>"##);
        let y = ly + 22.0 * i as f64;
        o += &format!(r##"<path stroke="{c}" stroke-width="3" d="M{lx} {y}h24"/>"##);
        o += &plot_text(name, 14.0, lx + 30.0, y + 5.0, 0.0);
    }
    o + "</svg>"
}

fn bifurcation_marker(label: &str, x: f64, y: f64) -> String {
    let r = 4.5;
    let shape = match label {
        "LP" => format!(r#"<rect x="{}" y="{}" width="6.4" height="6.4"/>"#, x - 3.2, y - 3.2),
        "BP" => format!(r#"<path d="M{x} {}l{r} {r}l-{r} {r}l-{r} -{r}Z"/>"#, y - r),
        "H" => format!(r#"<circle cx="{x}" cy="{y}" r="{r}"/>"#),
        _ => format!(r#"<path transform="rotate(45 {x} {y})" d="M{} {}h2v3.5h3.5v2h-3.5v3.5h-2v-3.5h-3.5v-2h3.5Z"/>"#, x - 1.0, y - r),
    };
    format!(r##"<g fill="#222">{shape}</g>"##)
}

fn bifurcation_svg(title: &str, xl: &str, yl: &str, yi: usize, branches: &[Value], special: &[Value]) -> String {
    const COLOR: &str = "#0072b2";
    let at = |p: &Value| Some((p["p"].as_f64()?, p["u"][yi].as_f64()?));
    let coords = branches.iter().flat_map(|b| b["points"].as_array().into_iter().flatten()).chain(special).filter_map(at);
    let (mut o, px, py, (lx, mut ly)) = plot_frame(title, xl, yl,
        plot_range(coords.clone().map(|(p, _)| p), 0.04), plot_range(coords.map(|(_, y)| y), 0.04));
    let line = |d: &str, stable: bool| {
        let stroke = if stable { r#"stroke-width="2""# } else { r#"stroke-width="1.6" stroke-dasharray="7 7""# };
        format!(r#"<path fill="none" stroke="{COLOR}" {stroke} d="{d}"/>"#)
    };
    for b in branches {
        let pts = b["points"].as_array().map_or(&[][..], Vec::as_slice);
        for pts in pts.split(|p| at(p).is_none()) {
            if let [p] = pts {
                let (x, y) = at(p).unwrap();
                o += &format!(r#"<circle cx="{}" cy="{}" r="2" fill="{COLOR}"/>"#, px(x), py(y));
            }
            let mut i = 0;
            while i + 1 < pts.len() {
                let stable = pts[i]["stable"] == true;
                let mut j = i + 1;
                while j + 1 < pts.len() && (pts[j]["stable"] == true) == stable { j += 1; }
                let d: String = pts[i..=j].iter().filter_map(at).enumerate()
                    .map(|(k, (x, y))| format!("{}{:.2} {:.2}", if k == 0 { 'M' } else { 'L' }, px(x), py(y))).collect();
                o += &line(&d, stable);
                i = j;
            }
        }
    }
    for (stable, label) in [(true, "stable (solid)"), (false, "unstable (dashed)")] {
        o += &line(&format!("M{lx} {ly}h24"), stable);
        o += &plot_text(label, 14.0, lx + 30.0, ly + 5.0, 0.0);
        ly += 22.0;
    }
    let mut labels = std::collections::HashSet::new();
    for (i, s) in special.iter().enumerate() {
        let label = s["label"].as_str().unwrap_or("?");
        if let Some((x, y)) = at(s) {
            let (x, y) = (px(x), py(y));
            o += &bifurcation_marker(label, x, y);
            o += &plot_text(&format!("{label}{}", i + 1), 11.5, x + 9.0, y - 7.0, 0.0);
        }
        if labels.insert(label) {
            o += &bifurcation_marker(label, lx + 12.0, ly);
            o += &plot_text(label, 14.0, lx + 30.0, ly + 5.0, 0.0);
            ly += 22.0;
        }
    }
    o + "</svg>"
}

fn example(e: &hwacha::project::Example) -> Value {
    json!({"name": e.name, "preset": e.preset.map(|(start, end, points)| json!({"start": start, "end": end, "points": points})), "xAxis": e.x_axis, "user": e.path.is_some()})
}

/// The interaction map on a circle: green arrow activation, red T-bar inhibition, dashed when the sign changes along the orbit.
fn interaction_svg(m: &hwacha_engine::InteractionMap) -> String {
    let (w, n, r) = (800.0, m.nodes.len().max(1) as f64, 28.0);
    let at = |i: usize| { let a = i as f64 / n * std::f64::consts::TAU - std::f64::consts::FRAC_PI_2; (w / 2.0 + 0.36 * w * a.cos(), w / 2.0 + 0.36 * w * a.sin()) };
    let idx = |s: &str| m.nodes.iter().position(|x| x.name == s).unwrap_or(0);
    let mut o = format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{w}" viewBox="0 0 {w} {w}"><rect width="{w}" height="{w}" fill="#fff"/>"##);
    for e in &m.edges {
        let (c, (a, b)) = (if e.sign > 0 { "#15803d" } else { "#b91c1c" }, (at(idx(&e.source)), at(idx(&e.target))));
        let dash = if e.sign_constancy == "changes" { r#" stroke-dasharray="8 5""# } else { "" };
        if e.source == e.target { o += &format!(r#"<circle cx="{}" cy="{}" r="11" fill="none" stroke="{c}" stroke-width="2"{dash}/>"#, a.0, a.1 - r - 11.0); continue; }
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let l = (dx * dx + dy * dy).sqrt();
        let (ux, uy) = (dx / l, dy / l);
        let (nx, ny) = (-uy * 6.0, ux * 6.0); // opposite edges side by side
        let (s, t) = ((a.0 + ux * r + nx, a.1 + uy * r + ny), (b.0 - ux * (r + 2.0) + nx, b.1 - uy * (r + 2.0) + ny));
        o += &format!(r#"<path d="M{} {}L{} {}" stroke="{c}" stroke-width="2.5"{dash}/>"#, s.0, s.1, t.0, t.1);
        let (px, py) = (-uy * 8.0, ux * 8.0);
        o += &if e.sign > 0 {
            format!(r#"<path d="M{} {}L{} {}L{} {}Z" fill="{c}"/>"#, t.0, t.1, t.0 - ux * 13.0 + px, t.1 - uy * 13.0 + py, t.0 - ux * 13.0 - px, t.1 - uy * 13.0 - py)
        } else {
            format!(r#"<path d="M{} {}L{} {}" stroke="{c}" stroke-width="3.5"/>"#, t.0 + px, t.1 + py, t.0 - px, t.1 - py)
        };
    }
    for (i, nd) in m.nodes.iter().enumerate() {
        let (x, y) = at(i);
        o += &format!(r##"<circle cx="{x}" cy="{y}" r="{r}" fill="#f5f7fa" stroke="#444" stroke-width="1.5"/><path fill="#222" d="{}"/>"##,
                      pd_core::text::text_path(&nd.name, 15.0, x - pd_core::text::text_width(&nd.name, 15.0) / 2.0, y + 5.0));
    }
    o + "</svg>"
}

/// The `ops` of `pathway_edit` and `app_pathway_edit`, with each operation's fields: a model sees only this schema.
fn edit_ops() -> Value {
    let side = json!({"type": ["string", "array"], "items": {}, "description": "addReaction: as text, \"2 A + B\", or a list of species ids."});
    json!({"type": "array", "items": {"type": "object", "required": ["op"], "additionalProperties": true, "properties": {
        "op": {"type": "string", "enum": ["addSpecies", "removeSpecies", "renameSpecies", "addReaction", "removeReaction", "setRateLaw", "setValue",
            "annotate", "unannotate", "setLayout"]},
        "id": {"type": "string", "description": "The species, reaction or parameter; for addSpecies and addReaction the new name. Only setLayout and addReaction (named J1, J2, ...) can go without."},
        "value": {"type": "number", "description": "setValue: the new parameter value or initial value."},
        "newId": {"type": "string", "description": "renameSpecies: the new name."},
        "initial": {"type": "number", "description": "addSpecies: initial value (default 0)."},
        "compartment": {"type": "string", "description": "addSpecies."}, "boundary": {"type": "boolean", "description": "addSpecies: held constant."},
        "cascade": {"type": "boolean", "description": "removeSpecies: also remove the reactions that use it."},
        "reactants": side, "products": side, "reversible": {"type": "boolean", "description": "addReaction (default true)."},
        "rate": {"type": "string", "description": "addReaction, setRateLaw: the rate law, for example k1*S1."},
        "uri": {"type": "string", "description": "annotate, unannotate."}, "qualifier": {"type": "string", "description": "annotate, unannotate (default is)."},
        "positions": {"type": "object", "description": "setLayout: {\"S1\": {\"x\": 0, \"y\": 0}}."}
    }}, "description": "Edits in order, for example [{\"op\": \"setValue\", \"id\": \"k1\", \"value\": 0.3}]."})
}

fn obj(props: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": props, "required": required, "additionalProperties": false})
}

/// 'calib.parseData' -> 'calib_parse_data'
fn tool_name(h: &str) -> String {
    let mut s = String::new();
    let mut prev = ' ';
    for c in h.chars() {
        if c.is_ascii_uppercase() && (prev.is_ascii_lowercase() || prev.is_ascii_digit()) { s.push('_'); }
        s.push(if c == '.' { '_' } else { c.to_ascii_lowercase() });
        prev = c;
    }
    s
}

#[cfg(test)]
mod tests {
    #[test]
    fn small_values_fill_the_plot() {
        let range = super::plot_range([0.0, 5e-10].into_iter(), 0.0);
        assert_eq!(range, (0.0, 5e-10));
        let labels = |lo: f64, hi: f64| (0..=5).map(|i| super::plot_num(lo + (hi - lo) * i as f64 / 5.0, (hi - lo) / 5.0)).collect::<Vec<_>>();
        assert_eq!(labels(0.0, 5e-10), ["0", "1.00e-10", "2.00e-10", "3.00e-10", "4.00e-10", "5.00e-10"]);
        assert_eq!(labels(0.0, 20.0), ["0", "4", "8", "12", "16", "20"]);
        assert_eq!(labels(0.0, 1000.0), ["0", "200", "400", "600", "800", "1000"]);
        let (lo, hi) = super::plot_range([3.0, 3.0].into_iter(), 0.0);
        assert!(lo < 3.0 && hi > 3.0 && super::plot_range([0.0].into_iter(), 0.0) == (-0.5, 0.5));
    }

    #[test]
    fn names_and_parameter_update() {
        assert_eq!(super::tool_name("calib.parseData"), "calib_parse_data");
        assert_eq!(super::tool_name("export.sedml"), "export_sedml");
        let (t, miss) = hwacha_pathway::set_values("k1 = 0.5; k10 = 2\nk2=1\n", &[("k1".into(), 0.75), ("k3".into(), 3.0)]).unwrap();
        assert_eq!(t, "k1 = 0.75; k10 = 2\nk2=1\nk3 = 3;\n");
        assert_eq!(miss, vec!["k3"]);
        // the comment stays, init([A]) is A's own assignment, a new value goes inside the model block, a rule is refused
        let src = "model m()\n  J1: A -> ; k1*A\n  A = 1; k1 = 0.5 // Smith 2001\n  r := 2*A\nend\n";
        let (t, _) = hwacha_pathway::set_values(src, &[("k1".into(), 0.7), ("init([A])".into(), 3.0), ("k3".into(), 2.0)]).unwrap();
        assert_eq!(t, "model m()\n  J1: A -> ; k1*A\n  A = 3; k1 = 0.7 // Smith 2001\n  r := 2*A\n  k3 = 2;\nend\n");
        assert!(hwacha_pathway::set_values(src, &[("r".into(), 1.0)]).is_err());
    }
}
