//! Plot export: vector PDF from the 2D plot and the steady-state 3D view (#14, #16), Copy PNG (#18),
//! and the Python export in Text View (#25). Real engine, headless window.
use egui_kittest::{Harness, TestRenderer, kittest::{By, Queryable}};
use hwacha::project::{DarkTheme, LightTheme};
use hwacha::{HwachaApp, Tab, Task};

/// The app plus the PDF it would export, taken right after each frame is drawn.
type St = (HwachaApp, Vec<u8>);

// The harness supplies a screenshot to the real crop and clipboard callback.
struct ClipboardScreenshot;

impl TestRenderer for ClipboardScreenshot {
    fn handle_delta(&mut self, delta: &mut egui::TexturesDelta) {
        delta.clear();
    }

    fn render(&mut self, ctx: &egui::Context, _: &egui::FullOutput) -> Result<image::RgbaImage, String> {
        let size = ctx.viewport_rect().size() * ctx.pixels_per_point();
        Ok(image::RgbaImage::from_pixel(size.x as u32, size.y as u32, image::Rgba([17, 34, 51, 255])))
    }
}

fn harness(tag: &str) -> Harness<'static, St> {
    let dir = std::env::temp_dir().join(format!("hwacha-exp-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let app = HwachaApp::new(egui::Context::default(), Some(dir.join("unused")));
    let builder = Harness::builder().with_size(egui::vec2(1360.0, 860.0)).with_pixels_per_point(1.0);
    let builder = if tag == "copy" { builder.renderer(ClipboardScreenshot) } else { builder };
    let mut h = builder
        .build_ui_state(|ui, s: &mut St| { s.0.show(ui); s.1 = s.0.plot_pdf(ui.ctx()); }, (app, vec![]));
    // the app's screenshots and clipboard go to the harness's context
    let mut app = HwachaApp::new(h.ctx.clone(), Some(dir));
    app.set_light(true);
    h.state_mut().0 = app;
    h
}

fn settle(h: &mut Harness<'_, St>) {
    for _ in 0..600 {
        h.step();
        if !h.state_mut().0.is_busy() { break; }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    h.run_steps(4);
    assert!(!h.state_mut().0.is_busy(), "engine work did not finish");
}

fn example(h: &mut Harness<'_, St>, t: Task) {
    settle(h);
    h.state_mut().0.load_example("Simple Three Step Pathway");
    settle(h);
    h.state_mut().0.run_task(t);
    settle(h);
    assert_eq!(h.state().0.run_error(), None);
}

fn check_pdf(pdf: &[u8]) -> String {
    assert!(pdf.starts_with(b"%PDF-1.4\n") && pdf.ends_with(b"%%EOF\n"), "not a PDF");
    String::from_utf8(pdf.to_vec()).unwrap()
}

#[test]
fn plot_pdf_is_vector() {
    let mut h = harness("2d");
    example(&mut h, Task::TimeCourse);
    h.state_mut().0.show_tab(Tab::Plot);
    h.run_steps(4);
    let pdf = check_pdf(&h.state().1);
    // every plotted series is a stroked path in its own colour, with its legend name as text
    for (i, s) in h.state().0.plotted().iter().enumerate() {
        let [r, g, b, _] = hwacha::workspaces::series_color(i, false).to_array();
        let rg = format!("{:.3} {:.3} {:.3} RG /s20 gs", r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
        assert!(pdf.contains(&rg), "series {} ({rg}) missing", s.name);
        for c in s.name.chars() { assert!(pdf.contains(&format!("({c}) Tj")), "legend glyph {c} missing"); }
    }
    let n = h.state().0.plotted()[0].points.len();
    assert!(pdf.matches(" l ").count() > n, "curves are not vector paths");
    // the toolbar has the buttons
    h.get_by_label("Export PDF");
    h.get_by_label("Copy PNG");
}

#[test]
fn white_plot_background_on_dark_theme() {
    // A background saved in Graph options uses the chosen light palette even in dark mode.
    let mut h = harness("bg");
    h.state_mut().0.set_light(false);
    let settings = h.state_mut().0.settings_mut();
    settings.dark_theme = DarkTheme::Charcoal;
    settings.light_theme = LightTheme::Paper;
    settings.plot_bg = Some([255; 3]);
    example(&mut h, Task::TimeCourse);
    h.state_mut().0.show_tab(Tab::Plot);
    h.run_steps(4);
    let rg = |c: egui::Color32, op: &str| format!("{:.3} {:.3} {:.3} {op}", c.r() as f32 / 255.0, c.g() as f32 / 255.0, c.b() as f32 / 255.0);
    let (white, text) = (rg(egui::Color32::WHITE, "rg"), rg(elegance::Theme::paper().palette.text, "rg"));
    let pdf = check_pdf(&h.state().1);
    assert!(pdf.contains(&white), "2D plot has no white background");
    assert!(pdf.contains(&format!("BT {text}")), "2D axis text is not dark");
    assert!(pdf.contains(&format!("BT {text} /f20 gs /F1 12.00 Tf ")), "2D legend text is not dark");
    assert!(pdf.contains(&rg(hwacha::workspaces::series_color(0, false), "RG")), "series not in light-theme colours");
    h.state_mut().0.run_task(Task::Steady);
    settle(&mut h);
    h.state_mut().0.show_tab(Tab::Steady);
    h.run_steps(3);
    h.query_all_by_label("3D").last().unwrap().click();
    h.run_steps(4);
    let pdf = check_pdf(&h.state().1);
    assert!(pdf.contains(&white) && pdf.contains(&format!("BT {text}")), "3D view not on white with dark text");

    h.state_mut().0.set_task(Task::TimeCourse);
    h.state_mut().0.show_tab(Tab::Plot);
    h.run_steps(4);
    h.get_by_label("Graph options").click();
    h.run_steps(3);
    let picker = By::new().label("Plot background").role(egui::accesskit::Role::ColorWell);
    h.get(picker.clone());
    h.get_by_label("Reset plot background").click();
    h.run_steps(3);
    assert_eq!(hwacha::workspaces::plot_bg(&h.ctx), None);
    let charcoal = elegance::Theme::charcoal().palette;
    let pdf = check_pdf(&h.state().1);
    assert!(pdf.contains(&rg(charcoal.input_bg, "rg")), "2D plot has no Charcoal background");
    assert!(pdf.contains(&format!("BT {}", rg(charcoal.text, "rg"))), "2D plot has no Charcoal text");
    let dir = std::env::temp_dir().join(format!("hwacha-exp-bg-{}", std::process::id()));
    let store = hwacha::project::Store::new(Some(dir));
    assert_eq!(store.settings().plot_bg, None);
    h.get(picker).click();
    h.run_steps(3);
    let hex = h.get_by_label("Hex color");
    hex.click();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Hex color").type_text("#E8F1F9");
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(store.settings().plot_bg, Some([232, 241, 249]));
}

#[test]
fn graph_axis_titles_draw_and_export_at_separate_sizes() {
    let mut h = harness("titles");
    example(&mut h, Task::TimeCourse);
    h.state_mut().0.show_tab(Tab::Plot);
    h.run_steps(4);
    h.get_by_label("Graph options").click();
    h.run_steps(3);
    h.get_by_label("General");
    h.get_by_label("Axes").click();
    h.run_steps(3);
    let input = |axis| By::new().label(axis).role(egui::accesskit::Role::TextInput);
    let x = h.get(input("X-axis title"));
    assert!(x.rect().left() > h.get_by_label("Fix y-axis").rect().right());
    x.click();
    x.type_text("Elapsed");
    let y = h.get(input("Y-axis title"));
    y.click();
    y.type_text("Concentration");
    h.run_steps(3);
    for (label, increments) in [("X-axis title", 5), ("Y-axis title", 10)] {
        for _ in 0..increments {
            let field = h.get(input(label)).rect();
            h.query_all_by_label("+")
                .find(|button| button.rect().left() > field.right() && field.y_range().contains(button.rect().center().y))
                .unwrap()
                .click();
            h.step();
        }
    }
    h.key_press(egui::Key::Escape);
    h.run_steps(5);
    let pdf = check_pdf(&h.state().1);
    for (label, size) in [("Elapsed", 19.0), ("Concentration", 24.0)] {
        assert!(h.output().shapes.iter().any(|s| matches!(&s.shape,
            egui::Shape::Text(t) if t.galley.text() == label && t.galley.job.sections[0].format.font_id.size == size)));
        let first = label.chars().next().unwrap();
        assert!(pdf.lines().any(|l| l.contains(&format!("/F1 {size:.2} Tf")) && l.contains(&format!("({first}) Tj"))));
    }
    h.run_steps(65);
    let dir = std::env::temp_dir().join(format!("hwacha-exp-titles-{}", std::process::id()));
    let store = hwacha::project::Store::new(Some(dir));
    let id = h.state_mut().0.project_mut().unwrap().id.clone();
    let [x, y] = store.load(&id).unwrap().axis_titles;
    assert_eq!((x.text.as_str(), x.size), ("Elapsed", 19.0));
    assert_eq!((y.text.as_str(), y.size), ("Concentration", 24.0));
}

#[test]
fn steady_state_3d_pdf() {
    let mut h = harness("3d");
    example(&mut h, Task::Steady);
    h.state_mut().0.show_tab(Tab::Steady);
    h.run_steps(3);
    h.query_all_by_label("3D").last().unwrap().click();
    h.run_steps(4);
    h.get_by_label("Export PDF");
    let pdf = check_pdf(&h.state().1);
    // bar faces are filled polygons; axis titles are text
    assert!(pdf.matches(" gs b\n").count() >= 4, "no bar faces");
    assert!(pdf.contains("Tj"), "no text");
}

#[test]
fn copy_png_puts_an_image_on_the_clipboard() {
    let mut h = harness("copy");
    example(&mut h, Task::TimeCourse);
    h.state_mut().0.show_tab(Tab::Plot);
    h.run_steps(3);
    check_copy_png(&mut h);

    h.state_mut().0.show_tab(Tab::Plot3d);
    h.run_steps(3);
    check_copy_png(&mut h);

    h.state_mut().0.run_task(Task::Steady);
    settle(&mut h);
    h.state_mut().0.show_tab(Tab::Steady);
    h.run_steps(3);
    h.query_all_by_label("3D").last().unwrap().click();
    h.run_steps(4);
    check_copy_png(&mut h);
}

fn check_copy_png(h: &mut Harness<'_, St>) {
    h.get_by_label("Copy PNG").click();
    let mut copied = None;
    for _ in 0..4 {
        h.step();
        copied = copied.or_else(|| h.output().platform_output.commands.iter().find_map(|c| match c {
            egui::OutputCommand::CopyImage(image) => Some(image.clone()),
            _ => None,
        }));
    }
    let image = copied.expect("no image copied");
    let [width, height] = image.size;
    assert!((201..1360).contains(&width) && (101..860).contains(&height), "copied {:?}", image.size);
    assert_eq!(image.pixels[0], egui::Color32::from_rgb(17, 34, 51));
    assert!(h.query_by_label("Copied").is_some());
    assert!(h.query_by_label("Plot copied as PNG").is_none());
    h.run_steps(8);
    assert!(h.query_by_label("Copy PNG").is_some());
}

#[test]
fn python_export_in_text_view() {
    let mut h = harness("py");
    example(&mut h, Task::TimeCourse);
    h.state_mut().0.show_tab(Tab::Text);
    h.run_steps(2);
    h.get_by_label("Python").click();
    let mut text = None;
    for _ in 0..300 {
        h.step();
        text = h.query_all(By::new().predicate(|n| n.value().is_some_and(|v| v.contains("import tellurium_nitro"))))
            .filter_map(|n| n.value()).max_by_key(String::len);
        if text.is_some() { break; }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let text = text.expect("Python script not shown");
    assert!(text.contains("te.loada(model)") && text.contains("S1"), "{text}");
    h.get_by_label("Copy");
    h.get_by_label("Save .py");

    for repeats in [1, 100] {
        if repeats > 1 {
            h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Repeats").focus();
            h.step();
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Repeats").type_text(&repeats.to_string());
            h.run_steps(2);
        }
        h.state_mut().0.run_task(Task::Stochastic);
        settle(&mut h);
        assert_eq!(h.state().0.run_error(), None);
        let project = h.state_mut().0.project_mut().unwrap();
        let run = project.history[0].settings.as_ref().unwrap().stochastic.as_ref().unwrap();
        assert_eq!(run.repeats, repeats);
        let seed = run.seed;
        h.state_mut().0.show_tab(Tab::Text);
        h.step();
        let mut script = None;
        for _ in 0..300 {
            h.step();
            script = h.query_all(By::new().predicate(|n| n.value().is_some_and(|v| {
                v.contains("r.gillespie(0.0, 20.0, 201)") && v.contains(&format!("range({repeats})"))
                    && v.contains(&format!("seed = ({seed} + i)"))
            }))).filter_map(|n| n.value()).max_by_key(String::len);
            if script.is_some() { break; }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let script = script.unwrap_or_else(|| panic!("Python view did not show the completed Gillespie run with {repeats} repeats"));
        let selections = script.lines().find(|line| line.starts_with("r.timeCourseSelections")).unwrap();
        assert!(selections.contains("\"S1\"") && !selections.contains("[S1]") && !selections.contains(" sd"), "{selections}");
    }
}
