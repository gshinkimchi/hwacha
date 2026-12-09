//! The live bridge exercised through the same frame loop as the window.
use egui_kittest::Harness;
use hwacha::HwachaApp;
use hwacha::bridge;
use serde_json::{Value, json};
use std::{path::PathBuf, sync::atomic::AtomicBool, thread, time::Duration};

struct Window {
    harness: Harness<'static, HwachaApp>,
    dir: PathBuf,
}

impl Window {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("hwacha-bridge-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let projects = dir.join("data");
        let app = HwachaApp::new(egui::Context::default(), Some(projects.clone()));
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1360.0, 860.0))
            .with_pixels_per_point(1.0)
            .build_ui_state(|ui, app: &mut HwachaApp| app.show(ui), app);
        let mut app = HwachaApp::new(harness.ctx.clone(), Some(projects));
        app.start_bridge(&dir).unwrap();
        *harness.state_mut() = app;
        Self { harness, dir }
    }

    fn call(&mut self, action: &str, args: Value) -> Result<Value, String> {
        thread::scope(|s| {
            let dir = &self.dir;
            let client = s.spawn(move || {
                bridge::call(
                    dir,
                    action,
                    &args,
                    Duration::from_secs(10),
                    &mut |_| {},
                    &AtomicBool::new(false),
                )
            });
            while !client.is_finished() {
                self.harness.step();
                thread::sleep(Duration::from_millis(2));
            }
            client.join().unwrap()
        })
    }

    fn invoke(&mut self, action: &str, args: Value) -> Value {
        self.call(action, args)
            .unwrap_or_else(|error| panic!("{action}: {error}"))
    }

    fn example(&mut self, name: &str) {
        self.invoke("examples.load", json!({"name": name}));
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn status_and_examples() {
    let mut window = Window::new("status");
    let examples = window.invoke("examples.list", json!({}));
    assert!(
        examples["examples"]
            .as_array()
            .unwrap()
            .contains(&json!("Lorenz Attractor"))
    );
    window.example("Lorenz Attractor");
    let status = window.invoke("app.status", json!({}));
    assert!(status["project"]["name"].is_string());
    assert_eq!(status["model_status"], "Loaded");
}

#[test]
fn sim_time_course_plots() {
    let mut window = Window::new("time-course");
    window.example("Lorenz Attractor");
    let result = window.invoke("sim.timeCourse", json!({"points": 2101}));
    assert_eq!(result["plotted"], true);
    assert!(result["columns"].as_array().unwrap().contains(&json!("u")));
    assert!(result["rows"].as_array().unwrap().len() <= 2000);
    assert_eq!(result["downsampled"], true);
    assert!(!window.harness.state().plotted().is_empty());
}

#[test]
fn model_set_bad_text_reports_errors() {
    let mut window = Window::new("bad-model");
    let bad = window.invoke("model.set", json!({"antimony": "model !!??"}));
    assert_eq!(bad["ok"], false);
    assert!(bad["errors"][0].is_string());
    assert_eq!(window.invoke("model.undo", json!({}))["ok"], true);
}

#[test]
fn sliders_set_reruns() {
    let mut window = Window::new("sliders");
    window.example("Lorenz Attractor");
    let result = window.invoke("sliders.set", json!({"values": {"sigma": 11.0}}));
    assert_eq!(result["values"]["sigma"], 11.0);
    assert_eq!(result["plotted"], true);
    assert!(!window.harness.state().plotted().is_empty());
}

#[test]
fn history_restore() {
    let mut window = Window::new("history");
    window.example("Lorenz Attractor");
    window.invoke("sim.timeCourse", json!({"points": 51}));
    let original = window.invoke("model.get", json!({}));
    window.example("Simple Three Step Pathway");
    let history = window.invoke("history.list", json!({}));
    assert_eq!(history["runs"][0]["index"], 0);
    window.invoke("history.restore", json!({"index": 0}));
    assert_eq!(window.invoke("model.get", json!({})), original);
}

#[test]
fn projects_create_rename_delete_requires_confirm() {
    let mut window = Window::new("projects");
    let project = window.invoke("projects.create", json!({"name": "New", "simulate": false}));
    let id = &project["id"];
    assert_eq!(project["name"], "New");
    assert_eq!(
        window.invoke("projects.rename", json!({"name": "Renamed"}))["name"],
        "Renamed"
    );
    assert!(
        window
            .call("projects.delete", json!({"id": id}))
            .unwrap_err()
            .contains("confirm")
    );
    assert_eq!(
        window.invoke("projects.delete", json!({"id": id, "confirm": true}))["deleted"],
        *id
    );
    assert!(window.invoke("app.status", json!({}))["project"].is_null());
}

#[test]
fn export_csv_and_antimony() {
    let mut window = Window::new("export");
    window.example("Lorenz Attractor");
    window.invoke("sim.timeCourse", json!({}));
    let csv = window.invoke("export", json!({"kind": "csv"}));
    assert!(csv["text"].as_str().unwrap().starts_with("time,"));
    assert_eq!(
        window.invoke("export", json!({"kind": "antimony"}))["text"],
        window.invoke("model.get", json!({}))["antimony"]
    );
}

#[test]
fn sim_while_running_and_no_project() {
    let mut window = Window::new("running");
    window.example("Lorenz Attractor");
    window
        .harness
        .state_mut()
        .run_task(hwacha::Task::TimeCourse);
    window.harness.step();
    window.invoke("sim.timeCourse", json!({"points": 35}));
    assert_eq!(
        window.invoke("history.list", json!({}))["runs"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    window.invoke("projects.close", json!({}));
    assert_eq!(
        window.call("sim.timeCourse", json!({})).unwrap_err(),
        "No project is open."
    );
}

#[test]
fn screenshot_window_and_plot() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let mut window = Window::new("screenshot");
    window
        .harness
        .render()
        .expect("Screenshot renderer unavailable");
    window.example("Lorenz Attractor");
    window.invoke("sim.timeCourse", json!({}));
    let screenshot = |window: &mut Window, view: &str| {
        let result = window.invoke("ui.screenshot", json!({"view": view}));
        let bytes = STANDARD.decode(result["_png"].as_str().unwrap()).unwrap();
        let image = image::load_from_memory(&bytes).unwrap();
        assert_eq!(result["width"], image.width());
        assert_eq!(result["height"], image.height());
        assert!(image.width() > 100 && image.height() > 100);
        (image.width(), image.height())
    };
    let (width, height) = screenshot(&mut window, "window");
    let (plot_width, plot_height) = screenshot(&mut window, "plot");
    assert!(plot_width < width && plot_height < height);
}

#[test]
fn click_tab_by_label() {
    let mut window = Window::new("click");
    window.invoke("ui.click", json!({"label": "Steady"}));
    assert_eq!(window.invoke("app.status", json!({}))["task"], "Steady");
}

#[test]
fn click_unknown_label() {
    let mut window = Window::new("click-unknown");
    let error = window
        .call("ui.click", json!({"label": "Stead"}))
        .unwrap_err();
    assert!(error.contains("Steady"), "{error}");
    assert!(error.contains("Closest labels"), "{error}");
}
