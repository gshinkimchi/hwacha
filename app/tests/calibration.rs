//! The Calibrate workspace end to end: paste data, accept the suggested mapping and parameters,
//! run a fit on the real engine, read the results, apply them through the proposal review.
//! wgpu snapshots of the FMX layout (Data tab, Results tab) in both themes.
//! `UPDATE_SNAPSHOTS=true cargo test --test calibration` rewrites tests/snapshots/calibration_*.png.
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::{Harness, SnapshotOptions};
use hwacha::HwachaApp;
use hwacha_engine::serde_json::Value;

const ANT: &str = "model m()\n  J1: S1 -> S2; k1*S1;\n  J2: S2 -> ; k2*S2;\n  S1 = 10; S2 = 0;\n  k1 = 0.3;\n  k2 = 0.1;\nend\n";

/// Noise-free data from the same model with k1 = 0.5, k2 = 0.2.
fn data() -> String {
    let t = [0.0, 1.0, 2.0, 4.0, 6.0, 8.0, 10.0, 15.0];
    let mut rr = hwacha_engine::load(ANT).unwrap();
    // at the engine fit's accuracy (rtol 1e-8); RoadRunner's default 1e-6 leaves ~1e-6 error in the recovered k1
    rr.integrator_mut().set("relative_tolerance", hwacha_engine::roadrunner_nitro::rr::Value::Double(1e-10)).unwrap();
    rr.set_value("k1", 0.5).unwrap();
    rr.set_value("k2", 0.2).unwrap();
    rr.set_selections(&["time".into(), "[S1]".into(), "[S2]".into()]).unwrap();
    rr.times = Some(t.to_vec());
    let m = rr.simulate().unwrap();
    let mut s = String::from("time,S1 (uM),S2 (uM)\n");
    for i in 0..m.nr { s += &format!("{},{},{}\n", m.get(i, 0), m.get(i, 1), m.get(i, 2)); }
    s
}

/// The fit's estimates (Results tab and the grid's Fitted column) show k1 = 0.5 and k2 = 0.2.
fn recovered(h: &Harness<'_, HwachaApp>) -> bool { h.query_all_by_label("0.5").next().is_some() && h.query_all_by_label("0.2").next().is_some() }

fn steps_until(h: &mut Harness<'_, HwachaApp>, what: &str, done: impl Fn(&Harness<'_, HwachaApp>) -> bool) {
    for _ in 0..3000 {
        h.step();
        if done(h) { h.run_steps(4); return; }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("timed out waiting for {what}");
}

/// The pointer leaves the window, so no cursor or hover is baked into a snapshot.
fn away(h: &mut Harness<'_, HwachaApp>) { h.event(egui::Event::PointerGone); h.run_steps(3); }

/// Wide tables are not controls: a table's last column header sits in the output, right of the Model pane, inside the window.
fn in_output(h: &Harness<'_, HwachaApp>, header: &str) {
    let m = h.query_all_by_label("Model").find(|n| (75.0..130.0).contains(&n.rect().min.y)).expect("Model tab").rect();
    let r = h.get_by_label(header).rect();
    assert!(r.min.x > m.min.x + 320.0 && r.max.x <= h.ctx.content_rect().max.x - 8.0, "{header} column at {r:?} is not in the output (Model tab {m:?})");
}

/// Click Calibrate's Run until the fit starts, then wait for it: a finished fit opens the Results tab.
fn run_fit(h: &mut Harness<'_, HwachaApp>) {
    // Run stays disabled until the engine has validated the problem: click until it starts
    for _ in 0..1000 {
        h.step();
        // Cancel is enabled only while the fit runs
        if h.query_by_label("Export JSON").is_some() || !h.get_by_label("Cancel fit").accesskit_node().is_disabled() { break; }
        h.get_by_label("Run fit").click();
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // a finished fit opens the Results tab
    steps_until(h, "the fit", |h| h.query_by_label("Export JSON").is_some());
}

/// A Hwacha window at the FMX layout's size, started.
fn harness(light: bool, tag: &str) -> Harness<'static, HwachaApp> {
    let dir = data_dir(light, tag);
    let _ = std::fs::remove_dir_all(&dir);
    start(light, dir)
}
fn data_dir(light: bool, tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("hwacha-cal-{tag}-{}-{}", if light { "light" } else { "dark" }, std::process::id()))
}
/// A Hwacha window on the projects in `dir` (the last one opens).
fn start(light: bool, dir: std::path::PathBuf) -> Harness<'static, HwachaApp> {
    let mut app = HwachaApp::new(egui::Context::default(), Some(dir));
    app.set_light(light);
    let mut h = Harness::builder().with_size(egui::vec2(1360.0, 900.0)).with_pixels_per_point(1.0)
        .build_ui_state(|ui, app: &mut HwachaApp| app.show(ui), app);
    steps_until(&mut h, "start", |h| h.query_by_label("View").is_some());
    h
}

/// The model in the editor, Calibrate open, the data pasted and mapped.
fn pasted(light: bool, tag: &str) -> Harness<'static, HwachaApp> {
    let mut h = harness(light, tag);
    h.state_mut().set_editor_text(ANT);
    // the toolbar entry (topmost "Calibrate"): FMX's panels in its tab, beside a narrow Model pane
    h.query_all_by_label("Calibrate").min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).unwrap().click();
    h.run_steps(4);
    paste(&mut h);
    steps_until(&mut h, "parse and mapping", |h| h.query_by_label_contains("16 measurements · 2 species").is_some());
    h
}

/// Paste the data as one more dataset.
fn paste(h: &mut Harness<'_, HwachaApp>) {
    h.get_by_label("Paste…").click();
    h.run_steps(3);
    h.query_all_by_label("Table").last().unwrap().click();
    h.run_steps(2);
    h.query_all_by_label("Table").last().unwrap().type_text(&data());
    h.run_steps(2);
    h.get_by_label("Add as experiment").click();
}

/// `pasted`, then the same data again as a second dataset, mapped.
fn two(light: bool, tag: &str) -> Harness<'static, HwachaApp> {
    let mut h = pasted(light, tag);
    paste(&mut h);
    steps_until(&mut h, "second dataset", |h| problem(h)["experiments"][1]["observables"].as_object().is_some_and(|o| o.len() == 2));
    h
}

/// Paste data, fit, apply. `snap`: take the Data and Results snapshots.
fn fit(light: bool, snap: bool) -> Harness<'static, HwachaApp> {
    let t = if light { "light" } else { "dark" };
    let mut h = pasted(light, &format!("fit-{snap}"));
    let shot = |h: &mut Harness<'_, HwachaApp>, name: &str| if snap { away(h); h.snapshot_options(&format!("calibration_{name}_{t}"), &SnapshotOptions::new().max_failed_pixels(400)) };
    assert!(h.query_by_label_contains("Model: m").is_some(), "the model line names the model");
    // the mapping guess's confidence sits with the observable expressions
    h.get_by_label("Observable expressions").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Observable expressions").click();
    h.run_steps(3);
    assert_eq!(h.query_all_by_label("high 95%").count(), 2, "both columns map with high confidence");
    h.get_by_label("Observable expressions").click();
    h.run_steps(3);
    h.get_by_label("Import CSV…").scroll_to_me();
    h.run_steps(3);
    in_output(&h, "S2 (uM)");
    // the parameter grid sits under the Data tab: validation runs without leaving it
    steps_until(&mut h, "suggested parameters and validation", |h| h.query_by_label("Problem is valid.").is_some());
    in_output(&h, "±");
    shot(&mut h, "data");
    run_fit(&mut h);
    assert!(recovered(&h), "recovers k1 = 0.5 and k2 = 0.2");
    assert!(h.query_all_by_label("Converged").next().is_some());
    shot(&mut h, "results");
    if snap {
        // the profile's curves and verdicts in the lower-right view
        h.get_by_label("Profile likelihood…").click();
        steps_until(&mut h, "the profile", |h| h.query_all_by_label_contains("k2: identifiable").next().is_some());
        shot(&mut h, "profile");
    }

    // Apply goes through the shell's proposal review; the editor changes only on Apply.
    h.get_by_label("Apply to model…").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Apply to model…").click();
    h.run_steps(4);
    assert!(!h.state().editor_text().contains("k1 = 0.5"));
    h.get_by_label("Apply to model").click();
    h.run_steps(4);
    // the engine fit stops within its tolerances (~1e-8 relative), so compare values, not text
    let mut rr = hwacha_engine::load(h.state().editor_text()).unwrap();
    assert!((rr.get_value("k1").unwrap() - 0.5).abs() < 1e-6 && (rr.get_value("k2").unwrap() - 0.2).abs() < 1e-6, "{}", h.state().editor_text());
    h
}

#[test]
fn calibrate_dark() { fit(false, true); }

#[test]
fn calibrate_light() { fit(true, true); }

/// The applied fit is the fit's own model; any other edit marks the result stale.
#[test]
fn model_change_marks_stale() {
    let mut h = fit(false, false);
    assert!(h.query_by_label("Model changed since this fit").is_none(), "applying the fit's own values is not a change");
    let text = format!("{}\n// edited\n", h.state().editor_text());
    h.state_mut().set_editor_text(&text);
    h.run_steps(3);
    assert!(h.query_by_label("Model changed since this fit").is_some());
}

/// FMX's layout: Data/Results tabs over the parameter grid and Run on the left, the plots on the right.
fn layout(light: bool) -> egui_kittest::SnapshotResults {
    let t = if light { "light" } else { "dark" };
    let mut h = harness(light, "layout");
    h.query_all_by_label("Calibrate").min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).unwrap().click();
    steps_until(&mut h, "suggested parameters", |h| h.query_by_label("k1").is_some());
    for l in ["Data", "Results", "Parameters", "Run"] { assert!(h.query_all_by_label(l).next().is_some(), "{l} is missing"); }
    for l in ["Step 1", "Balanced"] { assert!(h.query_all_by_label_contains(l).next().is_none(), "{l} is still shown"); }
    away(&mut h);
    h.snapshot_options(&format!("calibrate_layout_{t}"), &SnapshotOptions::new().max_failed_pixels(400));
    h.take_snapshot_results()
}

#[test]
fn calibrate_fmx_layout() {
    // two harnesses in one test: one set of snapshot results
    let mut r = layout(false);
    r.extend(layout(true));
}

/// The problem the Calibrate tab would send now.
fn problem(h: &Harness<'_, HwachaApp>) -> Value { h.state().workspace_request("calibration").expect("Calibrate's problem") }

/// The values and sd of the observable mapped to `id` in the first experiment.
fn observable(h: &Harness<'_, HwachaApp>, id: &str) -> (Value, Value) {
    let p = problem(h);
    let o = p["experiments"][0]["observables"].as_object().unwrap().values().find(|o| o["expr"] == id).unwrap_or_else(|| panic!("no observable {id} in {p}")).clone();
    (o["values"].clone(), o["sd"].clone())
}

/// Replace a grid cell's text the way a person does: click in, select all, type.
fn set_cell(h: &mut Harness<'_, HwachaApp>, label: &str, text: &str) {
    h.get_by_label(label).click();
    h.run_steps(2);
    h.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::A]);
    h.key_press(egui::Key::Backspace);
    if !text.is_empty() { h.get_by_label(label).type_text(text); }
    h.run_steps(3);
}

#[test]
fn grid_cell_with_error_sets_sd() {
    let mut h = pasted(false, "sd");
    set_cell(&mut h, "S1 (uM) row 0", "1.2 +/- 0.1");
    let (values, sd) = observable(&h, "S1");
    assert_eq!((values[0].as_f64(), sd[0].as_f64()), (Some(1.2), Some(0.1)), "values {values} sd {sd}");
    assert!(sd[1].is_null(), "rows without an error have no sd: {sd}");
    let (_, sd2) = observable(&h, "S2");
    assert!(sd2.is_null(), "a column without errors keeps sd null: {sd2}");
    assert_eq!(problem(&h)["experiments"][0]["weighting"], "mean", "Relative (mean) is the default weighting");
    assert!(problem(&h).get("objective").is_none(), "weighting is per experiment, not a top-level objective");
}

#[test]
fn blank_cell_is_missing() {
    let mut h = pasted(false, "blank");
    set_cell(&mut h, "S1 (uM) row 1", "");
    let (values, _) = observable(&h, "S1");
    assert!(values[1].is_null() && values.as_array().unwrap().len() == 8, "{values}");
}

#[test]
fn bad_cell_blocks_run() {
    let mut h = pasted(false, "bad");
    steps_until(&mut h, "suggested parameters and validation", |h| h.query_by_label("Problem is valid.").is_some());
    set_cell(&mut h, "S1 (uM) row 0", "abc");
    let run = h.get_by_label("Run fit");
    assert!(run.accesskit_node().is_disabled(), "Run is disabled while a cell is unreadable");
    run.hover();
    h.run_steps(30);
    assert!(h.query_by_label_contains("row 1 column S1").is_some(), "Run's hover names the bad cell");
}

/// A Multiplier that does not read as a number ("0,5") goes to the engine as typed: validation names it and Run waits.
#[test]
fn bad_multiplier_blocks_run() {
    let mut h = pasted(false, "mult");
    steps_until(&mut h, "suggested parameters and validation", |h| h.query_by_label("Problem is valid.").is_some());
    let m = h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Multiplier");
    m.click();
    h.run_steps(2);
    h.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::A]);
    h.key_press(egui::Key::Backspace);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Multiplier").type_text("0,5");
    h.run_steps(3);
    assert_eq!(problem(&h)["experiments"][0]["multiplier"], "0,5", "sent as typed, not as 1");
    steps_until(&mut h, "validation", |h| h.query_by_label_contains("multiplier must be a positive number").is_some());
    assert!(h.get_by_label("Run fit").accesskit_node().is_disabled(), "Run is disabled while the multiplier is bad");
}

#[test]
fn dose_kind_shows_quantity() {
    let mut h = pasted(false, "dose");
    assert!(h.query_all_by_label("Swept quantity").next().is_none());
    h.get_by_label("Dose response").click();
    h.run_steps(3);
    assert!(h.query_all_by_label("Swept quantity").next().is_some(), "Dose response shows the swept-quantity select");
    let e = &problem(&h)["experiments"][0];
    assert_eq!((&e["kind"], &e["dose"]), (&Value::from("dose"), &Value::from("k1")), "the first boundary species or parameter by default: {e}");
    // the model line's link opens the editor
    h.get_by_label("Edit model").click();
    h.run_steps(3);
    assert!(h.get_by_label("Antimony model").is_focused(), "Edit model focuses the editor");
}

/// Two cells with `+/-` errors, the rest plain: the plain points take the weighting's sigma and the fit runs.
#[test]
fn partial_inline_errors_run() {
    let mut h = pasted(false, "partial");
    for r in ["S1 (uM) row 1", "S1 (uM) row 2"] {
        let v = h.get_by_label(r).value().unwrap();
        set_cell(&mut h, r, &format!("{v} +/- 0.05"));
    }
    let (_, sd) = observable(&h, "S1");
    assert!(sd[1].as_f64() == Some(0.05) && sd[0].is_null(), "{sd}");
    steps_until(&mut h, "validation", |h| h.query_by_label("Problem is valid.").is_some());
    run_fit(&mut h);
    assert!(recovered(&h), "recovers k1 = 0.5 and k2 = 0.2");
}

/// FMX level 0: one dataset shows no dataset list and no conditions line.
#[test]
fn one_dataset_no_list() {
    let h = pasted(false, "one");
    assert!(h.query_by_label_contains("Conditions:").is_none() && h.query_by_label("Data sets").is_none());
}

/// FMX level 1: a second dataset brings the list (tick = in the fit) and the conditions line.
#[test]
fn two_datasets_show_list_and_conditions() {
    let mut h = two(false, "two");
    assert!(h.query_by_label("Data sets").is_some());
    assert!(h.query_by_label("Conditions: same as the model").is_some());
    let second = problem(&h)["experiments"][1]["id"].as_str().unwrap().to_string();
    h.get_by_label(&format!("include {second}")).click();
    h.run_steps(3);
    assert_eq!(problem(&h)["experiments"].as_array().unwrap().len(), 1, "an unticked dataset is left out of the fit");
    h.get_by_label(&format!("include {second}")).click();
    h.get_by_label("Change…").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Change…").click();
    h.run_steps(3);
    h.get_by_label("+ add").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("+ add").click();
    h.run_steps(3);
    assert_eq!(problem(&h)["experiments"][1]["conditions"]["init([S1])"], 1.0, "{}", problem(&h));
    assert!(h.query_by_label("S1 1").is_some(), "the dataset row shows its difference");
}

/// FMX level 3: an unknown condition value becomes a fitted parameter; unticking restores the value.
#[test]
fn unknown_condition_adds_param() {
    let mut h = two(false, "unknown");
    h.get_by_label("Change…").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Change…").click();
    h.run_steps(3);
    h.get_by_label("+ add").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("+ add").click();
    h.run_steps(3);
    h.get_by_label("unknown, estimate it").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("unknown, estimate it").click();
    h.run_steps(3);
    let p = problem(&h);
    let pid = format!("{}_S1", p["experiments"][1]["id"].as_str().unwrap());
    assert_eq!(p["experiments"][1]["conditions"]["init([S1])"], pid.as_str(), "{p}");
    let par = p["parameters"].as_array().unwrap().iter().find(|x| x["id"] == pid.as_str()).unwrap_or_else(|| panic!("no {pid} in {p}"));
    assert_eq!((&par["fit"], &par["boundSource"]), (&Value::from(true), &Value::from("condition")));
    assert!(h.query_by_label(&pid).is_some(), "the parameter grid shows {pid}");
    h.get_by_label("unknown, estimate it").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("unknown, estimate it").click();
    h.run_steps(3);
    let p = problem(&h);
    assert!(p["parameters"].as_array().unwrap().iter().all(|x| x["id"] != pid.as_str()), "{p}");
    assert_eq!(p["experiments"][1]["conditions"]["init([S1])"], 1.0, "{p}");
    // ticked again, it fits: the second dataset's S1 starts at 10, as in the data
    h.get_by_label("unknown, estimate it").click();
    h.run_steps(3);
    steps_until(&mut h, "validation", |h| h.query_by_label("Problem is valid.").is_some());
    run_fit(&mut h);
    assert!(h.query_all_by_label("Converged").next().is_some() && h.query_all_by_label(&pid).count() == 4, "the fit lists {pid}: grid, fitted table, correlation row and column");
    assert!(h.query_all_by_label("10").next().is_some(), "recovers {pid} = 10");
}

/// Error share: after a fit on two datasets, each row shows its percent of the total error.
fn shares(light: bool) -> egui_kittest::SnapshotResults {
    let t = if light { "light" } else { "dark" };
    let mut h = two(light, "share");
    steps_until(&mut h, "validation", |h| h.query_by_label("Problem is valid.").is_some());
    run_fit(&mut h);
    h.get_by_label("Data").click();
    h.run_steps(3);
    let pct = h.query_all_by_label_contains("%").filter(|n| n.accesskit_node().role() == egui::accesskit::Role::Label).count();
    assert_eq!(pct, 2, "both dataset rows show their error share");
    away(&mut h);
    h.snapshot_options(&format!("calibration_datasets_{t}"), &SnapshotOptions::new().max_failed_pixels(400));
    h.take_snapshot_results()
}

#[test]
fn share_shown_after_fit() {
    let mut r = shares(false);
    r.extend(shares(true));
}

/// Unticking a dataset with an unknown condition only leaves it out: its condition parameter goes too, the problem stays valid.
#[test]
fn unticked_dataset_drops_its_unknown() {
    let mut h = two(false, "untick-unknown");
    h.get_by_label("Change…").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Change…").click();
    h.run_steps(3);
    h.get_by_label("+ add").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("+ add").click();
    h.run_steps(3);
    h.get_by_label("unknown, estimate it").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("unknown, estimate it").click();
    h.run_steps(3);
    let second = problem(&h)["experiments"][1]["id"].as_str().unwrap().to_string();
    h.get_by_label(&format!("include {second}")).scroll_to_me();
    h.run_steps(3);
    h.get_by_label(&format!("include {second}")).click();
    h.run_steps(3);
    let p = problem(&h);
    assert!(p["parameters"].as_array().unwrap().iter().all(|x| x["boundSource"] != "condition"), "{p}");
    steps_until(&mut h, "validation", |h| h.query_by_label("Problem is valid.").is_some());
}

/// One parameter as the problem sends it.
fn param(h: &Harness<'_, HwachaApp>, id: &str) -> Value {
    problem(h)["parameters"].as_array().unwrap().iter().find(|p| p["id"] == id).unwrap_or_else(|| panic!("no {id} in {}", problem(h))).clone()
}

/// `pasted`, with the suggested parameters in the grid.
fn with_params(tag: &str) -> Harness<'static, HwachaApp> {
    let mut h = pasted(false, tag);
    steps_until(&mut h, "suggested parameters", |h| h.query_by_label("k1 lower").is_some());
    h
}

/// Type into a field, then leave it (Enter): a bound takes effect when the field is left.
fn commit(h: &mut Harness<'_, HwachaApp>, label: &str, text: &str) {
    set_cell(h, label, text);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
}

/// Pick a row's scale in its Select (the popup's option is the last node with that label).
fn choose_scale(h: &mut Harness<'_, HwachaApp>, id: &str, scale: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, &format!("{id} scale")).click();
    h.run_steps(2);
    h.query_all_by_label(scale).last().unwrap().click();
    h.run_steps(3);
}

/// Bounds spanning 100x or more (lower > 0) give log10; less gives linear.
#[test]
fn auto_log10_when_span_100() {
    let mut h = with_params("autolog");
    // from a linear row: the suggested 0.003..30 is already log10
    commit(&mut h, "k1 lower", "1");
    assert_eq!(param(&h, "k1")["scale"], "lin");
    commit(&mut h, "k1 lower", "0.01");
    commit(&mut h, "k1 upper", "10");
    assert_eq!(param(&h, "k1")["scale"], "log10");
    commit(&mut h, "k1 lower", "1");
    assert_eq!(param(&h, "k1")["scale"], "lin");
}

#[test]
fn log10_reverts_with_message() {
    let mut h = with_params("logrevert");
    assert_eq!(param(&h, "k1")["scale"], "log10", "suggested 0.003..30 is log10");
    commit(&mut h, "k1 lower", "0");
    assert_eq!(param(&h, "k1")["scale"], "lin");
    assert!(h.query_by_label("lower bound must be above zero for log10, scale set to linear").is_some());
}

/// A start value typed outside its bounds moves to the nearest bound when the field is left.
#[test]
fn initial_clamped_into_bounds() {
    let mut h = with_params("clamp");
    set_cell(&mut h, "k1 start", "100");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(param(&h, "k1")["value"], 30.0);
    assert!(h.query_by_label("initial value of k1 moved into its bounds").is_some());
}

/// FMX's Particle Swarm, polished: the engine's hybrid with a pso global stage and an lm local one.
#[test]
fn pso_polish_sends_lm() {
    let mut h = with_params("pso");
    assert_eq!(problem(&h)["method"], "lm", "Levenberg-Marquardt is the default");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Optimizer").click();
    h.run_steps(2);
    h.get_by_label("Particle Swarm").click();
    h.run_steps(3);
    let p = problem(&h);
    assert_eq!((&p["method"], &p["options"]["global"], &p["options"]["local"]), (&Value::from("hybrid"), &Value::from("pso"), &Value::from("lm")), "{p}");
    h.get_by_label("Polish with Levenberg-Marquardt").click();
    h.run_steps(2);
    assert_eq!(problem(&h)["method"], "pso", "unpolished: the global method alone");
}

/// After a fit the start values are the fitted ones; Reset parameters brings back the values the fit started from.
#[test]
fn reset_restores_prefit() {
    let mut h = with_params("reset");
    steps_until(&mut h, "validation", |h| h.query_by_label("Problem is valid.").is_some());
    run_fit(&mut h);
    assert!((param(&h, "k1")["value"].as_f64().unwrap() - 0.5).abs() < 1e-4, "the fit's values become the start values: {}", param(&h, "k1"));
    h.get_by_label("Reset parameters").click();
    h.run_steps(3);
    assert_eq!((param(&h, "k1")["value"].as_f64(), param(&h, "k2")["value"].as_f64()), (Some(0.3), Some(0.1)));
}

/// A log10 scale chosen by hand survives typing a lower bound through "0" on the way to 0.01.
#[test]
fn log10_survives_typing_through_zero() {
    let mut h = with_params("through-zero");
    choose_scale(&mut h, "k1", "linear");
    choose_scale(&mut h, "k1", "log10");
    assert_eq!(param(&h, "k1")["scale"], "log10");
    set_cell(&mut h, "k1 lower", "0");
    h.get_by_label("k1 lower").type_text(".01");
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!((param(&h, "k1")["lower"].as_f64(), &param(&h, "k1")["scale"]), (Some(0.01), &Value::from("log10")));
    assert!(h.query_by_label("lower bound must be above zero for log10, scale set to linear").is_none());
}

/// Choosing log10 while the lower bound is 0 reverts to linear and says why.
#[test]
fn select_log10_with_zero_lower_reverts() {
    let mut h = with_params("select-log");
    choose_scale(&mut h, "k1", "linear");
    commit(&mut h, "k1 lower", "0");
    assert!(h.query_by_label("lower bound must be above zero for log10, scale set to linear").is_none(), "a linear row takes lower 0 quietly");
    choose_scale(&mut h, "k1", "log10");
    assert_eq!(param(&h, "k1")["scale"], "lin");
    assert!(h.query_by_label("lower bound must be above zero for log10, scale set to linear").is_some());
}

/// A converged fit with the suggested parameters.
fn fitted(tag: &str) -> Harness<'static, HwachaApp> {
    let mut h = with_params(tag);
    steps_until(&mut h, "validation", |h| h.query_by_label("Problem is valid.").is_some());
    run_fit(&mut h);
    h
}

/// The Results tab's report holds FMX's statistics.
#[test]
fn report_has_fmx_stats() {
    let h = fitted("report");
    let r = h.query_all_by_label_contains("SSR").find_map(|n| n.accesskit_node().value().filter(|l| l.contains("AICc"))).expect("the report");
    for k in ["SSR", "AICc", "R²", "converged", "RMSE", "iterations", "covariance in fit space", "k1 (log10)", "correlation"] { assert!(r.contains(k), "{k} is missing from the report:\n{r}"); }
    // relative weights: no measurement error is known, so no chi-square (the noise line says how sigma was scaled)
    assert!(!r.contains("chi"), "a relative fit has no chi-square line:\n{r}");
}

/// A profile draws each parameter's curve with the threshold line, and says whether it is identifiable.
#[test]
fn profile_view_shows_threshold() {
    let mut h = fitted("profile");
    h.get_by_label("Profile likelihood…").click();
    steps_until(&mut h, "the profile", |h| h.query_all_by_label_contains("k2: identifiable").next().is_some());
    assert!(h.query_all_by_label_contains("k1: identifiable").next().is_some());
    let v = h.get_by_label("Profile plot: k1").accesskit_node().value().expect("the profile plot's summary").to_string();
    assert!(v.contains("threshold"), "the threshold line is drawn: {v}");
    assert!(h.query_all_by_role_and_label(egui::accesskit::Role::CheckBox, "threshold").next().is_none(), "no legend entry over the curve");
}

/// Cancel stops a bootstrap and keeps the replicates done so far; Run works again.
#[test]
fn bootstrap_cancel_returns_idle() {
    let mut h = fitted("boot-cancel");
    h.get_by_label("Bootstrap…").click();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Replicates").click();
    h.run_steps(2);
    h.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::A]);
    h.key_press(egui::Key::Backspace);
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Replicates").type_text("100000");
    h.run_steps(3);
    h.get_by_label("Start bootstrap").click();
    h.run_steps(3);
    let done = |h: &Harness<'_, HwachaApp>| h.query_by_label_contains(" of 100000").and_then(|n| n.accesskit_node().value()?.split_whitespace().nth(1)?.parse::<u64>().ok()).unwrap_or(0);
    steps_until(&mut h, "some replicates", |h| done(h) >= 3);
    assert!(h.get_by_label("Run fit").accesskit_node().is_disabled(), "no fit while the bootstrap runs");
    h.get_by_label("Cancel statistics").click();
    steps_until(&mut h, "the cancelled bootstrap", |h| h.query_all_by_label_contains("k1: median").next().is_some());
    assert!(!h.get_by_label("Run fit").accesskit_node().is_disabled());
    assert!(h.query_all_by_label_contains("cancelled: only the part that finished is shown").next().is_some(), "says the result is partial");
    let v = h.get_by_label("Bootstrap histogram: k1").accesskit_node().value().expect("the histogram's summary").to_string();
    assert!(!v.starts_with("0 replicates"), "the histogram has bars: {v}");
}

/// The fit plot's y range (the shared plot helper keeps the range shown).
fn fit_view(h: &Harness<'_, HwachaApp>) -> [f64; 2] { h.ctx.data(|d| d.get_temp::<[f64; 2]>(egui::Id::unique("cal_fit_view"))).expect("the fit plot") }

/// A point's error bar counts in the autoscale: 1 ± 5 shows -4 to 6.
#[test]
fn error_bars_in_bounds() {
    let mut h = pasted(false, "errbar");
    set_cell(&mut h, "S2 (uM) row 0", "1 +/- 5");
    steps_until(&mut h, "suggested parameters and validation", |h| h.query_by_label("Problem is valid.").is_some());
    run_fit(&mut h);
    let [lo, hi] = fit_view(&h);
    assert!(lo <= -4.0 && hi >= 6.0, "y range {lo}..{hi}");
}

/// A legend click hides a series: it stays listed and the autoscale leaves it out.
#[test]
fn hidden_series_out_of_autoscale() {
    let mut h = fitted("hide");
    assert!(fit_view(&h)[1] >= 10.0, "S1 starts at 10");
    // the fit plot's legend entry (the residual plot has no legend)
    h.query_all_by_role_and_label(egui::accesskit::Role::CheckBox, "S1").min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).expect("S1 legend entry").click();
    h.run_steps(4);
    assert!(fit_view(&h)[1] < 10.0, "hidden S1 leaves the autoscale: {:?}", fit_view(&h));
    assert!(h.query_all_by_role_and_label(egui::accesskit::Role::CheckBox, "S1").count() == 1, "hidden S1 stays in the legend");
}

/// A dose response is drawn against its swept quantity: the model's dose curve over the data.
#[test]
fn dose_fit_plots_vs_dose() {
    let mut h = harness(false, "dose-plot");
    // steady state P = k*D: the data from k = 2
    h.state_mut().set_editor_text("model d()\n  D = 1;\n  J1: -> P; k*D;\n  J2: P -> ; P;\n  k = 1; P = 0;\nend\n");
    h.query_all_by_label("Calibrate").min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).unwrap().click();
    h.run_steps(4);
    h.get_by_label("Paste…").click();
    h.run_steps(3);
    h.query_all_by_label("Table").last().unwrap().click();
    h.run_steps(2);
    h.query_all_by_label("Table").last().unwrap().type_text("D,P\n1,2\n2,4\n4,8\n8,16\n");
    h.run_steps(2);
    h.get_by_label("Add as experiment").click();
    steps_until(&mut h, "parse and mapping", |h| h.query_by_label_contains("· 1 species").is_some());
    h.get_by_label("Dose response").click();
    h.run_steps(3);
    let e = &problem(&h)["experiments"][0];
    assert_eq!((&e["kind"], &e["dose"]), (&Value::from("dose"), &Value::from("D")), "{e}");
    assert!(problem(&h)["parameters"].as_array().unwrap().iter().all(|p| p["id"] != "D"), "the swept quantity is set by the data, not a parameter row");
    steps_until(&mut h, "validation", |h| h.query_by_label("Problem is valid.").is_some());
    run_fit(&mut h);
    let plot = h.get_by_label("Fit plot: value against D");
    let text = plot.accesskit_node().value().expect("the fit plot's summary");
    assert!(text.contains("model 200 points") && text.contains("data 4 points"), "{text}");
}

/// The fit plot takes the project's Graph options (fixed y axis, grid); the residual plot keeps its own y range.
#[test]
fn fit_plot_uses_graph_options() {
    let mut h = fitted("graph-options");
    let p = h.state_mut().project_mut().unwrap();
    (p.y_fixed, p.y_min, p.y_max, p.grid) = (true, -5.0, 70.0, false);
    h.run_steps(4);
    assert_eq!(fit_view(&h), [-5.0, 70.0], "the fit plot holds the project's y range");
    let res = h.ctx.data(|d| d.get_temp::<[f64; 2]>(egui::Id::unique("cal_res_view"))).expect("the residual plot");
    assert_ne!(res, [-5.0, 70.0], "residuals are not on the time course's y range");
    assert!(res[1] - res[0] < 1.0, "the residuals autoscale: {res:?}");
}

/// The report text on the Results tab.
fn report(h: &Harness<'_, HwachaApp>) -> String {
    h.query_all_by_label_contains("SSR").find_map(|n| n.accesskit_node().value().filter(|l| l.contains("AICc"))).expect("the report")
}

/// Typed data, the parameter grid with its scale column, and the fit come back with the project.
#[test]
fn calibration_survives_save_load() {
    let mut h = fitted("persist");
    choose_scale(&mut h, "k2", "log10");
    let (before, rep) = (problem(&h), report(&h));
    assert_eq!(param(&h, "k2")["scale"], "log10");
    let id = h.state_mut().project_mut().unwrap().id.clone();
    h.state_mut().close_project();
    h.run_steps(3);
    h.state_mut().settings_mut().last_project = Some(id);
    h.state_mut().save_settings();
    drop(h);

    let mut h = start(false, data_dir(false, "persist"));
    assert_eq!(problem(&h), before, "datasets, cells as typed, parameter rows and optimizer settings");
    h.query_all_by_label("Calibrate").min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).unwrap().click();
    h.run_steps(4);
    h.get_by_label("Results").click();
    h.run_steps(4);
    assert_eq!(report(&h), rep);
    assert!(h.query_by_label("Model changed since this fit").is_none(), "same model: the saved fit is current");
}

/// A calibration block written before every field existed opens with the defaults (ticked, time course, relative weighting).
#[test]
fn old_calibration_block_loads() {
    let dir = data_dir(false, "oldblock");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("projects")).unwrap();
    let cal = hwacha_engine::serde_json::json!({"exps": [{"id": "e1", "file": "old.csv", "cells": [["0", "10"], ["1", "8"]],
        "parsed": {"columns": ["time", "S1"], "timeColumn": "time", "columnInfo": [{"name": "time", "role": "time"}, {"name": "S1", "role": "measurement"}]},
        "map": [{"column": "time", "role": "time"}, {"column": "S1", "role": "measurement", "target": "S1"}]}],
        "params": [{"id": "k1", "value": "0.3", "lower": "0.01", "upper": "10"}]});
    let p = hwacha_engine::serde_json::json!({"id": "old", "name": "Old", "model": ANT, "calibration": cal});
    std::fs::write(dir.join("projects/old.json"), p.to_string()).unwrap();
    std::fs::write(dir.join("settings.json"), r#"{"last_project": "old"}"#).unwrap();
    let h = start(false, dir);
    let p = problem(&h);
    let e = &p["experiments"][0];
    assert_eq!((&e["kind"], &e["weighting"], &e["multiplier"]), (&"time".into(), &"mean".into(), &1.0.into()), "{p}");
    assert_eq!(e["observables"]["S1"]["values"], hwacha_engine::serde_json::json!([10.0, 8.0]), "{p}");
    assert_eq!((&p["parameters"][0]["fit"], &p["parameters"][0]["scale"], &p["method"]), (&true.into(), &"lin".into(), &"lm".into()), "{p}");
}

/// A project saved while a second fit runs keeps the first fit with the problem it ran on, not the new setup.
#[test]
fn save_mid_fit_keeps_consistent_pair() {
    let mut h = fitted("midfit");
    let rep = report(&h);
    assert!(rep.contains("k1 (log10)"), "{rep}");
    // a new setup (k1 linear) and a slow global fit
    choose_scale(&mut h, "k1", "linear");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Optimizer").click();
    h.run_steps(2);
    h.get_by_label("Particle Swarm").click();
    h.run_steps(3);
    commit(&mut h, "Max iterations", "100000");
    commit(&mut h, "Population size", "200");
    steps_until(&mut h, "validation", |h| h.query_by_label("Problem is valid.").is_some());
    for _ in 0..200 {
        if !h.get_by_label("Cancel fit").accesskit_node().is_disabled() { break; }
        h.get_by_label("Run fit").click();
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    h.run_steps(5);
    // saved while the fit runs (Cancel in the same frame only ends the engine thread)
    let id = h.state_mut().project_mut().unwrap().id.clone();
    h.get_by_label("Cancel fit").click();
    h.state_mut().close_project();
    h.run_steps(3);
    h.state_mut().settings_mut().last_project = Some(id);
    h.state_mut().save_settings();
    drop(h);

    let mut h = start(false, data_dir(false, "midfit"));
    assert_eq!(param(&h, "k1")["scale"], "lin", "the new setup is kept");
    h.query_all_by_label("Calibrate").min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).unwrap().click();
    h.run_steps(4);
    h.get_by_label("Results").click();
    h.run_steps(4);
    assert_eq!(report(&h), rep, "the shown fit reads with the problem it was fitted on");
}

// ---------------------------------------------------------------- fix-results: parameter panel, Results tab, plots

/// The accessible description of `label` (a disabled control's reason).
fn why(h: &Harness<'_, HwachaApp>, label: &str) -> String {
    h.get_by_label(label).accesskit_node().description().unwrap_or_default().to_string()
}

/// Open Bootstrap…, clear its Replicates field and type `n`.
fn replicates(h: &mut Harness<'_, HwachaApp>, n: &str) {
    if h.query_by_role_and_label(egui::accesskit::Role::TextInput, "Replicates").is_none() {
        h.get_by_label("Bootstrap…").click();
        h.run_steps(3);
    }
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Replicates").click();
    h.run_steps(2);
    h.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::A]);
    h.key_press(egui::Key::Backspace);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Replicates").type_text(n);
    h.run_steps(3);
}

/// A stale result's Apply would propose the old fit's model text: disabled, with the reason.
#[test]
fn apply_disabled_when_stale() {
    let mut h = fitted("apply-stale");
    assert!(!h.get_by_label("Apply to model…").accesskit_node().is_disabled());
    let text = format!("{}\n// edited\n", h.state().editor_text());
    h.state_mut().set_editor_text(&text);
    h.run_steps(3);
    assert!(h.get_by_label("Apply to model…").accesskit_node().is_disabled());
    assert_eq!(why(&h, "Apply to model…"), "Model changed since this fit: fit it again first");
}

/// Relative weighting (the default) has no Python script: the button says so instead of failing on click.
#[test]
fn python_export_disabled_with_reason() {
    let h = fitted("py-export");
    assert!(h.get_by_label("Export Python script").accesskit_node().is_disabled());
    assert_eq!(why(&h, "Export Python script"), "the Python script cannot express relative weighting");
}

/// The default optimizer's name shows in full at 1360x900.
#[test]
fn optimizer_label_not_truncated() {
    let h = with_params("optimizer-width");
    let w = h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Optimizer").rect().width();
    let st = h.ctx.global_style();
    let text = h.ctx.fonts_mut(|f| f.layout_no_wrap("Levenberg-Marquardt".into(), egui::FontId::proportional(14.0), egui::Color32::WHITE).size().x);
    let need = text + st.spacing.icon_spacing + st.spacing.icon_width + 2.0 * st.spacing.button_padding.x.round();
    assert!(w >= need, "Optimizer is {w} wide, its label needs {need}");
}

/// The amber note goes on the next edit of its row, not before (another row's edit leaves it).
#[test]
fn note_clears_on_row_edit() {
    let mut h = with_params("note-clear");
    let note = "lower bound must be above zero for log10, scale set to linear";
    commit(&mut h, "k1 lower", "0");
    assert!(h.query_by_label(note).is_some());
    set_cell(&mut h, "k2 start", "0.2");
    assert!(h.query_by_label(note).is_some(), "another row's edit keeps the note");
    set_cell(&mut h, "k1 start", "0.4");
    assert!(h.query_by_label(note).is_none(), "the row's next edit clears its note");
}

/// A bound field shows six significant characters ("0.0035") without cutting them.
#[test]
fn bound_field_fits_six_chars() {
    let mut h = with_params("bound-width");
    set_cell(&mut h, "k1 lower", "0.0035");
    let w = h.get_by_label("k1 lower").rect().width();
    let text = h.ctx.fonts_mut(|f| f.layout_no_wrap("0.0035".into(), egui::FontId::proportional(14.0), egui::Color32::WHITE).size().x);
    // TextInput's horizontal margin (control_padding_x / 2 each side) and a 1 pt caret
    assert!(w >= text + 15.0, "k1 lower is {w} wide, 0.0035 needs {}", text + 15.0);
}

/// Profile and Bootstrap say why they are disabled: a profile or bootstrap already running, or a stale fit.
#[test]
fn stats_buttons_say_why() {
    let mut h = fitted("stats-why");
    replicates(&mut h, "100000");
    h.get_by_label("Start bootstrap").click();
    h.run_steps(3);
    assert!(h.get_by_label("Profile likelihood…").accesskit_node().is_disabled());
    assert_eq!(why(&h, "Profile likelihood…"), "Wait for the profile or bootstrap, or cancel it");
    assert_eq!(why(&h, "Bootstrap…"), "Wait for the profile or bootstrap, or cancel it");
    h.get_by_label("Cancel statistics").click();
    steps_until(&mut h, "the cancelled bootstrap", |h| h.query_by_label("Cancel statistics").is_none());
    let text = format!("{}\n// edited\n", h.state().editor_text());
    h.state_mut().set_editor_text(&text);
    h.run_steps(3);
    assert_eq!(why(&h, "Bootstrap…"), "Model changed since this fit: fit it again first");
}

/// Replicates is a whole number: "1.5" does not start a bootstrap.
#[test]
fn bootstrap_replicates_whole_only() {
    let mut h = fitted("boot-whole");
    replicates(&mut h, "1.5");
    assert!(h.get_by_label("Start bootstrap").accesskit_node().is_disabled());
    replicates(&mut h, "2");
    assert!(!h.get_by_label("Start bootstrap").accesskit_node().is_disabled());
}

/// A finished bootstrap's histograms, dark theme.
#[test]
fn bootstrap_snapshot_dark() {
    let mut h = fitted("boot-snap");
    replicates(&mut h, "40");
    h.get_by_label("Start bootstrap").click();
    steps_until(&mut h, "the bootstrap", |h| h.query_all_by_label_contains("k2: median").next().is_some() && h.query_by_label("Cancel statistics").is_none());
    assert!(h.query_by_label("Bootstrap histogram: k1").is_some() && h.query_by_label("Bootstrap histogram: k2").is_some());
    away(&mut h);
    h.snapshot_options("calibration_bootstrap_dark", &SnapshotOptions::new().max_failed_pixels(400));
}

/// Imported +/- errors draw as error bars on the fit plot.
#[test]
fn error_bars_snapshot_dark() {
    let mut h = pasted(false, "errbar-snap");
    for (r, v) in [(1, "6.07 +/- 0.6"), (2, "3.68 +/- 0.6"), (3, "1.35 +/- 0.6")] { set_cell(&mut h, &format!("S1 (uM) row {r}"), v); }
    steps_until(&mut h, "suggested parameters and validation", |h| h.query_by_label("Problem is valid.").is_some());
    run_fit(&mut h);
    away(&mut h);
    h.snapshot_options("calibration_errorbars_dark", &SnapshotOptions::new().max_failed_pixels(400));
}

// ---------------------------------------------------------------- fix-data: Data tab fixes

/// The Calibrate tab open on the model, with `text` pasted as one dataset.
fn pasted_text(tag: &str, text: &str) -> Harness<'static, HwachaApp> {
    let mut h = harness(false, tag);
    h.state_mut().set_editor_text(ANT);
    h.query_all_by_label("Calibrate").min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).unwrap().click();
    h.run_steps(4);
    h.get_by_label("Paste…").click();
    h.run_steps(3);
    h.query_all_by_label("Table").last().unwrap().click();
    h.run_steps(2);
    h.query_all_by_label("Table").last().unwrap().type_text(text);
    h.run_steps(2);
    h.get_by_label("Add as experiment").click();
    h
}

/// Run's hover text contains `part`, read after hovering Run.
fn run_why(h: &mut Harness<'_, HwachaApp>, part: &str) -> bool {
    h.get_by_label("Run fit").hover();
    h.run_steps(30);
    h.query_by_label_contains(part).is_some()
}

/// A mapped column where no cell reads as a number still marks its cells and blocks Run.
#[test]
fn all_junk_mapped_column_blocks_run() {
    let mut h = pasted(false, "alljunk");
    steps_until(&mut h, "validation", |h| h.query_by_label("Problem is valid.").is_some());
    for i in 0..8 { set_cell(&mut h, &format!("S1 (uM) row {i}"), "x"); }
    assert!(h.get_by_label("Run fit").accesskit_node().is_disabled());
    assert!(run_why(&mut h, "row 1 column S1 (uM)"), "Run's hover names the first bad cell");
}

/// A run option that is not a number blocks Run and says which field.
#[test]
fn bad_option_blocks_run() {
    let mut h = with_params("badopt");
    steps_until(&mut h, "validation", |h| h.query_by_label("Problem is valid.").is_some());
    commit(&mut h, "Max iterations", "lots");
    assert!(h.get_by_label("Run fit").accesskit_node().is_disabled(), "Run waits for a numeric Max iterations");
    assert!(run_why(&mut h, "Max iterations must be a number"));
}

/// Dose response: a time column that is not the first column is labelled, not offered for mapping.
#[test]
fn dose_time_column_not_first_is_label() {
    let mut h = pasted_text("dose-time", "k1,time,S1\n0.1,0,1\n0.2,1,2\n0.4,2,3\n");
    steps_until(&mut h, "parse", |h| h.query_by_label("Dose response").is_some());
    h.get_by_label("Dose response").click();
    h.run_steps(3);
    assert_eq!(h.query_all_by_label("time").count(), 2, "the header and its muted label, no mapping select");
}

// Clear (still-reading tables, unknown-condition rows): unit test `clear_drops_parsing_and_condition_rows` in
// src/workspaces/calibration/data_tab.rs, since a click cannot be timed to land while a paste is still being read.

/// The Kind control has a label, like Experiment and Weighting.
#[test]
fn kind_has_label() {
    let h = pasted(false, "kind");
    assert!(h.query_by_label("Kind").is_some());
}

/// An unknown condition reads "S1 (fit)" in the dataset list and the conditions line; its quantity is locked.
#[test]
fn unknown_condition_reads_fit() {
    let mut h = two(false, "unknown-fit");
    for l in ["Change…", "+ add", "unknown, estimate it"] {
        h.get_by_label(l).scroll_to_me();
        h.run_steps(3);
        h.get_by_label(l).click();
        h.run_steps(3);
    }
    assert!(h.query_by_label("S1 (fit)").is_some(), "the dataset row");
    assert!(h.query_by_label("Conditions: S1 (fit)").is_some(), "the conditions line");
    assert!(h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Quantity").accesskit_node().is_disabled(), "the quantity is locked while unknown");
}

/// The problem summary line counts data sets, measurements, species, conditions and parameters to fit.
#[test]
fn problem_summary_line() {
    let mut h = with_params("summary");
    steps_until(&mut h, "summary", |h| h.query_by_label("1 data set · 16 measurements · 2 species · 0 conditions · 2 parameters to fit").is_some());
}

/// A fitted parameter that a dose response sweeps says it is not fitted.
#[test]
fn dose_swept_param_note() {
    let mut h = with_params("dose-note");
    h.get_by_label("Dose response").click();
    h.run_steps(3);
    let id = problem(&h)["experiments"][0]["id"].as_str().unwrap().to_string();
    assert!(h.query_by_label(&format!("k1 is the swept quantity of {id}; it is not fitted")).is_some());
}

/// A model edit reaches the parameter rows that still read as suggested; a typed value and the ticks stay. Values are not
/// rounded: a parameter that is not fitted keeps every digit in the fitted model.
#[test]
fn rows_follow_the_model() {
    let mut h = pasted(false, "follow");
    let model = |k3: &str| ANT.replace("k2 = 0.1;", &format!("k2 = 0.1; k3 = {k3}; k4 = 1.23456789;"));
    h.state_mut().set_editor_text(&model("0.25"));
    steps_until(&mut h, "k3 in the table", |h| h.query_by_label("k3 start").is_some());
    commit(&mut h, "k2 start", "0.15");
    for k in ["fit k3", "fit k4"] {
        h.get_by_label(k).scroll_to_me();
        h.run_steps(5);
        h.get_by_label(k).click();
        h.run_steps(3);
    }
    h.state_mut().set_editor_text(&model("0.000123456"));
    steps_until(&mut h, "k3 from the edited model", |h| param(h, "k3")["value"] == 0.000123456);
    assert_eq!((&param(&h, "k3")["fit"], &param(&h, "k2")["value"]), (&Value::from(false), &Value::from(0.15)));
    assert_eq!(param(&h, "k4")["value"], 1.23456789);
    run_fit(&mut h);
    h.get_by_label("Apply to model…").click();
    h.run_steps(5);
    h.get_by_label("Apply to model").click();
    h.run_steps(5);
    let text = h.state().editor_text().to_string();
    assert!(text.contains("k3 = 0.000123456;") && text.contains("k4 = 1.23456789;") && !text.contains("k1 = 0.3;"), "{text}");
    // a parameter that left the model leaves the table
    h.state_mut().set_editor_text(ANT);
    steps_until(&mut h, "k3 gone", |h| h.query_by_label("k3 start").is_none());
}
