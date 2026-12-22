//! The 3D results view (§8.3, §7.2). A time course or scan is drawn as one line per variable in a box
//! (x = independent variable, y = variable, z = value). A steady state is drawn as bars of one
//! control/Jacobian matrix. Painted with egui's Painter: orthographic projection, drag to rotate,
//! scroll or pinch to zoom, double-click-drag / right-drag / middle-drag / Shift-drag to move,
//! double-click or Reset view to go back. Projected geometry is cached and only
//! recomputed when the data, view or canvas size changes.
use crate::app::CopyFeedback;
use crate::sim::Table;
use crate::workspaces::{Series, color_of, num};
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, pos2, vec2};
use elegance::{Checkbox, SegmentedControl, SegmentedSize, Theme};
use hwacha_engine::{NamedMatrix, SteadyState};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

/// Camera angles (radians), zoom factor and on-screen pan (points), and whether the box outline is drawn
/// (a display choice: resetting the camera keeps it).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View { pub yaw: f32, pub pitch: f32, pub zoom: f32, pub pan: egui::Vec2, pub boxed: bool }
impl View {
    /// The starting camera, keeping the box choice.
    fn reset(self) -> Self { View { boxed: self.boxed, ..View::default() } }
}
impl Default for View {
    // same start as the old echarts view: 40° around, 30° above
    fn default() -> Self { View { yaw: 40f32.to_radians(), pitch: 30f32.to_radians(), zoom: 1.0, pan: egui::Vec2::ZERO, boxed: false } }
}

/// Rotate a box point (x right, y away, z up) by the view.
/// Returns [screen right, screen up, depth] where a larger depth is farther from the viewer.
pub fn project(p: [f32; 3], v: &View) -> [f32; 3] {
    let ((sy, cy), (sp, cp)) = (v.yaw.sin_cos(), v.pitch.sin_cos());
    let (x, y) = (p[0] * cy - p[1] * sy, p[0] * sy + p[1] * cy);
    [x, p[2] * cp + y * sp, y * cp - p[2] * sp]
}

pub enum Source<'a> {
    /// Plotting data: x axis title, value axis title, the plotted series; for a time course also the result
    /// table and the variables a trajectory may use (the 3D tab then offers Series | Trajectory).
    Lines { x: &'a str, z: &'a str, series: &'a [Series], traj: Option<(&'a Table, &'a [String])> },
    /// Phase-space trajectory: one polyline through (X, Y, Z) points, axis names, line colour.
    Path { names: [&'a str; 3], pts: &'a [[f64; 3]], color: Color32 },
    Steady(&'a SteadyState),
}

/// What the caller does after drawing: the canvas rect (exports crop to it) and the export button pressed, if any:
/// "png", "pdf" or "copy" (PNG to the clipboard); and the X, Y, Z variables when a trajectory is drawn.
pub struct Shown {
    pub rect: Rect,
    pub export: Option<&'static str>,
    pub traj: Option<[String; 3]>,
    pub(crate) copy_feedback: CopyFeedback,
}

/// (X, Y, Z) of every row where all three are finite; a missing column gives no points.
pub fn path(t: &Table, names: &[String; 3]) -> Vec<[f64; 3]> {
    let Some(ix) = names.iter().map(|n| t.columns.iter().position(|c| c == n)).collect::<Option<Vec<_>>>() else { return vec![] };
    t.rows.iter().map(|r| [0, 1, 2].map(|k| r.get(ix[k]).copied().unwrap_or(f64::NAN))).filter(|p| p.iter().all(|v| v.is_finite())).collect()
}

/// Default trajectory axes: the first three non-time variables offered (time fills in for models with fewer).
pub(crate) fn default_xyz(opts: &[String]) -> [String; 3] {
    let mut c: Vec<&String> = opts.iter().filter(|c| *c != "time").chain(opts.iter().filter(|c| *c == "time")).take(3).collect();
    while c.len() < 3 { c.push(c.last().copied().unwrap_or(&opts[0])); }
    [c[0].clone(), c[1].clone(), c[2].clone()]
}

const MATRICES: [(&str, &str, [&str; 3]); 4] = [
    ("Concentration CC", "Concentration Control Coefficients (scaled)", ["Reaction", "Species", "C^S"]),
    ("Flux CC", "Flux Control Coefficients (scaled)", ["Reaction", "Flux", "C^J"]),
    ("Elasticities", "Elasticities (scaled)", ["Species", "Reaction", "ε"]),
    ("Jacobian", "Jacobian (full, unscaled)", ["Species", "Species", "∂(dS/dt)/∂S"]),
];
const H: f32 = 28.0; // control height (Fitts)

#[derive(Clone)]
struct St { on: bool, view: View, matrix: usize, cmap: Cmap, auto_z: bool, z: (f64, f64), key: u64, geo: Geo,
    /// time and place of the last primary click (to spot a double-click-drag), and whether the current drag pans
    click: (f64, Pos2), panning: bool,
    /// Trajectory mode, its X/Y/Z variables, and whether the Axes… choosers are open
    traj: bool, xyz: [String; 3], axes: bool }
impl Default for St {
    fn default() -> Self { St { on: false, view: View::default(), matrix: 0, cmap: Cmap::Diverging, auto_z: true, z: (-1.0, 1.0), key: 0, geo: Geo::default(), click: (f64::NEG_INFINITY, Pos2::ZERO), panning: false, traj: false, xyz: Default::default(), axes: false } }
}

/// Cached projection. Lines are (series index, screen points) drawn far to near; bars likewise.
#[derive(Clone, Default)]
struct Geo { lines: Vec<(usize, Vec<Pos2>)>, bars: Vec<Bar> }
#[derive(Clone)]
struct Bar { faces: Vec<([Pos2; 4], Color32)>, r: usize, c: usize }

fn id(which: &str) -> egui::Id { egui::Id::unique(("plot3d", which)) }

pub(crate) fn set_trajectory(ctx: &egui::Context, axes: Option<[String; 3]>) {
    ctx.data_mut(|data| {
        let mut state = data.get_temp::<St>(id("lines")).unwrap_or_default();
        state.traj = axes.is_some();
        if let Some(axes) = axes { state.xyz = axes; }
        data.insert_temp(id("lines"), state);
    });
}

/// Projected points of the last drawn 3D view ("lines" or "bars"); for tests.
pub fn geometry(ctx: &egui::Context, which: &str) -> Vec<Pos2> {
    let g = ctx.data(|d| d.get_temp::<St>(id(which))).unwrap_or_default().geo;
    g.lines.iter().flat_map(|l| l.1.clone()).chain(g.bars.iter().flat_map(|b| b.faces.iter().flat_map(|f| f.0))).collect()
}

/// Camera of the last drawn 3D view ("lines" or "bars"); for tests.
pub fn view(ctx: &egui::Context, which: &str) -> View {
    ctx.data(|d| d.get_temp::<St>(id(which))).unwrap_or_default().view
}

/// Lines: the 3D results tab, always drawn. Steady state: a "Tables | 3D" switch, and the bars when 3D is chosen.
/// Returns Some when the 3D view was drawn.
pub fn tab(ui: &mut egui::Ui, src: Source) -> Option<Shown> {
    let which = if matches!(src, Source::Lines { .. }) { "lines" } else { "bars" };
    let mut st: St = ui.data(|d| d.get_temp(id(which))).unwrap_or_default();
    let pal = Theme::current(ui.ctx()).palette;
    let mut export = None;
    let copy_feedback = CopyFeedback::new(ui, ("plot3d_png", which));
    ui.horizontal_wrapped(|ui| {
        if which == "lines" { st.on = true; } else {
            let mut i = st.on as usize;
            ui.add(SegmentedControl::new(&mut i, ["Tables", "3D"]).size(SegmentedSize::Large).id_salt(("p3", which)));
            st.on = i == 1;
        }
        if !st.on { return; }
        if let Source::Lines { traj: Some((_, opts)), .. } = &src {
            let mut i = st.traj as usize;
            ui.add(SegmentedControl::new(&mut i, ["Series", "Trajectory"]).size(SegmentedSize::Large).id_salt("p3mode"));
            st.traj = i == 1;
            if st.traj {
                if st.xyz.iter().any(|n| !opts.contains(n)) { st.xyz = default_xyz(opts); }
                if ui.add(egui::Button::new("Axes…").selected(st.axes).min_size(vec2(0.0, H))).on_hover_text("Choose the X, Y and Z variables").clicked() { st.axes ^= true; }
                if st.axes {
                    for (k, n) in ["X", "Y", "Z"].into_iter().zip(&mut st.xyz) {
                        ui.label(k);
                        egui::ComboBox::from_id_salt(("p3a", k)).selected_text(n.as_str()).show_ui(ui, |ui| {
                            for o in *opts { ui.selectable_value(n, o.clone(), o); }
                        });
                    }
                } else {
                    ui.label(egui::RichText::new(st.xyz.join(" × ")).color(pal.text_muted));
                }
            }
        }
        if ui.add(egui::Button::new("Reset view").min_size(vec2(0.0, H))).on_hover_text("Back to the starting angle, zoom and position (or double-click the plot)").clicked() { st.view = st.view.reset(); }
        if ui.add(egui::Button::new("Box").selected(st.view.boxed).min_size(vec2(0.0, H))).on_hover_text("Show or hide the box outline around the plot").clicked() { st.view.boxed ^= true; }
        for (label, k) in [("Export PNG", "png"), ("Export PDF", "pdf")] {
            if ui.add(egui::Button::new(label).min_size(vec2(0.0, H))).clicked() { export = Some(k); }
        }
        let copied = copy_feedback.visible(ui);
        let (label, name) = if copied { ("✓ Copied", "Copied") } else { ("Copy PNG", "Copy PNG") };
        if ui.add(egui::Button::new(label).min_size(vec2(0.0, H))).accessible_name(name).clicked() { export = Some("copy"); }
        ui.add(egui::Label::new(egui::RichText::new("Drag to rotate. Scroll or pinch to zoom. Double-click-drag or right-drag to move.").color(pal.text_muted)).truncate());
    });
    if !st.on { ui.data_mut(|d| d.insert_temp(id(which), st)); return None; }
    // trajectory: draw the chosen columns as one path instead of the series
    let names = st.xyz.clone();
    let (pts, traj) = match &src {
        Source::Lines { series, traj: Some((t, _)), .. } if st.traj => {
            let dark = crate::workspaces::plot_dark(ui.ctx());
            let color = series.iter().enumerate().find(|(_, s)| s.name == names[2]).map_or(pal.blue, |(i, s)| color_of(s, i, dark));
            (path(t, &names), Some(color))
        }
        _ => (vec![], None),
    };
    let src = match traj { Some(color) => Source::Path { names: [&names[0], &names[1], &names[2]], pts: &pts, color }, None => src };
    let traj = traj.map(|_| names.clone());

    let mut empty = None;
    let (m, title) = match &src {
        Source::Steady(ss) => {
            ui.add(SegmentedControl::new(&mut st.matrix, MATRICES.map(|m| m.0)).size(SegmentedSize::Large).id_salt("p3m"));
            ui.horizontal(|ui| {
                ui.add_sized([92.0, H + 6.0], egui::Label::new("Color Scheme"));
                egui::ComboBox::from_id_salt("p3s").selected_text(st.cmap.name()).show_ui(ui, |ui| {
                    for c in Cmap::ALL { ui.selectable_value(&mut st.cmap, c, c.name()); }
                });
                ui.add_space(12.0);
                ui.add(Checkbox::new(&mut st.auto_z, "Autoscale Z"));
                if !st.auto_z {
                    let (lo, hi) = st.z;
                    ui.label("Z Minimum");
                    ui.add_sized([84.0, H], egui::DragValue::new(&mut st.z.0).speed(0.01).range(f64::MIN..=hi - 1e-9));
                    ui.label("Z Maximum");
                    ui.add_sized([84.0, H], egui::DragValue::new(&mut st.z.1).speed(0.01).range(lo + 1e-9..=f64::MAX));
                }
            });
            let m = [&ss.concentration_control, &ss.flux_control, &ss.elasticities, &ss.jacobian][st.matrix];
            let (_, long, _) = MATRICES[st.matrix];
            if m.rows.is_empty() || m.columns.is_empty() {
                empty = Some(format!("No {}: the model needs at least one reaction and one floating species. Add them, then press Compute (⌘↵).", long.to_lowercase()));
            }
            (Some(m), format!("{long}    {} rows × {} columns", m.rows.len(), m.columns.len()))
        }
        Source::Lines { .. } | Source::Path { .. } => (None, String::new()),
    };

    let (rect, resp) = ui.allocate_exact_size(ui.available_size().max(vec2(200.0, 200.0)), Sense::click_and_drag());
    let resp = resp.on_hover_cursor(egui::CursorIcon::Grab);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, "3D view"));
    if resp.drag_started() {
        // pan: right/middle drag, Shift-drag, or a drag whose press follows a click at the same place (double-click-drag)
        let (delay, primary) = (ui.options(|o| o.input_options.max_double_click_delay), resp.dragged_by(egui::PointerButton::Primary));
        st.panning = ui.input(|i| {
            let again = i.pointer.press_start_time().is_some_and(|t| t - st.click.0 < delay)
                && i.pointer.press_origin().is_some_and(|p| p.distance(st.click.1) < 6.0);
            again || i.modifiers.shift || !primary
        });
    }
    if resp.dragged() {
        let d = resp.drag_delta();
        if st.panning { st.view.pan += d; } else {
            st.view.yaw -= d.x * 0.008;
            st.view.pitch = (st.view.pitch + d.y * 0.008).clamp(-1.45, 1.45);
        }
    }
    if resp.clicked() { st.click = (ui.input(|i| i.time), resp.interact_pointer_pos().unwrap_or_default()); }
    if resp.hovered() {
        // wheel / trackpad scroll and pinch (or Ctrl+scroll); taken here so a parent scroll area does not also scroll
        let (s, pinch) = ui.input_mut(|i| (std::mem::take(&mut i.smooth_scroll_delta).y, i.zoom_delta()));
        let f = (st.view.zoom * pinch * (s * 0.003).exp()).clamp(0.3, 6.0) / st.view.zoom;
        // zoom about the view centre: the pan offset scales with the plot
        if f != 1.0 { st.view.zoom *= f; st.view.pan *= f; }
    }
    if resp.double_clicked() { st.view = st.view.reset(); }

    let painter = ui.painter_at(rect);
    let plot_pal = crate::workspaces::plot_palette(ui.ctx()).0;
    painter.rect_filled(rect, 4.0, plot_pal.card);
    if let Some(e) = empty {
        painter.text(rect.center(), Align2::CENTER_CENTER, e, FontId::proportional(13.0), plot_pal.text_muted);
        ui.data_mut(|d| d.insert_temp(id(which), st));
        return Some(Shown { rect, export, traj, copy_feedback });
    }
    draw(ui, &painter, rect, &mut st, &src, m, &title, resp.hover_pos());
    ui.data_mut(|d| d.insert_temp(id(which), st));
    Some(Shown { rect, export, traj, copy_feedback })
}

/// Axis description: either numeric (min, max) or category names.
struct Axis { title: String, cats: Vec<String>, lo: f64, hi: f64 }
impl Axis {
    /// value (or category index) -> box coordinate in [-e, e]
    fn map(&self, v: f64, e: f32) -> f32 {
        let t = if self.cats.is_empty() { (v - self.lo) / (self.hi - self.lo) } else { (v + 0.5) / self.cats.len() as f64 };
        ((t * 2.0 - 1.0) as f32) * e
    }
    fn ticks(&self) -> Vec<(f64, String)> {
        if !self.cats.is_empty() { return self.cats.iter().enumerate().map(|(i, c)| (i as f64, c.clone())).collect(); }
        let raw = (self.hi - self.lo) / 5.0;
        let p = 10f64.powf(raw.log10().floor());
        let step = p * match raw / p { f if f < 1.5 => 1.0, f if f < 3.0 => 2.0, f if f < 7.0 => 5.0, _ => 10.0 };
        let dec = (-step.log10().floor()).max(0.0) as usize;
        let mut v = (self.lo / step).ceil() * step;
        let mut out = vec![];
        while v <= self.hi + step * 1e-6 {
            let t = if v.abs() < step * 1e-6 { "0".into() } else if step >= 1e-3 && v.abs() < 1e6 { format!("{v:.dec$}") } else if step < 1e-3 { crate::workspaces::tick_num(v, step) } else { num(v) };
            out.push((v, t));
            v += step;
        }
        out
    }
}

fn range(it: impl Iterator<Item = f64>) -> (f64, f64) {
    let (lo, hi) = it.filter(|v| v.is_finite()).fold((f64::INFINITY, f64::NEG_INFINITY), |a, v| (a.0.min(v), a.1.max(v)));
    if !lo.is_finite() { return (0.0, 1.0); }
    if hi - lo < 1e-12 { (lo - 0.5, hi + 0.5) } else { (lo, hi) }
}

fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t.clamp(0.0, 1.0)) as u8;
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}
fn shade(c: Color32, k: f32) -> Color32 { Color32::from_rgb((c.r() as f32 * k) as u8, (c.g() as f32 * k) as u8, (c.b() as f32 * k) as u8) }

/// Colour map of the 3D bars. Diverging and Coolwarm centre on 0; the others span [lo, hi].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Cmap { Diverging, Viridis, Plasma, Cividis, Coolwarm, Grayscale }
impl Cmap {
    const ALL: [Cmap; 6] = [Cmap::Diverging, Cmap::Viridis, Cmap::Plasma, Cmap::Cividis, Cmap::Coolwarm, Cmap::Grayscale];
    fn name(self) -> &'static str {
        match self { Cmap::Diverging => "Sign", Cmap::Viridis => "Viridis", Cmap::Plasma => "Plasma", Cmap::Cividis => "Cividis (colour-blind safe)", Cmap::Coolwarm => "Coolwarm", Cmap::Grayscale => "Grayscale" }
    }
    /// Evenly spaced control points (matplotlib's viridis, plasma, cividis at 0, ¼, ½, ¾, 1; Moreland's coolwarm).
    fn table(self) -> &'static [u32] {
        match self {
            Cmap::Diverging => &[],
            Cmap::Viridis => &[0x440154, 0x3B528B, 0x21918C, 0x5EC962, 0xFDE725],
            Cmap::Plasma => &[0x0D0887, 0x7E03A8, 0xCC4778, 0xF89540, 0xF0F921],
            Cmap::Cividis => &[0x00224E, 0x414D6B, 0x7C7B78, 0xBCAF6F, 0xFEE838],
            Cmap::Coolwarm => &[0x3B4CC0, 0x8DB0FE, 0xDDDDDD, 0xF49A7B, 0xB40426],
            Cmap::Grayscale => &[0x000000, 0xFFFFFF],
        }
    }
}

/// Linear interpolation through evenly spaced control points, t in [0, 1].
fn sample(tab: &[u32], t: f32) -> Color32 {
    let c = |x: u32| Color32::from_rgb((x >> 16) as u8, (x >> 8) as u8, x as u8);
    let t = t.clamp(0.0, 1.0) * (tab.len() - 1) as f32;
    let i = (t.floor() as usize).min(tab.len() - 2);
    lerp(c(tab[i]), c(tab[i + 1]), t - i as f32)
}

/// Bar colour for value v. Sign: red below 0, green above, paler toward 0 (symmetric).
/// Coolwarm: blue below 0, red above, neutral at 0, symmetric. The rest: over [lo, hi].
fn bar_color(v: f64, lo: f64, hi: f64, cmap: Cmap, pal: &elegance::Palette) -> Color32 {
    let m = lo.abs().max(hi.abs()).max(1e-300);
    match cmap {
        Cmap::Diverging => lerp(pal.text_faint, if v < 0.0 { pal.red } else { pal.green }, 0.25 + 0.75 * (v.abs() / m) as f32),
        Cmap::Coolwarm => sample(cmap.table(), (0.5 + 0.5 * v / m) as f32),
        _ => sample(cmap.table(), ((v - lo) / (hi - lo)) as f32),
    }
}

#[allow(clippy::too_many_arguments)]
fn draw(ui: &egui::Ui, painter: &egui::Painter, rect: Rect, st: &mut St, src: &Source, m: Option<&NamedMatrix>, title: &str, hover: Option<Pos2>) {
    let (pal, dark) = crate::workspaces::plot_palette(ui.ctx());
    let font = FontId::proportional(13.0);
    let bars = m.is_some();
    // plot area: leave room for the title (bars) and the colour bar on the right
    let area = Rect::from_min_max(rect.min + vec2(0.0, if bars { 26.0 } else { 0.0 }), rect.max - vec2(if bars { 90.0 } else { 0.0 }, 0.0));

    // axes
    let (ax, ay, az, e) = match (src, m) {
        (Source::Path { names, pts, .. }, _) => {
            let a = |k: usize| { let (lo, hi) = range(pts.iter().map(|p| p[k])); Axis { title: names[k].to_string(), cats: vec![], lo, hi } };
            (a(0), a(1), a(2), [1.0, 1.0, 0.8])
        }
        (Source::Lines { x, z, series, .. }, _) => {
            let (x0, x1) = range(series.iter().flat_map(|s| s.points.iter().map(|p| p[0])));
            let (z0, z1) = range(series.iter().flat_map(|s| s.points.iter().map(|p| p[1])));
            let mut seen = HashSet::new();
            let names = series.iter().filter(|s| seen.insert(&s.name)).map(|s| s.name.clone()).collect();
            (Axis { title: x.to_string(), cats: vec![], lo: x0, hi: x1 }, Axis { title: "Variable".into(), cats: names, lo: 0.0, hi: 0.0 },
             Axis { title: z.to_string(), cats: vec![], lo: z0, hi: z1 }, [1.0, 0.8, 0.7])
        }
        (_, Some(m)) => {
            let (lo, hi) = range(m.values.iter().flatten().copied().chain([0.0]));
            let (lo, hi) = if st.auto_z { st.z = (lo, hi); (lo, hi) } else { st.z };
            let [xt, yt, zt] = MATRICES[st.matrix].2;
            let d = (m.rows.len() as f32 / m.columns.len() as f32).clamp(0.4, 1.6);
            (Axis { title: xt.into(), cats: m.columns.clone(), lo: 0.0, hi: 0.0 }, Axis { title: yt.into(), cats: m.rows.clone(), lo: 0.0, hi: 0.0 },
             Axis { title: zt.into(), cats: vec![], lo, hi }, [1.0, d * 0.8, 0.7])
        }
        _ => return,
    };
    let v = st.view;
    // fit the box as seen from the starting view (so rotating does not rescale it) inside the area minus room for tick labels and titles
    let label_w = ax.cats.iter().chain(&ay.cats).map(|t| painter.layout_no_wrap(t.clone(), font.clone(), pal.text).size().x).fold(48.0f32, f32::max);
    let (mx, my) = ((label_w + 44.0).min(area.width() * 0.3), 44.0);
    let (mut lo, mut hi) = (vec2(f32::MAX, f32::MAX), vec2(f32::MIN, f32::MIN));
    for i in 0..8 {
        let q = project([e[0] * if i & 1 == 0 { -1.0 } else { 1.0 }, e[1] * if i & 2 == 0 { -1.0 } else { 1.0 }, e[2] * if i & 4 == 0 { -1.0 } else { 1.0 }], &View::default());
        (lo, hi) = (lo.min(vec2(q[0], -q[1])), hi.max(vec2(q[0], -q[1])));
    }
    let span = (hi - lo).max(vec2(1e-3, 1e-3));
    let scale = ((area.width() - 2.0 * mx) / span.x).min((area.height() - 2.0 * my) / span.y).max(10.0) * v.zoom;
    // keep at least ~40 pt of the plot inside the view
    let reach = (area.size() + span * scale) / 2.0 - vec2(40.0, 40.0);
    st.view.pan = st.view.pan.clamp(-reach.max(egui::Vec2::ZERO), reach.max(egui::Vec2::ZERO));
    let v = st.view;
    let center = area.center() - (lo + span / 2.0) * scale + v.pan;
    let to_screen = |p: [f32; 3]| { let q = project(p, &v); pos2(center.x + q[0] * scale, center.y - q[1] * scale) };
    let depth = |p: [f32; 3]| project(p, &v)[2];

    // cache: rebuild when data, view, canvas or z range change
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (v.yaw.to_bits(), v.pitch.to_bits(), v.zoom.to_bits(), v.pan.x.to_bits(), v.pan.y.to_bits(), v.boxed, st.matrix, st.cmap, dark).hash(&mut h);
    [area.min.x, area.min.y, area.max.x, area.max.y].map(f32::to_bits).hash(&mut h);
    [az.lo, az.hi].map(f64::to_bits).hash(&mut h);
    match (src, m) {
        (Source::Lines { series, .. }, _) => for s in *series { s.name.hash(&mut h); for p in &s.points { p.map(f64::to_bits).hash(&mut h); } },
        (Source::Path { names, pts, .. }, _) => { ("path", names).hash(&mut h); for p in *pts { p.map(f64::to_bits).hash(&mut h); } }
        (_, Some(m)) => { m.rows.hash(&mut h); m.columns.hash(&mut h); for r in &m.values { for x in r { x.to_bits().hash(&mut h); } } }
        _ => {}
    }
    let key = h.finish();
    if key != st.key {
        let mut g = Geo::default();
        match (src, m) {
            (Source::Lines { series, .. }, _) => {
                let mut order: Vec<usize> = (0..series.len()).collect();
                // Replicates with the same label share a lane.
                let lanes: HashMap<_, _> = ay.cats.iter().enumerate().map(|(i, name)| (name, ay.map(i as f64, e[1]))).collect();
                let y: Vec<_> = series.iter().map(|s| lanes[&s.name]).collect();
                let yd = |i: usize| depth([0.0, y[i], 0.0]);
                order.sort_by(|a, b| yd(*b).total_cmp(&yd(*a)));
                g.lines = order.into_iter().map(|i| {
                    (i, series[i].points.iter().map(|p| to_screen([ax.map(p[0], e[0]), y[i], az.map(p[1].clamp(az.lo, az.hi), e[2])])).collect())
                }).collect();
            }
            (Source::Path { pts, .. }, _) => {
                g.lines = vec![(0, pts.iter().map(|p| to_screen([ax.map(p[0], e[0]), ay.map(p[1], e[1]), az.map(p[2], e[2])])).collect())];
            }
            (_, Some(m)) => {
                let (hw, hd) = (0.36 * 2.0 * e[0] / m.columns.len() as f32, 0.36 * 2.0 * e[1] / m.rows.len() as f32);
                let z0 = az.map(0.0f64.clamp(az.lo, az.hi), e[2]);
                let mut bars: Vec<(f32, Bar)> = vec![];
                for (r, row) in m.values.iter().enumerate() {
                    for (c, &val) in row.iter().enumerate() {
                        if !val.is_finite() { continue; }
                        let (x, y, z1) = (ax.map(c as f64, e[0]), ay.map(r as f64, e[1]), az.map(val.clamp(az.lo, az.hi), e[2]));
                        let (zl, zh) = (z0.min(z1), z0.max(z1).max(z0.min(z1) + 0.004));
                        let col = bar_color(val, az.lo, az.hi, st.cmap, &pal);
                        let k = |dx: f32, dy: f32, dz: f32| to_screen([x + dx * hw, y + dy * hd, if dz > 0.0 { zh } else { zl }]);
                        // (outward normal, corners, light): back faces culled by the normal's depth
                        let faces = [([0.0, 0.0, 1.0], [k(-1., -1., 1.), k(1., -1., 1.), k(1., 1., 1.), k(-1., 1., 1.)], 1.0),
                                     ([0.0, 0.0, -1.0], [k(-1., -1., -1.), k(1., -1., -1.), k(1., 1., -1.), k(-1., 1., -1.)], 0.55),
                                     ([1.0, 0.0, 0.0], [k(1., -1., -1.), k(1., 1., -1.), k(1., 1., 1.), k(1., -1., 1.)], 0.78),
                                     ([-1.0, 0.0, 0.0], [k(-1., -1., -1.), k(-1., 1., -1.), k(-1., 1., 1.), k(-1., -1., 1.)], 0.78),
                                     ([0.0, 1.0, 0.0], [k(-1., 1., -1.), k(1., 1., -1.), k(1., 1., 1.), k(-1., 1., 1.)], 0.64),
                                     ([0.0, -1.0, 0.0], [k(-1., -1., -1.), k(1., -1., -1.), k(1., -1., 1.), k(-1., -1., 1.)], 0.64)];
                        let faces = faces.into_iter().filter(|f| depth(f.0) < 0.0).map(|f| (f.1, shade(col, f.2))).collect();
                        bars.push((depth([x, y, (zl + zh) / 2.0]), Bar { faces, r, c }));
                    }
                }
                // painter's algorithm: farthest first
                bars.sort_by(|a, b| b.0.total_cmp(&a.0));
                g.bars = bars.into_iter().map(|b| b.1).collect();
            }
            _ => {}
        }
        st.geo = g;
        st.key = key;
    }

    // floor grid (and the box's 12 edges when Box is on) behind the data
    let grid = Stroke::new(1.0, pal.border);
    let c = |sx: f32, sy: f32, sz: f32| to_screen([sx * e[0], sy * e[1], sz * e[2]]);
    if v.boxed {
        for s in [-1.0, 1.0] { for t in [-1.0, 1.0] {
            painter.line_segment([c(-1.0, s, t), c(1.0, s, t)], grid);
            painter.line_segment([c(s, -1.0, t), c(s, 1.0, t)], grid);
            painter.line_segment([c(s, t, -1.0), c(s, t, 1.0)], grid);
        } }
    }
    let fl = -1.0; // floor z
    for (val, _) in ax.ticks() { let x = ax.map(val, e[0]); painter.line_segment([to_screen([x, -e[1], fl * e[2]]), to_screen([x, e[1], fl * e[2]])], grid); }
    for (val, _) in ay.ticks() { let y = ay.map(val, e[1]); painter.line_segment([to_screen([-e[0], y, fl * e[2]]), to_screen([e[0], y, fl * e[2]])], grid); }

    // data
    if let (Source::Lines { series, .. }, None) = (src, m) {
        for (i, pts) in &st.geo.lines {
            let col = color_of(&series[*i], *i, dark);
            painter.add(egui::Shape::line(pts.clone(), Stroke::new(1.8, col)));
        }
    }
    if let Source::Path { color, .. } = src {
        for (_, pts) in &st.geo.lines { painter.add(egui::Shape::line(pts.clone(), Stroke::new(1.4, *color))); }
    }
    for b in &st.geo.bars {
        for (q, col) in &b.faces { painter.add(egui::Shape::convex_polygon(q.to_vec(), *col, Stroke::new(0.6, shade(*col, 0.8)))); }
    }

    // axes: x and y run along the front floor edges, z up the leftmost vertical edge
    let front = |a: [f32; 3], b: [f32; 3]| if depth(a) < depth(b) { 1.0 } else { -1.0 };
    let sy = front([0.0, e[1], -e[2]], [0.0, -e[1], -e[2]]);
    let sx = front([e[0], 0.0, -e[2]], [-e[0], 0.0, -e[2]]);
    let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
    let (zx, zy) = corners.into_iter().filter(|k| *k != (sx, sy)).min_by(|a, b| c(a.0, a.1, 0.0).x.total_cmp(&c(b.0, b.1, 0.0).x)).unwrap();
    let mid = to_screen([0.0, 0.0, 0.0]);
    let tick_col = pal.text_muted;
    let axis = |a: &Axis, at: &dyn Fn(f32) -> [f32; 3], ext: f32, clear: f32| {
        let (p0, p1) = (to_screen(at(-ext)), to_screen(at(ext)));
        painter.line_segment([p0, p1], Stroke::new(1.2, pal.text_muted));
        let m2 = p0 + (p1 - p0) * 0.5;
        let dir = (m2 - mid).normalized();
        let dir = if dir.is_finite() { dir } else { vec2(0.0, 1.0) };
        let align = if dir.x < -0.35 { Align2::RIGHT_CENTER } else if dir.x > 0.35 { Align2::LEFT_CENTER } else if dir.y > 0.0 { Align2::CENTER_TOP } else { Align2::CENTER_BOTTOM };
        let ticks = a.ticks();
        // keep labels apart: show every k-th
        let len = (p1 - p0).length().max(1.0);
        let along = (p1 - p0) / len;
        let (lw, lh) = ticks.iter().map(|t| painter.layout_no_wrap(t.1.clone(), font.clone(), tick_col).size()).fold((0f32, 0f32), |m, s| (m.0.max(s.x), m.1.max(s.y)));
        // two labels collide only if they overlap both across and down: step needed along the edge
        let need = ((lw + 6.0) / along.x.abs().max(1e-3)).min((lh + 2.0) / along.y.abs().max(1e-3));
        let k = (need / (len / ticks.len().max(1) as f32)).ceil().max(1.0) as usize;
        for (j, (val, text)) in ticks.iter().enumerate() {
            let p = to_screen(at(a.map(*val, ext)));
            painter.line_segment([p, p + dir * 4.0], Stroke::new(1.0, pal.text_muted));
            if j % k == 0 && p.distance(p0) >= clear { painter.text(p + dir * 8.0, align, text, font.clone(), tick_col); }
        }
        let off = 12.0 + dir.x.abs() * lw + dir.y.abs() * lh + 6.0;
        painter.text(m2 + dir * off, align, &a.title, font.clone(), pal.text);
    };
    axis(&ax, &|t| [t, sy * e[1], -e[2]], e[0], 0.0);
    axis(&ay, &|t| [sx * e[0], t, -e[2]], e[1], 0.0);
    // the z axis starts at a corner the y axis labels; leave its bottom tick unlabelled there
    axis(&az, &|t| [zx * e[0], zy * e[1], t], e[2], 14.0);

    if bars {
        painter.text(rect.min + vec2(10.0, 8.0), Align2::LEFT_TOP, title, font.clone(), pal.text);
        // colour bar
        let cb = Rect::from_min_size(pos2(rect.max.x - 76.0, rect.center().y - rect.height() * 0.3), vec2(14.0, rect.height() * 0.6));
        let n = 48;
        for i in 0..n {
            let t = i as f64 / (n - 1) as f64;
            let val = az.hi - t * (az.hi - az.lo);
            let y = cb.min.y + cb.height() * i as f32 / n as f32;
            painter.rect_filled(Rect::from_min_size(pos2(cb.min.x, y), vec2(cb.width(), cb.height() / n as f32 + 0.5)), 0.0, bar_color(val, az.lo, az.hi, st.cmap, &pal));
        }
        painter.rect_stroke(cb, 0.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Outside);
        let mut marks = vec![(az.hi, cb.min.y), (az.lo, cb.max.y)];
        if az.lo < 0.0 && az.hi > 0.0 { marks.push((0.0, cb.min.y + cb.height() * (az.hi / (az.hi - az.lo)) as f32)); }
        for (val, y) in marks { painter.text(pos2(cb.max.x + 6.0, y), Align2::LEFT_CENTER, num(val), font.clone(), tick_col); }
    }

    // hover readout of the nearest point
    let Some(hp) = hover else { return };
    let mut read = None;
    let mut best = (14.0f32 * 14.0, None);
    for (i, pts) in &st.geo.lines {
        for (j, p) in pts.iter().enumerate() { let d = p.distance_sq(hp); if d < best.0 { best = (d, Some((*i, j, *p))); } }
    }
    match (src, best.1) {
        (Source::Lines { series, x, z, .. }, Some((i, j, p))) => {
            let pt = series[i].points[j];
            painter.circle(p, 4.0, color_of(&series[i], i, dark), Stroke::new(1.5, pal.text));
            read = Some(format!("{}\n{x} = {}\n{z} = {}", series[i].name, num(pt[0]), num(pt[1])));
        }
        (Source::Path { names, pts, color }, Some((_, j, p))) => {
            painter.circle(p, 4.0, *color, Stroke::new(1.5, pal.text));
            read = Some((0..3).map(|k| format!("{} = {}", names[k], num(pts[j][k]))).collect::<Vec<_>>().join("\n"));
        }
        _ => {}
    }
    if let Some(m) = m {
        let inside = |q: &[Pos2; 4]| { let s = |a: Pos2, b: Pos2| (b - a).x * (hp - a).y - (b - a).y * (hp - a).x; let v: Vec<f32> = (0..4).map(|i| s(q[i], q[(i + 1) % 4])).collect(); v.iter().all(|x| *x >= 0.0) || v.iter().all(|x| *x <= 0.0) };
        if let Some(b) = st.geo.bars.iter().rev().find(|b| b.faces.iter().any(|f| inside(&f.0))) {
            for (q, _) in &b.faces { painter.add(egui::Shape::closed_line(q.to_vec(), Stroke::new(1.5, pal.text))); }
            read = Some(format!("{} / {}\n{} = {}", m.rows[b.r], m.columns[b.c], az.title, num(m.values[b.r][b.c])));
        }
    }
    if let Some(t) = read {
        let g = painter.layout_no_wrap(t, font, pal.text);
        let mut r = Rect::from_min_size(hp + vec2(14.0, 14.0), g.size() + vec2(16.0, 10.0));
        if r.max.x > rect.max.x { r = r.translate(vec2(-r.width() - 28.0, 0.0)); }
        if r.max.y > rect.max.y { r = r.translate(vec2(0.0, -r.height() - 28.0)); }
        painter.rect(r, 4.0, pal.input_bg, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
        painter.galley(r.min + vec2(8.0, 5.0), g, pal.text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The trajectory takes the chosen columns, in the chosen order: each coordinate's range is its column's.
    #[test]
    fn path_uses_chosen_columns() {
        let t = Table { columns: ["time", "a", "b", "c"].map(String::from).to_vec(),
            rows: (0..50).map(|i| { let s = i as f64; vec![s, s.sin(), 10.0 + s * 2.0, -s * s] }).collect() };
        let names = ["c", "time", "a"].map(String::from);
        let p = path(&t, &names);
        assert_eq!(p.len(), 50);
        for (k, n) in names.iter().enumerate() {
            let col = t.columns.iter().position(|c| c == n).unwrap();
            assert_eq!(range(p.iter().map(|q| q[k])), range(t.column(col)), "{n}");
        }
        assert!(path(&t, &["a", "b", "nope"].map(String::from)).is_empty());
        assert_eq!(default_xyz(&t.columns), ["a", "b", "c"].map(String::from));
        assert_eq!(default_xyz(&["time".into(), "a".into()]), ["a", "time", "time"].map(String::from));
    }
    #[test]
    fn colormaps_hit_their_tables() {
        let pal = elegance::Theme::slate().palette;
        let c = |x: u32| Color32::from_rgb((x >> 16) as u8, (x >> 8) as u8, x as u8);
        for m in Cmap::ALL.into_iter().filter(|m| *m != Cmap::Diverging) {
            let t = m.table();
            let (lo, hi) = if m == Cmap::Coolwarm { (-2.0, 2.0) } else { (1.0, 3.0) };
            assert_eq!(bar_color(lo, lo, hi, m, &pal), c(t[0]), "{m:?} low end");
            assert_eq!(bar_color(hi, lo, hi, m, &pal), c(t[t.len() - 1]), "{m:?} high end");
        }
        // diverging maps centre on 0, also for a lopsided range
        assert_eq!(bar_color(0.0, -1.0, 4.0, Cmap::Coolwarm, &pal), c(0xDDDDDD));
        assert_eq!(bar_color(0.0, -1.0, 4.0, Cmap::Diverging, &pal), lerp(pal.text_faint, pal.green, 0.25));
    }
}
