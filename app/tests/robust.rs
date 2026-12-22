//! Bad numbers, bad files and edits at the wrong moment: nothing is lost, and nothing lands on the wrong project.
use egui_kittest::{Harness, kittest::Queryable};
use hwacha::{HwachaApp, ModelStatus, project::Project};
use hwacha_engine::serde_json;
use std::path::{Path, PathBuf};
use std::time::Duration;

type App = Harness<'static, HwachaApp>;

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("hwacha-robust-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}
fn open(d: &Path) -> App {
    let mut h = Harness::builder().with_size(egui::vec2(1360.0, 860.0)).with_pixels_per_point(1.0).with_step_dt(1.0 / 60.0)
        .build_ui_state(|ui, app: &mut HwachaApp| app.show(ui), HwachaApp::new(egui::Context::default(), Some(d.join("unused"))));
    *h.state_mut() = HwachaApp::new(h.ctx.clone(), Some(d.to_path_buf()));
    settle(&mut h);
    h
}
fn settle(h: &mut App) {
    for _ in 0..1000 { h.step(); if !h.state_mut().is_busy() { break; } std::thread::sleep(Duration::from_millis(10)); }
    assert!(!h.state_mut().is_busy(), "still busy");
    h.run_steps(4);
}
fn project(h: &mut App) -> &mut Project { h.state_mut().project_mut().unwrap() }
fn type_text(h: &mut App, label: &str, text: &str) {
    h.get_by_label(label).focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text(text.into()));
    h.run_steps(2);
}

/// A model value or a typed value that is no number: no slider for it, and the project file still opens.
#[test]
fn undefined_values_do_not_reach_sliders_or_the_file() {
    let d = dir("nan");
    let mut h = open(&d);
    h.state_mut().set_editor_text("A -> B; k*A; k = 1; A = 1; B = 0; q = nan; w = inf");
    settle(&mut h);
    assert_eq!(h.state().status(), &ModelStatus::Loaded);
    h.get_by_label("Show sliders").click();
    h.run_steps(3);
    h.get_by_label("Add All").click();
    h.run_steps(3);
    assert!(project(&mut h).sliders.iter().all(|s| s.value.is_finite() && s.min < s.max));
    let (label, value) = { let s = &project(&mut h).sliders[0]; (format!("{} value", s.label), s.value) };
    for bad in ["nan", "inf", "1e400"] {
        type_text(&mut h, &label, bad);
        h.key_press(egui::Key::Enter);
        settle(&mut h);
        assert_eq!(project(&mut h).sliders[0].value, value, "{bad}");
    }
    let id = project(&mut h).id.clone();
    std::thread::sleep(Duration::from_millis(1100)); // the autosave
    h.run_steps(3);
    drop(h);
    assert_eq!(project(&mut open(&d)).id, id);
}

/// A project file from before the check above holds null where a slider had NaN: it opens without that slider.
#[test]
fn saved_null_slider_opens() {
    let d = dir("null");
    let mut h = open(&d);
    h.get_by_label("Show sliders").click();
    h.run_steps(3);
    h.get_by_label("Add All").click();
    h.run_steps(3);
    let mut p = project(&mut h).clone();
    p.sliders[0].value = f64::NAN;
    let n = p.sliders.len();
    let file = d.join("projects").join(format!("{}.json", p.id));
    drop(h);
    std::fs::write(file, serde_json::to_vec(&p).unwrap()).unwrap();
    let mut h = open(&d);
    assert_eq!(project(&mut h).sliders.len(), n - 1);
    assert!(project(&mut h).sliders.iter().all(|s| s.value.is_finite()));
}

/// A file the OS dropped on the window (egui-winit's own type is private to it).
#[derive(Debug)]
struct Dropped(PathBuf);
impl egui::DroppedFile for Dropped {
    fn path(&self) -> &Path { &self.0 }
    fn bytes(&self) -> Result<Vec<u8>, String> { std::fs::read(&self.0).map_err(|e| e.to_string()) }
}

/// Files as Windows and other programs write them: a byte order mark, an upper-case ending, a name with dots.
#[test]
fn imports_files_as_other_programs_write_them() {
    let d = dir("import");
    let mut h = open(&d);
    let f = d.join("decay.v2.ANT");
    std::fs::write(&f, "\u{feff}A -> ; k*A; k = 1; A = 1").unwrap();
    h.input_mut().dropped_files.push(std::sync::Arc::new(Dropped(f)));
    h.step();
    settle(&mut h);
    assert_eq!(project(&mut h).name, "decay.v2");
    assert_eq!(h.state().status(), &ModelStatus::Loaded);
}

/// Text typed right after an undo is one undo step of its own.
#[test]
fn typing_after_undo_is_undone_alone() {
    let mut h = open(&dir("undo"));
    h.run_steps(70); // past the first second, which counts as one typing burst
    let start = h.state().editor_text().to_string();
    h.get_by_label("Antimony model").focus();
    h.step();
    let undo = |h: &mut App| { h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z); h.step(); };
    h.event(egui::Event::Text("# one ".into()));
    h.step();
    undo(&mut h);
    assert_eq!(h.state().editor_text(), start);
    h.state_mut().set_editor_text("A -> ; k*A; k = 1; A = 1");
    h.event(egui::Event::Text(" ".into()));
    h.step();
    undo(&mut h);
    h.event(egui::Event::Text("# two ".into()));
    h.step();
    assert!(h.state().editor_text().contains("# two "));
    undo(&mut h);
    assert_eq!(h.state().editor_text(), "A -> ; k*A; k = 1; A = 1");
}

/// A change offered for one project does not wait to be applied to the next.
#[test]
fn a_proposal_ends_with_its_project() {
    let d = dir("proposal");
    let mut h = open(&d);
    h.state_mut().propose("Fitted values", "A -> ; k*A; k = 2; A = 1");
    h.run_steps(3);
    assert!(h.query_by_label("Apply to model").is_some());
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::N);
    settle(&mut h);
    assert!(h.query_by_label("Apply to model").is_none());
}

/// When the open project cannot be saved (a full disk), a new one does not take its place: the edits would be gone.
#[test]
fn unsaved_edits_keep_the_project_open() {
    let d = dir("unsaved");
    let mut h = open(&d);
    let id = project(&mut h).id.clone();
    let file = d.join("projects").join(format!("{id}.json"));
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap(); // the save cannot replace a folder; other files can still be made
    std::fs::write(file.join("x"), "x").unwrap();
    h.state_mut().set_editor_text("A -> ; k*A; k = 7; A = 1");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::N);
    settle(&mut h);
    assert_eq!(project(&mut h).id, id);
    assert!(h.state().editor_text().contains("k = 7"));
}

/// The consent question shows also when the options card is open. Nothing is sent: the question comes first.
#[test]
fn consent_shows_over_open_options() {
    let mut h = open(&dir("consent"));
    h.get_by_label("Assistant options").click();
    for _ in 0..1000 {
        h.step();
        if h.query_all_by_label_contains("Detecting").next().is_none() && h.query_all_by_label("AI provider").next().is_some() { break; }
        std::thread::sleep(Duration::from_millis(10));
    }
    h.query_all_by_label("AI provider").last().unwrap().click();
    h.run_steps(3);
    h.get_by_label_contains("Anthropic API").click();
    h.run_steps(3);
    h.get_by_label("Anthropic API key").click();
    h.get_by_label("Anthropic API key").type_text("test-key-not-real");
    h.run_steps(3);
    h.get_by_label("Message to the assistant").click();
    h.get_by_label("Message to the assistant").type_text("Hello");
    h.run_steps(2);
    assert!(h.query_by_label("Anthropic API key").is_some(), "the options card is still open");
    h.get_by_label("Send").click();
    h.run_steps(4);
    assert!(h.query_by_label("Allow for this session").is_some());
}

/// While the model text has an error, the last scan stays drawn.
#[test]
fn scan_stays_drawn_over_a_model_error() {
    let mut h = open(&dir("scan-error"));
    h.state_mut().run_task(hwacha::Task::Scan);
    settle(&mut h);
    let n = h.state().plotted().len();
    assert!(n > 0, "{:?}", h.state().run_error());
    h.state_mut().set_editor_text("A -> ; ; k*");
    settle(&mut h);
    assert!(matches!(h.state().status(), ModelStatus::Error(_)));
    assert_eq!(h.state().plotted().len(), n);
}

/// Every sign the app itself writes has a glyph: the harness panics on one that would show as an empty box.
#[test]
fn reversible_reactions_draw_in_annotate() {
    let mut h = open(&dir("signs"));
    h.state_mut().set_editor_text("J1: A -> B; k1*A - k2*B\nJ2: B => ; k1*B\nA = 1; B = 0; k1 = 1; k2 = 1");
    settle(&mut h);
    h.get_by_label("Annotate").click();
    h.run_steps(6);
    h.query_all_by_label("Reactions").last().unwrap().click(); // the tab, not the count above it
    h.run_steps(6);
    assert!(h.query_by_label("⇌").is_some() && h.query_by_label("∅").is_some());
}
