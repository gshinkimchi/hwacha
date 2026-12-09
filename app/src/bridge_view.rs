//! Collect the window's accessible controls and queue normal egui pointer input.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use egui::{Context, Event, Modifiers, PointerButton, Rect, pos2};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, VecDeque},
    io::Cursor,
    sync::{Arc, Mutex, mpsc},
};

#[derive(Default)]
pub(crate) struct Controls {
    labels: Vec<(String, Rect)>,
    events: VecDeque<Vec<Event>>,
}

pub(crate) struct Input(Arc<Mutex<Controls>>);

impl Input {
    pub fn install(ctx: &Context) -> Arc<Mutex<Controls>> {
        let controls = Arc::new(Mutex::new(Controls::default()));
        ctx.add_plugin(Self(controls.clone()));
        controls
    }
}

impl egui::Plugin for Input {
    fn debug_name(&self) -> &'static str {
        "Bridge input"
    }

    fn setup(&mut self, ctx: &Context) {
        ctx.enable_accesskit();
    }

    fn input_hook(&mut self, ctx: &Context, input: &mut egui::RawInput) {
        if input.viewport_id == egui::ViewportId::ROOT
            && let Some(events) = self.0.lock().unwrap().events.pop_front()
        {
            input.events.extend(events);
            ctx.request_repaint();
        }
    }

    fn output_hook(&mut self, ctx: &Context, output: &mut egui::FullOutput) {
        if ctx.viewport_id() != egui::ViewportId::ROOT {
            return;
        }
        let Some(update) = &output.platform_output.accesskit_update else {
            return;
        };
        let mut controls = self.0.lock().unwrap();
        controls.labels.clear();
        for (id, node) in &update.nodes {
            if node.is_hidden()
                || node.is_disabled()
                || !node.supports_action(egui::accesskit::Action::Click)
            {
                continue;
            }
            let (Some(label), Some(rect)) = (node.label(), node.bounds()) else {
                continue;
            };
            // The id originates from egui's hashed widget id.
            let widget_id = unsafe { egui::Id::from_high_entropy_bits(id.0) };
            let mut rect = Rect::from_min_max(
                pos2(rect.x0 as f32, rect.y0 as f32),
                pos2(rect.x1 as f32, rect.y1 as f32),
            );
            if let Some(response) = ctx.read_response(widget_id) {
                rect = rect.intersect(response.interact_rect);
                if let Some(transform) = ctx.layer_transform_to_global(response.layer_id) {
                    rect = transform * rect;
                }
            }
            let rect = rect.intersect(ctx.content_rect());
            if rect.is_positive() && rect.is_finite() {
                controls.labels.push((label.to_owned(), rect));
            }
        }
        controls.labels.sort_by(|a, b| {
            a.1.min
                .y
                .total_cmp(&b.1.min.y)
                .then(a.1.min.x.total_cmp(&b.1.min.x))
                .then(a.0.cmp(&b.0))
        });
        controls.labels.dedup();
    }
}

fn bounds(rect: Rect) -> Value {
    json!([rect.min.x, rect.min.y, rect.max.x, rect.max.y])
}

impl Controls {
    pub fn labels(&self) -> Value {
        json!({"labels": self.labels.iter().map(|(label, rect)| json!({"label": label, "rect": bounds(*rect)})).collect::<Vec<_>>()})
    }

    pub fn click(&mut self, args: &Value) -> Result<Value, String> {
        let label = crate::bridge_actions::required(args, "label")?;
        let kind = args["kind"].as_str().unwrap_or("click");
        let (button, count) = match kind {
            "click" => (PointerButton::Primary, 1),
            "double" => (PointerButton::Primary, 2),
            "right" => (PointerButton::Secondary, 1),
            _ => return Err("Click kind must be click, double or right.".into()),
        };
        let index: Option<usize> = crate::bridge_actions::read(&args["index"])?;
        let matches: Vec<_> = self
            .labels
            .iter()
            .filter(|(text, _)| text.eq_ignore_ascii_case(label))
            .collect();
        if matches.len() > 1 && index.is_none() {
            return Err(format!(
                "Label {label:?} matches {} controls. Pass an index from 0 to {}. Closest labels: {}.",
                matches.len(),
                matches.len() - 1,
                self.closest(label)
            ));
        }
        let Some((label, rect)) = matches.get(index.unwrap_or(0)) else {
            return Err(format!(
                "No visible control matches {label:?} at that index. Closest labels: {}.",
                self.closest(label)
            ));
        };
        let pos = rect.center();
        for _ in 0..count {
            self.events.push_back(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ]);
            self.events.push_back(vec![Event::PointerButton {
                pos,
                button,
                pressed: false,
                modifiers: Modifiers::NONE,
            }]);
        }
        Ok(json!({"clicked": label, "rect": bounds(*rect)}))
    }

    pub fn click_finished(&self) -> bool {
        self.events.is_empty()
    }

    fn closest(&self, query: &str) -> String {
        let query: Vec<_> = query.to_lowercase().chars().take(256).collect();
        let mut labels: Vec<_> = self
            .labels
            .iter()
            .map(|(label, _)| label.as_str())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|text| {
                let distance = edit_distance(&query, text.to_lowercase().chars().take(256));
                (distance, text)
            })
            .collect();
        labels.sort_unstable();
        labels
            .into_iter()
            .take(5)
            .map(|(_, label)| label)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn edit_distance(query: &[char], label: impl Iterator<Item = char>) -> usize {
    let mut previous: Vec<_> = (0..=query.len()).collect();
    let mut current = previous.clone();
    for (i, c) in label.enumerate() {
        current[0] = i + 1;
        for (j, q) in query.iter().enumerate() {
            current[j + 1] = (previous[j] + usize::from(c != *q))
                .min(previous[j + 1] + 1)
                .min(current[j] + 1);
        }
        std::mem::swap(&mut current, &mut previous);
    }
    previous[query.len()]
}

pub(crate) fn screenshot(
    ctx: &Context,
    rect: Option<Rect>,
    filename: Option<&'static str>,
) -> mpsc::Receiver<Result<Value, String>> {
    let (sender, receiver) = mpsc::channel();
    let ppp = ctx.pixels_per_point();
    let wake = ctx.clone();
    ctx.request_screenshot(move |image| {
        std::thread::spawn(move || {
            let _ = sender.send(encode_png(&image, rect, ppp, filename));
            wake.request_repaint();
        });
    });
    receiver
}

fn encode_png(
    image: &egui::ColorImage,
    rect: Option<Rect>,
    ppp: f32,
    filename: Option<&str>,
) -> Result<Value, String> {
    let [width, height] = image.size;
    let (left, top, right, bottom) = rect.map_or((0, 0, width, height), |rect| {
        let pixel = |at: f32, extent: usize| ((at * ppp).round() as usize).min(extent);
        (
            pixel(rect.min.x, width),
            pixel(rect.min.y, height),
            pixel(rect.max.x, width),
            pixel(rect.max.y, height),
        )
    });
    if left >= right || top >= bottom {
        return Err("The requested view is outside the window.".into());
    }
    let crop = image.region_by_pixels([left, top], [right - left, bottom - top]);
    let rgba: Vec<_> = crop
        .pixels
        .iter()
        .flat_map(|color| color.to_srgba_unmultiplied())
        .collect();
    let (width, height) = ((right - left) as u32, (bottom - top) as u32);
    let mut png = Cursor::new(Vec::new());
    use image::ImageEncoder;
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&rgba, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|e| e.to_string())?;
    let mut value =
        json!({"_png": STANDARD.encode(png.into_inner()), "width": width, "height": height});
    if let Some(filename) = filename {
        value["filename"] = json!(filename);
    }
    Ok(value)
}
