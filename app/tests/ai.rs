//! The Assistant (floating composer, saved chats) end to end: the real window and engine, a fake Anthropic endpoint on 127.0.0.1
//! (no network, no real key). Snapshots: `UPDATE_SNAPSHOTS=true cargo test --test ai`.
use egui_kittest::kittest::Queryable as _;
use egui_kittest::{Harness, SnapshotOptions};
use hwacha::HwachaApp;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

const ANT: &str = "model decay\n  J1: S1 -> S2; k1*S1\n  S1 = 10; S2 = 0\n  k1 = 0.1\nend\n";

/// Streams a reply with an Antimony proposal as server-sent events, in several chunks, to every
/// request; each request body goes to the returned channel.
fn fake_anthropic() -> (String, std::sync::mpsc::Receiver<String>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || for s in l.incoming() {
        let mut s = s.unwrap();
        let (mut buf, mut got) = (vec![0u8; 1 << 20], 0);
        loop {
            got += s.read(&mut buf[got..]).unwrap();
            let t = String::from_utf8_lossy(&buf[..got]);
            if let Some(h) = t.find("\r\n\r\n") {
                let len: usize = t[..h].lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                if got >= h + 4 + len { let _ = tx.send(t[h + 4..].to_string()); break; }
            }
        }
        write!(s, "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n").unwrap();
        // Markdown, streamed in pieces that split mid-list: the reply must render it, not show the marks
        for r in ["### Effect\n\nRaising **k1** doubles the first-order rate of `J1`, so:\n\n- S1 decays ", "twice as fast\n- S2 fills *sooner*\n\n",
                  "```antimony\nmodel decay\n  J1: S1 -> S2; k1*S1\n  S1 = 10; S2 = 0\n  k1 = 0.2\nend\n```\n\n",
                  "Changed: k1 from 0.1 to 0.2. I have not simulated this; run the time course to see it.\n\n",
                  "```text\nhalf-life = ln(2) / k1\n```"] {
            let ev = format!("{{\"type\":\"content_block_delta\",\"delta\":{{\"type\":\"text_delta\",\"text\":{r:?}}}}}");
            write!(s, "data: {ev}\n\n").unwrap();
            s.flush().unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        write!(s, "data: {{\"type\":\"message_stop\"}}\n\n").unwrap();
    });
    (url, rx)
}

fn wait(h: &mut Harness<'_, HwachaApp>, what: &str, done: impl Fn(&Harness<'_, HwachaApp>) -> bool) {
    let t0 = Instant::now();
    while !done(h) {
        if t0.elapsed() > Duration::from_secs(30) {
            h.render().unwrap().save(std::env::temp_dir().join("assistant_timeout.png")).unwrap();
            panic!("timed out waiting for {what}");
        }
        h.step();
        std::thread::sleep(Duration::from_millis(20));
    }
    h.run_steps(3);
}

fn chat(light: bool, name: &str) {
    unsafe { std::env::set_var("HWACHA_EXE", env!("CARGO_BIN_EXE_hwacha")) }; // this test executable is no MCP server
    let dir = std::env::temp_dir().join(format!("hwacha-ai-ui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut app = HwachaApp::new(egui::Context::default(), Some(dir));
    app.set_light(light);
    let mut h = Harness::builder().with_size(egui::vec2(1360.0, 860.0)).with_pixels_per_point(1.0).wgpu()
        .build_ui_state(|ui, app: &mut HwachaApp| app.show(ui), app);
    h.run_steps(4);
    h.state_mut().set_editor_text(ANT);
    h.run_steps(4);
    // no tab: the floating pill's "+" opens the assistant's options above it
    h.get_by_label("Assistant options").click();
    h.run_steps(2);
    wait(&mut h, "providers", |h| h.query_all_by_label_contains("Detecting").next().is_none()
        && h.query_all_by_label("AI provider").next().is_some());
    h.query_all_by_label("AI provider").last().unwrap().click();
    h.run_steps(3);
    h.get_by_label_contains("Anthropic API").click();
    h.run_steps(3);
    h.get_by_label("Anthropic API key").click();
    h.get_by_label("Anthropic API key").type_text("test-key-not-real");
    h.run_steps(3); // the "Enter an API key" line goes away and the card settles
    h.get_by_label("Assistant settings").click();
    h.run_steps(3);
    h.run_steps(10); // the section animates open
    h.query_all_by_label("Base URL (optional)").last().unwrap().focus();
    h.run_steps(2);
    let (fake, requests) = fake_anthropic();
    h.query_all_by_label("Base URL (optional)").last().unwrap().type_text(&fake);
    h.run_steps(2);
    // Never let this test reach the real API.
    let url = h.query_all_by_label("Base URL (optional)").last().unwrap().value().unwrap_or_default();
    assert!(url.starts_with("http://127.0.0.1:"), "base URL not set: {url:?}");
    h.get_by_label("Assistant options").click(); // fold the options, the snapshot shows the conversation over the plot
    h.run_steps(3);
    // the Model editor is on screen too: pick the composer by name
    h.get_by_label("Message to the assistant").click();
    h.get_by_label("Message to the assistant").type_text("Raise k1 to 0.2 and explain the effect");
    h.run_steps(2);
    h.get_by_label("Send").click();
    h.run_steps(2);
    h.get_by_label("Allow for this session").click_accesskit();
    wait(&mut h, "the reply", |h| h.query_by_label("Show diff").is_some());
    // the reply is rendered Markdown: no raw marks on screen
    for mark in ["###", "**", "- S1", "`J1`"] { assert!(h.query_by_label_contains(mark).is_none(), "raw Markdown {mark:?} shown"); }
    h.get_by_label("Show diff").click();
    h.run_steps(6);
    assert!(h.query_by_label_contains("k1 from 0.1 to 0.2").is_some());
    h.remove_cursor(); // a hovered transcript shows its scroll thumb
    h.run_steps(30); // and the thumb fades out over frames
    h.snapshot_options(name, &SnapshotOptions::new().max_failed_pixels(400));
    let first = requests.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(first.contains("Raise k1 to 0.2"), "first request: {first}");

    // Chats: New chat starts empty; the past chat reopens with its messages, and the AI reads them again.
    h.get_by_label("Assistant options").click();
    h.run_steps(3);
    h.get_by_label("New chat").click();
    h.run_steps(3);
    assert!(h.query_by_label("Show diff").is_none() && h.query_by_label("Hide diff").is_none(), "New chat kept the old messages");
    h.get_by_label("Assistant options").click();
    h.run_steps(3);
    h.get_by_label("Raise k1 to 0.2 and explain the effect").click(); // the past chat, titled by its first message
    h.run_steps(4);
    assert!(h.query_by_label("Show diff").is_some(), "the reopened chat lost its reply");
    h.get_by_label("Message to the assistant").click();
    h.get_by_label("Message to the assistant").type_text("And with k1 = 0.3?");
    h.run_steps(2);
    h.get_by_label("Send").click();
    let t0 = Instant::now();
    let next = loop {
        h.step();
        if let Ok(b) = requests.try_recv() { break b; }
        assert!(t0.elapsed() < Duration::from_secs(30), "the second message was not sent");
        std::thread::sleep(Duration::from_millis(10));
    };
    for earlier in ["Raise k1 to 0.2 and explain the effect", "Raising **k1** doubles", "And with k1 = 0.3?"] {
        assert!(next.contains(earlier), "the AI did not get {earlier:?}: {next}");
    }
    wait(&mut h, "the second reply", |h| h.query_all_by_label("Show diff").count() >= 2);

    // Apply goes through the shell's proposal review; nothing changes before that.
    h.query_all_by_label("Apply to model").last().unwrap().click();
    h.run_steps(4);
    assert_eq!(h.state().editor_text(), ANT);
    h.query_all_by_label("Discard").last().unwrap().click_accesskit(); // the shell's proposal review (drawn last)
    h.run_steps(3);

    // Delete takes two presses; the open chat goes with its file.
    h.get_by_label("Assistant options").click();
    h.run_steps(3);
    let title = "Raise k1 to 0.2 and explain the effect";
    h.get_by_label(&format!("Delete chat {title}")).click();
    h.run_steps(3);
    assert!(h.query_by_label(title).is_some(), "one press deleted the chat");
    h.get_by_label(&format!("Confirm delete chat {title}")).click();
    h.run_steps(3);
    assert!(h.query_by_label(title).is_none() && h.query_by_label("Past chats appear here.").is_some(), "the chat is still listed");
}

#[test]
fn assistant_dark() { chat(false, "assistant_dark"); }

#[test]
fn assistant_light() { chat(true, "assistant_light"); }

/// Drag the conversation card's top edge: it follows the pointer 1:1 and holds still when the pointer does.
#[test]
fn chat_resize_follows_pointer() {
    let dir = std::env::temp_dir().join(format!("hwacha-ai-ui-resize-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("chats")).unwrap();
    let chat = r#"{"id":"c1","title":"Hello","updated":1,"messages":[{"user":true,"text":"Hello"},{"user":false,"text":"Hi there."}]}"#;
    std::fs::write(dir.join("chats/c1.json"), chat).unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1360.0, 860.0)).with_pixels_per_point(1.0)
        .build_ui_state(|ui, app: &mut HwachaApp| app.show(ui), HwachaApp::new(egui::Context::default(), Some(dir)));
    h.run_steps(4);
    h.get_by_label("Assistant options").click();
    h.run_steps(3);
    h.get_by_label("Hello").click();
    h.run_steps(4);
    let top = |h: &Harness<'_, HwachaApp>| h.get_by_label("Resize conversation").rect().min.y as f32;
    let x = h.get_by_label("Resize conversation").rect().center().x as f32;
    let btn = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
    // press on the edge, move by `dy` over 5 frames, hold still 20 frames, release; returns how far the edge moved
    let drag = |h: &mut Harness<'_, HwachaApp>, dy: f32| {
        let start = top(h);
        let p0 = egui::pos2(x, start + 3.0);
        h.event(egui::Event::PointerMoved(p0));
        h.step();
        h.event(btn(p0, true));
        h.step();
        let mut trace = vec![];
        for k in 1..=5 {
            h.event(egui::Event::PointerMoved(p0 + egui::vec2(0.0, dy * k as f32 / 5.0)));
            h.step();
            trace.push(top(h));
        }
        h.run_steps(2); // the card is laid out before its edge reads the pointer, and the tree trails a frame
        let moved = top(h);
        for _ in 0..20 { h.step(); trace.push(top(h)); }
        eprintln!("drag {dy}: start {start}, edge per frame {trace:?}");
        assert!((top(h) - moved).abs() <= 1.0, "the edge moved while the pointer held still: {moved} then {}", top(h));
        h.event(btn(p0 + egui::vec2(0.0, dy), false));
        h.run_steps(3);
        top(h) - start
    };
    let grow = drag(&mut h, -150.0); // the short chat starts near the 120 px floor
    assert!((grow + 150.0).abs() <= 1.0, "dragging up 150 moved the edge {grow}");
    let down = drag(&mut h, 50.0);
    assert!((down - 50.0).abs() <= 1.0, "dragging down 50 moved the edge {down}");
    let up = drag(&mut h, -50.0);
    assert!((up + 50.0).abs() <= 1.0, "dragging up 50 moved the edge {up}");
    assert!(h.state_mut().settings_mut().chat_height > 0.0, "the dragged height was not kept in Settings");

    // Export and Copy sit on the conversation card itself, not behind "+"
    assert!(h.query_by_label("Export chat as Markdown").is_some(), "no Export button on the conversation card");
    h.get_by_label("Copy chat as Markdown").click();
    h.step();
    let copied = h.output().platform_output.commands.iter().find_map(|c| match c { egui::OutputCommand::CopyText(t) => Some(t.clone()), _ => None });
    assert_eq!(copied.as_deref(), Some("## You\n\nHello\n\n## Assistant\n\nHi there.\n\n"));
    h.step();
    assert!(h.query_by_label("Copied").is_some());
    assert!(h.query_by_label("Chat copied as Markdown").is_none());
    h.run_steps(8);
    assert!(h.query_by_label("Copy chat as Markdown").is_some());
}
