//! Assistant: chat with the `ai.*` engine handlers (crate `hwacha-ai`, docs/SPEC.md section 15).
//!
//! Layout: no tab. A pill composer floats at the bottom of the window ([`Assistant::bar`]), so the plot
//! stays in view. The conversation, and the options behind "+", float in one card above the pill and
//! fold away with the chevron. Replies stream in as
//! `ai.chat` progress frames. A proposed model is a card with a line diff against the current model;
//! "Apply to model" goes through [`AppCtx::propose_model`], so nothing ever applies itself.
//! API keys live only in this struct (memory), as in the React app; they are never written anywhere.
use super::{AppCtx, Job};
use crate::app::CopyFeedback;
use elegance::{glyphs, Accent, BadgeTone, Badge, Button, Callout, CalloutTone, Card, Checkbox,
               CollapsingSection, ProgressBar, Select, Spinner, Switch, TextInput};
use hwacha_engine::serde_json::{json, Value};

pub struct Assistant {
    providers: Option<Value>,
    providers_error: Option<String>,
    providers_job: Option<Job>,
    provider: String,
    anthropic_key: String,
    openai_key: String,
    local_key: String,
    model: String,
    base_url: String,
    include_model: bool,
    router_on: bool,
    router: String,
    jev_key: String,
    auto_load: bool,
    max_effort: bool,
    runtime: Option<Value>,
    runtime_job: Option<Job>,
    test: Option<Result<Value, String>>,
    test_job: Option<Job>,
    install_job: Option<Job>,
    install_progress: (u64, u64),
    install_error: Option<String>,
    consented: Vec<String>,
    asking_consent: bool,
    messages: Vec<Msg>,
    input: String,
    chat: Option<Job>,
    session: Option<(String, String, Vec<String>)>,
    conversation: String,
    /// The card above the pill: options (provider, keys, settings) or the conversation.
    options_open: bool,
    transcript_open: bool,
    /// Markdown layout cache for the replies.
    md: egui_commonmark::CommonMarkCache,
    /// Saved chats, one JSON file each (`<data dir>/chats/<conversation id>.json`); None = not saved.
    pub(crate) chats_dir: Option<std::path::PathBuf>,
    /// Past chats for the list (id, title, updated), newest first; None = read the folder again.
    past: Option<Vec<(String, String, u64)>>,
    /// The chat whose delete button was pressed once; a second press deletes it.
    arm_delete: Option<String>,
    /// Conversation card height the user dragged it to (points); 0 = automatic. Kept in Settings by the shell.
    pub(crate) chat_height: f32,
}

/// A chat on disk: what the conversation shows, and what the AI reads again when the chat is reopened.
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct SavedChat { id: String, title: String, updated: u64, messages: Vec<SavedMsg> }

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedMsg {
    user: bool,
    text: String,
    #[serde(default)] proposals: Vec<(String, Option<String>)>,
    #[serde(default)] error: Option<String>,
    #[serde(default)] stopped: bool,
}

impl Default for Assistant {
    fn default() -> Self {
        Assistant {
            providers: None, providers_error: None, providers_job: None, provider: String::new(),
            anthropic_key: String::new(), openai_key: String::new(), local_key: String::new(), model: String::new(), base_url: String::new(),
            include_model: true, router_on: false, router: "layla".into(), jev_key: String::new(), auto_load: false,
            max_effort: false, runtime: None, runtime_job: None, test: None, test_job: None, install_job: None,
            install_progress: (0, 0), install_error: None, consented: vec![], asking_consent: false, messages: vec![],
            input: String::new(), chat: None, session: None, conversation: new_conversation_id(),
            options_open: false, transcript_open: true, md: Default::default(), chats_dir: None, past: None, arm_delete: None,
            chat_height: 0.0,
        }
    }
}

#[derive(Default)]
struct Msg {
    user: bool,
    text: String,
    proposals: Vec<ProposalCard>,
    /// Live status while the reply is being produced.
    phase: Option<String>,
    skills: Option<Value>,
    error: Option<String>,
    stopped: bool,
}

struct ProposalCard {
    text: String,
    source: Option<String>,
    show_diff: bool,
    state: Option<&'static str>,
    /// (model text the diff was computed against, diff lines)
    diff: Option<(String, Vec<(char, String)>)>,
}

fn new_conversation_id() -> String {
    let n = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("chat{n:x}")
}

/// A registry call on a worker thread without loading the editor model first (the assistant must work
/// on a model that does not parse; it gets the text in the payload instead).
fn call(ctx: &AppCtx, name: &'static str, payload: Value) -> Job {
    let reg = ctx.runner.registry.clone();
    ctx.runner.spawn(move |c| reg.call(name, c, &payload))
}

impl Assistant {
    // ---------------------------------------------------------------- background jobs

    fn poll(&mut self, ctx: &AppCtx) {
        if self.providers.is_none() && self.providers_job.is_none() && self.providers_error.is_none() {
            self.providers_job = Some(call(ctx, "ai.providers", json!({"localKey": self.local_key.trim()})));
        }
        if let Some(r) = self.providers_job.as_mut().and_then(Job::take) {
            self.providers_job = None;
            match r { Ok(v) => self.providers = Some(v), Err(e) => self.providers_error = Some(e) }
            if !self.provider_ids().contains(&self.provider) { self.provider = self.default_provider(); }
        }
        if let Some(r) = self.runtime_job.as_mut().and_then(Job::take) {
            self.runtime_job = None;
            self.runtime = r.ok();
        }
        if let Some(r) = self.test_job.as_mut().and_then(Job::take) {
            self.test_job = None;
            self.test = Some(r);
        }
        if let Some(job) = &mut self.install_job {
            for f in job.progress.try_iter() {
                self.install_progress = (f["done"].as_u64().unwrap_or(0), f["total"].as_u64().unwrap_or(0));
            }
            if let Some(r) = job.take() {
                self.install_job = None;
                self.install_error = r.err();
                self.runtime_job = Some(call(ctx, "ai.skills", json!({})));
            }
        }
        let Some(job) = &mut self.chat else { return };
        let Some(msg) = self.messages.last_mut() else { return };
        for f in job.progress.try_iter() {
            if let Some(d) = f["delta"].as_str() {
                msg.text.push_str(d);
                msg.phase = Some("Writing".into());
            } else if let Some(t) = f["tool"].as_str() {
                msg.phase = Some(format!("Running {}", t.replace('_', " ")));
            } else if let Some(ph) = f["phase"].as_str() {
                msg.phase = Some(format!("Max Effort: {ph}"));
            } else if f.get("router").is_some() {
                msg.skills = Some(f["router"].clone());
                msg.phase = Some("Waiting for the provider".into());
            }
        }
        let Some(r) = job.take() else { return };
        self.chat = None;
        msg.phase = None;
        // a CLI session goes on only from a turn it answered: after another provider's, a stopped or a failed one,
        // the next message carries the whole chat instead
        let session = self.session.take();
        match r {
            Ok(v) => {
                msg.text = v["text"].as_str().unwrap_or(&msg.text).to_string();
                msg.stopped = v["cancelled"] == true;
                msg.proposals = v["proposals"].as_array().into_iter().flatten().map(|p| ProposalCard {
                    text: p["content"].as_str().unwrap_or("").into(), source: p["source"].as_str().map(String::from),
                    show_diff: false, state: None, diff: None,
                }).collect();
                if let Some(s) = v["session"].as_str() {
                    let provider = v["provider"].as_str().unwrap_or(&self.provider).to_string();
                    let mut loaded = session.filter(|(p, ..)| *p == provider).map(|s| s.2).unwrap_or_default();
                    loaded.extend(v["skills"]["auto"].as_array().into_iter().flatten().filter_map(|a| a[0].as_str().map(String::from)));
                    self.session = Some((provider, s.into(), loaded));
                }
            }
            Err(e) => msg.error = Some(e),
        }
        self.save();
    }

    // ---------------------------------------------------------------- providers

    fn provider_list(&self) -> Vec<&Value> {
        self.providers.as_ref().and_then(|v| v["providers"].as_array()).map(|a| a.iter().collect()).unwrap_or_default()
    }
    fn provider_ids(&self) -> Vec<String> {
        self.provider_list().iter().filter_map(|p| p["id"].as_str().map(String::from)).collect()
    }
    fn available(&self, p: &Value) -> bool {
        match p["id"].as_str() {
            Some("anthropic-key") => !self.anthropic_key.trim().is_empty(),
            Some("openai-key") => !self.openai_key.trim().is_empty(),
            _ => p["available"] == true,
        }
    }
    fn default_provider(&self) -> String {
        let list = self.provider_list();
        list.iter().find(|p| self.available(p)).or(list.first()).and_then(|p| p["id"].as_str()).unwrap_or("").into()
    }
    fn current(&self) -> Option<&Value> { self.provider_list().into_iter().find(|p| p["id"] == self.provider.as_str()) }
    /// The local servers found: {label, endpoint, models, needsKey}.
    fn servers(&self) -> Vec<&Value> {
        self.provider_list().into_iter().filter(|p| p["id"] == "local").flat_map(|p| p["servers"].as_array().into_iter().flatten()).collect()
    }
    fn provider_name(&self) -> String { self.current().and_then(|p| p["name"].as_str()).unwrap_or("the provider").into() }
    fn key(&mut self) -> Option<&mut String> {
        match self.provider.as_str() { "anthropic-key" => Some(&mut self.anthropic_key), "openai-key" => Some(&mut self.openai_key), _ => None }
    }

    /// Why sending is impossible right now, in the user's terms.
    fn blocked(&self) -> Option<String> {
        if let Some(e) = &self.providers_error { return Some(format!("The AI providers could not be listed: {e}")); }
        let Some(p) = self.current() else {
            return Some(if self.providers_job.is_some() { "Detecting AI providers.".into() } else { "No AI provider found.".into() });
        };
        if matches!(self.provider.as_str(), "anthropic-key" | "openai-key") && !self.available(p) {
            return Some("Enter an API key above.".into());
        }
        (!self.available(p)).then(|| p["detail"].as_str().unwrap_or("This provider is unavailable.").to_string())
    }

    fn router_cfg(&self) -> Value {
        let jev = self.router == "jev";
        json!({"enabled": self.router_on && (!jev || !self.jev_key.trim().is_empty()), "provider": self.router,
               "auto": self.auto_load, "key": if jev && self.router_on { json!(self.jev_key.trim()) } else { Value::Null }})
    }

    // ---------------------------------------------------------------- sending

    fn send(&mut self, ctx: &AppCtx) {
        let text = self.input.trim().to_string();
        if text.is_empty() || self.chat.is_some() || self.blocked().is_some() { return; }
        if !self.consented.contains(&self.provider) {
            // the open options card would hide the question
            (self.asking_consent, self.options_open) = (true, false);
            return;
        }
        self.asking_consent = false;
        (self.options_open, self.transcript_open) = (false, true);
        self.input.clear();
        self.messages.push(Msg { user: true, text, ..Msg::default() });
        self.save();
        let history: Vec<Value> = self.messages.iter().filter(|m| !m.text.is_empty())
            .map(|m| json!({"role": if m.user { "user" } else { "assistant" }, "content": m.text})).collect();
        let mut payload = json!({
            "provider": self.provider, "messages": history, "conversationId": self.conversation,
            "context": {"antimony": if self.include_model { ctx.antimony() } else { "" }},
            "router": self.router_cfg(), "maxEffort": self.max_effort,
        });
        let nonempty = |s: &str| (!s.trim().is_empty()).then(|| json!(s.trim()));
        let (key, base) = match self.provider.as_str() {
            "anthropic-key" => (nonempty(&self.anthropic_key), nonempty(&self.base_url)),
            "openai-key" => (nonempty(&self.openai_key), nonempty(&self.base_url)),
            // the server that has the model, and the key only if that server asks for one
            "local" => match self.servers().into_iter().find(|s| s["models"].as_array().is_some_and(|m| m.iter().any(|m| *m == self.model))) {
                Some(s) => (nonempty(&self.local_key).filter(|_| s["needsKey"] == true), s["endpoint"].as_str().and_then(nonempty)),
                None => (None, None),
            },
            _ => (None, None),
        };
        for (k, v) in [("apiKey", key), ("model", nonempty(&self.model)), ("baseUrl", base)] {
            if let Some(v) = v { payload[k] = v; }
        }
        if let Some((p, session, loaded)) = &self.session {
            if *p == self.provider { payload["session"] = json!(session); payload["loadedSkills"] = json!(loaded); }
        }
        let first = if self.router_cfg()["enabled"] == true { "Choosing Skills" } else { "Waiting for the provider" };
        self.messages.push(Msg { phase: Some(first.into()), ..Msg::default() });
        self.chat = Some(call(ctx, "ai.chat", payload));
    }

    fn reset(&mut self) {
        if let Some(j) = &self.chat { j.cancel(); }
        self.chat = None;
        self.messages.clear();
        self.session = None;
        self.asking_consent = false;
        self.conversation = new_conversation_id();
    }

    /// The folder the AI CLI runs in for this chat (hwacha-ai `Workdir`): relative image paths in replies start here.
    fn workdir(&self) -> std::path::PathBuf { std::env::temp_dir().join("hwacha-ai").join(&self.conversation) }

    /// Save the chat as Markdown. Figures are copied into `<name>_images/` next to the file, because the
    /// AI's folder is temporary; a figure that cannot be copied keeps its absolute path.
    fn export(&self, ctx: &AppCtx) {
        let Some(path) = rfd::FileDialog::new().add_filter("Markdown", &["md"]).set_file_name("chat.md").save_file() else { return };
        if let Err(e) = std::fs::write(&path, self.markdown(Some(&path))) {
            ctx.error(format!("The chat could not be saved: {e}"));
        }
    }

    /// The chat as Markdown. With `path` (the file it goes to), figures are copied next to it; without, they keep absolute paths.
    fn markdown(&self, path: Option<&std::path::Path>) -> String {
        let images = path.map(|p| format!("{}_images", p.file_stem().and_then(|s| s.to_str()).unwrap_or("chat")));
        let (base, mut n, mut out) = (self.workdir(), 0, String::new());
        for m in &self.messages {
            out += if m.user { "## You\n\n" } else { "## Assistant\n\n" };
            for (k, seg) in m.text.split("```").enumerate() {
                if k > 0 { out += "```"; }
                if k % 2 == 1 || m.user { out += seg; continue; }
                for part in parts(seg) {
                    let (alt, src) = match part { Part::Md(s) => { out += &s; continue; } Part::Image(a, s) => (a, base.join(s)) };
                    n += 1;
                    let name = format!("{n}-{}", src.file_name().and_then(|s| s.to_str()).unwrap_or("figure.png").replace(' ', "_"));
                    let copied = match (path, &images) {
                        (Some(p), Some(images)) => {
                            let dir = p.with_file_name(images);
                            std::fs::create_dir_all(&dir).and_then(|_| std::fs::copy(&src, dir.join(&name))).is_ok().then(|| format!("{images}/{name}"))
                        }
                        _ => None,
                    };
                    out += &match copied { Some(rel) => format!("![{alt}]({rel})"), None => format!("![{alt}](<{}>)", src.display()) };
                }
            }
            if let Some(e) = &m.error { out += &format!("\n\n> The assistant could not answer: {e}"); }
            out += "\n\n";
        }
        out
    }

    // ---------------------------------------------------------------- saved chats

    /// Write the current chat (after each message and each reply). A chat with no messages is not saved.
    fn save(&mut self) {
        let Some(dir) = &self.chats_dir else { return };
        let Some(first) = self.messages.iter().find(|m| m.user) else { return };
        let line = first.text.lines().next().unwrap_or("").trim();
        let title = if line.chars().count() > 60 { format!("{}...", line.chars().take(57).collect::<String>()) } else { line.to_string() };
        let chat = SavedChat {
            id: self.conversation.clone(), title, updated: crate::project::now(),
            messages: self.messages.iter().filter(|m| m.user || !m.text.is_empty() || m.error.is_some()).map(|m| SavedMsg {
                user: m.user, text: m.text.clone(), error: m.error.clone(), stopped: m.stopped,
                proposals: m.proposals.iter().map(|c| (c.text.clone(), c.source.clone())).collect(),
            }).collect(),
        };
        let ok = std::fs::create_dir_all(dir).is_ok() && serde_json::to_vec(&chat).ok()
            .is_some_and(|b| crate::project::write_atomic(&dir.join(format!("{}.json", chat.id)), &b).is_ok());
        if ok { self.past = None; }
    }

    fn past_chats(&mut self) -> &[(String, String, u64)] {
        if self.past.is_none() {
            let mut list: Vec<(String, String, u64)> = self.chats_dir.as_ref().and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten()
                .filter_map(|e| std::fs::read(e.ok()?.path()).ok())
                .filter_map(|b| serde_json::from_slice::<SavedChat>(&b).ok())
                .map(|c| (c.id, c.title, c.updated)).collect();
            list.sort_by(|a, b| b.2.cmp(&a.2));
            self.past = Some(list);
        }
        self.past.as_deref().unwrap_or_default()
    }

    /// Show a saved chat. Its whole history goes to the AI with the next message (no CLI session is resumed).
    fn open_chat(&mut self, id: &str) -> Result<(), String> {
        let dir = self.chats_dir.as_ref().ok_or("Chats are not saved in this window.")?;
        let b = std::fs::read(dir.join(format!("{id}.json"))).map_err(|e| e.to_string())?;
        let chat: SavedChat = serde_json::from_slice(&b).map_err(|e| e.to_string())?;
        self.reset();
        self.conversation = chat.id;
        self.messages = chat.messages.into_iter().map(|m| Msg {
            user: m.user, text: m.text, error: m.error, stopped: m.stopped,
            proposals: m.proposals.into_iter().map(|(text, source)| ProposalCard { text, source, show_diff: false, state: None, diff: None }).collect(),
            ..Msg::default()
        }).collect();
        (self.options_open, self.transcript_open) = (false, true);
        Ok(())
    }

    /// The chat list in the options card: New chat, then past chats, newest first.
    fn chats_list(&mut self, ui: &mut egui::Ui, ctx: &AppCtx, p: &elegance::Palette) {
        let current = self.conversation.clone();
        let (mut open, mut delete) = (None, None);
        let list = self.past_chats().to_vec();
        if list.is_empty() {
            ui.label(egui::RichText::new("Past chats appear here.").color(p.text_muted));
            return;
        }
        ui.label(egui::RichText::new("Past chats").small().color(p.text_faint));
        ui.add_space(2.0);
        egui::ScrollArea::vertical().id_salt("ai_chats").max_height(176.0).auto_shrink([false, true]).show(ui, |ui| {
            for (id, title, updated) in &list {
                let (rect, r) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title.as_str()));
                let here = *id == current;
                if here || r.hovered() || r.has_focus() {
                    ui.painter().rect_filled(rect, 8, if here { p.input_bg } else { p.input_bg.gamma_multiply(0.6) });
                }
                if r.has_focus() { ui.painter().rect_stroke(rect, 8, egui::Stroke::new(1.5, p.blue), egui::StrokeKind::Inside); }
                // delete: one press arms it (the button turns red), a second press removes the file
                let armed = self.arm_delete.as_deref() == Some(id.as_str());
                let bin = egui::Rect::from_center_size(egui::pos2(rect.right() - 20.0, rect.center().y), egui::vec2(38.0, 32.0));
                let del = ui.scope_builder(egui::UiBuilder::new().max_rect(bin), |ui| {
                    let name = if armed { format!("Confirm delete chat {title}") } else { format!("Delete chat {title}") };
                    icon_button(ui, glyphs::TRASH, &name, if armed { p.danger } else { p.text_faint }, true)
                }).inner;
                if del.clicked() {
                    if armed { delete = Some(id.clone()); } else { self.arm_delete = Some(id.clone()); }
                }
                if armed {
                    ui.painter().text(egui::pos2(bin.left() - 4.0, rect.center().y), egui::Align2::RIGHT_CENTER,
                        "Delete? Press again", egui::FontId::proportional(12.0), p.danger);
                }
                let rect = rect.with_max_x(bin.left() - if armed { 120.0 } else { 0.0 });
                let time = crate::app::ago(*updated);
                let tg = ui.painter().layout_no_wrap(time, egui::FontId::proportional(12.0), p.text_faint);
                ui.painter().galley(egui::pos2(rect.right() - 10.0 - tg.size().x, rect.center().y - tg.size().y / 2.0), tg.clone(), p.text_faint);
                let max_w = rect.width() - tg.size().x - 34.0;
                let job = egui::text::LayoutJob { wrap: egui::text::TextWrapping::truncate_at_width(max_w), ..egui::text::LayoutJob::simple_singleline(
                    title.clone(), egui::FontId::proportional(14.0), if here { p.text } else { p.text_muted }) };
                let g = ui.painter().layout_job(job);
                ui.painter().galley(egui::pos2(rect.left() + 10.0, rect.center().y - g.size().y / 2.0), g, p.text);
                if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !here { open = Some(id.clone()); }
            }
        });
        if let Some(id) = open {
            if let Err(e) = self.open_chat(&id) { ctx.error(format!("The chat could not be opened: {e}")); }
        }
        if let Some(id) = delete {
            self.arm_delete = None;
            let path = self.chats_dir.as_ref().map(|d| d.join(format!("{id}.json")));
            match path.map(std::fs::remove_file) {
                Some(Ok(())) => {
                    if id == current { self.reset(); }
                    self.past = None;
                }
                Some(Err(e)) => ctx.error(format!("The chat could not be deleted: {e}")),
                None => {}
            }
        }
    }

    // ---------------------------------------------------------------- conversation

    fn conversation(&mut self, ui: &mut egui::Ui, ctx: &mut AppCtx, font: f32) {
        let scale = font / egui::TextStyle::Body.resolve(ui.style()).size;
        for id in ui.style_mut().text_styles.values_mut() { id.size *= scale; }
        let p = ctx.theme().palette.clone();
        if self.messages.is_empty() {
            ui.add_space(24.0);
            ui.label(egui::RichText::new("Ask about the model, or ask for a change.").size(16.0).color(p.text));
            ui.add_space(4.0);
            ui.label(egui::RichText::new("Changes come back as a proposed model with a diff. Nothing is applied until you apply it.")
                .color(p.text_muted));
            return;
        }
        let running = self.chat.as_ref().map(|j| j.elapsed().as_secs());
        let n = self.messages.len();
        let base = self.workdir();
        for (i, m) in self.messages.iter_mut().enumerate() {
            ui.add_space(if i == 0 { 0.0 } else { 14.0 });
            if m.user {
                egui::Frame::NONE.fill(p.input_bg).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(egui::RichText::new("You").small().color(p.text_faint));
                    ui.label(egui::RichText::new(&m.text).color(p.text));
                });
                continue;
            }
            ui.label(egui::RichText::new("Assistant").small().color(p.text_faint));
            if let Some(s) = &m.skills { skills_line(ui, s, &p); }
            ui.push_id(i, |ui| rich_text(ui, &m.text, &base, &p, &mut self.md));
            if let (Some(ph), Some(secs), true) = (&m.phase, running, i + 1 == n) {
                ui.horizontal(|ui| {
                    ui.add(Spinner::new().size(14.0));
                    ui.label(egui::RichText::new(format!("{ph}  {secs} s")).color(p.text_muted));
                });
            }
            if m.stopped { ui.label(egui::RichText::new("Stopped.").italics().color(p.text_muted)); }
            if let Some(e) = &m.error {
                Callout::new(CalloutTone::Danger).title("The assistant could not answer").body(e.as_str()).multiline().tinted().show(ui, |_| {});
            }
            for card in m.proposals.iter_mut() {
                ui.add_space(8.0);
                proposal_card(ui, ctx, card, &p);
            }
        }
    }

    // ---------------------------------------------------------------- floating composer

    /// The pill composer, centred in `ui` (a strip above the status bar). Returns the pill's rect.
    pub fn bar(&mut self, ui: &mut egui::Ui, ctx: &mut AppCtx) -> egui::Rect {
        self.poll(ctx);
        let p = ctx.theme().palette.clone();
        let full = ui.available_rect_before_wrap();
        let w = (full.width() - 32.0).clamp(280.0, MEASURE);
        let lane = egui::Rect::from_min_size(egui::pos2(full.center().x - w / 2.0, full.top()), egui::vec2(w, full.height()));
        let pill = ui.scope_builder(egui::UiBuilder::new().max_rect(lane), |ui| self.pill(ui, ctx, &p)).inner;
        ui.advance_cursor_after_rect(pill);
        pill
    }

    /// The card above `pill`, floating over `over` (the docked tabs): options, consent, or the
    /// conversation. Folded away, the plot behind it is fully visible.
    pub fn card_over(&mut self, egui: &egui::Context, ctx: &mut AppCtx, pill: egui::Rect, over: egui::Rect, font: f32) {
        let open = self.options_open || self.asking_consent || (self.transcript_open && !self.messages.is_empty());
        if !open { return; }
        let p = ctx.theme().palette.clone();
        let bottom = pill.top() - 10.0;
        let want = if self.options_open { over.height() * 0.85 } else if self.chat_height > 0.0 { self.chat_height } else { over.height() * 0.55 };
        let height = (bottom - over.top() - 8.0).min(want).max(120.0);
        let rect = egui::Rect::from_min_max(egui::pos2(pill.left(), bottom - height), egui::pos2(pill.right(), bottom));
        self.card(egui, ctx, &p, rect, bottom - over.top() - 8.0, font);
    }

    fn pill(&mut self, ui: &mut egui::Ui, ctx: &AppCtx, p: &elegance::Palette) -> egui::Rect {
        let blocked = self.blocked();
        let id = egui::Id::unique("ai_input");
        // Enter sends, Shift+Enter starts a new line (consumed before the text box sees it)
        let send_key = ui.memory(|m| m.has_focus(id)) && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        // a steady hint; why sending is blocked shows on Send's tooltip and in the options card
        let hint = if self.chat.is_some() { "Working on it..." } else { "Ask about the model or request a change" };
        let resp = egui::Frame::NONE.fill(p.card).stroke(egui::Stroke::new(1.0, p.border)).corner_radius(PILL_R)
            .inner_margin(egui::Margin { left: 24, right: 10, top: 9, bottom: 9 })
            .shadow(egui::Shadow { offset: [0, 8], blur: 28, spread: 0, color: egui::Color32::from_black_alpha(70) })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let chevron = !self.messages.is_empty() && !self.options_open;
                let buttons = if chevron { 3.0 } else { 2.0 };
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let text_w = ui.available_width() - buttons * 40.0 - 8.0;
                    ui.vertical(|ui| {
                        ui.set_width(text_w);
                        ui.add_space(6.0);
                        egui::ScrollArea::vertical().max_height(140.0).id_salt("ai_input_scroll").show(ui, |ui| {
                            ui.add(egui::TextEdit::multiline(&mut self.input).id(id).frame(egui::Frame::NONE)
                                .hint_text(egui::RichText::new(hint).color(p.text_faint)).desired_rows(1)
                                .desired_width(text_w).margin(egui::Margin::symmetric(0, 6))
                                .font(egui::TextStyle::Body).text_color(p.text))
                                .accessible_name("Message to the assistant");
                        });
                    });
                    ui.add_space(8.0);
                    if chevron {
                        let (g, name) = if self.transcript_open { (glyphs::CHEVRON_DOWN, "Hide conversation") } else { (glyphs::CHEVRON_RIGHT, "Show conversation") };
                        if icon_button(ui, g, name, p.text_muted, true).clicked() { self.transcript_open = !self.transcript_open; }
                    }
                    let opt = icon_button(ui, if self.options_open { glyphs::X } else { glyphs::PLUS }, "Assistant options", p.text_muted, true);
                    if opt.clicked() { self.options_open = !self.options_open; }
                    if let Some(job) = &self.chat {
                        if icon_button(ui, glyphs::STOP, "Stop", p.danger, true).clicked() { job.cancel(); }
                    } else {
                        let ready = blocked.is_none() && !self.input.trim().is_empty();
                        let r = icon_button(ui, glyphs::ARROW_UP, "Send", p.text, ready);
                        let r = match &blocked { Some(b) => r.on_hover_text(b), None => r };
                        if r.clicked() { self.send(ctx); }
                    }
                });
            }).response;
        if send_key {
            if blocked.is_some() && !self.input.trim().is_empty() { self.options_open = true; } else { self.send(ctx); }
        }
        resp.rect
    }

    /// The card above the pill: options, the send-consent question, or the conversation.
    fn card(&mut self, egui: &egui::Context, ctx: &mut AppCtx, p: &elegance::Palette, rect: egui::Rect, max: f32, font: f32) {
        egui::Area::new(egui::Id::unique("ai_card")).order(egui::Order::Middle).pivot(egui::Align2::LEFT_BOTTOM).fixed_pos(rect.left_bottom()).show(egui, |ui| {
            let frame = egui::Frame::NONE.fill(p.card).stroke(egui::Stroke::new(1.0, p.border)).corner_radius(CARD_R)
                .shadow(egui::Shadow { offset: [0, 10], blur: 32, spread: 0, color: egui::Color32::from_black_alpha(80) })
                .inner_margin(egui::Margin::symmetric(18, 14))
                .show(ui, |ui| {
                    ui.set_width(rect.width() - 38.0); // inner margin 18 + 1 px stroke a side
                    ui.set_max_height(rect.height() - 30.0);
                    // a dragged size holds even while the conversation is shorter
                    if !self.options_open && self.chat_height > 0.0 { ui.set_min_height(rect.height() - 30.0); }
                    if self.options_open {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("Assistant").strong().color(p.text));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let empty = self.messages.is_empty().then_some("This chat is still empty");
                                let r = ui.add(Button::icon_text(glyphs::PLUS, "New chat").outline().enabled(empty.is_none()).disabled_reason(empty));
                                if r.clicked() {
                                    self.reset();
                                    self.options_open = false;
                                }                            });
                        });
                        if let Some(b) = self.blocked() {
                            ui.add_space(4.0);
                            ui.label(egui::RichText::new(b).color(p.text_muted));
                        }
                        ui.add_space(8.0);
                        self.chats_list(ui, ctx, p);
                        ui.add_space(10.0);
                        ui.separator();
                        ui.add_space(6.0);
                        ui.add(Checkbox::new(&mut self.include_model, "Include current model"));
                        ui.add_space(8.0);
                        let h = ui.available_height();
                        egui::ScrollArea::vertical().id_salt("ai_options").auto_shrink([false, true]).max_height(h)
                            .show(ui, |ui| self.settings(ui, ctx, h * 0.6));
                        return;
                    }
                    if self.asking_consent { self.consent(ui, ctx); }
                    if self.messages.is_empty() { return; }
                    ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 38.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if icon_button(ui, glyphs::DOWNLOAD, "Export chat as Markdown", p.text_muted, true).clicked() { self.export(ctx); }
                        let copy = CopyFeedback::new(ui, "chat_markdown");
                        let button = if copy.visible(ui) {
                            ui.add(Button::icon_text(glyphs::CHECK, "Copied").outline()).on_hover_text("Copy chat as Markdown")
                        } else {
                            icon_button(ui, glyphs::COPY, "Copy chat as Markdown", p.text_muted, true)
                        };
                        if button.clicked() {
                            ui.ctx().copy_text(self.markdown(None));
                            copy.copied(ui.ctx());
                        }
                    });
                    egui::ScrollArea::vertical().id_salt("ai_transcript").auto_shrink([false, true]).stick_to_bottom(true)
                        .show(ui, |ui| self.conversation(ui, ctx, font));
                }).response.rect;
            if self.options_open { return; }
            // drag the card's top edge to resize the conversation (added last, so it wins the hit test)
            let edge = egui::Rect::from_min_max(frame.left_top(), egui::pos2(frame.right(), frame.top() + 8.0));
            let r = ui.interact(edge, egui::Id::unique("ai_card_resize"), egui::Sense::drag())
                .on_hover_cursor(egui::CursorIcon::ResizeVertical);
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Splitter, true, "Resize conversation"));
            if r.hovered() || r.dragged() {
                let c = frame.center_top() + egui::vec2(0.0, 5.0);
                ui.painter().line_segment([c - egui::vec2(18.0, 0.0), c + egui::vec2(18.0, 0.0)], egui::Stroke::new(3.0, p.text_faint));
            }
            // the bottom is fixed: height comes from the pointer's travel since the press, never from this
            // frame's size (its stroke made it 2 px taller each frame, so a held edge crept up)
            if r.drag_started() { ui.data_mut(|d| d.insert_temp(r.id, frame.height())); }
            if let (true, Some(press), Some(now)) = (r.dragged(), ui.input(|i| i.pointer.press_origin()), r.interact_pointer_pos()) {
                let start = ui.data(|d| d.get_temp(r.id)).unwrap_or(frame.height());
                self.chat_height = (start - (now.y - press.y)).clamp(120.0, max);
            }
            if r.double_clicked() { self.chat_height = 0.0; }
        });
    }

    fn consent(&mut self, ui: &mut egui::Ui, ctx: &AppCtx) {
        let name = self.provider_name();
        let body = if self.include_model {
            format!("Your message, the earlier messages and the current model text will be sent to {name}.")
        } else {
            format!("Your message and the earlier messages will be sent to {name}.")
        };
        let body = format!("{body} The AI can also run Hwacha's tools and open your saved projects; what they return is sent too.");
        let mut allow = false;
        Callout::new(CalloutTone::Warning).title("Send to this provider?").body(body).multiline().tinted().show(ui, |ui| {
            if ui.add(Button::new("Allow for this session").accent(Accent::Blue)).clicked() { allow = true; }
            if ui.add(Button::new("Cancel").outline()).clicked() { self.asking_consent = false; }
        });
        if allow { self.consented.push(self.provider.clone()); self.send(ctx); }
        ui.add_space(8.0);
    }

    // ---------------------------------------------------------------- settings

    /// Provider row always visible; the rarely changed options behind "Assistant settings".
    fn settings(&mut self, ui: &mut egui::Ui, ctx: &AppCtx, max_height: f32) {
        let p = ctx.theme().palette.clone();
        let opts: Vec<(String, String)> = self.provider_list().iter().map(|v| {
            let name = v["name"].as_str().unwrap_or("").to_string();
            let label = if self.available(v) { name } else { format!("{name} (unavailable)") };
            (v["id"].as_str().unwrap_or("").to_string(), label)
        }).collect();
        ui.horizontal(|ui| {
            let r = ui.add(Select::new("ai_provider", &mut self.provider).label("AI provider").options(opts)
                .width((ui.available_width() - 40.0).max(120.0)).enabled(self.chat.is_none()));
            if r.changed() { self.model.clear(); }
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                let r = ui.add(Button::icon(glyphs::REFRESH, "Rescan AI providers").outline()
                    .enabled(self.providers_job.is_none()));
                if r.clicked() {
                    self.providers_error = None;
                    self.providers_job = Some(call(ctx, "ai.providers", json!({"localKey": self.local_key.trim()})));
                }
            });
        });
        if self.providers_job.is_some() {
            ui.horizontal(|ui| { ui.add(Spinner::new().size(12.0)); ui.label(egui::RichText::new("Detecting providers").color(p.text_muted)); });
        } else if let Some(cur) = self.current() {
            let ok = self.available(cur);
            ui.horizontal_wrapped(|ui| {
                ui.add(Badge::new(if ok { "Ready" } else { "Unavailable" }, if ok { BadgeTone::Ok } else { BadgeTone::Neutral }));
                let keyed = ok && matches!(self.provider.as_str(), "anthropic-key" | "openai-key");
                let detail = if keyed { "Key entered. It stays in this window's memory only." } else { cur["detail"].as_str().unwrap_or("") };
                ui.label(egui::RichText::new(detail).small().color(p.text_muted));
            });
        }
        ui.add_space(10.0);
        match self.provider.as_str() {
            "anthropic-key" | "openai-key" => {
                let name = if self.provider == "openai-key" { "OpenAI API key" } else { "Anthropic API key" };
                if let Some(k) = self.key() {
                    // the visible label says "API key"; the field's own name says whose key, unlike the label text node
                    ui.add(TextInput::new(k).label("API key").password(true).revealable(true).id_salt("ai_key")).accessible_name(name);
                }
            }
            "local" => {
                let models: Vec<String> = self.servers().into_iter()
                    .flat_map(|s| s["models"].as_array().into_iter().flatten().filter_map(|m| m.as_str().map(String::from))).collect();
                let keyed: Vec<String> = self.servers().into_iter().filter(|s| s["needsKey"] == true).filter_map(|s| s["label"].as_str().map(String::from)).collect();
                if !keyed.is_empty() {
                    let r = ui.add(TextInput::new(&mut self.local_key).label("API key").password(true).revealable(true).id_salt("ai_local_key"))
                        .on_hover_text(format!("{} asks for a key. Copy it from its local server settings, then press Enter.", keyed.join(", ")))
                        .accessible_name("Local server API key");
                    if r.lost_focus() && self.providers_job.is_none() {
                        self.providers_error = None;
                        self.providers_job = Some(call(ctx, "ai.providers", json!({"localKey": self.local_key.trim()})));
                    }
                }
                if !models.is_empty() {
                    if !models.contains(&self.model) { self.model = models[0].clone(); }
                    ui.add(Select::strings("ai_local_model", &mut self.model, models).label("Model"));
                }
            }
            _ => {}
        }
        ui.add_space(6.0);
        CollapsingSection::new("ai_settings", "Assistant settings").show(ui, |ui| {
            egui::ScrollArea::vertical().max_height(max_height).auto_shrink([false, true]).show(ui, |ui| self.advanced(ui, ctx));
        });
    }

    fn advanced(&mut self, ui: &mut egui::Ui, ctx: &AppCtx) {
        let p = ctx.theme().palette.clone();
        if matches!(self.provider.as_str(), "anthropic-key" | "openai-key") {
            let anthropic = self.provider == "anthropic-key";
            ui.add(TextInput::new(&mut self.model).label("Model")
                .hint(if anthropic { "claude-sonnet-5-5 (default)" } else { "gpt-4o (default)" }).id_salt("ai_model"));
            ui.add(TextInput::new(&mut self.base_url).label("Base URL (optional)")
                .hint(if anthropic { "https://api.anthropic.com/v1" } else { "https://api.openai.com/v1" }).id_salt("ai_base"));
            ui.add_space(12.0);
        }
        ui.label(egui::RichText::new("Skill router").strong().color(p.text));
        ui.add_space(4.0);
        ui.add(Switch::new(&mut self.router_on, "Recommend Skills"));
        ui.add(Select::new("ai_router", &mut self.router).label("Router")
            .options([("layla".to_string(), "Layla (on this computer)"), ("jev".to_string(), "Jev (hosted)")]));
        if self.router == "jev" {
            ui.add(TextInput::new(&mut self.jev_key).label("Jev API key").password(true).revealable(true).id_salt("ai_jev"));
            ui.label(egui::RichText::new("Jev at api.typesafe.ai receives up to 2,000 characters of your latest message, \
                loaded Skill names, recent message roles, whether a model is present, the step number and the Skill \
                descriptions. It never receives the model text or earlier messages.").small().color(p.text_muted));
        }
        ui.add(Switch::new(&mut self.auto_load, "Auto-load confident Skills"));
        let can_test = self.router == "layla" || !self.jev_key.trim().is_empty();
        let r = ui.add(Button::new("Test router").outline().enabled(can_test).loading(self.test_job.is_some()));
        if r.clicked() {
            self.test = None;
            let mut cfg = self.router_cfg();
            cfg["key"] = json!(self.jev_key.trim());
            self.test_job = Some(call(ctx, "ai.router_test", json!({"router": cfg})));
        }
        if let Some(t) = &self.test {
            let (ok, text) = match t {
                Ok(v) if v["ok"] == true => {
                    let mut ps: Vec<(String, f64)> = v["p"].as_object().into_iter().flatten().map(|(k, x)| (k.clone(), x.as_f64().unwrap_or(0.0))).collect();
                    ps.sort_by(|a, b| b.1.total_cmp(&a.1));
                    (true, format!("Responded in {} ms: {}", v["ms"], ps.iter().map(|(k, x)| format!("{k} {x:.2}")).collect::<Vec<_>>().join(", ")))
                }
                Ok(v) => (false, v["error"].as_str().unwrap_or("The router failed.").to_string()),
                Err(e) => (false, e.clone()),
            };
            ui.label(egui::RichText::new(text).small().color(if ok { p.success } else { p.danger }));
        }
        if self.runtime.is_none() && self.runtime_job.is_none() { self.runtime_job = Some(call(ctx, "ai.skills", json!({}))); }
        if self.router == "layla" {
            if let Some(l) = self.runtime.as_ref().map(|r| r["layla"].clone()) {
                if l["ready"] == true {
                    ui.label(egui::RichText::new("Layla is installed.").small().color(p.text_muted));
                } else if let Some(job) = &self.install_job {
                    let (d, t) = self.install_progress;
                    ui.add(ProgressBar::new(if t > 0 { d as f32 / t as f32 } else { 0.0 }));
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(format!("{} of {} MB", d / 1_000_000, t / 1_000_000)).small().color(p.text_muted));
                        if ui.add(Button::new("Cancel").outline()).clicked() { job.cancel(); }
                    });
                } else {
                    ui.label(egui::RichText::new("Layla needs a one-time download of its model.").small().color(p.text_muted));
                    if ui.add(Button::icon_text(glyphs::DOWNLOAD, "Download Layla (about 840 MB)").outline()).clicked() {
                        self.install_error = None;
                        self.install_progress = (0, 0);
                        self.install_job = Some(call(ctx, "ai.layla_install", json!({})));
                    }
                    if let Some(e) = &self.install_error { ui.label(egui::RichText::new(e).small().color(p.danger)); }
                }
            }
        }
        ui.add_space(14.0);
        ui.separator();
        ui.add_space(8.0);
        ui.add(Switch::new(&mut self.max_effort, "Max Effort"));
        ui.label(egui::RichText::new("Plans, checks the evidence and audits its answer in several provider calls. Slower, and uses more of your quota.")
            .small().color(p.text_muted));
        ui.add_space(14.0);
        if let Some(rt) = self.runtime.clone() {
            CollapsingSection::new("ai_skills", format!("Installed Skills ({})", rt["skills"].as_array().map_or(0, Vec::len))).show(ui, |ui| {
                for s in rt["skills"].as_array().into_iter().flatten() {
                    ui.label(egui::RichText::new(s["name"].as_str().unwrap_or("")).strong().color(p.text));
                    ui.label(egui::RichText::new(s["description"].as_str().unwrap_or("")).small().color(p.text_muted));
                    ui.add_space(6.0);
                }
            });
            CollapsingSection::new("ai_agent", "Agent definition").show(ui, |ui| {
                ui.label(egui::RichText::new(rt["agent"].as_str().unwrap_or("")).small().color(p.text_muted));
            });
        }
    }
}

/// Composer width cap: a readable line, like the old conversation column.
const MEASURE: f32 = 760.0;
const PILL_R: u8 = 28;
const CARD_R: u8 = 18;

/// A bare glyph button (the pill's +, chevron, send and stop): a soft circle on hover, faint when disabled.
fn icon_button(ui: &mut egui::Ui, glyph: char, name: &str, color: egui::Color32, enabled: bool) -> egui::Response {
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(38.0, 38.0), sense);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    let p = elegance::Theme::current(ui.ctx()).palette;
    if enabled && (resp.hovered() || resp.has_focus()) {
        ui.painter().circle_filled(rect.center(), 18.0, p.input_bg);
    }
    if resp.has_focus() { ui.painter().circle_stroke(rect.center(), 18.0, egui::Stroke::new(1.5, p.blue)); }
    let c = if enabled { color } else { p.text_faint.gamma_multiply(0.7) };
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, glyph, egui::FontId::proportional(21.0), c);
    if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(name) } else { resp }
}

fn skills_line(ui: &mut egui::Ui, s: &Value, p: &elegance::Palette) {
    let pairs = |k: &str| s[k].as_array().into_iter().flatten()
        .map(|a| format!("{} {:.2}", a[0].as_str().unwrap_or(""), a[1].as_f64().unwrap_or(0.0))).collect::<Vec<_>>();
    let (auto, hint) = (pairs("auto"), pairs("hint"));
    let text = if let Some(e) = s["error"].as_str() { format!("Skill router: {e}") } else {
        let mut parts = vec![];
        if !auto.is_empty() { parts.push(format!("loaded {}", auto.join(", "))); }
        if !hint.is_empty() { parts.push(format!("suggested {}", hint.join(", "))); }
        if parts.is_empty() { return; }
        format!("Skills: {}", parts.join("; "))
    };
    ui.label(egui::RichText::new(text).small().color(p.text_muted));
}

/// A reply's prose cut at `![alt](path)` images. `\( \)` and `\[ \]` become `$ $` and `$$ $$`, which the
/// Markdown viewer (pulldown-cmark math) hands to [`math`]. ponytail: also rewritten inside inline code spans.
#[derive(Debug, PartialEq)]
enum Part { Md(String), Image(String, String) }

fn parts(text: &str) -> Vec<Part> {
    let text = text.replace("\\[", "$$").replace("\\]", "$$").replace("\\(", "$").replace("\\)", "$");
    let (mut out, mut rest, mut from) = (vec![], text.as_str(), 0);
    while let Some(i) = rest[from..].find("![").map(|i| i + from) {
        let image = rest[i + 2..].split_once("](").and_then(|(alt, after)| Some((alt, after.split_once(')')?)))
            .filter(|(alt, (path, _))| !alt.contains(['\n', ']']) && !path.trim().is_empty() && !path.contains('\n'));
        let Some((alt, (path, tail))) = image else { from = i + 2; continue };
        if i > 0 { out.push(Part::Md(rest[..i].into())); }
        out.push(Part::Image(alt.into(), path.trim().trim_start_matches("file://").into()));
        (rest, from) = (tail, 0);
    }
    if !rest.is_empty() { out.push(Part::Md(rest.into())); }
    out
}

/// A LaTeX formula drawn with latex-rust (pure Rust, STIX Two Math), rasterised once per formula at 2x and
/// tinted with the text colour; what it cannot typeset stays on screen as source.
fn math(ui: &mut egui::Ui, tex: &str, display: bool, color: egui::Color32) {
    static FONT: std::sync::OnceLock<Option<latex_rust::MathFont>> = std::sync::OnceLock::new();
    let png = || {
        let font = FONT.get_or_init(|| latex_rust::MathFont::stix_two_math().ok()).as_ref()?;
        let mut o = latex_rust::PngOptions::new();
        // 144 dpi: 1 pt = 2 px, shown at half size; white glyphs so the tint is the colour
        (o.display, o.color, o.font_size_pt) = (display, latex_rust::Color::rgb(255, 255, 255), latex_rust::Dim::from_i64(14));
        latex_rust::latex_to_png(tex, font, &o).ok()
    };
    match crate::app::png_texture(ui.ctx(), &format!("math {display} {tex}"), png) {
        Some(t) => {
            let scale = egui::TextStyle::Body.resolve(ui.style()).size / 28.0;
            let img = egui::Image::new((t.id(), t.size_vec2() * scale)).tint(color).alt_text(tex);
            if display { ui.end_row(); ui.add(img); ui.end_row(); } else { ui.add(img); }
        }
        None => { ui.label(egui::RichText::new(tex).monospace().color(color)); }
    }
}

/// A PNG from a reply, scaled to the chat width; click opens it full size, right-click shows its folder.
fn chat_image(ui: &mut egui::Ui, alt: &str, path: &std::path::Path, p: &elegance::Palette) {
    let Some(t) = crate::app::png_texture(ui.ctx(), &format!("chat image {}", path.display()), || std::fs::read(path).ok()) else {
        ui.label(egui::RichText::new(format!("Image not found: {}", path.display())).color(p.text_muted));
        return;
    };
    let size = t.size_vec2() * (ui.available_width() / t.size_vec2().x).min(1.0);
    let alt = if alt.is_empty() { "Figure" } else { alt };
    let r = ui.add(egui::Image::new((t.id(), size)).alt_text(alt).sense(egui::Sense::click()))
        .on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Open full size (right-click: show in folder)");
    let open = |p: &std::path::Path| ui.ctx().open_url(egui::OpenUrl::new_tab(format!("file://{}", p.display())));
    if r.clicked() { open(path); }
    r.context_menu(|ui| {
        if ui.button("Open full size").clicked() { open(path); }
        if ui.button("Show in folder").clicked() { open(path.parent().unwrap_or(path)); }
    });
}

/// Markdown (headings, lists, emphasis, tables, links, inline code, LaTeX math, PNG images), with fenced
/// code blocks in a copyable box. Antimony blocks are shown once, as proposal cards. Relative image paths
/// start at `base`.
fn rich_text(ui: &mut egui::Ui, text: &str, base: &std::path::Path, p: &elegance::Palette, md: &mut egui_commonmark::CommonMarkCache) {
    let color = p.text;
    let math_fn = move |ui: &mut egui::Ui, tex: &str, inline: bool| math(ui, tex, !inline, color);
    for (k, part) in text.split("```").enumerate() {
        if k % 2 == 0 {
            for (j, piece) in parts(part).into_iter().enumerate() {
                let t = match piece { Part::Md(t) => t, Part::Image(alt, path) => { chat_image(ui, &alt, &base.join(path), p); continue; } };
                let t = t.trim_matches('\n');
                if t.is_empty() { continue; }
                ui.push_id((k, j), |ui| {
                    // headings and **bold** use egui's strong colour, dimmer than body text in these themes:
                    // lift it past the body colour so emphasis reads as emphasis (the fonts have no bold face)
                    let toward = if p.bg.intensity() < 0.5 { egui::Color32::WHITE } else { egui::Color32::BLACK };
                    ui.visuals_mut().widgets.active.fg_stroke.color = p.text.lerp_to_gamma(toward, 0.7);
                    egui_commonmark::CommonMarkViewer::new().render_math_fn(Some(&math_fn)).show(ui, md, t)
                });
            }
            continue;
        }
        let (lang, code) = part.split_once('\n').unwrap_or(("", part));
        let lang = lang.trim();
        if lang.eq_ignore_ascii_case("antimony") || lang.eq_ignore_ascii_case("ant") {
            ui.label(egui::RichText::new("Proposed model below.").italics().color(p.text_muted));
            continue;
        }
        egui::Frame::NONE.fill(p.input_bg).stroke(egui::Stroke::new(1.0, p.border)).corner_radius(6)
            .inner_margin(egui::Margin::symmetric(10, 8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(if lang.is_empty() { "code" } else { lang }).small().color(p.text_faint));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(Button::icon(glyphs::COPY, "Copy code").outline()).clicked() {
                            ui.ctx().copy_text(code.trim_end().to_string());
                        }
                    });
                });
                ui.label(egui::RichText::new(code.trim_end()).monospace().color(p.text));
            });
    }
}

fn proposal_card(ui: &mut egui::Ui, ctx: &mut AppCtx, card: &mut ProposalCard, p: &elegance::Palette) {
    let current = ctx.antimony().to_string();
    if card.diff.as_ref().is_none_or(|(against, _)| *against != current) {
        card.diff = Some((current.clone(), crate::app::diff_lines(&current, &card.text).into_iter().map(|(c, l)| (c, l.to_string())).collect()));
    }
    let diff = &card.diff.as_ref().unwrap().1;
    let (added, removed) = (diff.iter().filter(|d| d.0 == '+').count(), diff.iter().filter(|d| d.0 == '-').count());
    let same = added == 0 && removed == 0;
    let title = match &card.source { Some(s) => format!("Proposed model ({s})"), None => "Proposed model".into() };
    Card::new().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(title).strong().color(p.text));
            if same {
                ui.label(egui::RichText::new("same as the current model").small().color(p.text_muted));
            } else {
                ui.label(egui::RichText::new(format!("+{added}")).monospace().color(p.success));
                ui.label(egui::RichText::new(format!("-{removed}")).monospace().color(p.danger));
                ui.label(egui::RichText::new("lines").small().color(p.text_muted));
            }
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if let Some(state) = card.state {
                ui.label(egui::RichText::new(state).color(p.text_muted));
                return;
            }
            let apply = ui.add(Button::new("Apply to model").accent(Accent::Blue).enabled(!same)
                .disabled_reason(same.then_some("Identical to the current model")));
            if apply.clicked() {
                ctx.propose_model("Assistant proposal", card.text.clone()); // the shell shows its diff + Apply
            }
            if ui.add(Button::new(if card.show_diff { "Hide diff" } else { "Show diff" }).outline()).clicked() {
                card.show_diff = !card.show_diff;
            }
            if ui.add(Button::new("Discard").outline()).clicked() { card.state = Some("Discarded."); }
        });
        if card.show_diff && card.state.is_none() {
            ui.add_space(6.0);
            {
                for (op, line) in diff {
                    let (bg, fg) = match op {
                        '+' => (p.success.gamma_multiply(0.14), p.text),
                        '-' => (p.danger.gamma_multiply(0.14), p.text),
                        _ => (egui::Color32::TRANSPARENT, p.text_muted),
                    };
                    egui::Frame::NONE.fill(bg).inner_margin(egui::Margin::symmetric(6, 0)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(egui::RichText::new(format!("{op} {line}")).monospace().color(fg));
                    });
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_find_images_and_normalise_math() {
        let ps = parts("Rate $k_1 S$ and $$\\frac{a}{b}$$, also \\(x^2\\) and \\[y\\].\n\n![Time course](fig/tc.png) after ![bad](\nx) $5 plain");
        assert_eq!(ps, vec![
            Part::Md("Rate $k_1 S$ and $$\\frac{a}{b}$$, also $x^2$ and $$y$$.\n\n".into()),
            Part::Image("Time course".into(), "fig/tc.png".into()),
            Part::Md(" after ![bad](\nx) $5 plain".into()),
        ]);
        assert_eq!(parts("no math, no images"), vec![Part::Md("no math, no images".into())]);
        assert_eq!(parts("![](file:///tmp/a.png)"), vec![Part::Image(String::new(), "/tmp/a.png".into())]);
    }

    /// A CLI session is continued only when it saw the whole chat: another provider's turn or a failed one ends it.
    #[test]
    fn cli_session_ends_with_another_turn() {
        let runner = crate::jobs::Runner::new(egui::Context::default());
        let (theme, mut proposal) = (elegance::Theme::slate(), None);
        let ctx = AppCtx { antimony: "", theme: &theme, proposal: &mut proposal, runner: &runner, time_course: Default::default(), model_info: None, graph: None,
            graph_settings: None, edit_model: false, model_edit: None, editor_history: (false, false), export_sbml: false };
        let mut a = Assistant { providers: Some(json!({})), provider: "claude-cli".into(), ..Default::default() };
        let mut turn = |r: Result<Value, hwacha_engine::Error>| {
            a.messages.push(Msg::default());
            a.chat = Some(runner.spawn(move |_| r));
            while a.chat.is_some() { a.poll(&ctx); }
            a.session.as_ref().map(|s| s.1.clone())
        };
        assert_eq!(turn(Ok(json!({"text": "a", "provider": "claude-cli", "session": "s1"}))).as_deref(), Some("s1"));
        assert_eq!(turn(Ok(json!({"text": "b", "provider": "anthropic-key"}))), None);
        assert_eq!(turn(Ok(json!({"text": "c", "provider": "claude-cli", "session": "s2"}))).as_deref(), Some("s2"));
        assert_eq!(turn(Err(hwacha_engine::Error::runtime("no conversation s2"))), None);
    }

    /// A reply with a figure and formulas shows them as images (found by alt text), not as raw marks.
    #[test]
    fn reply_shows_image_and_math() {
        use egui_kittest::kittest::Queryable as _;
        let dir = std::env::temp_dir().join(format!("hwacha-chat-img-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        image::RgbaImage::from_pixel(40, 20, image::Rgba([200, 40, 40, 255])).save(dir.join("fig.png")).unwrap();
        let p = elegance::Theme::slate().palette;
        let mut md = egui_commonmark::CommonMarkCache::default();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(420.0, 260.0)).wgpu().build_ui(|ui| {
            rich_text(ui, "Here is the plot:\n\n![Decay of S1](fig.png)\n\nwith $k_1 = 0.1$ and \\(\\alpha\\) in\n\n$$S(t) = S_0 e^{-k_1 t}$$", &dir, &p, &mut md);
        });
        h.run();
        let image = |label| h.query_by_role_and_label(egui::accesskit::Role::Image, label).is_some();
        assert!(image("Decay of S1"), "figure not shown as an image");
        assert!(image("k_1 = 0.1") && image("\\alpha"), "inline math not shown as an image");
        assert!(image("S(t) = S_0 e^{-k_1 t}"), "display math not shown as an image");
        assert!(h.query_by_label_contains("$").is_none(), "raw math marks shown");
        h.snapshot("chat_math_image");
    }
}

