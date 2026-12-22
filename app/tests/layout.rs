//! Layout floors on every main screen, at the default window and a small laptop window, both themes:
//! no button, field or tab smaller than the token floor, and workspace output gets the Results pane's width.
//! `MEASURE_DIR=/some/dir cargo test --test layout -- --nocapture` also writes a PNG per screen and prints the numbers.
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable, by};
use egui_kittest::Harness;
use hwacha::{HwachaApp, Tab, Task};

const SIZES: [(f32, f32); 2] = [(1360.0, 860.0), (1280.0, 720.0)];

fn harness(tag: &str, light: bool, size: (f32, f32)) -> Harness<'static, HwachaApp> {
    let dir = std::env::temp_dir().join(format!("hwacha-layout-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut app = HwachaApp::new(egui::Context::default(), Some(dir));
    app.set_light(light);
    Harness::builder().with_size(egui::vec2(size.0, size.1)).with_pixels_per_point(1.0)
        .build_ui_state(|ui, app: &mut HwachaApp| app.show(ui), app)
}

fn until(h: &mut Harness<'_, HwachaApp>, what: &str, done: impl Fn(&Harness<'_, HwachaApp>) -> bool) {
    for _ in 0..3000 {
        h.step();
        if done(h) && !h.state_mut().is_busy() { h.run_steps(6); return; }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("timed out waiting for {what}");
}

/// Smallest visible interactive target (height, width, label), and the pane width the tab `tab` sits in.
fn measure(h: &mut Harness<'_, HwachaApp>, name: &str, tab: Option<&str>) -> (f32, f32) {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(h.ctx.content_rect().width(), h.ctx.content_rect().height()));
    let mut all = vec![];
    for n in h.query_all(by().predicate(|n| matches!(n.role(), Role::Button | Role::TextInput | Role::ComboBox | Role::Tab | Role::CheckBox | Role::Slider | Role::RadioButton))) {
        let r = n.rect();
        if r.width() < 1.0 || !screen.contains_rect(r) { continue; }
        let label = format!("{:?} {:?}", n.accesskit_node().role(), n.accesskit_node().label().unwrap_or_default());
        all.push((r.height(), r.width(), label));
    }
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    let min_h = all.first().map_or(f32::MAX, |a| a.0);
    // buttons, fields, menus and tabs (checkboxes and slider tracks are drawn by elegance at text height)
    let controls: Vec<&(f32, f32, String)> = all.iter().filter(|a| !a.2.starts_with("CheckBox") && !a.2.starts_with("Slider")).collect();
    // a pane runs from the first tab of its group to the next group or the window edge; the tab row sits under
    // the toolbar (whose buttons share the workspace names). The output strip may have scrolled "Plotting" out
    // of view, so that group starts at its leftmost tab in view.
    let row = |r: egui::Rect| (85.0..130.0).contains(&r.min.y);
    let model = h.query_all_by_label("Model").find(|m| row(m.rect())).map(|m| m.rect());
    let mut starts: Vec<f32> = model.iter().map(|m| m.min.x).collect();
    if let Some(m) = model {
        let first = h.query_all(by().role(Role::Button)).map(|n| n.rect()).filter(|r| row(*r) && r.min.x > m.max.x + 200.0).map(|r| r.min.x).fold(f32::MAX, f32::min);
        if first < f32::MAX { starts.push(first); }
    }
    let pane = tab.and_then(|t| h.query_all_by_label(t).find(|n| row(n.rect()))).map(|n| {
        let x = n.rect().min.x;
        let x0 = starts.iter().copied().filter(|s| *s <= x).fold(0.0, f32::max);
        starts.iter().copied().filter(|s| *s > x).fold(screen.max.x, f32::min) - x0
    }).unwrap_or(0.0);
    if let Ok(dir) = std::env::var("MEASURE_DIR") {
        h.render().unwrap().save(std::path::Path::new(&dir).join(format!("{name}.png"))).unwrap();
        let small: Vec<String> = controls.iter().take(4).map(|a| format!("{:.0}x{:.0} {}", a.1, a.0, a.2)).collect();
        let narrow = all.iter().map(|a| a.1).fold(f32::MAX, f32::min);
        let (cb, sl) = (all.iter().filter(|a| a.2.starts_with("CheckBox")).map(|a| a.0).fold(f32::MAX, f32::min), all.iter().filter(|a| a.2.starts_with("Slider")).map(|a| a.0).fold(f32::MAX, f32::min));
        println!("{name}: pane {pane:.0}, min w {narrow:.0}, checkbox h {cb:.0}, slider h {sl:.0}, smallest controls: {}", small.join(" | "));
    }
    (controls.first().map_or(min_h, |a| a.0), pane)
}

fn check(h: &mut Harness<'_, HwachaApp>, name: &str, tab: Option<&str>) {
    let (min_h, pane) = measure(h, name, tab);
    if std::env::var("MEASURE_DIR").is_ok() { return; }
    // floor for buttons, fields, menus and tabs; PathwayDesigner draws its own widgets
    if !name.starts_with("ws_pathway") { assert!(min_h >= 20.0, "{name}: a control is {min_h} px tall"); }
    // a workspace's output gets the Results pane's width (Iridium's output column), beside the Model editor
    if tab.is_some_and(|t| t != "Model") { assert!(pane >= 550.0, "{name}: the workspace output gets only {pane} px"); }
    // Pathway, the documented exception: PathwayDesigner's palette (~200 px) and inspector (~280 px) sit inside
    // its output, so at 1280 px the output takes ~950 px to leave the diagram canvas ~450 px (issue #23)
    if name.starts_with("ws_pathway") && name.ends_with("1280x720") { assert!(pane >= 920.0, "{name}: the Pathway output gets only {pane} px, the canvas under 450"); }
}

fn screens(light: bool) {
    let t = if light { "light" } else { "dark" };
    for size in SIZES {
        let s = format!("{t}_{}x{}", size.0, size.1);
        let mut h = harness(&s, light, size);
        until(&mut h, "start", |h| h.query_by_label("View").is_some());
        h.state_mut().load_example("Jana Wolf Glycolytic Model");
        h.state_mut().run_task(Task::TimeCourse);
        until(&mut h, "example", |h| !h.state().plotted().is_empty());
        h.state_mut().hide_run_time();
        check(&mut h, &format!("main_{s}"), Some("Model"));
        for (task, label) in [(Task::Steady, "steady"), (Task::Scan, "scan"), (Task::History, "history")] {
            h.state_mut().set_task(task);
            if task != Task::History { h.state_mut().run_task(task); }
            until(&mut h, label, |_| true);
            h.state_mut().hide_run_time();
            if task == Task::Scan { h.state_mut().show_tab(Tab::Plot); h.run_steps(4); }
            check(&mut h, &format!("task_{label}_{s}"), None);
        }
        h.state_mut().show_tab(Tab::Text);
        h.run_steps(4);
        check(&mut h, &format!("text_{s}"), None);
        h.state_mut().show_tab(Tab::Plot3d);
        h.run_steps(6);
        check(&mut h, &format!("plot3d_{s}"), None);
        h.state_mut().set_editor_text("A -> B; k*A\nk = 0.5\nA = = 10\n");
        until(&mut h, "error", |h| matches!(h.state().status(), hwacha::ModelStatus::Error(_)));
        check(&mut h, &format!("error_{s}"), Some("Model"));
        h.state_mut().set_editor_text("J1: S -> P; Km*S/(Vmax + S)\nJ2: P -> ; k*P\nS = 10; P = 0; Vmax = 2; Km = 0.5; k = 0.1; kunused = 1\n");
        until(&mut h, "load", |h| h.state().status() == &hwacha::ModelStatus::Loaded);
        // the toolbar entry (topmost label) picks a workspace
        let open = |h: &mut Harness<'_, HwachaApp>, ws: &str| {
            h.query_all_by_label(ws).min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).unwrap().click();
        };
        for ws in ["Bifurcation", "Calibrate", "Validate"] {
            open(&mut h, ws);
            h.run_steps(6);
            check(&mut h, &format!("ws_{}_{s}", ws.to_lowercase()), Some(ws));
        }
        until(&mut h, "tools", |h| h.query_all_by_label_contains("Run all").next().is_some());
        h.query_all_by_label_contains("Run all").next().unwrap().click();
        until(&mut h, "report", |h| h.query_by_label("Export JSON").is_some());
        check(&mut h, &format!("ws_validate_report_{s}"), Some("Validate"));
        open(&mut h, "Pathway");
        h.run_steps(10);
        check(&mut h, &format!("ws_pathway_{s}"), Some("Pathway"));
        h.query_all_by_label("Time Course").next().unwrap().click();
        h.run_steps(4); // the task panel returns with the Plotting tab
        h.get_by_label("Assistant options").click();
        h.run_steps(2);
        until(&mut h, "providers", |h| h.query_all_by_label_contains("Detecting").next().is_none() && h.query_all_by_label("AI provider").next().is_some());
        h.query_all_by_label("AI provider").last().unwrap().click();
        h.run_steps(3);
        h.get_by_label_contains("Anthropic API").click();
        h.run_steps(3);
        h.get_by_label("Assistant settings").click();
        h.run_steps(12);
        check(&mut h, &format!("ws_assistant_{s}"), None);
        h.get_by_label("Assistant options").click();
        h.run_steps(4);
        h.query_all_by_label("Model").find(|n| (40.0..130.0).contains(&n.rect().min.y)).unwrap().click();
        h.state_mut().propose("Raise k to 0.2", "J1: S -> P; Km*S/(Vmax + S)\nJ2: P -> ; k*P\nS = 10; P = 0; Vmax = 2; Km = 0.5; k = 0.2; kunused = 1\n");
        h.run_steps(6);
        check(&mut h, &format!("modal_proposal_{s}"), None);
        h.get_by_label("Discard").click();
        h.state_mut().show_about();
        h.run_steps(6);
        check(&mut h, &format!("modal_about_{s}"), None);
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        let recorded = include_str!("../../engine/features/sbmlimport/tests/fixtures/biomodels-index.json");
        h.state_mut().show_biomodels(hwacha::biomodels::BioModels::with_results("Goldbeter", hwacha_sbml_import::biomodels::filter(&hwacha_sbml_import::biomodels::parse_index(recorded).unwrap(), "Goldbeter", 50)));
        h.run_steps(6);
        check(&mut h, &format!("modal_biomodels_{s}"), None);
    }
}

/// Issue #23: Iridium's left-to-right workflow (control panel, model, output) holds for every analysis.
/// Picking a workspace on the toolbar puts its controls on the left and its output tab in front on the right,
/// with the Model editor between them.
/// Pathway is the exception the issue allows: a diagram editor, its three controls sit in a bar above its canvas.
/// Calibrate is the second (its spec, approach A): ModelFittingFMX's panels take the output beside a narrow Model pane.
#[test]
fn every_workspace_keeps_three_columns() {
    let mut h = harness("columns", false, SIZES[1]);
    until(&mut h, "start", |h| h.query_by_label("View").is_some());
    h.state_mut().set_editor_text("J1: S -> P; Km*S/(Vmax + S)\nJ2: P -> ; k*P\nS = 10; P = 0; Vmax = 2; Km = 0.5; k = 0.1\n");
    until(&mut h, "load", |h| h.state().status() == &hwacha::ModelStatus::Loaded);
    // the toolbar sits under the menus; dock tabs (also buttons) sit below it
    let tab_y = |r: egui::Rect| (75.0..130.0).contains(&r.min.y);
    // #30: Stochastic sits right after Steady on the toolbar, before Scan
    let x = |h: &Harness<'_, HwachaApp>, l: &str| h.query_all(by().role(Role::Button).label(l)).min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).expect("toolbar entry").rect().min.x;
    assert!(x(&h, "Steady") < x(&h, "Stochastic") && x(&h, "Stochastic") < x(&h, "Scan"), "Stochastic is not between Steady and Scan");
    // (toolbar entry, workspace index, a control that sits in its control panel)
    for (ws, i, control) in [("Bifurcation", 0, "Run bifurcation"), ("Calibrate", 1, "Import CSV…"), ("Validate", 2, "Run all"),
                             ("Pathway", 3, "Apply to model"), ("Stochastic", 4, "Run stochastic")] {
        h.query_all(by().role(Role::Button).label(ws)).min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).expect("toolbar entry").click();
        for _ in 0..20 { h.step(); if h.query_all_by_label_contains(control).next().is_some() { break } std::thread::sleep(std::time::Duration::from_millis(20)); }
        h.run_steps(4);
        if let Ok(dir) = std::env::var("MEASURE_DIR") { h.render().unwrap().save(std::path::Path::new(&dir).join(format!("columns_{ws}.png"))).unwrap(); }
        let (tab, label) = if ws == "Stochastic" { (Tab::Plot, "Plotting") } else { (Tab::Workspace(i), ws) };
        assert!(h.state().shows(tab), "{ws}: its output tab is not in front");
        let c = h.query_all_by_label_contains(control).next().unwrap_or_else(|| panic!("{ws}: no {control} in the control panel")).rect();
        let m = h.query_all_by_label("Model").find(|n| tab_y(n.rect())).expect("Model tab").rect();
        let o = h.query_all(by().role(Role::Button).label(label)).find(|n| tab_y(n.rect())).unwrap_or_else(|| panic!("{ws}: no output tab")).rect();
        if ws == "Pathway" || ws == "Calibrate" {
            // the documented exceptions: no control panel, the controls inside the output, right of Model
            assert!(m.min.x < 40.0 && c.min.x > m.max.x && c.min.y > o.max.y, "{ws}: controls {c:?} are not in a bar on the output right of Model {m:?}");
            continue;
        }
        assert!(c.max.x <= m.min.x && m.max.x < o.min.x, "{ws}: controls {c:?}, Model {m:?}, output {o:?} are not left to right");
        assert!(m.min.x > 280.0 && o.min.x - m.min.x >= 320.0, "{ws}: the Model pane is squeezed (Model at {}, output at {})", m.min.x, o.min.x);
    }
}

/// The toolbar is the one place to choose an analysis. Every entry is on screen in the smallest window, and a
/// workspace's name is on screen a second time only as the output tab of the one that is chosen.
#[test]
fn each_analysis_is_offered_once() {
    let mut h = harness("once", false, (960.0, 600.0)); // main.rs's minimum
    until(&mut h, "start", |h| h.query_by_label("View").is_some());
    let screen = h.ctx.content_rect();
    let workspaces = ["Bifurcation", "Calibrate", "Validate", "Pathway", "Analyze", "Annotate"];
    for l in ["New", "Open", "Save", "Time Course", "Steady", "Stochastic", "Scan", "History", "Preferences"].iter().chain(&workspaces) {
        let n: Vec<_> = h.query_all(by().role(Role::Button).label(l)).map(|n| n.rect()).collect();
        assert!(n.len() == 1 && screen.contains_rect(n[0]), "{l}: {n:?} is not one button inside {screen:?}");
    }
    let count = |h: &Harness<'_, HwachaApp>, l: &str| h.query_all(by().role(Role::Button).label(l)).count();
    let pick = |h: &mut Harness<'_, HwachaApp>, l: &str| {
        h.query_all(by().role(Role::Button).label(l)).min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).unwrap().click();
        h.run_steps(6);
    };
    for ws in workspaces {
        pick(&mut h, ws);
        for l in workspaces { assert_eq!(count(&h, l), 1 + (l == ws) as usize, "{l} with {ws} chosen"); }
    }
    // a result tab is a look at another result: the analysis stays chosen, with its controls
    pick(&mut h, "Validate");
    h.state_mut().show_tab(Tab::Plot);
    h.run_steps(6);
    assert!(h.state().shows(Tab::Plot) && h.query_all_by_label_contains("Run all").next().is_some());
    pick(&mut h, "History");
    assert!(h.state().shows(Tab::Plot) && count(&h, "Validate") == 1 && h.query_all_by_label_contains("Run all").next().is_none());
}

#[test]
fn layout_floors_dark() { screens(false) }

#[test]
fn layout_floors_light() { screens(true) }
