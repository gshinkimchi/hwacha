//! Analyze end to end. UPDATE_SNAPSHOTS=true cargo test --test analyze updates its three snapshots.
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::{Harness, SnapshotOptions};
use hwacha::{HwachaApp, ModelStatus};

const LAG: &str = "J0: $X -> S1; k0*X\nJ1: S1 -> ; k1*S1\nX = 2; k0 = 0.5; k1 = 0.3; S1 = 1";
const UNSTABLE: &str = "J0: -> S1; k0 + k1*S1\nk0 = 1; k1 = 1; S1 = -1";
const NO_INPUT: &str = "J0: S1 -> ; S1\nS1 = 1";
const NO_FLOATING: &str = "J0: $X -> $Y; k0*X\nX = 1; Y = 2; k0 = 3";

fn wait(
    h: &mut Harness<'_, HwachaApp>,
    what: &str,
    done: impl Fn(&Harness<'_, HwachaApp>) -> bool,
) {
    for _ in 0..500 {
        h.step();
        if done(h) {
            h.run_steps(3);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("timed out waiting for {what}");
}

fn start(tag: &str, model: &str) -> (Harness<'static, HwachaApp>, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("hwacha-analyze-{tag}-{}", std::process::id()));
    let app = HwachaApp::new(egui::Context::default(), Some(dir.clone()));
    let mut h = harness(app);
    h.state_mut().set_editor_text(model);
    wait(&mut h, "loaded model", |h| {
        h.state().status() == &ModelStatus::Loaded
    });
    open_analyze(&mut h);
    (h, dir)
}

fn harness(app: HwachaApp) -> Harness<'static, HwachaApp> {
    Harness::builder()
        .with_size(egui::vec2(1360.0, 860.0))
        .with_pixels_per_point(1.0)
        .build_ui_state(|ui, app: &mut HwachaApp| app.show(ui), app)
}

fn open_analyze(h: &mut Harness<'_, HwachaApp>) {
    h.query_all_by_label("Analyze")
        .min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y))
        .unwrap()
        .click();
    h.run_steps(4);
}

fn frequency_response(h: &mut Harness<'_, HwachaApp>) {
    h.get_by_label("Frequency response").click();
    h.run_steps(3);
}

fn compute(h: &mut Harness<'_, HwachaApp>) {
    h.get_by_label("Compute").click();
    wait(h, "computed Bode plot", |h| {
        h.query_by_label("Copy table").is_some()
    });
}

#[test]
fn analyze_snapshots() {
    let (mut h, _) = start("snapshots", LAG);
    let shot = |h: &mut Harness<'_, HwachaApp>, name| {
        h.input_mut().events.push(egui::Event::PointerGone);
        h.run_steps(4);
        h.snapshot_options(name, &SnapshotOptions::new().max_failed_pixels(400));
    };
    assert!(h.query_by_label("Make Interaction Map").is_some());
    shot(&mut h, "analyze_interaction_map_dark");
    frequency_response(&mut h);
    shot(&mut h, "analyze_frequency_response_dark");
    compute(&mut h);
    shot(&mut h, "analyze_bode_split_dark");
}

#[test]
fn analyze_retains_results_and_persists_settings() {
    let (mut h, dir) = start("persist", LAG);
    h.get_by_label("Make Interaction Map").click();
    wait(&mut h, "interaction map", |h| {
        h.query_by_label("Feedback loops (0)").is_some()
    });
    frequency_response(&mut h);
    compute(&mut h);

    // AccessKit invokes the same Copy table action as a pointer click.
    h.get_by_label("Copy table").click();
    h.step();
    let table = h
        .output()
        .platform_output
        .commands
        .iter()
        .find_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text),
            _ => None,
        })
        .expect("clipboard table");
    assert_eq!(
        table.lines().next().unwrap(),
        "frequency (rad/s)\tdB S1 <- k0\tphase S1 <- k0"
    );
    assert_eq!(table.lines().count(), 201);
    let first: Vec<f64> = table
        .lines()
        .nth(1)
        .unwrap()
        .split('\t')
        .map(|v| v.parse().unwrap())
        .collect();
    assert!((first[0] - 0.003).abs() < 1e-10);
    assert!((first[1] - 20.0 * (2.0_f64 / 0.3).log10()).abs() < 0.001);
    assert!((first[2] + 0.573).abs() < 0.001);

    h.query_all_by_label("Interaction map")
        .min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y))
        .unwrap()
        .click();
    h.run_steps(3);
    assert!(h.query_by_label("Feedback loops (0)").is_some());
    frequency_response(&mut h);
    assert!(h.query_by_label("Copy table").is_some());

    h.get_by_label("Grid").click();
    h.run_steps(2);
    h.get_by_label("k1").click();
    h.get_by_label("J1").click();
    h.get_by_label("Hz").click();
    h.get_by_label("|H|").click();
    h.get_by_label("Automatic").click();
    h.run_steps(2);
    for (label, value) in [("From", "0.02"), ("To", "200"), ("Points", "400")] {
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).click();
        h.step();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).type_text(value);
        h.step();
    }
    h.run_steps(3);
    let id = h.state_mut().project_mut().unwrap().id.clone();
    h.state_mut().close_project();
    h.run_steps(3);
    h.state_mut().settings_mut().last_project = Some(id);
    h.state_mut().save_settings();
    drop(h);

    let app = HwachaApp::new(egui::Context::default(), Some(dir));
    let mut h = harness(app);
    wait(&mut h, "restored model", |h| {
        h.state().status() == &ModelStatus::Loaded
    });
    open_analyze(&mut h);
    assert!(h.query_by_label("Compute").is_some());
    assert!(h.query_by_label("Copy table").is_none());
    compute(&mut h);
    assert!(h.query_by_label("from k0").is_some() && h.query_by_label("from k1").is_some());
    h.get_by_label("Copy table").click();
    h.step();
    let table = h
        .output()
        .platform_output
        .commands
        .iter()
        .find_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        table.lines().next().unwrap(),
        "frequency (Hz)\t|H| S1 <- k0\tphase S1 <- k0\t|H| J1 <- k0\tphase J1 <- k0\t|H| S1 <- k1\tphase S1 <- k1\t|H| J1 <- k1\tphase J1 <- k1"
    );
    assert_eq!(table.lines().count(), 401);
    let first_frequency: f64 = table
        .lines()
        .nth(1)
        .unwrap()
        .split('\t')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let last_frequency: f64 = table
        .lines()
        .last()
        .unwrap()
        .split('\t')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!((first_frequency - 0.02).abs() < 1e-12);
    assert!((last_frequency - 200.0).abs() < 1e-12);
}

#[test]
fn analyze_warns_on_unstable_and_unavailable_models() {
    let (mut h, _) = start("unavailable", UNSTABLE);
    frequency_response(&mut h);
    compute(&mut h);
    assert!(
        h.query_all_by_label_contains("The steady state is unstable (1")
            .next()
            .is_some()
    );

    for (model, message) in [
        (NO_INPUT, "no eligible inputs"),
        (NO_FLOATING, "no floating species"),
    ] {
        h.state_mut().set_editor_text(model);
        wait(&mut h, "unavailable model message", |h| {
            h.query_all_by_label_contains(message).next().is_some()
        });
        assert!(h.query_by_label("Copy table").is_none());
        assert!(h.get_by_label("Compute").accesskit_node().is_disabled());
    }

    // After replacing the model, untouched output defaults follow the new floating species.
    h.state_mut().set_editor_text(&LAG.replace("S1", "S2"));
    wait(&mut h, "eligible outputs for the new model", |h| {
        h.query_by_label("S2").is_some()
    });
    assert!(!h.get_by_label("Compute").accesskit_node().is_disabled());
    assert!(h.query_by_label("S1").is_none());
}
