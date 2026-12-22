//! The assistant's HTTP providers use Hwacha's tools: whole `ai.chat` turns through the registry against the real
//! `hwacha mcp` server, with a scripted model on 127.0.0.1 (no network, no real key).
use hwacha_engine::serde_json::{self, json, Value};
use hwacha_engine::{Ctx, Session};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const ANT: &str = "J1: S1 -> S2; k1*S1\nS1 = 10; S2 = 0; k1 = 0.1\n";

/// Answers request n with `replies[n]` (status, events); each request body goes to the channel.
fn model(replies: Vec<(&'static str, Vec<Value>)>) -> (String, mpsc::Receiver<Value>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || for (status, events) in replies {
        let (mut s, _) = l.accept().unwrap();
        let (mut buf, mut b) = (vec![], [0u8; 65536]);
        loop {
            let n = s.read(&mut b).unwrap();
            buf.extend_from_slice(&b[..n]);
            let Some(h) = buf.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
            let head = String::from_utf8_lossy(&buf[..h]).to_lowercase();
            let len: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")).unwrap().trim().parse().unwrap();
            if buf.len() >= h + 4 + len { tx.send(serde_json::from_slice(&buf[h + 4..]).unwrap()).unwrap(); break; }
        }
        write!(s, "HTTP/1.1 {status}\r\nconnection: close\r\n\r\n").unwrap();
        for e in events { if status == "200 OK" { write!(s, "data: {e}\n\n").unwrap(); } else { write!(s, "{e}").unwrap(); } }
    });
    (url, rx)
}

/// `stop`: press Stop half a second after the first tool starts.
fn chat(provider: &str, url: &str, stop: bool) -> (Result<Value, String>, Vec<Value>) {
    unsafe { std::env::set_var("HWACHA_EXE", env!("CARGO_BIN_EXE_hwacha")) };
    let events = Arc::new(Mutex::new(vec![]));
    let (e, cancel) = (events.clone(), Arc::new(AtomicBool::new(false)));
    let c = cancel.clone();
    let ctx = Ctx::new(Arc::new(Mutex::new(Session::new())), move |v: Value| {
        if stop && v["tool"].is_string() {
            let c = c.clone();
            std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(500)); c.store(true, Ordering::Relaxed); });
        }
        e.lock().unwrap().push(v);
    }, cancel);
    let r = hwacha::registry::build().call("ai.chat", &ctx, &json!({"provider": provider, "apiKey": "k", "model": "m", "baseUrl": url,
        "messages": [{"role": "user", "content": "How much S2 at t = 1?"}], "context": {"antimony": ANT}}));
    let events = events.lock().unwrap().clone();
    (r.map_err(|e| e.message), events)
}

fn tools_run(ev: &[Value]) -> Vec<&str> { ev.iter().filter_map(|e| e["tool"].as_str()).collect() }

#[test]
fn openai_compatible_and_local_models_run_tools() {
    for provider in ["openai-key", "local"] {
        let call = |i: u64, name: &str, args: &str| json!({"choices": [{"delta": {"tool_calls": [{"index": i, "id": format!("c{i}"), "function": {"name": name, "arguments": args}}]}}]});
        let (url, sent) = model(vec![
            ("200 OK", vec![json!({"choices": [{"delta": {"content": "Let me run it."}}]}), call(0, "simulate", "{\"end\": 1, \"points\": 2}"),
                            call(1, "save_project", "{}"), call(2, "read_skill", "{\"path\": \"skills/mca/SKILL.md\"}")]),
            ("200 OK", vec![json!({"choices": [{"delta": {"content": "S2 is 0.95."}}]})])]);
        let (r, ev) = chat(provider, &url, false);
        assert_eq!(r.unwrap()["text"], "Let me run it.\n\nS2 is 0.95.");
        assert_eq!(tools_run(&ev), ["simulate", "save_project", "read_skill"]);
        let first = sent.recv().unwrap();
        let names: Vec<&str> = first["tools"].as_array().unwrap().iter().filter_map(|t| t["function"]["name"].as_str()).collect();
        assert!(names.contains(&"simulate") && names.contains(&"read_skill") && !names.contains(&"save_project"), "{names:?}");
        assert!(first["messages"][0]["content"].as_str().unwrap().contains("You can call Hwacha's own tools"));
        // the numbers are the engine's, for the editor's model, without a load_model call
        let m = sent.recv().unwrap()["messages"].clone();
        assert_eq!((&m[2]["tool_calls"][0]["id"], &m[3]["tool_call_id"], &m[3]["role"]), (&json!("c0"), &json!("c0"), &json!("tool")));
        let tc: Value = serde_json::from_str(m[3]["content"].as_str().unwrap()).unwrap();
        let s2 = tc["rows"][1][2].as_f64().unwrap();
        assert!((s2 - 10.0 * (1.0 - (-0.1f64).exp())).abs() < 1e-5, "{tc}");
        assert_eq!(m[4]["content"], "Error: Unknown tool: save_project");
        assert!(m[5]["content"].as_str().unwrap().contains("name: mca"));
    }
}

#[test]
fn anthropic_models_run_tools_and_see_figures() {
    let start = |i: u64, b: Value| json!({"type": "content_block_start", "index": i, "content_block": b});
    let (url, sent) = model(vec![
        ("200 OK", vec![start(0, json!({"type": "thinking", "thinking": "", "signature": "sig"})),
            start(1, json!({"type": "tool_use", "id": "t1", "name": "simulate", "input": {}})),
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"end\": \"soon\"}"}}),
            start(2, json!({"type": "tool_use", "id": "t2", "name": "export_png", "input": {}})),
            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}})]),
        ("200 OK", vec![json!({"type": "content_block_delta", "delta": {"type": "text_delta", "text": "Done."}}), json!({"type": "message_stop"})])]);
    let (r, ev) = chat("anthropic-key", &url, false);
    assert_eq!(r.unwrap()["text"], "Done.");
    assert_eq!(tools_run(&ev), ["simulate", "export_png"]);
    assert!(sent.recv().unwrap()["tools"][0]["input_schema"].is_object());
    let m = sent.recv().unwrap()["messages"].clone();
    assert_eq!(m[1]["content"][0], json!({"type": "thinking", "thinking": "", "signature": "sig"}));
    assert_eq!(m.as_array().unwrap().len(), 3, "both results go in one message");
    let png = &m[2]["content"][1];
    assert_eq!((&png["tool_use_id"], &png["is_error"]), (&json!("t2"), &json!(false)));
    assert_eq!(png["content"][1]["source"]["media_type"], "image/png");
}

#[test]
fn a_model_without_tools_still_answers_and_says_so() {
    let (url, sent) = model(vec![("400 Bad Request", vec![json!({"error": {"message": "m does not support tools"}})]),
                                 ("200 OK", vec![json!({"choices": [{"delta": {"content": "Hi."}}]})])]);
    let t = chat("local", &url, false).0.unwrap()["text"].as_str().unwrap().to_string();
    assert!(t.starts_with("*Hwacha's tools are off") && t.contains("does not support tools") && t.ends_with("Hi."), "{t}");
    assert!(sent.recv().unwrap()["tools"].is_array() && sent.recv().unwrap()["tools"].is_null());
}

#[test]
fn stop_ends_a_running_tool() {
    let (url, _sent) = model(vec![("200 OK", vec![json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "a", "function": {"name": "simulate",
        "arguments": "{\"stochastic\": true, \"end\": 1000000, \"points\": 100000, \"replicates\": 100000}"}}]}}]})])]);
    let t0 = Instant::now();
    let (r, ev) = chat("local", &url, true);
    assert_eq!((r.unwrap()["cancelled"].clone(), tools_run(&ev)), (json!(true), vec!["simulate"]));
    assert!(t0.elapsed() < Duration::from_secs(20), "{:?}", t0.elapsed());
}

#[test]
fn a_repeated_failing_call_ends_the_tools() {
    let bad = || ("200 OK", vec![json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "a", "function": {"name": "pathway_edit",
        "arguments": "{\"ops\": [{\"op\": \"renameSpecies\", \"newId\": \"X\"}]}"}}]}}]})]);
    let (url, sent) = model(vec![bad(), bad(), bad(), bad(), ("200 OK", vec![json!({"choices": [{"delta": {"content": "I could not."}}]})])]);
    let (r, _) = chat("local", &url, false);
    assert_eq!(r.unwrap()["text"], "I could not.");
    let last = sent.iter().nth(4).unwrap();
    let results: Vec<&str> = last["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "tool").map(|m| m["content"].as_str().unwrap()).collect();
    assert!(results[0].contains("missing or bad field 'id'") && !results[0].contains("Not run"), "{results:?}");
    assert!(results.len() == 4 && results[1..].iter().all(|r| r.contains("Not run") && r.contains("field 'id'")), "{results:?}");
}
