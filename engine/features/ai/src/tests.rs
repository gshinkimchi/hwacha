//! No network beyond 127.0.0.1 listeners in this file; no paid API is called. CLIs are fake shell scripts.
use super::*;
use hwacha_engine::Session;
use std::io::Write;
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

const ANT: &str = "model m\n  S1 -> S2; k1*S1\n  S1 = 10; k1 = 0.1\nend\n";

fn ctx() -> (Ctx, Arc<Mutex<Vec<Value>>>, Arc<AtomicBool>) {
    let events = Arc::new(Mutex::new(vec![]));
    let (e, cancel) = (events.clone(), Arc::new(AtomicBool::new(false)));
    (Ctx::new(Arc::new(Mutex::new(Session::new())), move |v| e.lock().unwrap().push(v), cancel.clone()), events, cancel)
}

fn deltas(ev: &Arc<Mutex<Vec<Value>>>) -> Vec<String> {
    ev.lock().unwrap().iter().filter_map(|e| e["delta"].as_str().map(String::from)).collect()
}

/// One-shot HTTP server: returns its base URL and a receiver for the raw request text.
/// `chunks` are written with a pause after each (milliseconds).
fn serve(status: &'static str, chunks: Vec<(&'static str, u64)>) -> (String, Receiver<String>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut buf = vec![];
        let mut b = [0u8; 4096];
        loop {
            let n = s.read(&mut b).unwrap();
            buf.extend_from_slice(&b[..n]);
            let t = String::from_utf8_lossy(&buf).to_string();
            if let Some(h) = t.find("\r\n\r\n") {
                let len = t[..h].lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                if buf.len() >= h + 4 + len { break; }
            }
            if n == 0 { break; }
        }
        let _ = tx.send(String::from_utf8_lossy(&buf).to_string());
        let _ = write!(s, "HTTP/1.1 {status}\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n");
        for (c, ms) in chunks {
            if s.write_all(c.as_bytes()).is_err() { return; }
            let _ = s.flush();
            thread::sleep(Duration::from_millis(ms));
        }
    });
    (url, rx)
}

fn user(text: &str) -> Value { json!([{"role": "user", "content": text}]) }

#[test]
fn local_server_with_a_key() {
    let list = || vec![("{\"data\": [{\"id\": \"m\"}]}", 0)];
    // an open server never sees the key
    let (url, rx) = serve("200 OK", list());
    assert_eq!(probe("L", &url, Some("secret")).unwrap(), json!({"label": "L", "endpoint": url, "models": ["m"], "needsKey": false}));
    assert!(!rx.recv().unwrap().contains("secret"));
    // one that refuses gets it on the second request; without a key it is listed as locked
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    thread::spawn(move || for s in l.incoming() {
        let (mut s, mut b) = (s.unwrap(), [0u8; 4096]);
        let n = s.read(&mut b).unwrap();
        let ok = String::from_utf8_lossy(&b[..n]).contains("Bearer secret");
        let (status, body) = if ok { ("200 OK", "{\"data\": [{\"id\": \"m\"}]}") } else { ("401 Unauthorized", "no") };
        write!(s, "HTTP/1.1 {status}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}", body.len()).unwrap();
    });
    let locked = json!({"label": "L", "endpoint": url, "models": [], "needsKey": true});
    assert_eq!(probe("L", &url, None).unwrap(), locked);
    assert_eq!(probe("L", &url, Some("wrong")).unwrap(), locked);
    assert_eq!(probe("L", &url, Some("secret")).unwrap()["models"], json!(["m"]));
}

#[test]
fn local_chat_goes_to_the_server_that_has_the_model() {
    let s = [json!({"endpoint": "a", "models": []}), json!({"endpoint": "b", "models": ["x"]}), json!({"endpoint": "c", "models": ["y"]})];
    let to = |base, model| pick_server(&s, base, model).map(|s| s["endpoint"].as_str().unwrap());
    assert_eq!((to(None, None), to(None, Some("y")), to(Some("c"), None), to(None, Some("z"))), (Some("b"), Some("c"), Some("c"), None));
}

#[test]
fn prompt_assembly() {
    let (c, _, _) = ctx();
    let sys = assistant_system(false);
    assert!(sys.starts_with("# Model scientist"), "frontmatter removed");
    assert!(sys.contains(SYSTEM) && sys.contains("You cannot open files in this chat") && sys.contains("A loaded index is not a used Skill"));
    assert!(assistant_system(true).contains("`skills/<name>/SKILL.md`"));
    let p = json!({"context": {"antimony": ANT, "selection": "k1 = 0.1", "calibration": {"cost": 1.5}, "validation": ""},
                   "messages": [{"role": "user", "content": "hi"}, {"role": "assistant", "content": "yo"},
                                {"role": "system", "content": "dropped"}, {"role": "user", "content": "raise k1"}],
                   "_instruction": "\n\nINSTR"});
    let s = system_with_context(&c, &p, false);
    assert!(s.contains(&format!("Current model (Antimony):\n```antimony\n{ANT}\n```")));
    assert!(s.contains("## Editor selection\n\n```antimony\n\nk1 = 0.1") && s.contains("## Calibration\n\n```json") && s.contains("\"cost\": 1.5"));
    assert!(!s.contains("## Validation"), "empty context is skipped");
    let h = api_history(&p, "\n\nSKILL").unwrap();
    assert_eq!(h.as_array().unwrap().len(), 3);
    assert_eq!(h[2]["content"], "raise k1\n\nINSTR\n\nSKILL");
    let cli = cli_prompt(&p["messages"], false).unwrap();
    assert!(cli.starts_with("Earlier conversation:\nUSER: hi\n\nASSISTANT: yo\n\n---\n\nraise k1"), "{cli}");
    assert_eq!(cli_prompt(&p["messages"], true).unwrap(), "raise k1");
    assert!(cli_prompt(&json!([]), false).is_err());
}

#[test]
fn proposals() {
    let t = "a\n```antimony\nmodel x\nend\n```\nb\n```python\nprint(1)\n```\n```ant\nmodel x\nend\n```\n```Antimony\nS1=2\n```";
    let c: Vec<_> = extract_proposals(t).iter().map(|p| p["content"].as_str().unwrap().to_string()).collect();
    assert_eq!(c, ["model x\nend\n", "S1=2\n"]);
    assert!(extract_proposals("no code").is_empty() && extract_proposals("```antimony\nunclosed").is_empty());
}

#[test]
fn detection_order() {
    let ids = |v: &Value| v["providers"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let all = provider_list(Some("/x/claude".into()), Some("/x/codex".into()), true, vec![json!({"label": "Ollama", "endpoint": "e", "models": ["m"]})]);
    assert_eq!(ids(&all), ["claude-code", "codex", "anthropic-key", "openai-key", "local"]);
    assert_eq!(all["default"], "claude-code");
    assert_eq!(provider_list(None, Some("/x/codex".into()), true, vec![])["default"], "codex");
    let key = provider_list(None, None, true, vec![]);
    assert_eq!(key["default"], "anthropic-key");
    assert_eq!(key["providers"][3]["available"], true);
    assert_eq!(provider_list(None, None, false, vec![json!({"label": "Ollama", "endpoint": "e", "models": ["m"]})])["default"], "local");
    // a server with no model, or one that still wants its key, cannot answer
    let empty = provider_list(None, None, false, vec![json!({"label": "Ollama", "endpoint": "e", "models": []}),
        json!({"label": "Atomic Chat", "endpoint": "a", "models": [], "needsKey": true})]);
    let local = &empty["providers"][4];
    assert!(local["available"] == false && local["detail"].as_str().unwrap().contains("Atomic Chat at a (needs its API key)"), "{local}");
    let none = provider_list(None, None, false, vec![]);
    assert!(none["default"].is_null() && none["providers"][0]["path"].is_null());
    assert!(find_cli("definitely-not-a-cli-xyz").is_none());
}

/// A reader that hands out 3 bytes at a time, splitting lines and UTF-8 sequences.
struct Trickle(Vec<u8>, usize);
impl Read for Trickle {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = 3.min(self.0.len() - self.1).min(buf.len());
        buf[..n].copy_from_slice(&self.0[self.1..self.1 + n]);
        self.1 += n;
        Ok(n)
    }
}

#[test]
fn sse_split_chunks_and_errors() {
    let s = ": ping\n\nevent: x\ndata: {\"a\":\"é1\"}\r\n\ndata: not json\ndata:{\"a\":2}\n\ndata: [DONE]\ndata: {\"a\":3}\n";
    let evs: Vec<Value> = sse_events(BufReader::with_capacity(4, Trickle(s.as_bytes().to_vec(), 0))).map(Result::unwrap).collect();
    assert_eq!(evs, [json!({"a": "é1"}), json!({"a": 2})]);
    let mut r = Reply::default();
    assert_eq!(r.anthropic(&json!({"type": "content_block_delta", "delta": {"type": "text_delta", "text": "hi"}})), Ok(Some("hi".into())));
    assert_eq!(r.anthropic(&json!({"type": "message_start"})), Ok(None));
    assert_eq!(r.anthropic(&json!({"type": "error", "error": {"message": "Overloaded"}})), Err("Overloaded".into()));
    assert_eq!(r.openai(&json!({"choices": [{"delta": {"content": "x"}}]})), Ok(Some("x".into())));
    assert_eq!(r.openai(&json!({"error": {"message": "quota"}})), Err("quota".into()));
}

/// Tool calls as real services stream them. Whole turns against the real tools: app/tests/ai_tools.rs.
#[test]
fn tool_calls_from_streams() {
    let openai = |chunks: &[Value], stop: &str| {
        let mut r = Reply::default();
        for c in chunks { r.openai(&json!({"choices": [{"delta": {"tool_calls": c}}]})).unwrap(); }
        r.openai(&json!({"choices": [{"delta": {}, "finish_reason": stop}]})).unwrap();
        r.finish()
    };
    // OpenAI: arguments in pieces, two calls interleaved by index; extra fields go back with the call
    let (m, c) = openai(&[json!([{"index": 0, "id": "a", "function": {"name": "simulate", "arguments": ""}, "extra_content": {"sig": 1}}]),
        json!([{"index": 1, "id": "b", "function": {"name": "mca", "arguments": ""}}]), json!([{"index": 0, "function": {"arguments": "{\"end\""}}]),
        json!([{"index": 0, "function": {"arguments": ": 5}"}}])], "tool_calls").ok().unwrap();
    assert_eq!((c[0].name.as_str(), c[0].args.clone(), c[1].id.as_str(), c[1].args.clone()), ("simulate", Ok(json!({"end": 5})), "b", Ok(json!({}))));
    assert_eq!(m["tool_calls"], json!([{"id": "a", "type": "function", "function": {"name": "simulate", "arguments": "{\"end\": 5}"}, "extra_content": {"sig": 1}},
                                       {"id": "b", "type": "function", "function": {"name": "mca", "arguments": "{}"}}]));
    // local servers: whole calls that all say index 0, finish_reason "stop"; no id; arguments as an object
    let (_, c) = openai(&[json!([{"index": 0, "id": "a", "function": {"name": "x", "arguments": "{}"}}]),
                          json!([{"index": 0, "id": "b", "function": {"name": "y", "arguments": "{}"}}])], "stop").ok().unwrap();
    assert_eq!(c.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["x", "y"]);
    let (_, c) = openai(&[json!([{"function": {"name": "x", "arguments": {"end": 1}}}])], "stop").ok().unwrap();
    assert_eq!((c[0].id.as_str(), c[0].args.clone()), ("call_0", Ok(json!({"end": 1}))));
    // bad JSON is an answer for the model; a call cut by the output limit never runs
    let bad = [json!([{"index": 0, "id": "a", "function": {"name": "x", "arguments": "{\"end\":"}}])];
    assert!(openai(&bad, "tool_calls").ok().unwrap().1[0].args.is_err());
    assert!(openai(&bad, "length").err().unwrap().message.contains("output limit"));
    assert!(openai(&bad, "content_filter").err().unwrap().message.contains("safety filter"));

    // Anthropic: thinking goes back unchanged with its signature; an empty text block does not
    let mut r = Reply::default();
    for e in [json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
              json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "sig"}}),
              json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
              json!({"type": "content_block_start", "index": 2, "content_block": {"type": "tool_use", "id": "t", "name": "simulate", "input": {}}}),
              json!({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "{\"end\""}}),
              json!({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": ":5}"}}),
              json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}})] { r.anthropic(&e).unwrap(); }
    let (m, c) = r.finish().ok().unwrap();
    assert_eq!(c[0].args, Ok(json!({"end": 5})));
    assert_eq!(m["content"], json!([{"type": "thinking", "thinking": "", "signature": "sig"},
                                    {"type": "tool_use", "id": "t", "name": "simulate", "input": {"end": 5}}]));
}

#[test]
fn anthropic_stream_and_mid_stream_error() {
    let (url, req) = serve("200 OK", vec![
        ("data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_de", 30),
        ("lta\",\"text\":\"Hello \"}}\n\nevent: ping\ndata: {\"type\":\"ping\"}\n\n", 30),
        ("data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"world\"}}\n\ndata: {\"type\":\"message_stop\"}\n\n", 0)]);
    let (c, ev, _) = ctx();
    let r = chat(&c, &json!({"provider": "anthropic-key", "apiKey": "sk-test-123", "baseUrl": url, "messages": user("hi"),
                             "context": {"antimony": ANT}})).unwrap();
    assert_eq!(r["text"], "Hello world");
    assert_eq!(deltas(&ev), ["Hello ", "world"]);
    let raw = req.recv().unwrap();
    assert!(raw.starts_with("POST /messages") && raw.contains("x-api-key: sk-test-123") && raw.contains("anthropic-version: 2023-06-01"));
    let body: Value = serde_json::from_str(&raw[raw.find("\r\n\r\n").unwrap() + 4..]).unwrap();
    assert_eq!(body["model"], ANTHROPIC_MODEL);
    assert!(body["system"].as_str().unwrap().contains("k1 = 0.1") && !body["system"].as_str().unwrap().contains("sk-test"));

    let (url, _) = serve("200 OK", vec![
        ("data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"part\"}}\n\n", 20),
        ("data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n", 0)]);
    let (c, _, _) = ctx();
    let e = chat(&c, &json!({"provider": "anthropic-key", "apiKey": "k", "baseUrl": url, "messages": user("hi")})).unwrap_err();
    assert_eq!(e.message, "Overloaded");

    let (url, _) = serve("401 Unauthorized", vec![("{\"error\":{\"message\":\"invalid x-api-key\"}}", 0)]);
    let (c, _, _) = ctx();
    let e = chat(&c, &json!({"provider": "anthropic-key", "apiKey": "k", "baseUrl": url, "messages": user("hi")})).unwrap_err();
    assert_eq!(e.message, "Anthropic API error 401: invalid x-api-key");
    let (c, _, _) = ctx();
    assert_eq!(chat(&c, &json!({"provider": "anthropic-key", "messages": user("hi")})).unwrap_err().message, "Enter an Anthropic API key.");
}

#[test]
fn openai_local_stream() {
    let (url, req) = serve("200 OK", vec![
        ("data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n", 10),
        ("data: {\"choices\":[{\"delta\":{\"content\":\"```antimony\\nmodel x\\nend\\n```\"}}]}\n\ndata: [DONE]\n\n", 0)]);
    let (c, _, _) = ctx();
    let r = chat(&c, &json!({"provider": "local", "baseUrl": format!("{url}/v1"), "model": "tiny", "messages": user("hi")})).unwrap();
    assert_eq!(r["proposals"], json!([{"kind": "antimony", "content": "model x\nend\n"}]));
    let raw = req.recv().unwrap();
    assert!(raw.starts_with("POST /v1/chat/completions") && raw.contains("authorization: Bearer local"));
    let (url, _) = serve("200 OK", vec![("data: {\"error\":{\"message\":\"quota exceeded\"}}\n\n", 0)]);
    let (c, _, _) = ctx();
    let e = chat(&c, &json!({"provider": "openai-key", "apiKey": "k", "baseUrl": url, "messages": user("hi")})).unwrap_err();
    assert_eq!(e.message, "quota exceeded");
}

#[test]
fn cancel_during_stream() {
    let (url, _) = serve("200 OK", vec![
        ("data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Here is\"}}\n\n", 30_000)]);
    let (c, ev, cancel) = ctx();
    thread::spawn(move || { thread::sleep(Duration::from_millis(500)); cancel.store(true, Ordering::Relaxed); });
    let t0 = Instant::now();
    let r = chat(&c, &json!({"provider": "anthropic-key", "apiKey": "k", "baseUrl": url, "messages": user("hi")})).unwrap();
    assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
    assert_eq!((r["cancelled"].clone(), r["text"].clone()), (json!(true), json!("Here is")));
    assert_eq!(deltas(&ev), ["Here is"]);
}

#[test]
fn router_thresholds() {
    let p = json!({"first": 0.99, "second": 0.91, "third": 0.85, "zextra": 0.85, "hint": 0.5, "below": 0.4999});
    let (auto, hint) = router::decide(p.as_object().unwrap(), &[], true);
    assert_eq!(auto, [json!(["first", 0.99]), json!(["second", 0.91]), json!(["third", 0.85])]);
    assert_eq!(hint, [json!(["zextra", 0.85]), json!(["hint", 0.5])]);
    let (auto, hint) = router::decide(json!({"edge": 0.85, "mca": 0.9}).as_object().unwrap(), &["mca".into()], false);
    assert!(auto.is_empty() && hint == [json!(["edge", 0.85])]);
    assert!(router::model_ask("Please build a model of glycolysis.") && router::model_ask("set up rate laws"));
    assert!(!router::model_ask("build it. The model is fine") && !router::model_ask("what is a model"));
    assert!(router::describe("---\nname: x\ndescription: >\n  Folded\n  text.\n---\n") == "Folded text.");
    assert_eq!(router::describe("description: \"Inline one\"\n"), "Inline one");
    assert!(!router::active(&json!({"enabled": false, "provider": "layla"})) && !router::active(&json!({"enabled": true, "provider": "jev", "key": " "})));
    assert!(router::active(&json!({"enabled": true, "provider": "layla"})));
}

#[test]
fn jev_route_privacy_and_fallback() {
    let names: Vec<&str> = skills().iter().map(|(n, _)| *n).collect();
    assert_eq!(names, ["mca", "pathway-modeling", "tellurium"]);
    let (url, req) = serve("200 OK", vec![("{\"answers\":{\"pathway-modeling\":{\"noul\":0.85},\"tellurium\":{\"noul\":0.6}}}", 0)]);
    let cfg = json!({"enabled": true, "provider": "jev", "key": "jev-secret", "auto": true});
    let recent: Vec<String> = (1..=7).map(|i| i.to_string()).collect();
    let r = router::route(&cfg, &"q".repeat(2001), &["mca".into()], &recent, true, 7, &url, router::TIMEOUT);
    assert_eq!(r["auto"], json!([["pathway-modeling", 0.85]]));
    assert_eq!(r["hint"], json!([["tellurium", 0.6]]));
    let raw = req.recv().unwrap();
    assert!(raw.contains("authorization: Bearer jev-secret"));
    let body: Value = serde_json::from_str(&raw[raw.find("\r\n\r\n").unwrap() + 4..]).unwrap();
    assert!(!body.to_string().contains("jev-secret"));
    assert_eq!(body["state"], json!({"request": "q".repeat(2000), "loaded": ["mca"], "recent": ["2", "3", "4", "5", "6", "7"],
                                     "model": "has model", "step": 7}));
    assert_eq!(body["questions"].as_object().unwrap().keys().collect::<Vec<_>>(), ["pathway-modeling", "tellurium"]);
    // Failures leave the turn unchanged.
    let (url, _) = serve("403 Forbidden", vec![]);
    let r = router::route(&cfg, "build a model", &[], &[], false, 0, &url, router::TIMEOUT);
    assert_eq!((r["auto"].clone(), r["error"].clone()), (json!([]), json!("Jev rejected the API key")));
    let r = router::route(&cfg, "x", &[], &[], false, 0, "http://127.0.0.1:9", router::TIMEOUT);
    assert_eq!(r["error"], "Jev is unreachable");
    assert_eq!(router::test(&json!({"provider": "jev"}), &url)["error"], "the Jev key is empty");
    assert_eq!(router::test(&json!({}), &url)["error"], "Select Layla or Jev");
    // Skill text the provider sees.
    assert!(router::hint_line(&[json!(["mca", 0.61])], false).contains("likely needed: mca (0.61)"));
    let block = router::auto_block(&[json!(["mca", 0.9])], true);
    assert!(block.contains("The mca Skill's index is below") && block.contains("name: mca"));
}

#[test]
fn skills_handler_shape() {
    let (c, _, _) = ctx();
    let s = skills_handler(&c, &json!({})).unwrap();
    assert_eq!(s["skills"].as_array().unwrap().len(), 3);
    assert!(s["skills"][0]["description"].as_str().unwrap().starts_with("Metabolic Control Analysis"));
    assert!(s["agent"].as_str().unwrap().starts_with("# Model scientist"));
    assert!(s["layla"]["ready"].is_boolean() && s["layla"]["missing"].is_array());
}

#[test]
fn max_effort_has_no_script_stage() {
    let (c, ev, _) = ctx();
    let mut prompts = vec![];
    let r = workflow::run(&c, &mut |p: &str| { prompts.push(p.to_string());
        Ok("Sure: ```json\n{\"needs_numbers\": false, \"ok\": true, \"unsupported\": [], \"brief\": 3}\n```".into()) }, &[]).unwrap();
    let phases: Vec<_> = ev.lock().unwrap().iter().map(|e| e["phase"].as_str().unwrap().to_string()).collect();
    assert_eq!(phases, ["MCA frame", "Tellurium plan", "MCA interpret", "Tellurium audit"]);
    assert_eq!(r["status"], "FRAMED");
    assert_eq!(r["frame"]["brief"], "", "wrong type ignored");
    assert!(prompts.iter().all(|p| !p.contains("Scripts tab") && !p.contains("Python")));
    // needs numbers, none in context: Execute cannot ground anything -> UNVALIDATED.
    let (c, _, _) = ctx();
    let r = workflow::run(&c, &mut |_: &str| Ok("{\"ran\": true, \"results\": \"J = 5\"}".into()), &["cost: 1".into()]).unwrap();
    assert_eq!(r["status"], "UNVALIDATED");
    assert_eq!(r["execution"]["results"], "");
}

// ---------------------------------------------------------------- fake CLIs

#[cfg(unix)]
const FAKE: &str = r#"#!/bin/sh
for a in "$@"; do printf '%s\0' "$a"; done > args.bin
if [ "$(basename "$0")" = codex ]; then
  echo '{"type":"thread.started","thread_id":"th-1"}'
  echo '{"type":"item.completed","item":{"type":"agent_message","text":"codex says hi"}}'
  exit 0
fi
d() { printf '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"%s"}}}\n' "$1"; }
d 'Here '
d 'is a model:\n```antimony\nmodel m\n  k1 = 0.3\nend\n```\n'
case "$*" in
  *XSLOWX*) sleep 30;;
  *XEDITX*) sed 's/0.1/0.2/' model.ant > m.tmp && mv m.tmp model.ant;;
  *XFAILX*) echo '{"type":"result","is_error":true,"result":"boom"}'; exit 1;;
esac
echo '{"type":"result","session_id":"sess-9","result":"Here is a model"}'
"#;

#[cfg(unix)]
fn fakes() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        use std::os::unix::fs::PermissionsExt;
        let dir = env::temp_dir().join(format!("hwacha-ai-fakebin-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for n in ["claude", "codex"] {
            fs::write(dir.join(n), FAKE).unwrap();
            fs::set_permissions(dir.join(n), fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = env::join_paths(std::iter::once(dir).chain(env::split_paths(&env::var_os("PATH").unwrap()))).unwrap();
        env::set_var("PATH", path);
    });
}

#[cfg(unix)]
fn cli_chat(provider: &str, extra: Value, msg: &str) -> (Result<Value, Error>, PathBuf, Arc<Mutex<Vec<Value>>>) {
    fakes();
    let cid = format!("test-{provider}-{}-{}", std::process::id(), msg.len() + extra.to_string().len());
    let mut p = json!({"provider": provider, "conversationId": cid, "context": {"antimony": ANT, "calibration": {"cost": 1.5}},
                       "messages": [{"role": "user", "content": "hi"}, {"role": "assistant", "content": "yo"}, {"role": "user", "content": msg}]});
    for (k, v) in extra.as_object().unwrap() { p[k] = v.clone(); }
    let (c, ev, _) = ctx();
    (chat(&c, &p), env::temp_dir().join("hwacha-ai").join(cid), ev)
}

#[cfg(unix)]
fn args(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join("args.bin")).unwrap().split('\0').map(String::from).collect()
}

#[cfg(unix)]
#[test]
fn claude_cli_fake() {
    fakes();
    assert_eq!(find_cli("claude").unwrap().parent().unwrap().file_name().unwrap().to_str().unwrap(),
               format!("hwacha-ai-fakebin-{}", std::process::id()));
    let (r, dir, ev) = cli_chat("claude-code", json!({}), "raise k1");
    let r = r.unwrap();
    assert_eq!(r["session"], "sess-9");
    assert!(r["text"].as_str().unwrap().starts_with("Here is a model:") && !r["text"].as_str().unwrap().contains("Here is a modelHere"));
    assert_eq!(deltas(&ev)[0], "Here ");
    assert_eq!(r["proposals"], json!([{"kind": "antimony", "content": "model m\n  k1 = 0.3\nend\n"}]));
    let a = args(&dir);
    assert_eq!(a[a.iter().position(|x| x == "--tools").unwrap() + 1], "Read,Glob,Grep");
    assert!(a[a.iter().position(|x| x == "-p").unwrap() + 1].starts_with("Earlier conversation:"));
    assert!(fs::read_to_string(dir.join("CONTEXT.md")).unwrap().contains("\"cost\": 1.5"));
    assert_eq!(fs::read_to_string(dir.join("model.ant")).unwrap(), ANT);
    assert!(dir.join("skills/mca/SKILL.md").is_file() && dir.join("skills/tellurium/references/api_index.md").is_file());

    let (r, _, _) = cli_chat("claude-code", json!({"allowEdits": true}), "XEDITX");
    let r = r.unwrap();
    assert_eq!(r["proposals"][0], json!({"kind": "antimony", "content": ANT.replace("0.1", "0.2"), "source": "model.ant"}));

    let (r, _, _) = cli_chat("claude-code", json!({}), "XFAILX");
    assert_eq!(r.unwrap_err().message, "boom");

    // per-turn directories are removed afterwards
    fakes();
    let (c, _, _) = ctx();
    let before = fs::read_dir(env::temp_dir()).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("hwacha-ai-") ).count();
    chat(&c, &json!({"provider": "claude-code", "messages": user("x")})).unwrap();
    let after = fs::read_dir(env::temp_dir()).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("hwacha-ai-")).count();
    assert!(after <= before);
}

#[cfg(unix)]
#[test]
fn cli_cancel_kills() {
    fakes();
    let (c, ev, cancel) = ctx();
    // cancel once it has spoken: how long the script takes to start is not what this tests
    let said = ev.clone();
    thread::spawn(move || { while deltas(&said).is_empty() { thread::sleep(Duration::from_millis(20)); } cancel.store(true, Ordering::Relaxed); });
    let t0 = Instant::now();
    let r = chat(&c, &json!({"provider": "claude-code", "messages": user("XSLOWX")})).unwrap();
    assert!(t0.elapsed() < Duration::from_secs(20), "{:?}", t0.elapsed()); // the script sleeps 30 s
    assert_eq!(r["cancelled"], true);
    assert!(r["text"].as_str().unwrap().starts_with("Here is"), "{r} {:?}", deltas(&ev));
}

#[cfg(unix)]
#[test]
fn codex_cli_fake() {
    let (r, dir, _) = cli_chat("codex", json!({}), "x");
    let r = r.unwrap();
    assert_eq!((r["text"].as_str().unwrap().trim(), r["session"].as_str().unwrap()), ("codex says hi", "th-1"));
    let a = args(&dir);
    assert_eq!(&a[..5], ["exec", "--json", "--skip-git-repo-check", "--sandbox", "read-only"]);
    let c: Vec<&str> = a.windows(2).filter(|w| w[0] == "-c").map(|w| w[1].as_str()).collect();
    let root = dir.canonicalize().unwrap_or(dir.clone());
    assert!(c.contains(&format!("mcp_servers.hwacha.command={}", json!(env::current_exe().unwrap().display().to_string())).as_str()), "{c:?}");
    let margs = c.iter().find_map(|x| x.strip_prefix("mcp_servers.hwacha.args=")).unwrap();
    let margs: Vec<String> = serde_json::from_str(margs).unwrap();
    assert_eq!((margs[0].as_str(), margs[1].as_str(), margs[3].as_str()), ("mcp", "--root", "--safe"));
    assert!(Path::new(&margs[2]).canonicalize().unwrap() == root, "{margs:?}");
    let enabled: Vec<String> = serde_json::from_str(c.iter().find_map(|x| x.strip_prefix("mcp_servers.hwacha.enabled_tools=")).unwrap()).unwrap();
    assert!(enabled.iter().any(|t| t == "simulate") && enabled.iter().any(|t| t == "export_png") && enabled.iter().any(|t| t == "propose_parameter_update"));
    assert!(!enabled.iter().any(|t| t == "save_project" || t == "calib_import_petab"));
    assert!(c.contains(&"mcp_servers.hwacha.default_tools_approval_mode=\"approve\""));
    assert!(!a.iter().any(|x| x.contains("Bash") || x.contains("danger")));
}

/// Claude Code gets Hwacha's MCP server and may call its safe tools without asking; never Bash, never the destructive ones.
#[test]
fn claude_args_hwacha_tools() {
    let root = Path::new("/tmp/proj dir");
    for edits in [false, true] {
        let a = claude_args("hi", "sys", None, None, edits, root);
        let after = |k: &str| a[a.iter().position(|x| x == k).unwrap() + 1].clone();
        let builtin = if edits { "Read,Glob,Grep,Edit,Write" } else { "Read,Glob,Grep" };
        assert_eq!(after("--tools"), builtin);
        let allowed: Vec<&str> = after("--allowedTools").leak().split(',').collect();
        assert_eq!(allowed[..builtin.split(',').count()], builtin.split(',').collect::<Vec<_>>()[..]);
        for t in ["simulate", "steady_state", "mca", "parameter_scan", "bifurcation_run", "export_png", "propose_parameter_update", "pathway_edit", "load_model"] {
            assert!(allowed.contains(&format!("mcp__hwacha__{t}").as_str()), "{t}");
        }
        assert!(!allowed.iter().any(|t| t.contains("save_project") || t.contains("calib_import_petab") || t.contains("Bash")));
        let cfg: Value = serde_json::from_str(&after("--mcp-config")).unwrap();
        let s = &cfg["mcpServers"]["hwacha"];
        assert_eq!(s["command"], env::current_exe().unwrap().display().to_string());
        assert_eq!(s["args"], json!(["mcp", "--root", "/tmp/proj dir", "--safe"]));
        assert!(a.contains(&"--strict-mcp-config".to_string()));
    }
}

/// A redirect is an error: the key and the model stay with the host the user gave.
#[test]
fn no_redirect_and_no_key_in_errors() {
    for (provider, header) in [("anthropic-key", "x-api-key"), ("openai-key", "authorization")] {
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        other.set_nonblocking(true).unwrap();
        let status: &'static str = Box::leak(format!("307 Temporary Redirect\r\nlocation: http://{}/v1", other.local_addr().unwrap()).into_boxed_str());
        let (url, rx) = serve(status, vec![]);
        let (c, _, _) = ctx();
        let e = chat(&c, &json!({"provider": provider, "apiKey": "secret-key", "baseUrl": url, "messages": user("hi")})).unwrap_err();
        assert!(e.message.contains("307"), "{e}");
        assert!(rx.recv().unwrap().to_lowercase().contains(header));
        assert!(other.accept().is_err(), "{provider}: the request followed the redirect");
        // the provider's own message is shown, whichever shape it has, without the key
        let (url, _rx) = serve("401 Unauthorized", vec![(r#"{"error":"bad key secret-key"}"#, 0)]);
        let e = chat(&c, &json!({"provider": provider, "apiKey": "secret-key", "baseUrl": url, "messages": user("hi")})).unwrap_err();
        assert!(e.message.ends_with("error 401: bad key [API key]"), "{e}");
    }
    assert!(Reply::default().openai(&json!({"error": "model not found"})).is_err());
    assert!(claude_args("- a list", "", None, None, false, Path::new("/"))[1].starts_with(' '));
}

/// A reply that is not whole says so: a lost connection is an error, the output limit a note after the text.
#[test]
fn incomplete_replies_say_so() {
    let text = "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Half\"}}\n\n";
    let ask = |chunks| {
        let (url, _rx) = serve("200 OK", chunks);
        let (c, ev, _) = ctx();
        (chat(&c, &json!({"provider": "anthropic-key", "apiKey": "k", "baseUrl": url, "messages": user("hi")})), deltas(&ev).concat())
    };
    let (r, shown) = ask(vec![(text, 0)]);
    assert!(r.unwrap_err().message.contains("before the reply was complete") && shown == "Half");
    let (r, shown) = ask(vec![(text, 0), ("data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"max_tokens\"}}\n\n", 0)]);
    assert!(r.is_ok() && shown.starts_with("Half") && shown.contains("output limit"), "{shown}");
}
