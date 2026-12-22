//! Hwacha's tools for the HTTP providers (Anthropic, OpenAI-compatible, local). The CLIs bring their own MCP client;
//! here Hwacha is the client: it runs the same `hwacha mcp --safe` the CLIs get, gives the model the tool list and
//! runs the calls the model streams back.
use crate::{antimony, head, hwacha_mcp, kill, read_lines, Lines, Workdir, ASSISTANT, HWACHA_TOOLS};
use hwacha_engine::serde_json::{self, json, Value};
use hwacha_engine::{Ctx, Error};
use std::fs;
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

/// Characters of one tool result the model gets; the server allows 4 MB, more than a model's context.
const RESULT_LIMIT: usize = 40_000;

pub(crate) struct Tools {
    child: Child,
    lines: Lines,
    id: u64,
    /// {name, description, inputSchema}, as MCP lists them
    pub defs: Vec<Value>,
    _dir: Workdir, // dropped after the server is killed
    /// The calls that failed since one last worked, with their reasons, and how often one of them came again.
    failed: Vec<(String, Value, String)>,
    pub repeats: usize,
}

impl Tools {
    /// The server with the current model loaded; Err when it does not start or the turn was cancelled.
    pub fn start(ctx: &Ctx, p: &Value) -> Result<Tools, Error> {
        let dir = Workdir::new(p)?;
        let ant = antimony(ctx, p);
        fs::write(dir.path.join("model.ant"), &ant).map_err(|e| Error::runtime(e.to_string()))?;
        let (exe, args) = hwacha_mcp(&dir.path);
        let mut cmd = Command::new(exe);
        cmd.args(args).current_dir(&dir.path).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0); // `kill` ends the group
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
        let mut child = cmd.spawn().map_err(|e| Error::runtime(format!("Could not start Hwacha's tools: {e}")))?;
        let lines = read_lines(child.stdout.take().unwrap());
        let mut t = Tools { child, lines, id: 0, defs: vec![], _dir: dir, failed: vec![], repeats: 0 };
        t.request(ctx, "initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {},
                                            "clientInfo": {"name": "hwacha-assistant", "version": env!("CARGO_PKG_VERSION")}}))?;
        let list = t.request(ctx, "tools/list", json!({}))?;
        t.defs = list["result"]["tools"].as_array().into_iter().flatten()
            .filter(|d| HWACHA_TOOLS.iter().any(|n| d["name"] == *n)).cloned().collect();
        t.defs.push(json!({"name": "read_skill", "description": "Read a file of the installed Skills: skills/<name>/SKILL.md, or a \
            reference file its index points to (skills/<name>/references/...). A long file comes in parts; the reply gives the next start.",
            "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}, "start": {"type": "integer", "default": 0,
                "description": "Character to start from."}}, "required": ["path"], "additionalProperties": false}}));
        // a model that does not parse stays unloaded: the model reads the error when it calls load_model itself
        if !ant.trim().is_empty() { t.request(ctx, "tools/call", json!({"name": "load_model", "arguments": {"path": "model.ant"}}))?; }
        Ok(t)
    }

    fn request(&mut self, ctx: &Ctx, method: &str, params: Value) -> Result<Value, Error> {
        let gone = || Error::runtime("Hwacha's tools stopped.");
        self.id += 1;
        let msg = json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params});
        writeln!(self.child.stdin.as_mut().ok_or_else(gone)?, "{msg}").map_err(|_| gone())?;
        loop {
            if ctx.cancelled() { return Err(Error::runtime("Cancelled.")); } // drop kills the running tool
            match self.lines.recv_timeout(Duration::from_millis(50)) {
                Ok(Ok(l)) => if let Ok(v) = serde_json::from_str::<Value>(&l) { if v["id"] == self.id { return Ok(v); } },
                Err(RecvTimeoutError::Timeout) => {}
                _ => return Err(gone()),
            }
        }
    }

    /// Run one call: (MCP content blocks, is_error). A failed tool is an answer for the model, not the end of the turn.
    fn call(&mut self, ctx: &Ctx, c: &Call) -> Result<(Vec<Value>, bool), Error> {
        let text = |t: String, err| Ok((vec![json!({"type": "text", "text": t})], err));
        let args = match &c.args { Ok(a) => a, Err(e) => return text(format!("The arguments are not valid JSON: {e}"), true) };
        if c.name == "read_skill" {
            return match read_skill(args) { Ok(t) => text(t, false), Err(e) => text(e, true) };
        }
        if !self.defs.iter().any(|d| d["name"] == c.name) { return text(format!("Unknown tool: {}", c.name), true); }
        let r = self.request(ctx, "tools/call", json!({"name": c.name, "arguments": args}))?;
        if let Some(e) = r["error"]["message"].as_str() { return text(e.into(), true); }
        let mut content = r["result"]["content"].as_array().cloned().unwrap_or_default();
        for b in &mut content {
            let Some(t) = b["text"].as_str() else { continue };
            let n = t.chars().count();
            if n > RESULT_LIMIT {
                b["text"] = json!(format!("{}\n[Cut: the first {RESULT_LIMIT} of {n} characters. Ask for fewer points, rows or selections.]", head(t, RESULT_LIMIT)));
            }
        }
        Ok((content, r["result"]["isError"] == true))
    }

    /// Run the calls in order and give their results as the next messages of the conversation.
    pub fn run(&mut self, ctx: &Ctx, anthropic: bool, calls: &[Call]) -> Result<Vec<Value>, Error> {
        let mut out = vec![];
        for c in calls {
            ctx.progress(json!({"tool": c.name}));
            // small models repeat a failed call word for word: answer that without running it again
            let again = c.args.as_ref().ok().and_then(|a| self.failed.iter().find(|f| f.0 == c.name && f.1 == *a)).map(|f| f.2.clone());
            let (content, err) = if let Some(why) = again {
                self.repeats += 1;
                (vec![json!({"type": "text", "text": format!("Not run: this same call already failed ({why}). Change the arguments, or answer without it.")})], true)
            } else {
                let (content, err) = self.call(ctx, c)?;
                if !err { (self.failed, self.repeats) = (vec![], 0); }
                else if let Ok(a) = &c.args { self.failed.push((c.name.clone(), a.clone(), head(content[0]["text"].as_str().unwrap_or("no reason given"), 500).into())); }
                (content, err)
            };
            out.push(if anthropic {
                let blocks: Vec<Value> = content.into_iter().map(|b| if b["type"] == "image" {
                    json!({"type": "image", "source": {"type": "base64", "media_type": b["mimeType"], "data": b["data"]}})
                } else { b }).collect();
                json!({"type": "tool_result", "tool_use_id": c.id, "content": blocks, "is_error": err})
            } else {
                // chat completions take only text from a tool; a figure is shown by its path
                let text: Vec<&str> = content.iter().filter_map(|b| b["text"].as_str()).collect();
                json!({"role": "tool", "tool_call_id": c.id, "content": format!("{}{}", if err { "Error: " } else { "" }, text.join("\n"))})
            });
        }
        // Anthropic wants every result of one reply in one message
        Ok(if anthropic { vec![json!({"role": "user", "content": out})] } else { out })
    }
}

impl Drop for Tools {
    fn drop(&mut self) {
        kill(&mut self.child);
        let _ = self.child.wait();
    }
}

fn read_skill(a: &Value) -> Result<String, String> {
    let path = a["path"].as_str().unwrap_or("").trim_start_matches("./");
    let (_, t) = ASSISTANT.iter().find(|(p, _)| *p == path && p.starts_with("skills/"))
        .ok_or_else(|| format!("No Skill file '{path}'. Give skills/<name>/SKILL.md, or skills/<name>/ and a path from that index."))?;
    let start = a["start"].as_u64().unwrap_or(0) as usize;
    let rest = t.char_indices().nth(start).map_or("", |(i, _)| &t[i..]);
    let part = head(rest, RESULT_LIMIT);
    let more = if part.len() < rest.len() { format!("\n[More: call read_skill again with start {}.]", start + RESULT_LIMIT) } else { String::new() };
    Ok(format!("{part}{more}"))
}

pub(crate) struct Call { pub id: String, pub name: String, pub args: Result<Value, String> }

/// One streamed reply, put back together: the next request must repeat it whole, with its tool calls and
/// thinking blocks as they came.
#[derive(Default)]
pub(crate) struct Reply { blocks: Vec<Value>, text: String, reasoning: String, calls: Vec<Value>, pub stop: String }

/// The message of an error reply: `{"error":{"message":..}}`, or `{"error":".."}` as Ollama and llama-server send it.
pub(crate) fn error_text(v: &Value) -> Option<String> {
    let e = &v["error"];
    e["message"].as_str().or(e.as_str()).or(v["message"].as_str()).map(String::from)
}

fn append(v: &mut Value, more: &Value) {
    if let Some(m) = more.as_str() { *v = json!(format!("{}{m}", v.as_str().unwrap_or(""))); }
}

impl Reply {
    /// Take one Messages API event; the text to show, if it has any.
    pub fn anthropic(&mut self, ev: &Value) -> Result<Option<String>, String> {
        if ev["type"] == "error" {
            return Err(ev["error"]["message"].as_str().unwrap_or("Anthropic stream error.").to_string());
        }
        let d = &ev["delta"];
        if let Some(s) = d["stop_reason"].as_str() { self.stop = s.into(); }
        if ev["type"] == "message_stop" && self.stop.is_empty() { self.stop = "end_turn".into(); }
        if ev["type"] == "content_block_start" {
            let mut b = ev["content_block"].clone();
            if b["type"] == "tool_use" { b["input"] = json!(""); } // the JSON text until the block is complete
            self.blocks.push(b);
        }
        if ev["type"] != "content_block_delta" { return Ok(None); }
        if let Some(b) = ev["index"].as_u64().and_then(|i| self.blocks.get_mut(i as usize)) {
            for (from, to) in [("text", "text"), ("thinking", "thinking"), ("signature", "signature"), ("partial_json", "input")] {
                if !d[from].is_null() { append(&mut b[to], &d[from]); }
            }
        }
        Ok(d["text"].as_str().filter(|t| d["type"] == "text_delta" && !t.is_empty()).map(String::from))
    }

    /// Take one chat-completions chunk; the text to show, if it has any.
    pub fn openai(&mut self, ev: &Value) -> Result<Option<String>, String> {
        if !ev["error"].is_null() {
            return Err(error_text(ev).unwrap_or_else(|| "The API reported a stream error.".into()));
        }
        let (c, d) = (&ev["choices"][0], &ev["choices"][0]["delta"]);
        if let Some(s) = c["finish_reason"].as_str() { self.stop = s.into(); }
        self.reasoning += d["reasoning_content"].as_str().unwrap_or("");
        for tc in d["tool_calls"].as_array().into_iter().flatten() {
            let id = tc["id"].as_str().filter(|s| !s.is_empty());
            // some local servers send every parallel call with index 0, or none: a new id is a new call
            let known = self.calls.iter().rposition(|k| k["index"] == tc["index"] && id.is_none_or(|id| k["id"] == id));
            match known {
                Some(i) => append(&mut self.calls[i]["function"]["arguments"], &tc["function"]["arguments"]),
                None => {
                    let mut k = tc.clone(); // whole: some services want their extra fields back
                    if id.is_none() { k["id"] = json!(format!("call_{}", self.calls.len())); }
                    k["type"] = json!("function");
                    let a = &tc["function"]["arguments"];
                    k["function"]["arguments"] = json!(match a { Value::Null => String::new(), Value::String(s) => s.clone(), a => a.to_string() });
                    self.calls.push(k);
                }
            }
        }
        let t = d["content"].as_str().filter(|t| !t.is_empty());
        self.text += t.unwrap_or("");
        Ok(t.map(String::from))
    }

    /// The assistant message to repeat, and the calls to run (none: the reply is the answer).
    pub fn finish(mut self) -> Result<(Value, Vec<Call>), Error> {
        let parse = |s: &str| if s.trim().is_empty() { Ok(json!({})) } else { serde_json::from_str::<Value>(s).map_err(|e| e.to_string()) };
        let s = |v: &Value| v.as_str().unwrap_or("").to_string();
        let mut calls = vec![];
        for b in self.blocks.iter_mut().filter(|b| b["type"] == "tool_use") {
            let args = parse(b["input"].as_str().unwrap_or(""));
            b["input"] = args.clone().ok().filter(Value::is_object).unwrap_or_else(|| json!({}));
            calls.push(Call { id: s(&b["id"]), name: s(&b["name"]), args });
        }
        for k in &mut self.calls {
            k.as_object_mut().map(|o| o.remove("index"));
            let args = parse(k["function"]["arguments"].as_str().unwrap_or(""));
            if args.is_err() || k["function"]["arguments"] == "" { k["function"]["arguments"] = json!("{}"); } // servers parse it again
            calls.push(Call { id: s(&k["id"]), name: s(&k["function"]["name"]), args });
        }
        if self.stop == "refusal" || self.stop == "content_filter" {
            return Err(Error::runtime("The provider's safety filter stopped this reply.")); // and none of its calls run
        }
        if !calls.is_empty() && (self.stop == "max_tokens" || self.stop == "length") {
            return Err(Error::runtime("The reply reached the model's output limit in the middle of a tool call."));
        }
        let msg = if self.blocks.is_empty() {
            let mut m = json!({"role": "assistant", "content": self.text, "tool_calls": self.calls});
            if !self.reasoning.is_empty() { m["reasoning_content"] = json!(self.reasoning); }
            m
        } else {
            self.blocks.retain(|b| b["type"] != "text" || b["text"] != ""); // an empty text block is refused
            json!({"role": "assistant", "content": self.blocks})
        };
        Ok((msg, calls))
    }
}
