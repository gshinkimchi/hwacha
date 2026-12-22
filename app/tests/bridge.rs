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
    // an unknown variable is an error that changes nothing: the next run still works
    let error = window.call("sim.timeCourse", json!({"selections": ["u", "nope"]})).unwrap_err();
    assert!(error.contains("nope"), "{error}");
    assert!(window.invoke("sim.timeCourse", json!({}))["columns"].as_array().unwrap().contains(&json!("u")));
}

#[test]
fn sim_steady_state_returns_report_and_table() {
    let mut window = Window::new("steady-report");
    window.example("Simple Three Step Pathway");
    let result = window.invoke("sim.steadyState", json!({}));
    let concentrations = result["concentrations"].as_array().unwrap();
    assert!(!concentrations.is_empty());
    assert_eq!(result["columns"], json!(["concentration"]));
    assert_eq!(result["plotted"], true);
    assert_eq!(result["downsampled"], false);
    for (index, species) in concentrations.iter().enumerate() {
        assert_eq!(result["rowNames"][index], species["name"]);
        assert_eq!(result["rows"][index][0], species["value"]);
    }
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

/// A moved slider changes the runs, so every generated file carries its value, and Copy writes it into the model itself.
#[test]
fn moved_sliders_reach_exports_and_the_model() {
    let mut window = Window::new("slider-text");
    window.example("Lorenz Attractor");
    window.invoke("sliders.set", json!({"values": {"sigma": 11.5}}));
    for kind in ["python", "sbml"] {
        let text = window.invoke("export", json!({"kind": kind}));
        assert!(text["text"].as_str().unwrap().contains("11.5"), "{text}");
    }
    // Antimony is the user's own text, as Save writes it
    assert!(!window.invoke("export", json!({"kind": "antimony"}))["text"].as_str().unwrap().contains("11.5"));
    assert!(!window.invoke("model.get", json!({}))["antimony"].as_str().unwrap().contains("11.5"));
    window.invoke("sliders.copyToModel", json!({}));
    let model = window.invoke("model.get", json!({}));
    assert!(model["antimony"].as_str().unwrap().lines().any(|l| l.trim_start().starts_with("sigma = 11.5")), "{model}");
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
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let pdf = window.invoke("export", json!({"kind": "pdf"}));
    let bytes = STANDARD.decode(pdf["base64"].as_str().unwrap()).unwrap();
    assert!(bytes.starts_with(b"%PDF-1.4"));
    assert!(!String::from_utf8_lossy(&bytes).contains("inf"));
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
fn plot_exports_require_a_rendered_plot() {
    let mut window = Window::new("missing-plot");
    for kind in ["png", "pdf"] {
        assert_eq!(
            window.call("export", json!({"kind": kind})),
            Err("No plot to export. Run a simulation first.".into())
        );
    }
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

#[test]
fn calibrate_import_run_apply() {
    let mut window = Window::new("calibration");
    let model = "model decay()\nJ1: X -> ; k * X;\nX = 10; k = 0.3;\nend";
    assert_eq!(
        window.invoke("model.set", json!({"antimony": model}))["ok"],
        true
    );
    let imported = window.invoke(
        "calibrate.import",
        json!({
            "name": "decay.csv",
            "csv": "time,X\n0,10\n1,6.0653066\n2,3.6787944\n3,2.2313016\n4,1.3533528\n",
        }),
    );
    let id = &imported["experiment"]["id"];
    window.invoke("calibrate.data", json!({"id": id, "mapping": {"X": "X"}}));
    window.invoke(
        "calibrate.parameters",
        json!({"parameters":[{"id":"k","fit":true,"lower":0.1,"upper":1.0,"value":0.3}]}),
    );
    let fit = window.invoke("calibrate.run", json!({"preset": "Quick"}));
    let estimate = fit["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "k")
        .unwrap()["estimate"]
        .as_f64()
        .unwrap();
    assert!((estimate - 0.5).abs() < 0.001);
    let applied = window.invoke("calibrate.apply", json!({}));
    assert_ne!(applied["antimony"], model);
    assert_eq!(
        window.invoke("model.get", json!({}))["antimony"],
        applied["antimony"]
    );
}

#[test]
fn validate_runs() {
    let mut window = Window::new("validate");
    window.example("Simple Three Step Pathway");
    let id = hwacha_validation::tool_list()["tools"][0]["id"].clone();
    let result = window.invoke("validate.run", json!({"tools": [id]}));
    assert_eq!(result["reports"][0]["tool"], id);
    assert!(
        window.invoke("app.status", json!({}))["tabs"]
            .as_array()
            .unwrap()
            .contains(&json!("Validate"))
    );
}

#[test]
fn pathway_edit_apply() {
    let mut window = Window::new("pathway");
    window.example("Simple Three Step Pathway");
    let original = window.invoke("model.get", json!({}));
    let staged = window.invoke(
        "pathway.edit",
        json!({"ops":[{"op":"setValue","id":"k1","value":2}]}),
    );
    assert_eq!(staged["validation"]["verdict"], "pass", "{staged}");
    assert_eq!(window.invoke("model.get", json!({})), original);
    let applied = window.invoke("pathway.apply", json!({}));
    assert_ne!(applied["antimony"], original["antimony"]);
    assert_eq!(
        window.invoke("model.get", json!({}))["antimony"],
        applied["antimony"]
    );
}

#[test]
fn bifurcation_runs() {
    let mut window = Window::new("bifurcation");
    let model = "J1: -> x; k + x - x^3\nk = 0; x = 1.5\n";
    assert_eq!(
        window.invoke("model.set", json!({"antimony":model}))["ok"],
        true
    );
    let result = window.invoke(
        "bifurcation.run",
        json!({"parameter":"k","min":-1,"max":1,"maxPoints":40}),
    );
    assert!(!result["branches"].as_array().unwrap().is_empty());
    assert!(
        window.invoke("app.status", json!({}))["tabs"]
            .as_array()
            .unwrap()
            .contains(&json!("Bifurcation"))
    );
}

#[test]
fn graph_options_apply() {
    let mut window = Window::new("graph-options");
    window.invoke(
        "graph.options",
        json!({"lineWidth":3.0,"grid":false,"series":{"u":{"color":"#aabbcc","dash":"dotted"}}}),
    );
    let project = window.harness.state_mut().project_mut().unwrap();
    assert_eq!(project.line_width, 3.0);
    assert!(!project.grid);
    assert_eq!(project.colors["u"], [170, 187, 204]);
    assert_eq!(project.line_styles["u"].dash, Some(2));
}

#[test]
fn plot3d_trajectory_axes() {
    let mut window = Window::new("trajectory");
    window.example("Lorenz Attractor");
    window.invoke("sim.timeCourse", json!({"selections":["u", "v"]}));
    let result = window.invoke(
        "plot3d.set",
        json!({"mode":"trajectory","axes":["v","w","u"]}),
    );
    assert_eq!(result["axes"], json!(["v", "w", "u"]));
    assert!(window.harness.state().shows(hwacha::Tab::Plot3d));
    assert!(!hwacha::plot3d::geometry(&window.harness.ctx, "lines").is_empty());
}

#[test]
fn analyze_runs() {
    let mut window = Window::new("analyze");
    assert_eq!(
        window.invoke(
            "model.set",
            json!({"antimony": "J1: -> S; k; J2: S -> ; loss*S; k=1; loss=0.2; S=0;"})
        )["ok"],
        true
    );
    let map = window.invoke("analyze.run", json!({"kind": "map"}));
    assert!(
        map["nodes"]
            .as_array()
            .is_some_and(|nodes| !nodes.is_empty())
    );
    let response = window.invoke("analyze.run", json!({"kind": "frequencyResponse"}));
    assert!(
        response["rows"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
    );
}

#[test]
fn annotate_applies_suggestion() {
    let mut window = Window::new("annotate");
    let source = "model example()\n  species ATP; ATP = 1;\nend\n";
    assert_eq!(
        window.invoke("model.set", json!({"antimony": source}))["ok"],
        true
    );
    let review = window.invoke("annotate.run", json!({}));
    let atp = review["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|element| element["id"] == "ATP")
        .unwrap();
    assert!(!atp["suggestions"].as_array().unwrap().is_empty());
    let applied = window.invoke("annotate.apply", json!({"ids": ["ATP"]}));
    assert_eq!(applied["applied"], json!(["ATP"]));
    assert_ne!(applied["antimony"], source);
    assert_eq!(window.invoke("model.undo", json!({}))["antimony"], source);
}
