//! The tutorial video: drives the real window and engine with a moving pointer and captions, renders
//! every frame with wgpu (egui_kittest), and encodes docs/media/hwacha-tutorial.mp4 with ffmpeg.
//! ffmpeg is a dev tool for this test only; the app never uses it. The assistant scene talks to a fake
//! Anthropic endpoint on 127.0.0.1, so nothing goes over the network.
//! `cargo test --release --test tutorial -- --ignored --nocapture`
//! Frames go to $TUTORIAL_FRAMES (default: a temp folder); without ffmpeg on PATH the test prints the command.
use egui::{Color32, Event, Key, Modifiers, PointerButton, Pos2, Rect, Shape, Stroke, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable, by};
use hwacha::HwachaApp;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const SIZE: (f32, f32) = (1440.0, 900.0);
const FPS: f64 = 30.0;

/// The model the calibration, validation and assistant scenes share (the assistant proposes k1 = 0.2).
const DECAY: &str = "model decay\n  J1: S1 -> S2; k1*S1\n  S1 = 10; S2 = 0\n  k1 = 0.1\nend\n";
/// Birth and death, about 1000 molecules at steady state: enough events that an ensemble takes a moment.
const BIRTH_DEATH: &str = "J1: -> X; k1\nJ2: X -> ; k2*X\nk1 = 500; k2 = 0.5; X = 0\n";
/// Bistable switch dx/dt = k + x - x^3; the comment block sets the bifurcation parameter and range.
const BISTABLE: &str = "/*\n[bifurcation]\nparameter: k\nmin: -1\nmax: 1\n*/\nJ1: -> x; k + x - x^3\nk = 0; x = 1.5\n";

/// The first steps of glycolysis with feedback of FBP on hexokinase, for the Analyze and Annotate scenes.
const GLYCOLYSIS: &str = "J1: $glucose -> G6P; v1*glucose/(1 + FBP/Ki)\nJ2: G6P -> F6P; k2*G6P - k2r*F6P\nJ3: F6P -> FBP; k3*F6P\nJ4: FBP -> pyruvate; k4*FBP\nJ5: pyruvate -> ; k5*pyruvate\n\
glucose = 5; v1 = 1; Ki = 0.5; k2 = 2; k2r = 1\nk3 = 1; k4 = 0.6; k5 = 0.4\n";

/// The app plus what the recording draws over it.
struct Rec { app: HwachaApp, caption: String, age: u32, cursor: Pos2, down: bool, top: bool }

fn overlay(ctx: &egui::Context, r: &mut Rec) {
    let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Debug, egui::Id::unique("tutorial-overlay")));
    let screen = ctx.content_rect();
    r.age += 1;
    if !r.caption.is_empty() {
        let fade = (r.age as f32 / 6.0).min(1.0);
        let g = p.layout_no_wrap(r.caption.clone(), egui::FontId::proportional(19.0), Color32::WHITE.gamma_multiply(fade));
        // above the chat bar; at the top while the assistant card fills the lower half
        let y = if r.top { screen.top() + 128.0 } else { screen.bottom() - 165.0 };
        let rect = Rect::from_center_size(pos2(screen.center().x, y), g.size() + vec2(44.0, 22.0));
        let round = rect.height() / 2.0;
        p.rect_filled(rect.translate(vec2(0.0, 3.0)).expand(2.0), round, Color32::from_black_alpha((60.0 * fade) as u8));
        p.rect_filled(rect, round, Color32::from_rgba_unmultiplied(16, 18, 24, (228.0 * fade) as u8));
        p.galley(rect.center() - g.size() / 2.0, g, Color32::WHITE);
    }
    // an arrow pointer: white fill, dark outline, soft shadow; it dips a little while the button is down
    let s = if r.down { 1.05 } else { 1.2 };
    let pts: Vec<Pos2> = [(0.0, 0.0), (0.0, 16.5), (4.5, 12.6), (7.4, 19.0), (9.9, 17.9), (7.1, 11.9), (11.8, 11.8)]
        .iter().map(|(x, y)| r.cursor + vec2(*x, *y) * s).collect();
    let mesh = |off: egui::Vec2, c: Color32| {
        let mut m = egui::Mesh::default();
        for q in &pts { m.colored_vertex(*q + off, c); }
        for [a, b, d] in [[0, 1, 2], [0, 2, 5], [0, 5, 6], [2, 3, 4], [2, 4, 5]] { m.add_triangle(a, b, d); }
        Shape::mesh(m)
    };
    for (off, a) in [(vec2(1.0, 2.0), 50), (vec2(2.0, 3.5), 30), (vec2(3.0, 5.0), 15)] { p.add(mesh(off, Color32::from_black_alpha(a))); }
    p.add(mesh(egui::Vec2::ZERO, Color32::WHITE));
    p.add(Shape::closed_line(pts, Stroke::new(1.3, Color32::from_gray(25))));
}

/// Streams a Markdown reply with an Antimony proposal as server-sent events, to every request.
fn fake_anthropic() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || for s in l.incoming() {
        let mut s = s.unwrap();
        let (mut buf, mut got) = (vec![0u8; 1 << 20], 0);
        loop {
            got += s.read(&mut buf[got..]).unwrap();
            let t = String::from_utf8_lossy(&buf[..got]);
            if let Some(h) = t.find("\r\n\r\n") {
                let len: usize = t[..h].lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                if got >= h + 4 + len { break; }
            }
        }
        write!(s, "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n").unwrap();
        for r in ["### Effect\n\nRaising **k1** doubles the first-order rate of `J1`, so:\n\n", "- S1 decays twice as fast\n", "- S2 fills *sooner*\n\n",
                  "```antimony\nmodel decay\n  J1: S1 -> S2; k1*S1\n  S1 = 10; S2 = 0\n  k1 = 0.2\nend\n```\n\n",
                  "Changed: k1 from 0.1 to 0.2. Run the time course to see it."] {
            let ev = format!("{{\"type\":\"content_block_delta\",\"delta\":{{\"type\":\"text_delta\",\"text\":{r:?}}}}}");
            write!(s, "data: {ev}\n\n").unwrap();
            s.flush().unwrap();
            std::thread::sleep(Duration::from_millis(260));
        }
        write!(s, "data: {{\"type\":\"message_stop\"}}\n\n").unwrap();
    });
    url
}

/// Noise-free data from DECAY with k1 = 0.25, for the Calibrate scene.
fn data() -> String {
    let t = [0.0, 1.0, 2.0, 4.0, 6.0, 8.0, 10.0, 15.0, 20.0];
    let mut rr = hwacha_engine::load(DECAY).unwrap();
    rr.set_value("k1", 0.25).unwrap();
    rr.set_selections(&["time".into(), "[S1]".into(), "[S2]".into()]).unwrap();
    rr.times = Some(t.to_vec());
    let m = rr.simulate().unwrap();
    let mut s = String::from("time,S1,S2\n");
    for i in 0..m.nr { s += &format!("{},{:.4},{:.4}\n", m.get(i, 0), m.get(i, 1), m.get(i, 2)); }
    s
}

struct Tut {
    h: Harness<'static, Rec>,
    n: usize,
    dir: PathBuf,
    tx: Option<mpsc::SyncSender<(PathBuf, image::RgbaImage)>>,
    workers: Vec<std::thread::JoinHandle<()>>,
    seed: u64,
    chapters: Vec<(f64, String)>,
    poster: usize,
}

impl Tut {
    fn new() -> Tut {
        let data = std::env::temp_dir().join(format!("hwacha-tutorial-data-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let mut app = HwachaApp::new(egui::Context::default(), Some(data));
        app.set_light(false);
        let rec = Rec { app, caption: String::new(), age: 0, cursor: pos2(SIZE.0 * 0.62, SIZE.1 * 0.55), down: false, top: false };
        let h = Harness::builder().with_size(egui::vec2(SIZE.0, SIZE.1)).with_pixels_per_point(1.0).with_step_dt(1.0 / FPS as f32).wgpu()
            .build_ui_state(|ui, r: &mut Rec| {
                // kittest turns animations off for snapshots; a video wants them
                ui.ctx().all_styles_mut(|s| s.animation_time = 0.12);
                r.app.show(ui);
                overlay(ui.ctx(), r);
            }, rec);
        let dir = std::env::var("TUTORIAL_FRAMES").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir().join("hwacha-tutorial-frames"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // PNG encoding on worker threads, fast compression: ffmpeg recompresses anyway
        let (tx, rx) = mpsc::sync_channel::<(PathBuf, image::RgbaImage)>(64);
        let rx = Arc::new(Mutex::new(rx));
        let workers = (0..6).map(|_| {
            let rx = rx.clone();
            std::thread::spawn(move || loop {
                let Ok((path, img)) = rx.lock().unwrap().recv() else { return };
                let f = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
                let enc = image::codecs::png::PngEncoder::new_with_quality(f, image::codecs::png::CompressionType::Fast, image::codecs::png::FilterType::Sub);
                img.write_with_encoder(enc).unwrap();
            })
        }).collect();
        Tut { h, n: 0, dir, tx: Some(tx), workers, seed: 0x9e37_79b9_7f4a_7c15, chapters: vec![], poster: 0 }
    }

    fn app(&mut self) -> &mut HwachaApp { &mut self.h.state_mut().app }

    fn rnd(&mut self) -> f32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed >> 40) as f32 / (1u64 << 24) as f32
    }

    fn secs(&self) -> f64 { self.n as f64 / FPS }

    /// One video frame.
    fn frame(&mut self) {
        self.h.step();
        let img = self.h.render().unwrap();
        self.tx.as_ref().unwrap().send((self.dir.join(format!("{:05}.png", self.n)), img)).unwrap();
        self.n += 1;
    }

    fn idle(&mut self, secs: f64) { for _ in 0..(secs * FPS).round() as usize { self.frame(); } }

    fn say(&mut self, text: &str) {
        let r = self.h.state_mut();
        r.caption = text.into();
        r.age = 0;
        println!("{:>6.1}s  {text}", self.secs());
    }

    fn chapter(&mut self, name: &str) { self.chapters.push((self.secs(), name.into())); }

    /// Step until `done`; at most `show` seconds of it go into the video, the rest is skipped.
    fn wait(&mut self, what: &str, show: f64, done: impl Fn(&mut Harness<'static, Rec>) -> bool) {
        let (t0, mut shown) = (Instant::now(), 0);
        while !done(&mut self.h) {
            if t0.elapsed() > Duration::from_secs(120) { self.fail(&format!("timed out waiting for {what}")); }
            if (shown as f64) < show * FPS { self.frame(); shown += 1; } else { self.h.step(); std::thread::sleep(Duration::from_millis(5)); }
        }
    }

    fn settle(&mut self, show: f64) { self.wait("the engine", show, |h| !h.state_mut().app.is_busy()); }

    fn fail(&mut self, msg: &str) -> ! {
        let p = std::env::temp_dir().join("tutorial_fail.png");
        self.h.render().unwrap().save(&p).unwrap();
        for n in self.h.query_all(by().predicate(|n| n.label().is_some())) {
            let r = n.rect();
            println!("  {:?} {:?} at {:.0},{:.0} {:.0}x{:.0}", n.accesskit_node().role(), n.accesskit_node().label().unwrap_or_default(), r.min.x, r.min.y, r.width(), r.height());
        }
        panic!("{msg} (screen: {})", p.display());
    }

    /// The last on-screen node whose label passes `f` and whose rect passes `keep` (popups are drawn last).
    fn find_where(&self, f: impl Fn(&str) -> bool, keep: impl Fn(Rect) -> bool) -> Option<Rect> {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(SIZE.0, SIZE.1));
        self.h.query_all(by().predicate(|n| n.label().is_some_and(|l| f(&l))))
            .map(|n| n.rect()).filter(|r| r.width() >= 1.0 && screen.contains(r.center()) && keep(*r)).last()
    }

    fn find(&self, label: &str) -> Option<Rect> { self.find_where(|l| l == label, |_| true) }

    /// Wait (on screen, up to 2 s shown) for a node to appear.
    fn need(&mut self, label: &str, f: impl Fn(&str) -> bool, keep: impl Fn(Rect) -> bool) -> Rect {
        let t0 = Instant::now();
        let mut shown = 0;
        loop {
            if let Some(r) = self.find_where(&f, &keep) { return r; }
            if t0.elapsed() > Duration::from_secs(60) { self.fail(&format!("{label} not found")); }
            if shown < 60 { self.frame(); shown += 1; } else { self.h.step(); std::thread::sleep(Duration::from_millis(5)); }
        }
    }

    fn push(&mut self, e: Event) { self.h.input_mut().events.push(e); }

    /// Along a gently curved path, easing in and out, 0.4 to 0.9 s depending on distance.
    fn move_to(&mut self, to: Pos2) {
        let from = self.h.state().cursor;
        let d = (to - from).length();
        if d < 1.0 { return; }
        let n = ((0.32 + d as f64 / 1700.0).clamp(0.4, 0.9) * FPS).round() as usize;
        let perp = vec2(-(to - from).y, (to - from).x) / d;
        let bend = (self.rnd() - 0.5) * 0.3 * d.min(600.0);
        let c = from + (to - from) * 0.45 + perp * bend;
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let e = if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 };
            let q = (1.0 - e) * (1.0 - e) * from.to_vec2() + 2.0 * (1.0 - e) * e * c.to_vec2() + e * e * to.to_vec2();
            let q = q.to_pos2();
            self.h.state_mut().cursor = q;
            self.push(Event::PointerMoved(q));
            self.frame();
        }
    }

    fn button(&mut self, pressed: bool) {
        let pos = self.h.state().cursor;
        self.h.state_mut().down = pressed;
        self.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    }

    fn click_at(&mut self, at: Pos2) {
        self.move_to(at);
        let pause = 0.12 + 0.12 * self.rnd() as f64;
        self.idle(pause);
        self.button(true);
        self.frame();
        self.frame();
        self.button(false);
        self.frame();
        self.idle(0.25);
    }

    /// Somewhere near the middle of `r`, as a hand would land.
    fn aim(&mut self, r: Rect) -> Pos2 {
        let (dx, dy) = ((self.rnd() - 0.5) * (r.width() * 0.3).min(10.0), (self.rnd() - 0.5) * (r.height() * 0.3).min(4.0));
        r.center() + vec2(dx, dy)
    }

    fn click(&mut self, label: &str) { let r = self.need(label, |l| l == label, |_| true); let p = self.aim(r); self.click_at(p); }
    fn click_contains(&mut self, part: &str) { let r = self.need(part, |l| l.contains(part), |_| true); let p = self.aim(r); self.click_at(p); }
    fn hover(&mut self, label: &str) { let r = self.need(label, |l| l == label, |_| true); let p = self.aim(r); self.move_to(p); }

    fn double_click(&mut self) {
        for _ in 0..2 { self.button(true); self.frame(); self.button(false); self.frame(); self.frame(); }
    }

    /// Press, move with the button held, release.
    fn drag(&mut self, from: Pos2, to: Pos2, secs: f64) {
        self.move_to(from);
        self.idle(0.15);
        self.button(true);
        self.frame();
        let n = (secs * FPS) as usize;
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let e = t * t * (3.0 - 2.0 * t);
            let q = from + (to - from) * e + vec2(0.0, (t * std::f32::consts::PI).sin() * 6.0);
            self.h.state_mut().cursor = q;
            self.push(Event::PointerMoved(q));
            self.frame();
        }
        self.button(false);
        self.frame();
    }

    fn type_text(&mut self, s: &str) {
        for ch in s.chars() {
            self.push(Event::Text(ch.to_string()));
            self.frame();
            let extra = if ch == ' ' { 2 } else { (self.rnd() * 2.2) as usize };
            for _ in 0..extra { self.frame(); }
        }
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        for pressed in [true, false] { self.push(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }); }
        self.frame();
    }

    fn wheel(&mut self, delta: egui::Vec2, modifiers: Modifiers) {
        self.push(Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta, phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Unknown, modifiers });
        self.frame();
    }

    /// Replace the editor text the way a person does: click in, select all, paste.
    fn paste_model(&mut self, text: &str) {
        let r = self.need("Antimony model", |l| l == "Antimony model", |_| true);
        self.click_at(pos2(r.left() + 220.0, r.top() + 60.0));
        self.key(Key::A, Modifiers::COMMAND);
        self.idle(0.3);
        self.push(Event::Paste(text.into()));
        self.frame();
        self.idle(0.5);
        self.settle(1.0);
    }

    /// Click a labelled field, select all, type.
    fn fill(&mut self, label: &str, text: &str) {
        self.click(label);
        self.key(Key::A, Modifiers::COMMAND);
        self.type_text(text);
        self.idle(0.3);
    }

    /// A toolbar entry: its controls fill the left panel and its output tab comes to the front.
    fn toolbar(&mut self, item: &str) {
        // the toolbar sits above the dock tabs, which share the workspace names
        let r = self.need(item, |l| l == item, |r| r.min.y < 85.0);
        let p = self.aim(r);
        self.click_at(p);
    }

    fn finish(mut self) {
        drop(self.tx.take());
        for w in std::mem::take(&mut self.workers) { w.join().unwrap(); }
        let media = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../docs/media");
        std::fs::create_dir_all(&media).unwrap();
        std::fs::copy(self.dir.join(format!("{:05}.png", self.poster)), media.join("hwacha-tutorial-poster.png")).unwrap();
        let out = media.join("hwacha-tutorial.mp4");
        let args = ["-y", "-loglevel", "error", "-framerate", "30", "-i", &self.dir.join("%05d.png").to_string_lossy(), "-c:v", "libx264",
                    "-preset", "slow", "-pix_fmt", "yuv420p", "-crf", "23", "-movflags", "+faststart", &out.to_string_lossy()].map(String::from);
        println!("\n{} frames, {:.1} s. Chapters:", self.n, self.secs());
        for (t, c) in &self.chapters { println!("  {}:{:04.1}  {c}", (*t as u32) / 60, t % 60.0); }
        match std::process::Command::new("ffmpeg").args(&args).status() {
            Ok(s) if s.success() => println!("wrote {}", out.display()),
            _ => println!("ffmpeg not found or failed; encode with: ffmpeg {}", args.join(" ")),
        }
    }
}

#[test]
#[ignore = "renders the tutorial video (minutes); run with --ignored"]
fn tutorial() {
    unsafe { std::env::set_var("HWACHA_EXE", env!("CARGO_BIN_EXE_hwacha")) }; // the assistant's tools: this test executable is no MCP server
    let mut t = Tut::new();
    // off camera: a fresh data folder opens a starter project; close it to begin on the start screen
    t.wait("start", 0.0, |h| h.query_by_label("View").is_some());
    t.settle(0.0);
    t.app().close_project();
    t.h.run_steps(4);

    // 1. Projects and toolbar
    t.chapter("Projects, toolbar and example models");
    t.say("Hwacha 1.0: build, simulate and fit biochemical models");
    t.idle(2.2);
    t.say("Your projects are listed on the start screen");
    t.idle(0.6);
    t.click("Starter Project");
    t.settle(0.8);
    t.say("The toolbar: New, Open, Save, the analysis panels and Preferences");
    for l in ["New", "Open", "Save", "Time Course", "Steady", "Scan", "History"] { t.hover(l); t.idle(0.3); }
    t.click("Preferences");
    t.say("Preferences set the editor font size");
    t.idle(1.6);
    t.key(Key::Escape, Modifiers::NONE);
    t.idle(0.3);
    t.say("Load an example model, it opens without running");
    t.click_contains("Example Models");
    t.idle(0.4);
    let ex = "Feedback Oscillator Model";
    let menu = t.need("examples", |l| l.contains("Model"), |_| true);
    while t.find(ex).is_none() { t.move_to(menu.center()); t.wheel(vec2(0.0, -60.0), Modifiers::NONE); }
    t.click(ex);
    t.settle(1.0);
    t.idle(0.8);

    // 2. Editor
    t.chapter("Model editor");
    t.say("The model is Antimony text, highlighted as you type");
    let ed = t.need("editor", |l| l == "Antimony model", |_| true);
    // 13 px monospace, 20 px lines; "VM1 = 10" is line 21
    let line = |i: f32| ed.top() + 4.0 + (i - 0.5) * 20.0;
    for i in [6.0, 7.0, 13.0] { let x = ed.left() + 140.0 + 60.0 * t.rnd(); t.move_to(pos2(x, line(i))); t.idle(0.3); }
    t.say("Edit a value: VM1 from 10 to 6");
    let at = pos2(ed.left() + 4.0 + 5.0 * 7.8, line(21.0));
    t.move_to(at);
    t.idle(0.2);
    t.button(true); t.frame(); t.button(false); t.frame();
    t.button(true); t.frame(); t.button(false); t.frame(); // double-click selects the number
    t.idle(0.5);
    t.type_text("6");
    t.idle(0.6);
    t.settle(0.6);

    // 3. Time course
    t.chapter("Time course and plot");
    t.say("Press Simulate to run a time course");
    t.click_contains("Simulate");
    t.settle(1.0);
    t.idle(0.5);
    let plot = t.plot_rect();
    t.say("Hover the plot to read values");
    for f in [0.25, 0.4, 0.55] { let y = 0.45 + 0.1 * t.rnd(); t.move_to(plot.lerp_inside(vec2(f, y))); t.idle(0.5); }
    t.poster = t.n - 5;
    t.say("Click a legend entry to hide or show a curve");
    let legend = t.find_where(|l| l == "S1", |r| plot.contains(r.center()));
    if let Some(r) = legend { let p = t.aim(r); t.click_at(p); t.idle(0.8); t.click_at(p); t.idle(0.4); }
    else { println!("note: legend entries are not in the accessibility tree; legend click skipped"); }
    t.say("Scroll to zoom, drag to pan");
    t.move_to(plot.lerp_inside(vec2(0.35, 0.5)));
    for _ in 0..5 { t.wheel(vec2(0.0, 30.0), Modifiers::COMMAND); }
    t.idle(0.3);
    t.drag(plot.lerp_inside(vec2(0.4, 0.5)), plot.lerp_inside(vec2(0.6, 0.55)), 0.8);
    t.idle(0.4);
    t.say("Double-click to reset the view");
    t.idle(0.4);
    t.double_click();
    t.idle(1.0);
    t.say("Untick a Y Axis variable and the plot updates");
    for v in ["S1", "S2"] {
        let r = t.need(v, |l| l == v, |r| r.left() < 340.0);
        t.click_at(pos2(r.left() + 8.0, r.center().y));
        t.settle(0.5);
    }
    t.idle(1.0);
    t.say("Graph options: y axis limits, line width and a colour for each curve");
    t.click("Graph options");
    t.idle(0.5);
    t.click("Lines");
    t.idle(0.4);
    let w = t.need("All lines slider", |l| l == "All lines", |r| r.width() > 60.0 && r.height() < 30.0);
    t.drag(w.lerp_inside(vec2(0.2, 0.5)), w.lerp_inside(vec2(0.32, 0.5)), 0.9);
    t.idle(1.0);
    t.click("Graph options");
    t.idle(0.4);
    t.say("Untick Always reset and each run continues from the last one");
    t.click("Always reset initial conditions");
    t.click_contains("Simulate");
    t.settle(0.6);
    t.idle(1.0);
    t.say("Reset runs once from the model's initial conditions");
    t.click("Reset");
    t.settle(0.6);
    t.idle(1.0);
    t.click("Always reset initial conditions");
    t.say("Drag a slider and the plot follows");
    t.click("Show sliders");
    t.click("Add All");
    t.idle(0.4);
    let s = t.need("VM1 slider", |l| l == "VM1", |r| r.left() > 340.0 && r.width() > 60.0 && r.height() < 24.0);
    t.drag(s.lerp_inside(vec2(0.35, 0.5)), s.lerp_inside(vec2(0.7, 0.5)), 1.4);
    t.settle(1.0);
    t.idle(1.0);
    t.say("Export the plot as a vector PDF, or copy it as a PNG");
    for b in ["Export PDF", "Copy PNG"] { t.hover(b); t.idle(0.6); }
    t.idle(0.4);

    // 4. Steady state, scan, history
    t.chapter("Steady state, parameter scan, history");
    t.say("Find the steady state");
    t.click("Steady");
    t.click_contains("Compute");
    t.settle(1.0);
    t.idle(1.6);
    t.say("Scan a parameter over a range of values");
    t.click("Scan");
    t.idle(0.4);
    t.click_contains("Run Scan");
    t.settle(1.2);
    t.idle(1.4);
    t.say("History keeps the last 25 runs, ready to restore");
    t.click("History");
    t.idle(2.0);

    // 5. Text and 3D
    t.chapter("Text View and 3D");
    t.say("Text View shows the numbers behind the plot");
    t.click("Text View");
    t.idle(1.4);
    t.say("Python gives a tellurium script for the same run");
    t.click("Python");
    t.idle(1.8);
    t.click("Results");
    t.say("The 3D view stacks the scan curves");
    t.click("3D");
    t.idle(0.8);
    t.click("Box");
    t.idle(0.4);
    t.say("Drag to rotate");
    let v = t.need("3D view", |l| l == "3D view", |_| true);
    t.drag(v.lerp_inside(vec2(0.45, 0.5)), v.lerp_inside(vec2(0.7, 0.42)), 1.3);
    t.idle(0.8);
    t.click("Plotting");

    // 6. Workspaces
    t.chapter("Workspaces: Stochastic, Bifurcation, Calibrate, Validate, Pathway");
    t.say("Every analysis: settings on the left, model in the middle, output on the right");
    t.idle(1.2);
    t.say("Paste a birth and death model");
    t.paste_model(BIRTH_DEATH);
    t.say("Stochastic runs Gillespie: settings left, model middle, plot right");
    t.toolbar("Stochastic");
    t.idle(0.4);
    t.fill("Repeats", "1000");
    t.say("An ensemble of 1000 runs, with a progress bar");
    t.click("Run stochastic");
    t.wait("ensemble", 4.0, |h| h.query_by_label_contains("1000 repeats, seed").is_some());
    t.say("The mean and one standard deviation either side");
    t.idle(2.4);

    t.say("Paste a bistable switch model");
    t.paste_model(BISTABLE);
    t.say("Bifurcation: settings on the left, the steady-state curve on the right");
    t.toolbar("Bifurcation");
    let run = t.need("Run bifurcation", |l| l == "Run bifurcation", |_| true);
    t.wait("Run enabled", 1.0, |h| h.query_by_label("Run bifurcation").is_some_and(|r| !r.accesskit_node().is_disabled()));
    t.say("Max step sets how finely the curve is traced");
    t.fill("Max step", "0.02");
    let p = t.aim(run);
    t.click_at(p);
    t.wait("bifurcation", 1.5, |h| h.query_by_label("Export JSON").is_some());
    t.idle(2.0);

    t.say("Paste a decay model to fit");
    t.paste_model(DECAY);
    t.toolbar("Calibrate");
    t.say("Calibrate: steps on the left, tables and results on the right");
    t.idle(1.0);
    t.click("Paste…");
    t.idle(0.3);
    let table = t.need("Table", |l| l == "Table", |_| true);
    t.click_at(table.center());
    t.push(Event::Paste(data()));
    t.frame();
    t.idle(0.6);
    t.click("Add as experiment");
    t.wait("mapping", 1.0, |h| h.query_by_label_contains("2 species").is_some());
    t.say("Columns map to species by themselves, in the table on the right");
    t.idle(1.6);
    t.say("Tick the parameters to fit, below the data");
    t.wait("validation", 1.0, |h| h.query_by_label("Problem is valid.").is_some()
        && h.query_by_label("Run fit").is_some_and(|r| !r.accesskit_node().is_disabled()));
    t.idle(1.4);
    t.say("Run the fit");
    t.click("Run fit");
    t.wait("fit", 1.5, |h| h.query_by_label("Export JSON").is_some());
    t.say("Fitted values, fit quality and plots, on the right");
    t.idle(2.4);

    t.say("Validate: checks on the left, the report on the right");
    t.toolbar("Validate");
    let all = t.need("Run all", |l| l.starts_with("Run all"), |_| true);
    let p = t.aim(all);
    t.click_at(p);
    t.wait("report", 1.5, |h| h.query_by_label("Export JSON").is_some());
    t.idle(1.4);
    t.say("Each report says what it checks");
    t.click("What this checks");
    t.idle(2.2);

    t.say("Paste the first steps of glycolysis");
    t.paste_model(GLYCOLYSIS);
    t.toolbar("Analyze");
    t.say("Analyze: which species activates or inhibits which, at the steady state");
    t.idle(0.8);
    t.click("Make Interaction Map");
    t.wait("map", 1.5, |h| h.query_by_label_contains("Symbolic signs").is_some());
    t.idle(2.4);
    t.say("Frequency response: gain and phase from a parameter to a species");
    t.click("Frequency response");
    t.wait("Compute enabled", 1.0, |h| h.query_by_label("Compute").is_some_and(|r| !r.accesskit_node().is_disabled()));
    t.click("Compute");
    t.wait("Bode plot", 1.5, |h| h.query_by_label("Copy table").is_some());
    t.idle(2.4);
    t.say("Annotate: link each species to ChEBI, UniProt or KEGG");
    t.toolbar("Annotate");
    t.wait("suggestions", 1.0, |h| h.query_by_label("Annotation review").is_some());
    t.idle(1.6);
    t.click("Accept all high-confidence");
    t.settle(0.8);
    t.say("Accepted terms go into the model text and into the SBML export");
    t.idle(2.2);

    t.say("Pathway gives the diagram the width: Apply and Reload sit above it");
    t.toolbar("Pathway");
    t.wait("diagram", 1.5, |h| h.query_by_label("Diagram matches the model").is_some());
    t.idle(2.2);

    // 7. Export, BioModels, theme
    t.chapter("Export, BioModels, theme");
    t.say("Back to the decay model for the last part");
    t.paste_model(DECAY);
    t.toolbar("Time Course"); // brings back the time-course panel and the Plotting tab
    t.click_contains("Simulate");
    t.settle(0.6);
    t.say("Export to Antimony, SBML, SED-ML, COMBINE, Python, CSV, PNG or PDF");
    t.click("Export");
    for item in ["SBML…", "SED-ML…", "COMBINE archive (.omex)…", "Python script (.py)…"] { t.hover(item); t.idle(0.35); }
    t.idle(0.6);
    t.key(Key::Escape, Modifiers::NONE);
    t.idle(0.3);
    t.say("Search BioModels from the File menu");
    t.click("File");
    t.click("Open from BioModels…");
    t.idle(1.8);
    t.key(Key::Escape, Modifiers::NONE);
    t.idle(0.4);
    t.say("Switch between dark and light themes");
    t.click("Light theme");
    t.idle(1.4);

    // 8. Assistant
    t.chapter("Assistant");
    t.h.state_mut().top = true;
    t.say("The assistant lives in the bar at the bottom");
    t.hover("Message to the assistant");
    t.idle(0.6);
    t.say("Its options open from the + button");
    t.click("Assistant options");
    t.wait("providers", 1.0, |h| h.query_all_by_label_contains("Detecting").next().is_none() && h.query_all_by_label("AI provider").next().is_some());
    t.say("Pick a provider and enter a key");
    let prov = t.need("AI provider", |l| l == "AI provider", |_| true);
    let p = t.aim(prov);
    t.click_at(p);
    t.idle(0.3);
    t.click_contains("Anthropic API");
    t.idle(0.3);
    t.click("Anthropic API key");
    t.type_text("sk-ant-demo-key");
    t.idle(0.3);
    t.say("This demo plays back a prepared reply from a local test server");
    t.click("Assistant settings");
    t.idle(0.5);
    let url = fake_anthropic();
    let base = t.need("Base URL", |l| l == "Base URL (optional)", |_| true);
    t.click_at(base.center());
    t.type_text(&url);
    t.idle(0.4);
    let typed = t.h.query_all_by_label("Base URL (optional)").last().unwrap().value().unwrap_or_default();
    assert!(typed.starts_with("http://127.0.0.1:"), "base URL not set: {typed:?}");
    t.click("Assistant options");
    t.say("Ask for a change");
    t.click("Message to the assistant");
    t.type_text("Raise k1 to 0.2 and explain the effect");
    t.idle(0.3);
    t.click("Send");
    t.say("Allow sending the model for this session");
    t.idle(0.4);
    t.click("Allow for this session");
    t.say("The reply streams in and renders as Markdown");
    t.wait("reply", 3.0, |h| h.query_by_label("Show diff").is_some());
    t.idle(1.6);
    t.say("Show the diff of the proposed model");
    t.click("Show diff");
    t.idle(1.6);
    t.say("Apply to model opens a review first");
    let apply = t.need("Apply to model", |l| l == "Apply to model", |_| true);
    let p = t.aim(apply);
    t.click_at(p);
    t.idle(1.2);
    let apply2 = t.need("review", |l| l == "Apply to model", |_| true);
    let p = t.aim(apply2);
    t.click_at(p);
    t.settle(0.6);
    t.idle(0.6);
    t.say("Run it again with the new value");
    t.click_contains("Simulate");
    t.settle(0.6);
    t.idle(1.0);
    t.say("Fold the chat away to see the plot");
    t.click("Hide conversation");
    t.idle(1.4);
    t.click("Show conversation");
    t.idle(0.8);
    t.say("Start a new chat");
    t.click("Assistant options");
    t.idle(0.3);
    t.click("New chat");
    t.idle(1.0);
    t.say("Reopen a past chat, its history comes back");
    let title = "Raise k1 to 0.2 and explain the effect";
    t.click("Assistant options");
    t.idle(0.4);
    t.click(title);
    t.idle(1.8);
    t.say("Delete a chat: press the trash icon twice");
    t.click("Assistant options");
    t.idle(0.4);
    t.click(&format!("Delete chat {title}"));
    t.idle(0.6);
    t.click(&format!("Confirm delete chat {title}"));
    t.idle(1.2);
    t.click("Assistant options");
    t.idle(0.3);
    t.say("Hwacha 1.0.0 for macOS, Windows and Linux");
    t.move_to(pos2(SIZE.0 * 0.7, SIZE.1 * 0.45));
    t.idle(2.5);
    t.finish();
}

impl Tut {
    /// The plot area: the Plotting pane right of the task panel, above the chat bar.
    fn plot_rect(&mut self) -> Rect {
        let tab = self.need("Plotting tab", |l| l == "Plotting", |r| r.top() < 120.0);
        Rect::from_min_max(pos2(tab.left() + 60.0, tab.bottom() + 70.0), pos2(SIZE.0 - 40.0, SIZE.1 - 150.0))
    }
}
