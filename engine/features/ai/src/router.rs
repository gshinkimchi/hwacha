//! The Skill router (port of server/features/skill_router.py).
//!
//! Before a turn, one provider - Jev (TypeSafe's hosted API, needs a key) or Layla (the local
//! fine-tuned model, crate `hwacha-layla`, loaded once and kept warm) - estimates for each Skill not yet loaded
//! the probability that the next steps need it. Confident (>= 0.85, auto-load on) -> the SKILL.md
//! goes into the turn, at most 3; likely (>= 0.5) -> a one-line hint; otherwise nothing. Off,
//! keyless, failing or slow, the turn runs exactly as without it: `route` never fails.
//! Jev receives only the latest message (<= 2,000 chars), loaded Skill names, recent message roles,
//! whether a model is present, the step number and the Skill descriptions; never the model text or
//! earlier message bodies. The key is used only in the Authorization header. Layla runs in process.
use crate::skills;
use hwacha_engine::serde_json::{json, Map, Value};
use std::time::{Duration, Instant};

#[cfg(feature = "layla")]
mod layla {
    use super::*;
    use hwacha_layla::Layla;
    use std::sync::{mpsc, Arc, Mutex};

    // ponytail: one warm model per process, one load at a time; a call past the deadline is abandoned, not killed.
    static WARM: Mutex<Option<Arc<Layla>>> = Mutex::new(None);
    /// The first call loads the model (~840 MB); warm calls are fast.
    const LAYLA_TIMEOUT: Duration = Duration::from_secs(20);

    pub fn status() -> Value {
        let home = hwacha_layla::home();
        let missing = hwacha_layla::missing(&home);
        json!({"ready": missing.is_empty(), "home": home.display().to_string(), "missing": missing})
    }

    fn warm() -> Result<Arc<Layla>, String> {
        let mut w = WARM.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(l) = &*w { return Ok(l.clone()); }
        let l = Arc::new(Layla::load(&hwacha_layla::home().join("checkpoint"))?);
        *w = Some(l.clone());
        Ok(l)
    }

    /// Load (once) and predict on a worker thread; give up after the deadline. A failure drops the
    /// warm model so the next call reloads it.
    pub fn predict(state: &Value, questions: &Map<String, Value>) -> Result<Map<String, Value>, String> {
        let home = hwacha_layla::home();
        let missing = hwacha_layla::missing(&home);
        if !missing.is_empty() {
            return Err(format!("Layla is not set up: missing {}. Download it in the assistant settings.", missing.join(" and ")));
        }
        let (tx, rx) = mpsc::channel();
        let (state, q) = (state.clone(), Value::Object(questions.clone()));
        std::thread::spawn(move || {
            let r = warm().and_then(|l| l.predict(&state, &q));
            if r.is_err() { *WARM.lock().unwrap_or_else(|e| e.into_inner()) = None; }
            let _ = tx.send(r);
        });
        let p = rx.recv_timeout(LAYLA_TIMEOUT)
            .map_err(|_| format!("Layla call timed out after {}s", LAYLA_TIMEOUT.as_secs()))??;
        Ok(p.into_iter().map(|(k, v)| (k, json!(v))).collect())
    }

    pub fn install(progress: &dyn Fn(u64, u64), cancel: &std::sync::atomic::AtomicBool) -> Result<(), String> {
        hwacha_layla::install(&hwacha_layla::home(), progress, cancel)
    }
}

#[cfg(not(feature = "layla"))]
mod layla {
    use super::*;
    const NONE: &str = "This build of Hwacha has no Layla support.";
    pub fn status() -> Value { json!({"ready": false, "home": "", "missing": [NONE]}) }
    pub fn predict(_: &Value, _: &Map<String, Value>) -> Result<Map<String, Value>, String> { Err(NONE.into()) }
    pub fn install(_: &dyn Fn(u64, u64), _: &std::sync::atomic::AtomicBool) -> Result<(), String> { Err(NONE.into()) }
}

pub use layla::{install as layla_install, status as layla_status};

/// Layla's answers restricted to the asked Skills, each a probability.
fn predict(cfg: &Value, state: &Value, ask: &Map<String, Value>, url: &str, timeout: Duration) -> Result<Map<String, Value>, String> {
    if cfg["provider"] == "jev" { return jev(url, key(cfg).unwrap_or_default(), state, ask, timeout); }
    let r = layla::predict(state, ask)?;
    let p: Map<String, Value> = r.into_iter().filter(|(k, _)| ask.contains_key(k)).collect();
    if p.is_empty() || p.values().any(|v| !v.as_f64().is_some_and(|x| (0.0..=1.0).contains(&x))) {
        return Err("Layla returned invalid answers".into());
    }
    Ok(p)
}

pub const JEV_URL: &str = "https://api.typesafe.ai/v1/systemone";
/// Pinned: the thresholds are tuned against one version; "latest" can move under them.
const JEV_MODEL: &str = "jev-1.13.0";
const AUTO: f64 = 0.85;
const HINT: f64 = 0.5;
const MAX_AUTO: usize = 3;
pub const TIMEOUT: Duration = Duration::from_secs(2);

fn key(cfg: &Value) -> Option<&str> { cfg["key"].as_str().filter(|k| !k.trim().is_empty()) }

pub fn active(cfg: &Value) -> bool {
    cfg["enabled"] == true && (cfg["provider"] == "layla" || (cfg["provider"] == "jev" && key(cfg).is_some()))
}

/// The only Jev-specific code. Errors are fixed texts, safe to show.
fn jev(url: &str, key: &str, state: &Value, questions: &Map<String, Value>, timeout: Duration) -> Result<Map<String, Value>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(timeout)).max_redirects(0)
        .http_status_as_error(false).build().into();
    let body = json!({"model": JEV_MODEL, "state": state, "questions": questions}).to_string();
    let resp = agent.post(url).header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json").send(body)
        .map_err(|e| if matches!(e, ureq::Error::Timeout(_)) { "Jev timed out" } else { "Jev is unreachable" }.to_string())?;
    let status = resp.status().as_u16();
    if status == 401 || status == 403 { return Err("Jev rejected the API key".into()); }
    if !(200..300).contains(&status) { return Err(format!("Jev HTTP {status}")); }
    let text = resp.into_body().with_config().limit(1 << 20).read_to_string()
        .map_err(|e| if matches!(e, ureq::Error::Timeout(_)) { "Jev timed out" } else { "Jev returned invalid answers" }.to_string())?;
    let invalid = || "Jev returned invalid answers".to_string();
    let v: Value = hwacha_engine::serde_json::from_str(&text).map_err(|_| invalid())?;
    let answers = v["answers"].as_object().ok_or_else(invalid)?;
    let mut p = Map::new();
    for k in questions.keys() {
        if let Some(a) = answers.get(k) {
            let x = a.get("noul").and_then(Value::as_f64).filter(|x| (0.0..=1.0).contains(x)).ok_or_else(invalid)?;
            p.insert(k.clone(), json!(x));
        }
    }
    if p.is_empty() { return Err(invalid()); }
    Ok(p)
}

/// The frontmatter description, folded (`description: >`) or inline.
pub fn describe(md: &str) -> String {
    let mut lines = md.split_inclusive('\n');
    let Some(first) = lines.by_ref().find(|l| l.starts_with("description:")) else { return String::new() };
    let head = first["description:".len()..].trim_start_matches([' ', '\t']).trim_end_matches(['\n', '\r']);
    let head = if matches!(head.trim(), ">" | "|" | ">-" | "|-") { "" } else {
        let h = head.strip_prefix(['"', '\'']).unwrap_or(head);
        h.strip_suffix(['"', '\'']).unwrap_or(h)
    };
    let mut out = head.to_string();
    for l in lines.take_while(|l| l.starts_with([' ', '\t']) && l.ends_with('\n')) {
        out.push(' ');
        out.push_str(l);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// One 'noul' question per Skill.
pub fn questions() -> Map<String, Value> {
    skills().into_iter().map(|(name, md)| (name.to_string(), json!({"type": "noul", "instructions": format!(
        "Given the request and what the agent has already done, will the agent's NEXT steps need the '{name}' Skill? \
         That Skill covers: {}", describe(md))}))).collect()
}

/// p -> (auto, hint) as [name, p] pairs, highest first. Pure.
pub fn decide(p: &Map<String, Value>, loaded: &[String], auto_on: bool) -> (Vec<Value>, Vec<Value>) {
    let mut v: Vec<(&String, f64)> = p.iter().filter_map(|(k, x)| Some((k, x.as_f64()?)))
        .filter(|(k, x)| !loaded.contains(k) && (HINT..=1.0).contains(x)).collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1));
    let (mut auto, mut hint) = (vec![], vec![]);
    for (k, x) in v {
        if auto_on && x >= AUTO && auto.len() < MAX_AUTO { auto.push(json!([k, x])) } else { hint.push(json!([k, x])) }
    }
    (auto, hint)
}

/// "build/change ... model/reaction/..." in one sentence: the provider was measured to miss
/// pathway-modeling for "build a model" (Python's MODEL_ASK regex).
pub fn model_ask(request: &str) -> bool {
    const VERBS: [&str; 11] = ["build", "write", "create", "make", "add", "change", "modify", "edit", "extend", "remove", "replace"];
    const NOUNS: [&str; 13] = ["model", "models", "reaction", "reactions", "kinetics", "feedback", "enzyme", "enzymes",
                               "species", "moiety", "moieties", "step", "steps"];
    let lower = request.to_lowercase();
    lower.split(['.', '?', '!', '\n']).any(|sentence| {
        let w: Vec<&str> = sentence.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|s| !s.is_empty()).collect();
        let noun = |j: usize| NOUNS.contains(&w[j]) || (matches!(w[j], "law" | "laws") && j > 0 && w[j - 1] == "rate");
        (0..w.len()).any(|i| {
            let after = if VERBS.contains(&w[i]) { i + 1 } else if w[i] == "set" && w.get(i + 1) == Some(&"up") { i + 2 } else { return false };
            (after..w.len()).any(noun)
        })
    })
}

fn empty(ms: u128) -> Value { json!({"auto": [], "hint": [], "ms": ms}) }

/// Never fails: any failure is {auto: [], hint: [], ms, error}.
pub fn route(cfg: &Value, request: &str, loaded: &[String], recent: &[String], has_model: bool, step: usize,
             url: &str, timeout: Duration) -> Value {
    let t0 = Instant::now();
    if !active(cfg) { return empty(0); }
    let known = questions();
    let loaded: Vec<String> = loaded.iter().filter(|k| known.contains_key(*k)).cloned().collect();
    let ask: Map<String, Value> = known.into_iter().filter(|(k, _)| !loaded.contains(k)).collect();
    if ask.is_empty() { return empty(0); }
    let request: String = request.chars().take(2000).collect();
    let state = json!({"request": request, "loaded": loaded, "recent": recent[recent.len().saturating_sub(6)..],
                       "model": if has_model { "has model" } else { "empty" }, "step": step});
    match predict(cfg, &state, &ask, url, timeout) {
        Ok(mut p) => {
            if ask.contains_key("pathway-modeling") && model_ask(&request) { p.insert("pathway-modeling".into(), json!(1)); }
            let (auto, hint) = decide(&p, &loaded, cfg["auto"] == true);
            json!({"auto": auto, "hint": hint, "ms": t0.elapsed().as_millis()})
        }
        // Like the Python: no forced pathway-modeling on failure, so a failed turn equals a router-off one.
        Err(e) => { let mut v = empty(t0.elapsed().as_millis()); v["error"] = json!(e); v }
    }
}

/// The settings Test button: one fixed routing call, which should say tellurium. Warms Layla too.
pub fn test(cfg: &Value, url: &str) -> Value {
    let t0 = Instant::now();
    let provider = cfg["provider"].as_str().unwrap_or("");
    if provider != "jev" && provider != "layla" { return json!({"ok": false, "error": "Select Layla or Jev"}); }
    if provider == "jev" && key(cfg).is_none() { return json!({"ok": false, "provider": "jev", "error": "the Jev key is empty"}); }
    let state = json!({"request": "simulate this model for 100 seconds", "loaded": [], "recent": [], "model": "has model", "step": 0});
    match predict(cfg, &state, &questions(), url, Duration::from_secs(10)) {
        Ok(p) => json!({"ok": true, "provider": provider, "ms": t0.elapsed().as_millis(), "p": p}),
        Err(e) => json!({"ok": false, "provider": provider, "error": e}),
    }
}

// ---------------------------------------------------------------- text the model sees

/// CLI providers find the Skills at `skills/` in their project directory.
pub fn hint_line(hint: &[Value], can_read: bool) -> String {
    if hint.is_empty() { return String::new(); }
    let names: Vec<String> = hint.iter().map(|h| format!("{} ({:.2})", h[0].as_str().unwrap_or(""), h[1].as_f64().unwrap_or(0.0))).collect();
    let how = if can_read { "Open its SKILL.md under skills/." }
              else { "You cannot open Skill files in this chat; if your answer depends on one, say it was not loaded." };
    format!("\n\n[router] likely needed: {}. {how}", names.join(", "))
}

pub fn auto_block(auto: &[Value], can_read: bool) -> String {
    let mut out = String::new();
    for a in auto {
        let name = a[0].as_str().unwrap_or("");
        let tail = if can_read {
            format!("open the reference files it points to (under skills/{name}) before you rely on this Skill, as many of them and as often as you need.")
        } else {
            "you cannot open its reference files in this chat, so rely only on what this index says and say which parts of your \
             answer would need a reference file you could not read.".into()
        };
        let md = skills().into_iter().find(|(n, _)| *n == name).map(|(_, md)| md).unwrap_or("");
        out += &format!("\n\n[router] The {name} Skill's index is below; do not load it again. It is only the index: {tail}\n\n{md}");
    }
    out
}
