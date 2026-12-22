//! Headless UI tests: the real window, the real engine, rendered with wgpu.
//! Snapshots: `UPDATE_SNAPSHOTS=true cargo test --test ui` rewrites tests/snapshots/*.png.
//! Snapshots can be checked and rewritten on macOS and Windows: Windows renders them on the CPU (WARP, through DirectX 12),
//! within the tolerance below. If the test process crashes there (STATUS_ACCESS_VIOLATION), set `WGPU_BACKEND=dx12` so
//! that no vulkan or gl driver is loaded, and for a crash that comes and goes add `-- --test-threads=1` (emilk/egui#8772).
use egui_kittest::{Harness, SnapshotOptions, kittest::Queryable};
use hwacha::project::{DarkTheme, LightTheme};
use hwacha::{HwachaApp, ModelStatus, Tab, Task};

fn data_dir(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("hwacha-ui-{tag}-{}", std::process::id()))
}

fn harness(tag: &str, light: bool) -> Harness<'static, HwachaApp> {
    let dir = data_dir(tag);
    let _ = std::fs::remove_dir_all(&dir);
    let ctx = egui::Context::default();
    let mut app = HwachaApp::new(ctx, Some(dir));
    app.set_light(light);
    Harness::builder().with_size(egui::vec2(1360.0, 860.0)).with_pixels_per_point(1.0)
        .build_ui_state(|ui, app: &mut HwachaApp| app.show(ui), app)
}

// The application's background jobs and toast renderer must use the same context.
fn notification_harness(tag: &str) -> Harness<'static, HwachaApp> {
    let mut h = harness(tag, false);
    *h.state_mut() = HwachaApp::new(h.ctx.clone(), Some(data_dir(tag)));
    h
}

/// Step frames until no load or run is in flight (engine work happens on threads).
fn settle(h: &mut Harness<'_, HwachaApp>) {
    for _ in 0..600 {
        h.step();
        if !h.state_mut().is_busy() { break; }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    h.run_steps(4);
    assert!(!h.state_mut().is_busy(), "engine work did not finish");
}

#[test]
fn time_course_matches_closed_form() {
    let mut h = harness("decay", false);
    settle(&mut h);
    // A -> B at rate k*A: A(t) = A0 exp(-k t)
    h.state_mut().set_editor_text("A -> B; k*A\nk = 0.5\nA = 10\nB = 0\n");
    settle(&mut h);
    assert_eq!(h.state().status(), &ModelStatus::Loaded);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    assert_eq!(h.state().run_error(), None);
    let series = h.state().plotted();
    let a = series.iter().find(|s| s.name == "A").expect("A is plotted");
    assert_eq!(a.points.len(), 200);
    for p in &a.points {
        let exact = 10.0 * (-0.5 * p[0]).exp();
        assert!((p[1] - exact).abs() < 1e-4 * 10.0, "A({}) = {} vs {exact}", p[0], p[1]);
    }
    let b = series.iter().find(|s| s.name == "B").unwrap();
    let last = b.points.last().unwrap();
    assert!((last[1] - 10.0 * (1.0 - (-0.5 * last[0]).exp())).abs() < 1e-3);
}

#[test]
fn example_runs_and_steady_state() {
    let mut h = notification_harness("example");
    settle(&mut h);
    let original = h.state().editor_text().to_owned();
    let hint = "Example loaded.";
    h.get_by_label("File").click();
    h.run_steps(3);
    h.get_by_label("Examples").hover();
    h.run_steps(4);
    h.get_by_label("Two Tank Model").click();
    settle(&mut h);
    assert_ne!(h.state().editor_text(), original);
    assert!(h.query_by_label_contains(hint).is_some());
    assert!(h.query_by_label_contains("It replaced this project's model.").is_none());
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    settle(&mut h);
    assert_eq!(h.state().editor_text(), original);
    assert!(h.query_by_label_contains(hint).is_none());
    h.state_mut().load_example("Simple Three Step Pathway");
    settle(&mut h);
    assert!(h.query_by_label_contains(hint).is_some());
    h.event(egui::Event::Text(" ".into()));
    settle(&mut h);
    assert!(h.query_by_label_contains(hint).is_none());
    h.state_mut().load_example("Simple Three Step Pathway");
    settle(&mut h);
    assert!(h.query_by_label_contains(hint).is_some());
    h.state_mut().load_example("Simple Three Step Pathway");
    settle(&mut h);
    assert!(h.query_by_label_contains(hint).is_none());
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    assert!(!h.state().plotted().is_empty(), "{:?}", h.state().run_error());
    h.state_mut().run_task(Task::Steady);
    settle(&mut h);
    let ss = h.state().steady_state().expect("steady state");
    assert!(ss.value.abs() < 1e-6, "residual {}", ss.value);
}

#[test]
fn two_tank_defaults_are_checked_and_displayed() {
    use egui::accesskit::{Role, Toggled};
    use egui_kittest::kittest::{NodeT, by};

    let mut h = harness("two-tank", false);
    settle(&mut h);
    h.state_mut().load_example("Two Tank Model");
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    assert_eq!(h.state().run_error(), None);
    assert_eq!(h.state().plotted().into_iter().map(|s| s.name).collect::<Vec<_>>(), ["h1", "h2"]);

    h.state_mut().show_tab(Tab::Text);
    h.run_steps(4);
    for id in ["h1", "h2"] {
        let check = h.get_by_role_and_label(Role::CheckBox, id);
        assert_eq!(check.accesskit_node().toggled(), Some(Toggled::True));
        assert!(h.query(by().role(Role::Label).value(id)).is_some(), "missing Text View column {id}");
    }
    assert_eq!(h.get_by_role_and_label(Role::CheckBox, "Q1").accesskit_node().toggled(), Some(Toggled::False));

    h.state_mut().project_mut().unwrap().selection = vec!["h2".into()];
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    assert_eq!(h.state().plotted().into_iter().map(|s| s.name).collect::<Vec<_>>(), ["h2"]);
    assert_eq!(h.state_mut().project_mut().unwrap().selection, ["h2"]);
}

#[test]
fn simulate_after_edit_uses_the_new_models_defaults() {
    let mut h = harness("defaults-after-edit", false);
    settle(&mut h);
    h.state_mut().set_editor_text("J1: $X -> S; k*X\nX = 1\nS = 0\nk = 2");
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    assert_eq!(h.state().plotted().into_iter().map(|s| s.name).collect::<Vec<_>>(), ["S"]);

    h.state_mut().set_editor_text("J1: $X -> P; k*X\nX = 1\nP = 0\nk = 2\nz' = k - z\nz = 0");
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    assert_eq!(h.state().run_error(), None);
    assert_eq!(h.state().plotted().into_iter().map(|s| s.name).collect::<Vec<_>>(), ["P", "z"]);
}

fn snapshot(light: bool, (dark_theme, light_theme): (DarkTheme, LightTheme), name: &str) {
    let mut h = harness(name, light);
    let settings = h.state_mut().settings_mut();
    (settings.dark_theme, settings.light_theme) = (dark_theme, light_theme);
    settle(&mut h);
    h.state_mut().load_example("Jana Wolf Glycolytic Model");
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    h.state_mut().hide_run_time();
    h.run_steps(6);
    h.snapshot_options(name, &SnapshotOptions::new().max_failed_pixels(400));
}

#[test]
fn main_window_dark() { snapshot(false, Default::default(), "main_dark"); }

#[test]
fn main_window_light() { snapshot(true, Default::default(), "main_light"); }

#[test]
fn main_charcoal() { snapshot(false, (DarkTheme::Charcoal, LightTheme::Frost), "main_charcoal"); }

#[test]
fn main_paper() { snapshot(true, (DarkTheme::Slate, LightTheme::Paper), "main_paper"); }

#[test]
fn preferences_switch_themes_without_restart() {
    use elegance::Theme;
    use hwacha::workspaces::{plot_dark, plot_palette};

    let mut h = harness("theme-prefs", false);
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    let check = |h: &Harness<'_, HwachaApp>, expected: Theme| {
        let actual = Theme::current(&h.ctx).palette;
        assert_eq!(actual.bg, expected.palette.bg);
        assert_eq!(actual.focus, expected.palette.focus);
        assert_eq!(plot_dark(&h.ctx), expected.palette.is_dark);
        assert_eq!(plot_palette(&h.ctx).0, actual);
        assert!(h.query_by_label("Export PDF").is_some());
    };
    check(&h, Theme::slate());
    h.get_by_label("Preferences").click();
    h.run_steps(20);
    h.get_by_label("Charcoal").click();
    h.run_steps(3);
    check(&h, Theme::charcoal());
    h.get_by_label("Paper").click();
    h.run_steps(3);
    check(&h, Theme::charcoal());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);

    h.state_mut().settings_mut().plot_bg = Some([255; 3]);
    h.step();
    let (plot, dark) = plot_palette(&h.ctx);
    assert!(!dark);
    assert_eq!(plot.card, egui::Color32::WHITE);
    assert_eq!(plot.text, Theme::paper().palette.text);
    h.state_mut().settings_mut().plot_bg = None;

    h.get_by_label("Light theme").click();
    h.run_steps(3);
    check(&h, Theme::paper());
    let mut restarted = HwachaApp::new(egui::Context::default(), Some(data_dir("theme-prefs")));
    let persisted = restarted.settings_mut();
    assert_eq!((persisted.light, persisted.dark_theme, persisted.light_theme), (true, DarkTheme::Charcoal, LightTheme::Paper));
    h.get_by_label("Preferences").click();
    h.run_steps(20);
    h.get_by_label("Frost").click();
    h.run_steps(3);
    check(&h, Theme::frost());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    h.get_by_label("View").click();
    h.run_steps(3);
    h.get_by_label("Light Theme").click();
    h.run_steps(3);
    check(&h, Theme::charcoal());
}

#[test]
fn steady_state_tab_dark() {
    let mut h = harness("ss", false);
    settle(&mut h);
    h.state_mut().load_example("Simple Three Step Pathway");
    settle(&mut h);
    h.state_mut().run_task(Task::Steady);
    settle(&mut h);
    h.state_mut().hide_run_time();
    h.run_steps(6);
    h.snapshot_options("steady_dark", &SnapshotOptions::new().max_failed_pixels(400));
}

fn scan_example(tag: &str) -> Harness<'static, HwachaApp> {
    let mut h = harness(tag, true);
    settle(&mut h);
    h.state_mut().load_example("Simple Three Step Pathway");
    settle(&mut h);
    h.state_mut().run_task(Task::Scan);
    settle(&mut h);
    assert_eq!(h.state().run_error(), None);
    h
}

#[test]
fn parameter_scan_solid_lines_and_selection() {
    let mut h = scan_example("scan-series");
    // default scan: first parameter, 5 values -> 5 curves per plotted species
    assert_eq!(h.state().plotted().len() % 5, 0);
    // every variable on the chosen gradient (#44): first scan value at its start, last at its end; curves are solid by default
    let rgb = |x: u32| Some(egui::Color32::from_rgb((x >> 16) as u8, (x >> 8) as u8, x as u8));
    let g = hwacha::workspaces::SCAN_GRADIENTS;
    for k in [0, g.len() - 1] {
        h.state_mut().project_mut().unwrap().scan_colors = k;
        let s = h.state().plotted();
        let per = s.len() / 5;
        let tab = g[k].1;
        assert!(s.iter().all(|s| s.dash == 0));
        for v in 0..per {
            assert_eq!((s[v].rgb, s[4 * per + v].rgb), (rgb(tab[0]), rgb(tab[tab.len() - 1])), "{}", s[v].name);
        }
    }
    h.state_mut().project_mut().unwrap().scan_colors = 0;
    // the Y Axis checkboxes pick what the scan plot shows (#44)
    let first = h.state().plotted()[0].name.rsplit_once("] ").unwrap().1.to_string();
    let all = h.state().plotted().len();
    h.state_mut().project_mut().unwrap().selection = vec![first.clone()];
    let s = h.state().plotted();
    assert!(s.len() == 5 && s.len() < all && s.iter().all(|s| s.name.ends_with(&format!("] {first}"))), "{:?}", s.iter().map(|s| &s.name).collect::<Vec<_>>());
}

#[test]
fn parameter_scan_light() {
    let mut h = scan_example("scan");
    h.state_mut().show_tab(Tab::Plot);
    h.state_mut().hide_run_time();
    h.run_steps(6);
    h.snapshot_options("scan_light", &SnapshotOptions::new().max_failed_pixels(400));
}

#[test]
fn scan_stop() {
    let mut h = harness("ssa", false);
    settle(&mut h);
    h.state_mut().set_editor_text("A -> B; k*A\nk = 0.5\nA = 100\nB = 0\n");
    settle(&mut h);
    // Gillespie is the Stochastic tab's now (tests/stochastic.rs); the Time Course panel has no checkbox for it (#3)
    assert!(h.query_by_label("Stochastic (Gillespie)").is_none());

    // a long scan, stopped right away: partial result or the engine's cancel message, never a hang
    let p = h.state_mut().project_mut().unwrap();
    (p.scan.use_list, p.scan.list, p.scan.parameter) = (true, (1..=1000).map(|i| format!("{} ", i as f64 / 100.0)).collect(), "k".into());
    h.state_mut().run_task(Task::Scan);
    h.step();
    h.state_mut().stop();
    settle(&mut h);
    let curves = h.state().plotted().len();
    assert!(curves < 2 * 1000 || h.state().run_error().is_some(), "scan was not stopped ({curves} curves)");
}

#[test]
fn model_error_shown_with_line() {
    let mut h = harness("err", false);
    settle(&mut h);
    h.get_by_label("Show sliders").click();
    h.run_steps(2);
    h.get_by_label("Add slider").click();
    h.run_steps(2);
    let good = h.state().editor_text().to_string();
    h.state_mut().set_editor_text("A -> B; k*A\nk = 0.5\nA = = 10\n");
    settle(&mut h);
    let ModelStatus::Error(e) = h.state().status().clone() else { panic!("expected a model error") };
    assert!(e.contains("(3:"), "engine message names line 3: {e}");
    h.run_steps(4);
    h.snapshot_options("model_error_dark", &SnapshotOptions::new().max_failed_pixels(400));
    // the last good model's variables are not offered as this model's; its sliders are off and come back on recovery
    assert!(h.query_by_label("Fix the model error to choose variables.").is_some() && h.query_by_role_and_label(egui::accesskit::Role::CheckBox, "Floating Species").is_none());
    assert!(h.query_by_label_contains("Sliders of the last model that loaded").is_some());
    h.state_mut().set_editor_text(&good);
    settle(&mut h);
    assert!(h.query_by_role_and_label(egui::accesskit::Role::CheckBox, "Floating Species").is_some() && h.query_by_label_contains("Sliders of the last model").is_none());
}

#[test]
fn start_screen_light() {
    let mut h = harness("start", true);
    settle(&mut h);
    h.state_mut().close_project();
    h.run_steps(6);
    h.snapshot_options("start_light", &SnapshotOptions::new().max_failed_pixels(400));
}

#[test]
fn exports_write_real_files() {
    let mut h = notification_harness("export");
    settle(&mut h);
    h.state_mut().load_example("Simple Three Step Pathway");
    settle(&mut h);
    let dir = std::env::temp_dir().join(format!("hwacha-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (kind, file) in [("sbml", "m.xml"), ("sedml", "m.sedml"), ("omex", "m.omex"), ("python", "m.py")] {
        h.state_mut().export(kind, dir.join(file));
    }
    settle(&mut h);
    assert!(h.query_by_label("Saved").is_none());
    let sbml = std::fs::read_to_string(dir.join("m.xml")).unwrap();
    let mut rr = hwacha_engine::RoadRunner::new();
    rr.load_sbml(&sbml, None).expect("exported SBML reloads in the engine");
    assert_eq!(rr.floating_ids(), vec!["S1", "S2"]);
    let sedml = std::fs::read_to_string(dir.join("m.sedml")).unwrap();
    assert!(sedml.contains("<sedML") && sedml.contains("outputEndTime=\"20.0\""), "{sedml}");
    let omex = std::fs::read(dir.join("m.omex")).unwrap();
    assert!(omex.starts_with(b"PK\x03\x04"), "a zip");
    assert_eq!(omex.windows(4).filter(|w| w == b"PK\x01\x02").count(), 3, "3 central-directory entries");
    let py = std::fs::read_to_string(dir.join("m.py")).unwrap();
    assert!(py.contains("te.loada(model)") && py.contains("r.simulate("), "{py}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn deterministic_stop_abandons_the_run() {
    let mut h = notification_harness("abandon");
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    h.state_mut().stop();
    settle(&mut h);
    assert!(h.state().plotted().is_empty(), "an abandoned run's result is discarded");
    h.get_by_role_and_label(egui::accesskit::Role::Status, "Run abandoned");
}

/// #7: picking an example loads it and runs nothing; #26: no tab is left showing the previous model's result.
#[test]
fn example_select_loads_without_simulating() {
    let mut h = harness("noauto", false);
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    assert!(!h.state().plotted().is_empty());
    h.state_mut().load_example("Simple Three Step Pathway");
    settle(&mut h);
    assert_eq!(h.state().status(), &ModelStatus::Loaded);
    assert!(h.state().plotted().is_empty(), "the old model's plot is still shown");
    assert!(h.state().steady_state().is_none());
}

/// #26 with the auto-simulate preference on: the panel in use runs, and its result tab is the one in view.
#[test]
fn auto_simulate_runs_the_panel_in_use() {
    let mut h = harness("auto", false);
    settle(&mut h);
    h.state_mut().settings_mut().auto_simulate = true;
    h.state_mut().set_task(Task::Steady);
    h.state_mut().show_tab(Tab::Plot);
    h.state_mut().load_example("Simple Three Step Pathway");
    settle(&mut h);
    assert!(h.state().steady_state().is_some(), "steady panel in use, steady state not computed");
    assert!(h.state().plotted().is_empty(), "a time course ran behind the steady-state panel");
    assert!(h.state().shows(Tab::Steady));
}

/// #15: the editor font size is kept across restarts.
#[test]
fn editor_font_persists() {
    let dir = std::env::temp_dir().join(format!("hwacha-ui-font-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut a = HwachaApp::new(egui::Context::default(), Some(dir.clone()));
    assert_eq!(a.settings_mut().editor_font, 13.0);
    a.settings_mut().editor_font = 18.0;
    a.save_settings();
    drop(a);
    let mut b = HwachaApp::new(egui::Context::default(), Some(dir.clone()));
    assert_eq!(b.settings_mut().editor_font, 18.0);
    assert!(!b.settings_mut().auto_simulate);
    std::fs::remove_dir_all(dir).unwrap();
}

/// #9: Reset re-runs from the model's initial conditions when runs otherwise continue.
#[test]
fn reset_button_restarts_from_initial_conditions() {
    let mut h = harness("reset", false);
    settle(&mut h);
    h.state_mut().set_editor_text("A -> B; k*A\nk = 0.5\nA = 10\nB = 0\n");
    settle(&mut h);
    h.state_mut().project_mut().unwrap().time_course.reset = false;
    let a0 = |h: &Harness<'_, HwachaApp>| h.state().plotted().iter().find(|s| s.name == "A").unwrap().points[0][1];
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    assert!(a0(&h) < 1.0, "without reset the second run continues: A(0) = {}", a0(&h));
    h.get_by_label("Reset").click();
    settle(&mut h);
    assert_eq!(a0(&h), 10.0);
    assert!(!h.state_mut().project_mut().unwrap().time_course.reset, "Reset does not tick Always reset");
}

#[test]
fn history_restores_slider_values_and_repeats_the_ode_run() {
    let mut h = harness("history-slider", false);
    settle(&mut h);
    h.state_mut().set_editor_text("A -> B; k*A\nk = 0.5\nA = 10\nB = 0\n");
    settle(&mut h);
    h.get_by_label("Show sliders").click();
    h.run_steps(4);
    h.get_by_label("Add slider").click();
    h.run_steps(2);
    let set_slider = |h: &mut Harness<'_, HwachaApp>, text: &str| {
        h.get_by_label("k value").focus();
        h.run_steps(2);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.get_by_label("k value").type_text(text);
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        // A slider-triggered job keeps the Simulate button in place while it runs.
        h.get_by_label("Simulate");
        assert!(h.query_by_label("Stop").is_none());
        settle(h);
    };
    let points = |h: &Harness<'_, HwachaApp>| h.state().plotted().into_iter().find(|s| s.name == "A").unwrap().points;
    h.state_mut().project_mut().unwrap().time_course.end = 13.0;
    set_slider(&mut h, "0.7");
    let original = points(&h);
    let summary = h.state_mut().project_mut().unwrap().history[0].summary();
    assert!(summary.contains("0-13"));

    h.state_mut().project_mut().unwrap().time_course.end = 6.0;
    set_slider(&mut h, "1.1");
    assert_ne!(points(&h), original);
    h.get_by_label("History").click();
    h.run_steps(4);
    h.get_by_label_contains(&summary).click();
    settle(&mut h);
    assert!(h.state().shows(Tab::Plot));
    assert_eq!(points(&h), original);
    let p = h.state_mut().project_mut().unwrap();
    assert_eq!(p.sliders.iter().find(|s| s.name == "k").unwrap().value, 0.7);
    assert_eq!(p.time_course.end, 13.0);
    h.get_by_label("Simulate").click();
    settle(&mut h);
    assert_eq!(points(&h), original);
}

#[test]
fn history_replays_a_continued_ode_run() {
    let mut h = harness("history-continued", false);
    settle(&mut h);
    h.state_mut().set_editor_text("A -> B; k*A\nk = 0.5\nA = 10\nB = 0\n");
    settle(&mut h);
    h.get_by_label("Simulate").click();
    settle(&mut h);
    let p = h.state_mut().project_mut().unwrap();
    p.time_course.reset = false;
    p.time_course.end = 17.0;
    h.get_by_label("Simulate").click();
    settle(&mut h);
    let points = |h: &Harness<'_, HwachaApp>| h.state().plotted().into_iter().find(|s| s.name == "A").unwrap().points;
    let original = points(&h);
    assert!(original[0][1] < 1.0);
    h.get_by_label("Simulate").click();
    settle(&mut h);
    assert_ne!(points(&h), original);
    h.get_by_label("History").click();
    h.run_steps(4);
    h.query_all_by_label_contains("Time Course, ODE, 0-17").last().unwrap().click();
    settle(&mut h);
    h.get_by_label("Simulate").click();
    settle(&mut h);
    assert_eq!(points(&h), original);
}

#[test]
fn history_restores_scan_and_steady_state_results() {
    let mut h = harness("history-scan-steady", false);
    settle(&mut h);
    h.state_mut().set_editor_text("A -> B; k*A\nB -> A; kr*B\nk = 0.5\nkr = 0.2\nA = 10\nB = 0\n");
    settle(&mut h);
    h.get_by_label("Show sliders").click();
    h.run_steps(2);
    h.get_by_label("Add slider").click();
    let p = h.state_mut().project_mut().unwrap();
    p.scan.parameter = "k".into();
    p.scan.use_list = true;
    p.scan.list = "0.2, 0.8".into();
    h.state_mut().run_task(Task::Scan);
    settle(&mut h);
    let scan_points = |h: &Harness<'_, HwachaApp>| {
        h.state().plotted().into_iter().map(|s| s.points).collect::<Vec<_>>()
    };
    let scan = scan_points(&h);
    assert!(!scan.is_empty());

    h.state_mut().run_task(Task::Steady);
    settle(&mut h);
    let steady = h.state().steady_state().unwrap().concentrations[0].value;
    let p = h.state_mut().project_mut().unwrap();
    p.scan.list = "1.1, 1.4".into();
    p.sliders.iter_mut().find(|s| s.name == "k").unwrap().value = 1.3;
    h.state_mut().run_task(Task::Steady);
    settle(&mut h);
    assert_ne!(h.state().steady_state().unwrap().concentrations[0].value, steady);

    h.get_by_label("History").click();
    h.run_steps(4);
    h.query_all_by_label_contains("Steady State, ODE").last().unwrap().click();
    settle(&mut h);
    assert!(h.state().shows(Tab::Steady));
    assert!(h.query_by_label("Compute").is_some());
    assert_eq!(h.state().steady_state().unwrap().concentrations[0].value, steady);

    h.get_by_label("History").click();
    h.run_steps(4);
    h.get_by_label_contains("Parameter Scan, ODE").click();
    settle(&mut h);
    assert!(h.state().shows(Tab::Plot));
    assert_eq!(scan_points(&h), scan);
    assert_eq!(h.state_mut().project_mut().unwrap().scan.list, "0.2, 0.8");
    h.get_by_label("Run Scan").click();
    settle(&mut h);
    assert_eq!(scan_points(&h), scan);
}

/// #10: the slider panel starts closed, and the user picks which parameters have a slider.
#[test]
fn sliders_closed_by_default_and_chosen() {
    let mut h = harness("sliders", false);
    settle(&mut h);
    h.state_mut().set_editor_text("A -> B; k*A + j\nk = 0.5\nj = 0\nA = 10\nB = 0\n");
    settle(&mut h);
    let sliders = |h: &mut Harness<'_, HwachaApp>| h.state_mut().project_mut().unwrap().sliders.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
    assert!(sliders(&mut h).is_empty());
    assert!(h.query_by_label("Copy Slider Values to Model").is_none(), "closed by default");
    h.get_by_label("Show sliders").click();
    h.run_steps(2);
    h.get_by_label("Add slider").click();
    h.run_steps(2);
    assert_eq!(sliders(&mut h), ["k"]);
    h.get_by_label("Add All").click();
    h.run_steps(2);
    assert_eq!(sliders(&mut h), ["k", "j", "init([A])", "init([B])"]);
    h.get_by_label("Remove k slider").click();
    h.run_steps(2);
    assert_eq!(sliders(&mut h), ["j", "init([A])", "init([B])"]);
    h.state_mut().set_editor_text("A -> B; k*A + j\nk = 0.5\nj = 0\nA = 9\nB = 0\n");
    settle(&mut h);
    assert_eq!(sliders(&mut h), ["j", "init([A])", "init([B])"], "reload preserves the chosen sliders");
    // #40: one button removes them all, and they stay off on reload
    h.get_by_label("Remove All").click();
    settle(&mut h);
    assert!(sliders(&mut h).is_empty());
    h.state_mut().set_editor_text("A -> B; k*A + j\nk = 0.5\nj = 0\nA = 9\nB = 0\n");
    settle(&mut h);
    assert!(sliders(&mut h).is_empty(), "removed sliders stay removed");
    h.get_by_label("Hide sliders").click();
    h.run_steps(2);
    assert!(h.query_by_label("Copy Slider Values to Model").is_none());
}

/// #27: line width and per-series colour, kept with the project; the default line is not hairline thin.
#[test]
fn plot_style_width_and_colour() {
    let mut h = harness("style", false);
    settle(&mut h);
    h.state_mut().set_editor_text("A -> B; k*A\nk = 0.5\nA = 10\nB = 0\n");
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    assert!(h.state().plotted().iter().all(|s| s.width >= 2.0 && s.rgb.is_none()));
    h.get_by_label("Graph options").click();
    h.run_steps(2);
    h.get_by_label("Lines").click();
    h.run_steps(2);
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Slider, "All lines").is_some());
    let inputs = |h: &Harness<'_, HwachaApp>| h.query_all_by_role(egui::accesskit::Role::TextInput).count();
    let before = inputs(&h);
    h.get_by_role_and_label(egui::accesskit::Role::ColorWell, "B").click();
    h.run_steps(3);
    assert_eq!(inputs(&h), before + 1, "the picker's hex box is open");
    h.state_mut().hide_run_time();
    h.run_steps(4);
    h.snapshot_options("plot_style_dark", &SnapshotOptions::new().max_failed_pixels(400));
    let p = h.state_mut().project_mut().unwrap();
    p.line_width = 4.0;
    p.colors.insert("B".into(), [255, 0, 0]);
    let s = h.state().plotted();
    let b = s.iter().find(|s| s.name == "B").unwrap();
    assert_eq!((b.width, b.rgb), (4.0, Some(egui::Color32::from_rgb(255, 0, 0))));
    assert!(s.iter().find(|s| s.name == "A").unwrap().rgb.is_none());
}

/// #28, #12, #17: the Y Axis check boxes drive the plot without pressing Simulate again.
#[test]
fn checkboxes_drive_the_plot() {
    let mut h = harness("select", false);
    settle(&mut h);
    h.state_mut().set_editor_text("Xa -> Xb; k*Xa\nk = 0.5\nXa = 10\nXb = 0\n");
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    use egui::accesskit::Role;
    use egui_kittest::kittest::by;
    let names = |h: &Harness<'_, HwachaApp>| h.state().plotted().into_iter().map(|s| s.name).collect::<Vec<_>>();
    // the panel check box comes first; the plot legend entries are check boxes too
    let tick = |h: &mut Harness<'_, HwachaApp>, v: &str| { h.query_all_by_role_and_label(Role::CheckBox, v).next().unwrap().click(); settle(h); };
    // the Show option, not the group check box of the same name
    let show = |h: &mut Harness<'_, HwachaApp>, group: &str| {
        h.get_by_role_and_label(Role::ComboBox, "Show").click();
        h.run_steps(2);
        h.get(by().label(group).predicate(|n| n.role() != Role::CheckBox)).click();
        settle(h);
    };
    assert_eq!(names(&h), ["Xa", "Xb"]);
    // #11: the list opens on Floating Species, not every variable class
    assert!(h.query_all_by_role_and_label(Role::CheckBox, "Xa'").next().is_none() && h.query_all_by_role_and_label(Role::CheckBox, "k").next().is_none());
    tick(&mut h, "Xa");
    assert!(!h.state_mut().project_mut().unwrap().selection.contains(&"Xa".to_string()), "the click reached the check box");
    assert_eq!(names(&h), ["Xb"], "unchecking Xa removes it from the plot");
    // another variable class: its check box plots it too
    show(&mut h, "Rate of Changes");
    tick(&mut h, "Xb'");
    assert_eq!(names(&h), ["Xb", "Xb'"], "checking a rate of change plots it");
    h.get_by_label("Unselect All").click();
    settle(&mut h);
    assert_eq!(names(&h), ["Xb"], "Unselect All clears only the shown class");
    show(&mut h, "All");
    h.get_by_label("Unselect All").click();
    settle(&mut h);
    assert!(names(&h).is_empty(), "nothing checked plots nothing, not every species: {:?}", names(&h));
}

/// The editor and AI font sizes have independent − / + controls.
#[test]
fn font_size_spin_buttons() {
    let mut h = harness("fontspin", false);
    settle(&mut h);
    h.get_by_label("Preferences").click();
    h.run_steps(20);
    h.query_all_by_label("+").next().unwrap().click();
    h.run_steps(2);
    assert_eq!(h.state_mut().settings_mut().editor_font, 14.0);
    h.query_all_by_label("−").next().unwrap().click();
    h.query_all_by_label("−").next().unwrap().click();
    h.run_steps(2);
    assert_eq!(h.state_mut().settings_mut().editor_font, 12.0);
    #[cfg(feature = "assistant")]
    {
        h.query_all_by_label("+").last().unwrap().click();
        h.run_steps(2);
        let settings = h.state_mut().settings_mut();
        assert_eq!((settings.editor_font, settings.ai_font), (12.0, 17.0));
    }
}

/// Text View: the table's text size steps with − / + and is kept in the settings.
#[test]
fn text_view_size_spin() {
    let mut h = notification_harness("textsize");
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    h.state_mut().show_tab(Tab::Text);
    h.run_steps(4);
    h.get_by_label("+").click();
    h.run_steps(4);
    assert_eq!(h.state_mut().settings_mut().text_font, 14.0);
    h.get_by_label("+").click();
    h.run_steps(4);
    assert_eq!(h.state_mut().settings_mut().text_font, 15.0);
    // a clicked row is what Copy puts on the clipboard, as TSV with the header
    h.query_all_by_label("0").next().unwrap().click();
    h.run_steps(2);
    h.get_by_label("Copy").click();
    let copied = (0..4).find_map(|_| {
        h.step();
        h.output().platform_output.commands.iter().find_map(|c| match c { egui::OutputCommand::CopyText(t) => Some(t.clone()), _ => None })
    }).expect("Copy put text on the clipboard");
    assert!(copied.starts_with("time\t") && copied.lines().count() == 2, "{copied:?}");
    h.step();
    assert!(h.query_by_label("Copied").is_some());
    assert!(h.query_by_label("Selected rows copied").is_none());
    h.run_steps(8);
    assert!(h.query_by_label("Copied").is_none());
    assert!(h.query_by_label("Copy").is_some());
    h.ctx.memory_mut(|m| {
        if let Some(id) = m.focused() { m.surrender_focus(id); }
    });
    h.event(egui::Event::Copy);
    h.step();
    assert!(h.output().platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(t) if t == &copied)));
    h.step();
    assert!(h.query_by_label("Copied").is_none());
    assert!(h.query_by_label("Selected rows copied").is_none());
}

/// #35: a bad number in End Time is refused with a message that stays until the value is fixed.
#[test]
fn bad_number_message_stays() {
    let mut h = harness("badnum", false);
    settle(&mut h);
    h.query_all_by_label("End Time").last().unwrap().focus();
    h.run_steps(2);
    h.query_all_by_label("End Time").last().unwrap().type_text("abc");
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(30);
    assert!(h.query_by_label_contains("Not a number").is_some(), "the error is gone");
    assert_eq!(h.state_mut().project_mut().unwrap().time_course.end, 20.0, "the bad value is refused");
}

/// #34: with u on the x axis, time is not drawn as a curve against u, and unselecting every variable leaves no curve.
#[test]
fn x_axis_variable_is_not_a_curve() {
    let mut h = harness("xaxis", false);
    settle(&mut h);
    h.state_mut().load_example("Lorenz Attractor");
    settle(&mut h);
    assert_eq!(h.state_mut().project_mut().unwrap().x_axis, "u");
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    let names = |h: &Harness<'_, HwachaApp>| h.state().plotted().into_iter().map(|s| s.name).collect::<Vec<_>>();
    assert_eq!(names(&h), ["v", "w"]);
    h.state_mut().project_mut().unwrap().selection = vec![String::new()];
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    assert!(names(&h).is_empty(), "{:?}", names(&h));
}

/// #31, #39: Graph options holds the y axis at typed limits through re-runs, rejects Min >= Max out loud,
/// and autoscales again when unticked.
#[test]
fn fixed_y_axis_holds_through_runs() {
    let mut h = harness("yfix", false);
    settle(&mut h);
    h.state_mut().set_editor_text("A -> B; k*A\nk = 0.5\nA = 10\nB = 0\n");
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    let view = |h: &Harness<'_, HwachaApp>| h.ctx.data(|d| d.get_temp::<[f64; 2]>(egui::Id::unique("results_plot_view"))).unwrap();
    h.get_by_label("Graph options").click();
    h.run_steps(3);
    let auto = view(&h);
    h.get_by_label("Axes").click();
    h.run_steps(3);
    h.get_by_label("Fix y-axis").click();
    h.run_steps(3);
    let p = h.state_mut().project_mut().unwrap();
    assert!(p.y_fixed && [p.y_min, p.y_max] == auto, "ticking holds the present view");
    (p.y_min, p.y_max) = (-5.0, 7.0);
    h.run_steps(3);
    assert_eq!(view(&h), [-5.0, 7.0]);
    // a re-run with values far outside the limits (as a slider move does) keeps them
    h.state_mut().set_editor_text("A -> B; k*A\nk = 0.5\nA = 100\nB = 0\n");
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    assert_eq!(view(&h), [-5.0, 7.0]);
    // Min >= Max is refused with a visible message, the old value kept
    h.query_all_by_label("Min").last().unwrap().focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.query_all_by_label("Min").last().unwrap().type_text("9");
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.query_by_label_contains("Must be below Max").is_some(), "no error shown");
    assert_eq!(h.state_mut().project_mut().unwrap().y_min, -5.0);
    assert_eq!(view(&h), [-5.0, 7.0]);
    h.get_by_label("Fix y-axis").click();
    h.run_steps(3);
    assert!(view(&h)[1] > 90.0, "unticked, the axis fits the data again: {:?}", view(&h));
}

/// Graph options: unticking Show grid is saved in the project and the plot still draws.
#[test]
fn show_grid_toggle() {
    let mut h = harness("grid", false);
    settle(&mut h);
    h.state_mut().set_editor_text("A -> B; k*A\nk = 0.5\nA = 10\nB = 0\n");
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    assert!(h.state_mut().project_mut().unwrap().grid, "on by default");
    h.get_by_label("Graph options").click();
    h.run_steps(3);
    h.get_by_label("Grid").click();
    h.run_steps(3);
    h.get_by_label("Show grid").click();
    h.run_steps(3);
    assert!(!h.state_mut().project_mut().unwrap().grid);
    let key = egui::Id::unique("results_plot_view");
    h.ctx.data_mut(|d| d.remove::<[f64; 2]>(key));
    h.run_steps(2);
    assert!(h.ctx.data(|d| d.get_temp::<[f64; 2]>(key)).is_some(), "plot drawn without grid");
}

/// The Graph options pane with many curves: the colour list scrolls inside the window, nothing is cut off.
#[test]
fn graph_options_many_series() {
    let mut h = harness("gopts", false);
    settle(&mut h);
    h.state_mut().load_example("Jana Wolf Glycolytic Model");
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    assert!(h.state().plotted().len() >= 10);
    h.get_by_label("Graph options").click();
    h.run_steps(3);
    h.get_by_label("Lines").click();
    h.state_mut().hide_run_time();
    h.run_steps(6);
    h.snapshot_options("graph_options_dark", &SnapshotOptions::new().max_failed_pixels(400));
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(h.query_by_label("All lines").is_none(), "Escape closes the pane");
}

/// Measured data over the plot: a column named like a curve is drawn in exactly that curve's colour,
/// also after the user picks one; other columns take the next palette colour.
#[test]
fn data_overlay_matches_curve_colours() {
    let mut h = harness("data", false);
    settle(&mut h);
    h.state_mut().set_editor_text("A -> B; k*A\nk = 0.5\nA = 10\nB = 0\n");
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    let d = hwacha_engine::serde_json::json!({"time": [0.0, 1.0, 2.0], "series": {"B": [0.0, null, 6.3], "C": [1.0, 2.0, 3.0]}});
    h.state_mut().project_mut().unwrap().datasets.push(hwacha::project::Dataset { file: "obs.csv".into(), data: d, ..Default::default() });
    let colour = |h: &Harness<'_, HwachaApp>, name: &str| {
        let s = h.state().plotted();
        let i = s.iter().position(|s| s.name == name).unwrap_or_else(|| panic!("{name} not plotted"));
        hwacha::workspaces::color_of(&s[i], i, true)
    };
    let b = h.state().plotted().into_iter().find(|s| s.name == "B (obs.csv)").unwrap();
    assert!(b.markers && b.points == [[0.0, 0.0], [2.0, 6.3]], "markers, missing cell skipped: {:?}", b.points);
    assert_eq!(colour(&h, "B (obs.csv)"), colour(&h, "B"));
    assert_eq!(colour(&h, "C (obs.csv)"), hwacha::workspaces::series_color(2, true), "unmatched: next palette colour");
    h.state_mut().project_mut().unwrap().colors.insert("B".into(), [255, 0, 0]);
    assert_eq!(colour(&h, "B (obs.csv)"), egui::Color32::from_rgb(255, 0, 0));
    assert_eq!(colour(&h, "B (obs.csv)"), colour(&h, "B"));
    h.get_by_label("Graph options").click();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::RadioButton, "Data").click();
    h.run_steps(3);
    h.get_by_label("Table").click();
    h.state_mut().hide_run_time();
    h.run_steps(4);
    h.snapshot_options("graph_data_dark", &SnapshotOptions::new().max_failed_pixels(400));
}

#[test]
fn dragging_legend_moves_it_without_panning() {
    let mut h = harness("legend", false);
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    let name = h.state().plotted()[0].name.clone();
    let label = |h: &Harness<'static, HwachaApp>| h.query_all_by_label(&name).last().unwrap().rect().center();
    let view = |h: &Harness<'static, HwachaApp>| h.ctx.data(|d| d.get_temp::<[f64; 2]>(egui::Id::unique("results_plot_view"))).unwrap();
    let before = view(&h);
    let from = label(&h);
    let move_by = egui::vec2(-90.0, 100.0);
    h.hover_at(from);
    h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.step();
    for i in 1..=5 {
        h.hover_at(from + move_by * (i as f32 / 5.0));
        h.step();
    }
    h.event(egui::Event::PointerButton { pos: from + move_by, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(3);
    assert!((label(&h) - (from + move_by)).length() < 2.0, "legend moved from {from:?} to {:?}", label(&h));
    assert_eq!(view(&h), before, "dragging the legend panned the plot");
    h.state_mut().show_tab(Tab::Text);
    h.run_steps(3);
    h.state_mut().show_tab(Tab::Plot);
    h.run_steps(3);
    assert!((label(&h) - (from + move_by)).length() < 2.0, "legend lost its position");
}

/// Autoscale: after the user scrolls (zooms) the plot, a new run with bigger values fits the axes again.
#[test]
fn new_run_autoscales_after_zoom() {
    let mut h = harness("autoscale", false);
    settle(&mut h);
    h.state_mut().set_editor_text("A -> B; k*A\nk = 0.5\nA = 10\nB = 0\n");
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    let view = |h: &Harness<'_, HwachaApp>| h.ctx.data(|d| d.get_temp::<[f64; 2]>(egui::Id::unique("results_plot_view"))).unwrap();
    // a scroll over the plot pans it, which turns egui_plot's autoscale off
    let before = view(&h);
    h.hover_at(egui::pos2(1050.0, 450.0));
    h.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, 120.0), modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Unknown });
    h.run_steps(10);
    assert_ne!(view(&h), before, "the scroll moved the view");
    h.state_mut().set_editor_text("A -> B; k*A\nk = 0.5\nA = 100\nB = 0\n");
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    assert!(view(&h)[1] > 90.0, "a new run fits the new data: {:?}", view(&h));
    // Reset view fits again after a pan
    h.hover_at(egui::pos2(1050.0, 450.0));
    h.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, 120.0), modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Unknown });
    h.run_steps(10);
    let fitted = [view(&h)[0], view(&h)[1]];
    h.get_by_label("Reset view").click();
    h.run_steps(4);
    assert_ne!(view(&h), fitted, "Reset view moved the view back");
    assert!(view(&h)[1] > 90.0 && view(&h)[0] < 0.0, "Reset view fits the data: {:?}", view(&h));
}

/// Choosing an analysis brings its result to the front, from whichever tab was there; Text View and 3D show
/// a scan or a time course too, so they stay. An empty tab names the button of the panel in use.
#[test]
fn choosing_an_analysis_shows_its_result_tab() {
    let mut h = harness("choose", false);
    settle(&mut h);
    let pick = |h: &mut Harness<'_, HwachaApp>, l: &str| { h.get_by_role_and_label(egui::accesskit::Role::Button, l).click(); h.run_steps(4); };
    pick(&mut h, "Steady");
    assert!(h.state().shows(Tab::Steady));
    pick(&mut h, "Scan");
    assert!(h.state().shows(Tab::Plot));
    assert!(h.query_by_label_contains("Press Run Scan").is_some());
    h.state_mut().show_tab(Tab::Text);
    pick(&mut h, "Time Course");
    assert!(h.state().shows(Tab::Text));
    assert!(h.query_by_label_contains("Press Simulate").is_some());
    pick(&mut h, "Bifurcation");
    pick(&mut h, "Plotting");
    assert!(h.query_by_label_contains("(⌘↵)").is_none(), "⌘↵ runs Bifurcation here, not a time course");
}

/// History can bring back a run of another model: the results of the model it replaces go with it.
#[test]
fn history_drops_the_other_models_results() {
    let mut h = harness("history-other-model", false);
    settle(&mut h);
    h.state_mut().set_editor_text("-> A; 2\nA -> ; k*A\nk = 0.5\nA = 10\n");
    settle(&mut h);
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    h.state_mut().set_editor_text("-> C; 3\nC -> ; k*C\nk = 0.5\nC = 10\n");
    settle(&mut h);
    h.state_mut().run_task(Task::Steady);
    settle(&mut h);
    assert!(h.state().steady_state().is_some());
    h.get_by_label("History").click();
    h.run_steps(4);
    h.query_all_by_label_contains("Time Course, ODE").next().unwrap().click();
    settle(&mut h);
    assert!(h.state().editor_text().contains("-> A"));
    assert!(h.state().steady_state().is_none(), "the steady state of the other model is still shown");
}

/// A result made before a model edit says so, on every tab that shows it, until the next run.
#[test]
fn results_say_when_the_model_changed() {
    let mut h = harness("stale", false);
    settle(&mut h);
    h.state_mut().set_editor_text("-> A; 2\nA -> ; k*A\nk = 0.5\nA = 10\n");
    settle(&mut h);
    for t in [Task::Steady, Task::TimeCourse] { h.state_mut().run_task(t); settle(&mut h); }
    let stale = |h: &Harness<'_, HwachaApp>| h.query_by_label_contains("The model changed after this run").is_some();
    assert!(!stale(&h));
    h.state_mut().set_editor_text("-> A; 2\nA -> ; k*A\nk = 0.9\nA = 10\n");
    settle(&mut h);
    for t in [Tab::Plot, Tab::Text, Tab::Plot3d, Tab::Steady] {
        h.state_mut().show_tab(t);
        h.run_steps(4);
        assert!(stale(&h), "{t:?} shows the old model's result as current");
    }
    h.state_mut().run_task(Task::TimeCourse);
    settle(&mut h);
    assert!(h.state().shows(Tab::Plot) && !stale(&h));
}

/// The decimal places never turn a small concentration into 0.
#[test]
fn steady_tables_keep_small_values() {
    let mut h = harness("small", false);
    settle(&mut h);
    h.state_mut().set_editor_text("-> A; 2e-7\nA -> ; k*A\nk = 0.5\nA = 0\n");
    settle(&mut h);
    h.state_mut().run_task(Task::Steady);
    settle(&mut h);
    assert!(h.query_by_label("4.0000e-7").is_some());
}

/// A scan starts around the model's own value of the parameter it varies, not on a fixed 0.1 to 1.
#[test]
fn scan_range_follows_the_parameter() {
    let mut h = harness("scan-range", false);
    settle(&mut h);
    h.state_mut().set_editor_text("-> A; v\nA -> ; k*A\nv = 50\nk = 0.002\nA = 10\n");
    settle(&mut h);
    let scan = |h: &mut Harness<'_, HwachaApp>| { let s = &h.state_mut().project_mut().unwrap().scan; (s.parameter.clone(), s.min, s.max) };
    assert_eq!(scan(&mut h), ("v".into(), 5.0, 500.0));
    // a new model value moves an untouched range, but never one the user set
    h.state_mut().set_editor_text("-> A; v\nA -> ; k*A\nv = 5\nk = 0.002\nA = 10\n");
    settle(&mut h);
    assert_eq!(scan(&mut h), ("v".into(), 0.5, 50.0));
    h.state_mut().project_mut().unwrap().scan.max = 8.0;
    h.state_mut().set_editor_text("-> A; v\nA -> ; k*A\nv = 6\nk = 0.002\nA = 10\n");
    settle(&mut h);
    assert_eq!(scan(&mut h), ("v".into(), 0.5, 8.0));
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Scan").click();
    h.run_steps(4);
    h.query_all_by_label("Varying Parameter").last().unwrap().click();
    h.run_steps(4);
    h.get_by_label("k").click();
    h.run_steps(4);
    let (name, lo, hi) = scan(&mut h);
    assert!(name == "k" && (lo - 0.0002).abs() < 1e-9 && (hi - 0.02).abs() < 1e-9, "{name}: {lo} to {hi}");
}

/// The slider panel fits the Model pane of the smallest window: the filter has room to type in and nothing is cut off.
#[test]
fn sliders_fit_a_narrow_pane() {
    let mut h = Harness::builder().with_size(egui::vec2(960.0, 600.0)).with_pixels_per_point(1.0)
        .build_ui_state(|ui, app: &mut HwachaApp| app.show(ui), HwachaApp::new(egui::Context::default(), Some(data_dir("narrow"))));
    settle(&mut h);
    h.get_by_label("Show sliders").click();
    h.run_steps(2);
    h.get_by_label("Add All").click();
    h.run_steps(4);
    let left = h.get_by_label("Model").rect().min.x;
    assert!(h.get_by_label("Filter sliders").rect().width() > 100.0);
    assert!(h.query_all_by_label("Value").chain(h.query_all_by_label("k1")).all(|n| n.rect().min.x > left), "cut off at the left");
    // a model error keeps clear of the sliders below it, and its status line of the items at the right
    h.state_mut().set_editor_text("A -> B; k*A\nA = = 1");
    settle(&mut h);
    let title = h.query_all_by_label("Model error on line 2").next().unwrap().rect();
    assert!(title.max.y < h.get_by_label("Filter sliders").rect().min.y, "{title:?}");
    assert!(h.get_by_label_contains("Model Error: ").rect().max.x < h.get_by_label("Nitro").rect().min.x);
}

/// A model that fits in its pane does not scroll away, and another model opens at line 1.
#[test]
fn editor_scrolls_only_long_models() {
    let mut h = harness("editor-scroll", false);
    settle(&mut h);
    h.set_size(egui::vec2(1100.0, 620.0));
    let wheel = |h: &mut Harness<'_, HwachaApp>, delta: f32| {
        let at = h.get_by_label("Antimony model").rect().left_top() + egui::vec2(150.0, 60.0);
        h.event(egui::Event::PointerMoved(at.max(egui::pos2(0.0, 200.0))));
        h.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, delta), phase: egui::TouchPhase::Move,
                                          source: egui::MouseWheelSource::Unknown, modifiers: egui::Modifiers::NONE });
        h.run_steps(30);
    };
    let top = |h: &Harness<'_, HwachaApp>| h.get_by_label("Antimony model").rect().top();
    h.state_mut().set_editor_text("S1 -> S2; k1*S1\nk1 = 0.1; S1 = 10; S2 = 0\n");
    settle(&mut h);
    let line1 = top(&h);
    wheel(&mut h, -200.0);
    assert_eq!(top(&h), line1, "a short model scrolled");
    h.state_mut().set_editor_text(&format!("S1 -> S2; k1*S1\nk1 = 0.1; S1 = 10; S2 = 0\n{}", "// note\n".repeat(200)));
    settle(&mut h);
    wheel(&mut h, -200.0);
    assert!(top(&h) < line1 - 100.0, "a long model must scroll");
    h.state_mut().load_example("Feedback Oscillator Model");
    settle(&mut h);
    assert!(top(&h) >= line1, "another model opens at line 1"); // below the Undo hint
}

/// One slider drag starts many runs but is one History entry: it must not push the earlier runs out.
#[test]
fn a_slider_drag_is_one_history_entry() {
    let mut h = harness("drag-history", false);
    settle(&mut h);
    h.set_size(egui::vec2(1600.0, 1000.0));
    h.state_mut().set_editor_text("A -> B; k*A\nk = 0.5\nA = 10\nB = 0\n");
    settle(&mut h);
    h.get_by_label("Show sliders").click();
    h.run_steps(4);
    h.get_by_label("Add slider").click();
    settle(&mut h);
    let count = |h: &mut Harness<'_, HwachaApp>| h.state_mut().project_mut().unwrap().history.len();
    let value = |h: &mut Harness<'_, HwachaApp>| h.state_mut().project_mut().unwrap().sliders[0].value;
    let before = count(&mut h);
    for drag in 1..=2 {
        let r = h.get_all_by_role(egui::accesskit::Role::Slider).next().unwrap().rect();
        let at = |x: f32| egui::pos2(r.left() + r.width() * x, r.center().y);
        let button = |pressed, x| egui::Event::PointerButton { pos: at(x), button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        h.event(egui::Event::PointerMoved(at(0.3)));
        h.event(button(true, 0.3));
        let mut seen = std::collections::BTreeSet::new();
        for i in 0..8 {
            h.event(egui::Event::PointerMoved(at(0.3 + 0.05 * (i + drag) as f32)));
            settle(&mut h); // each step's run ends before the next
            seen.insert(value(&mut h).to_bits());
        }
        h.event(button(false, 0.3 + 0.05 * (7 + drag) as f32));
        settle(&mut h);
        assert!(seen.len() > 4, "the slider moved");
        assert_eq!(count(&mut h), before + drag, "one entry for each drag");
        let last = value(&mut h);
        assert_eq!(h.state_mut().project_mut().unwrap().history[0].settings.as_ref().unwrap().sliders[0].value, last, "the entry is the end of the drag");
    }
}
