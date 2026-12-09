//! The 3D results view: real engine data, rotate, snapshots in both themes.
//! Snapshots: `UPDATE_SNAPSHOTS=true cargo test --test plot3d`.
use egui_kittest::{Harness, SnapshotOptions, kittest::Queryable};
use hwacha::plot3d::{View, geometry, project, view};
use hwacha::{HwachaApp, Tab, Task};

fn harness(tag: &str, light: bool) -> Harness<'static, HwachaApp> {
    let dir = std::env::temp_dir().join(format!("hwacha-3d-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut app = HwachaApp::new(egui::Context::default(), Some(dir));
    app.set_light(light);
    Harness::builder().with_size(egui::vec2(1360.0, 860.0)).with_pixels_per_point(1.0)
        .build_ui_state(|ui, app: &mut HwachaApp| app.show(ui), app)
}

fn settle(h: &mut Harness<'_, HwachaApp>) {
    for _ in 0..600 {
        h.step();
        if !h.state_mut().is_busy() { break; }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    h.run_steps(4);
    assert!(!h.state_mut().is_busy(), "engine work did not finish");
}

/// Step until the 3D geometry stops moving (the dock settles its layout over a few frames).
fn still(h: &mut Harness<'_, HwachaApp>, which: &str) -> Vec<egui::Pos2> {
    for _ in 0..120 {
        let a = geometry(&h.ctx, which);
        h.step();
        let b = geometry(&h.ctx, which);
        if a == b && !b.is_empty() { return b; }
    }
    panic!("{which}: the 3D view never stopped moving (the window layout keeps changing)");
}

/// Open the 3D switch, check geometry, drag to rotate and check the projection moved.
fn open_and_rotate(h: &mut Harness<'_, HwachaApp>, which: &str) {
    // lines: the 3D dock tab; bars: the "3D" half of Steady State's switch (drawn after the tab strip)
    h.query_all_by_label("3D").last().unwrap().click();
    let before = still(h, which);
    assert!(before.len() > 8, "{which}: no geometry");
    let c = h.get_by_label("3D view").rect().center();
    h.drag_at(c);
    for i in 1..=6 { h.hover_at(c + egui::vec2(12.0 * i as f32, 4.0 * i as f32)); h.step(); }
    h.drop_at(c + egui::vec2(72.0, 24.0));
    let after = still(h, which);
    assert_eq!(before.len(), after.len());
    assert!(before.iter().zip(&after).any(|(a, b)| a.distance(*b) > 5.0), "{which}: rotation did not change the projection");
    // back to the starting view for a stable snapshot
    h.get_by_label("Reset view").click();
    let back = still(h, which);
    let worst = before.iter().zip(&back).map(|(a, b)| a.distance(*b)).fold(0.0, f32::max);
    assert!(back.len() == before.len() && worst < 0.5, "{which}: Reset view is off by {worst} px");
    // hover the front-most geometry so the snapshot shows the readout
    let n = back.len();
    let p = back[n - 4..].iter().fold(egui::Pos2::ZERO, |a, p| a + p.to_vec2() / 4.0);
    h.hover_at(p);
    h.run_steps(2);
}

fn lines(light: bool, name: &str) {
    let mut h = harness(name, light);
    settle(&mut h);
    h.state_mut().load_example("Simple Three Step Pathway");
    settle(&mut h);
    h.state_mut().run_task(Task::Scan);
    settle(&mut h);
    assert_eq!(h.state().run_error(), None);
    h.state_mut().show_tab(Tab::Plot3d);
    h.state_mut().hide_run_time();
    h.run_steps(3);
    open_and_rotate(&mut h, "lines");
    h.snapshot_options(name, &SnapshotOptions::new().max_failed_pixels(400));
}

fn bars(light: bool, name: &str) {
    let mut h = harness(name, light);
    settle(&mut h);
    h.state_mut().load_example("Simple Three Step Pathway");
    settle(&mut h);
    h.state_mut().run_task(Task::Steady);
    settle(&mut h);
    h.state_mut().hide_run_time();
    h.run_steps(3);
    open_and_rotate(&mut h, "bars");
    h.snapshot_options(name, &SnapshotOptions::new().max_failed_pixels(400));
    // every matrix draws bars; Autoscale Z off shows the Z limits
    for m in ["Flux CC", "Elasticities", "Jacobian"] {
        h.get_by_label(m).click();
        assert!(!still(&mut h, "bars").is_empty(), "{m}: no bars");
    }
    h.get_by_label("Autoscale Z").click();
    h.run_steps(2);
    h.get_by_label("Z Minimum");
}

#[test]
fn scan_lines_dark() { lines(false, "plot3d_scan_dark"); }
#[test]
fn scan_lines_light() { lines(true, "plot3d_scan_light"); }
#[test]
fn steady_bars_dark() { bars(false, "plot3d_bars_dark"); }
#[test]
fn steady_bars_light() { bars(true, "plot3d_bars_light"); }

#[test]
fn projection_math() {
    let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6);
    let flat = View { yaw: 0.0, pitch: 0.0, zoom: 1.0, pan: egui::Vec2::ZERO, boxed: false };
    assert!(close(project([1.0, 2.0, 3.0], &flat), [1.0, 3.0, 2.0]));
    // a quarter turn sends +x straight away from the viewer
    let q = View { yaw: std::f32::consts::FRAC_PI_2, ..flat };
    assert!(close(project([1.0, 0.0, 0.0], &q), [0.0, 0.0, 1.0]));
    // looking straight down: the top is nearest, a far point appears high
    let down = View { pitch: std::f32::consts::FRAC_PI_2, ..flat };
    assert!(close(project([0.0, 0.0, 1.0], &down), [0.0, 0.0, -1.0]));
    assert!(close(project([0.0, 1.0, 0.0], &down), [0.0, 1.0, 0.0]));
}

/// Scroll and pinch zoom; double-click-drag and right-drag pan without rotating; Reset view clears all three.
#[test]
fn zoom_pan_reset() {
    let mut h = harness("zoompan", false);
    settle(&mut h);
    h.state_mut().load_example("Simple Three Step Pathway");
    settle(&mut h);
    h.state_mut().run_task(Task::Scan);
    settle(&mut h);
    h.state_mut().show_tab(Tab::Plot3d);
    h.run_steps(3);
    still(&mut h, "lines");
    let c = h.get_by_label("3D view").rect().center();
    let start = view(&h.ctx, "lines");

    // scroll over the view zooms in
    h.hover_at(c);
    h.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, 120.0), modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Unknown });
    h.run_steps(30);
    let z1 = view(&h.ctx, "lines").zoom;
    assert!(z1 > start.zoom * 1.05, "scroll did not zoom: {z1}");
    // pinch (zoom_delta) zooms too
    h.event(egui::Event::Zoom(1.5));
    h.run_steps(2);
    let z2 = view(&h.ctx, "lines").zoom;
    assert!(z2 > z1 * 1.3, "pinch did not zoom: {z1} -> {z2}");

    // double-click-drag: click, then press again at the same place and drag
    let press = |h: &mut Harness<'_, HwachaApp>, down: bool, b: egui::PointerButton| {
        h.event(egui::Event::PointerButton { pos: c, button: b, pressed: down, modifiers: egui::Modifiers::NONE });
        h.step();
    };
    press(&mut h, true, egui::PointerButton::Primary);
    press(&mut h, false, egui::PointerButton::Primary);
    press(&mut h, true, egui::PointerButton::Primary);
    for i in 1..=6 { h.hover_at(c + egui::vec2(10.0 * i as f32, 5.0 * i as f32)); h.step(); }
    h.event(egui::Event::PointerButton { pos: c + egui::vec2(60.0, 30.0), button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(2);
    let v = view(&h.ctx, "lines");
    assert!(v.pan.length() > 20.0, "double-click-drag did not pan: {:?}", v.pan);
    assert_eq!((v.yaw, v.pitch), (start.yaw, start.pitch), "double-click-drag rotated");

    // right-drag pans as well
    h.hover_at(c);
    h.step();
    press(&mut h, true, egui::PointerButton::Secondary);
    for i in 1..=6 { h.hover_at(c + egui::vec2(-8.0 * i as f32, 0.0)); h.step(); }
    h.event(egui::Event::PointerButton { pos: c + egui::vec2(-48.0, 0.0), button: egui::PointerButton::Secondary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(2);
    let w = view(&h.ctx, "lines");
    assert!(w.pan.x < v.pan.x - 20.0, "right-drag did not pan: {:?} -> {:?}", v.pan, w.pan);
    assert_eq!((w.yaw, w.pitch), (start.yaw, start.pitch), "right-drag rotated");

    // the hover readout still lands on the drawn line after zoom and pan
    let pts = still(&mut h, "lines");
    let r = h.get_by_label("3D view").rect();
    let p = *pts.iter().find(|p| r.shrink(30.0).contains(**p)).expect("no line point inside the view after pan");
    h.hover_at(p);
    h.run_steps(2);

    // a plain drag rotates, then Reset view restores rotation, zoom and pan
    h.drag_at(c);
    for i in 1..=6 { h.hover_at(c + egui::vec2(12.0 * i as f32, 0.0)); h.step(); }
    h.drop_at(c + egui::vec2(72.0, 0.0));
    h.run_steps(2);
    assert_ne!(view(&h.ctx, "lines").yaw, start.yaw, "plain drag did not rotate");
    h.get_by_label("Reset view").click();
    h.run_steps(2);
    assert_eq!(view(&h.ctx, "lines"), View::default());
}

/// Box shows the 12 box edges; Reset view keeps that choice; a second click hides them.
#[test]
fn box_toggle() {
    let mut h = harness("box", false);
    settle(&mut h);
    h.state_mut().load_example("Simple Three Step Pathway");
    settle(&mut h);
    h.state_mut().run_task(Task::Scan);
    settle(&mut h);
    h.state_mut().show_tab(Tab::Plot3d);
    h.state_mut().hide_run_time();
    h.run_steps(3);
    still(&mut h, "lines");
    assert!(!view(&h.ctx, "lines").boxed, "box shown by default");
    h.get_by_label("Box").click();
    h.run_steps(2);
    assert!(view(&h.ctx, "lines").boxed, "Box did not turn the outline on");
    // zoom in and move so Reset view has something to undo
    let c = h.get_by_label("3D view").rect().center();
    h.hover_at(c);
    h.event(egui::Event::Zoom(1.4));
    h.run_steps(2);
    h.event(egui::Event::PointerButton { pos: c, button: egui::PointerButton::Secondary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.step();
    for i in 1..=6 { h.hover_at(c + egui::vec2(-8.0 * i as f32, -4.0 * i as f32)); h.step(); }
    h.event(egui::Event::PointerButton { pos: c + egui::vec2(-48.0, -24.0), button: egui::PointerButton::Secondary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(2);
    h.get_by_label("Reset view").click();
    h.run_steps(2);
    assert_eq!(view(&h.ctx, "lines"), View { boxed: true, ..View::default() }, "Reset view changed the box or missed the camera");
    h.get_by_label("Box").click();
    h.run_steps(2);
    assert!(!view(&h.ctx, "lines").boxed, "second click did not hide the outline");
}

/// Lorenz in Trajectory mode: one path through (u, v, w), the butterfly. With only v ticked in the Y Axis (u is the x axis),
/// picking Trajectory runs again so w is in the result.
#[test]
fn lorenz_trajectory() {
    let mut h = harness("lorenz", false);
    settle(&mut h);
    h.state_mut().load_example("Lorenz Attractor");
    settle(&mut h);
    h.state_mut().project_mut().unwrap().selection = vec!["v".into()];
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    assert_eq!(h.state().run_error(), None);
    h.state_mut().show_tab(Tab::Plot3d);
    h.run_steps(3);
    h.get_by_label("Trajectory").click();
    h.run_steps(2);
    settle(&mut h);
    let cols = h.state_mut().plotted().iter().map(|s| s.name.clone()).collect::<Vec<_>>();
    assert!(["v", "w"].iter().all(|v| cols.iter().any(|c| c == v)), "v, w not simulated: {cols:?}");
    let pts = still(&mut h, "lines");
    assert!(pts.len() > 1000, "one path through every row: {}", pts.len());
    h.get_by_label("u × v × w");
    // the Axes… disclosure shows the three choosers
    h.get_by_label("Axes…").click();
    h.run_steps(2);
    for k in ["X", "Y", "Z"] { h.get_by_label(k); }
    h.state_mut().hide_run_time();
    h.run_steps(2);
    h.snapshot_options("plot3d_lorenz_trajectory", &SnapshotOptions::new().max_failed_pixels(400));
}

/// A Lorenz trajectory's u, v, w do not follow the user to the next model: switching examples
/// used to send them as selections and the engine refused ("selection 'u': unknown symbol").
#[test]
fn trajectory_reset_on_model_switch() {
    let mut h = harness("traj-switch", false);
    settle(&mut h);
    h.state_mut().load_example("Lorenz Attractor");
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    h.state_mut().show_tab(Tab::Plot3d);
    h.run_steps(3);
    h.get_by_label("Trajectory").click();
    h.run_steps(2);
    settle(&mut h);
    h.state_mut().load_example("Feedback Oscillator Model");
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    assert_eq!(h.state().run_error(), None);
}
