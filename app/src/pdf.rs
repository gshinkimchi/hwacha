//! Plot as vector PDF (#14, #16): the shapes egui painted inside the plot rect this frame
//! (lines, segments, rects, circles, polygons, meshes, text), written as PDF paths and text.
//! Shared by the 2D plot and both 3D views. One point on screen is one PDF point.
use egui::epaint::{ClippedShape, ColorMode, Shape};
use egui::{Color32, Context, Order, Pos2, Rect};
use std::fmt::Write;

/// The plot inside `r` as a one-page PDF. Call after the plot was drawn in this frame.
pub fn plot(ctx: &Context, r: Rect) -> Vec<u8> {
    let mut layers: Vec<_> = ctx.memory(|m| m.layer_ids().collect());
    if !layers.contains(&egui::LayerId::background()) { layers.insert(0, egui::LayerId::background()); }
    let mut s = String::new();
    ctx.graphics(|g| {
        // tooltips and toasts float above the plot: leave them out
        for l in layers.iter().filter(|l| matches!(l.order, Order::Background | Order::Middle)) {
            draw_shapes(&mut s, g.get(*l).into_iter().flat_map(|p| p.all_entries()), r);
        }
    });
    document(r.width(), r.height(), &s)
}

/// Write an entire offscreen figure, including any plots outside the on-screen scroll area.
pub(crate) fn from_shapes(shapes: &[ClippedShape], r: Rect) -> Vec<u8> {
    let mut s = String::new();
    draw_shapes(&mut s, shapes, r);
    document(r.width(), r.height(), &s)
}

fn draw_shapes<'a>(s: &mut String, shapes: impl IntoIterator<Item = &'a ClippedShape>, r: Rect) {
    for c in shapes {
        let clip = c.clip_rect.intersect(r);
        if !clip.is_positive() || !c.shape.visual_bounding_rect().intersects(clip) { continue; }
        let _ = writeln!(s, "q {} re W n", rect(clip, r));
        shape(s, &c.shape, r);
        s.push_str("Q\n");
    }
}

fn document(w: f32, h: f32, content: &str) -> Vec<u8> {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w:.2} {h:.2}] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /ExtGState << {} >> >> >>",
            (0..=20).map(|k| format!("/f{k} << /ca {0} >> /s{k} << /CA {0} >>", k as f32 / 20.0)).collect::<String>()),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
    ];
    let mut out = String::from("%PDF-1.4\n");
    let mut at = vec![];
    for (i, o) in objs.iter().enumerate() { at.push(out.len()); let _ = write!(out, "{} 0 obj\n{o}\nendobj\n", i + 1); }
    let xref = out.len();
    let _ = write!(out, "xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1);
    for a in at { let _ = write!(out, "{a:010} 00000 n \n"); }
    let _ = write!(out, "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1);
    out.into_bytes()
}

/// Screen point -> PDF point (origin bottom-left of the plot rect).
fn pt(p: Pos2, r: Rect) -> String { format!("{:.2} {:.2}", p.x - r.min.x, r.max.y - p.y) }
fn rect(x: Rect, r: Rect) -> String { format!("{} {:.2} {:.2}", pt(x.left_bottom(), r), x.width(), x.height()) }
/// Colour operator `op` (`rg` fill, `RG` stroke) plus its opacity (`/f` or `/s` graphics state, in 5% steps).
/// `None` when fully transparent (or additive, used only by the hover rulers).
fn rgb(c: Color32, op: &str) -> Option<String> {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    let gs = if op == "rg" { 'f' } else { 's' };
    (a > 0).then(|| format!("{:.3} {:.3} {:.3} {op} /{gs}{} gs", r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, (a as f32 / 255.0 * 20.0).round()))
}
fn poly(s: &mut String, pts: &[Pos2], r: Rect) {
    for (i, p) in pts.iter().enumerate() { let _ = write!(s, "{} {} ", pt(*p, r), if i == 0 { "m" } else { "l" }); }
}
/// Fill (`f`) and/or stroke (`S`) the path just written; closed paths use `h`.
fn paint(s: &mut String, fill: Color32, stroke: Option<(f32, Color32)>, closed: bool) {
    let f = rgb(fill, "rg");
    let st = stroke.filter(|(w, _)| *w > 0.0).and_then(|(w, c)| rgb(c, "RG").map(|c| (w, c)));
    if let Some(c) = &f { let _ = write!(s, "{c} "); }
    if let Some((w, c)) = &st { let _ = write!(s, "{w:.2} w {c} "); }
    s.push_str(match (f.is_some(), st.is_some(), closed) { (true, true, _) => "b\n", (true, false, _) => "f\n", (false, true, true) => "s\n", (false, true, false) => "S\n", _ => "n\n" });
}

fn shape(s: &mut String, sh: &Shape, r: Rect) {
    match sh {
        Shape::Vec(v) => for x in v { shape(s, x, r) },
        Shape::LineSegment { points, stroke } => { poly(s, points, r); paint(s, Color32::TRANSPARENT, Some((stroke.width, stroke.color)), false) }
        Shape::Path(p) => {
            poly(s, &p.points, r);
            let c = match &p.stroke.color { ColorMode::Solid(c) => *c, ColorMode::UV(_) => Color32::TRANSPARENT };
            paint(s, p.fill, Some((p.stroke.width, c)), p.closed)
        }
        Shape::Rect(x) => { let _ = write!(s, "{} re ", rect(x.rect, r)); paint(s, x.fill, Some((x.stroke.width, x.stroke.color)), true) }
        Shape::Circle(c) => {
            // four Bézier quarter arcs, counter-clockwise from the right
            let (k, o, x, y) = (0.5523 * c.radius, c.radius, c.center.x - r.min.x, r.max.y - c.center.y);
            let _ = write!(s, "{:.2} {y:.2} m ", x + o);
            for [a, b, d, e, f, g] in [[o, k, k, o, 0.0, o], [-k, o, -o, k, -o, 0.0], [-o, -k, -k, -o, 0.0, -o], [k, -o, o, -k, o, 0.0]] {
                let _ = write!(s, "{:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c ", x + a, y + b, x + d, y + e, x + f, y + g);
            }
            paint(s, c.fill, Some((c.stroke.width, c.stroke.color)), true)
        }
        Shape::Mesh(m) => for t in m.indices.chunks_exact(3) {
            let v = |i: u32| m.vertices[i as usize].pos;
            poly(s, &[v(t[0]), v(t[1]), v(t[2])], r);
            paint(s, m.vertices[t[0] as usize].color, None, true)
        },
        Shape::Text(t) => {
            let Some(sec) = t.galley.job.sections.first() else { return };
            let mut color = t.override_text_color.unwrap_or(sec.format.color);
            if color == Color32::PLACEHOLDER { color = t.fallback_color; }
            let Some(c) = rgb(color, "rg") else { return };
            let (sin, cos) = t.angle.sin_cos();
            let _ = write!(s, "BT {c} /F1 {:.2} Tf ", sec.format.font_id.size);
            // each glyph at egui's own position, so the PDF matches the screen whatever the font widths
            for row in &t.galley.rows {
                for g in &row.glyphs {
                    let o = row.pos.to_vec2() + g.pos.to_vec2(); // g.pos.y is the baseline
                    let p = t.pos + egui::vec2(o.x * cos - o.y * sin, o.x * sin + o.y * cos);
                    let _ = write!(s, "{cos:.4} {:.4} {sin:.4} {cos:.4} {} Tm ({}) Tj ", -sin, pt(p, r), esc(g.chr));
                }
            }
            s.push_str("ET\n");
        }
        _ => {} // ellipses, bands, Béziers and callbacks: not used by the plots
    }
}

/// One char as a PDF string body in WinAnsi. ponytail: non-Latin-1 (Greek, ∂) prints as `?`; embed a font if that matters.
fn esc(c: char) -> String {
    match c { '(' | ')' | '\\' => format!("\\{c}"), ' '..='~' => c.to_string(), c if (c as u32) < 256 => format!("\\{:03o}", c as u32), _ => "?".into() }
}
