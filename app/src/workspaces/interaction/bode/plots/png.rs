//! Rasterize the offscreen chart through the same SVG renderer used for pathway PNGs.
use egui::epaint::{ClippedShape, ColorMode, Shape};
use egui::{Color32, Pos2, Rect};
use std::fmt::Write;

pub(super) fn from_shapes(shapes: &[ClippedShape], bounds: Rect) -> Result<Vec<u8>, String> {
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{}" height="{}" viewBox="{} {} {} {}">"#,
        bounds.width().ceil(),
        bounds.height().ceil(),
        bounds.min.x,
        bounds.min.y,
        bounds.width(),
        bounds.height()
    );
    let mut previous_clip = None;
    for (id, shape) in shapes.iter().enumerate() {
        let clip = shape.clip_rect.intersect(bounds);
        if !clip.is_positive() || !shape.shape.visual_bounding_rect().intersects(clip) {
            continue;
        }
        if previous_clip != Some(clip) {
            if previous_clip.is_some() {
                svg.push_str("</g>");
            }
            let _ = write!(
                svg,
                r#"<clipPath id="clip{id}"><rect {}/></clipPath><g clip-path="url(#clip{id})">"#,
                rect(clip)
            );
            previous_clip = Some(clip);
        }
        draw(&mut svg, &shape.shape);
    }
    if previous_clip.is_some() {
        svg.push_str("</g>");
    }
    svg.push_str("</svg>");
    pd_export::svg_to_pixmap(&svg)
        .map_err(|e| e.to_string())?
        .encode_png()
        .map_err(|e| e.to_string())
}

fn rect(r: Rect) -> String {
    format!(
        r#"x="{:.2}" y="{:.2}" width="{:.2}" height="{:.2}""#,
        r.min.x,
        r.min.y,
        r.width(),
        r.height()
    )
}

fn color(c: Color32, attr: &str) -> String {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    format!(
        r##"{attr}="#{r:02x}{g:02x}{b:02x}" {attr}-opacity="{:.3}""##,
        f32::from(a) / 255.0
    )
}

fn stroke(c: Color32, width: f32) -> String {
    format!(
        r#"{} stroke-width="{width:.2}" stroke-linecap="round" stroke-linejoin="round""#,
        color(c, "stroke")
    )
}

fn path(svg: &mut String, points: &[Pos2], closed: bool, fill: Color32, line: Color32, width: f32) {
    let Some((first, rest)) = points.split_first() else {
        return;
    };
    let _ = write!(svg, r#"<path d="M{:.2} {:.2}"#, first.x, first.y);
    for p in rest {
        let _ = write!(svg, "L{:.2} {:.2}", p.x, p.y);
    }
    if closed {
        svg.push('Z');
    }
    let _ = write!(svg, "\" {} {}/>", color(fill, "fill"), stroke(line, width));
}

fn draw(svg: &mut String, shape: &Shape) {
    match shape {
        Shape::Vec(shapes) => {
            for shape in shapes {
                draw(svg, shape);
            }
        }
        Shape::LineSegment { points, stroke } => {
            path(
                svg,
                points,
                false,
                Color32::TRANSPARENT,
                stroke.color,
                stroke.width,
            );
        }
        Shape::Path(p) => {
            let line = match &p.stroke.color {
                ColorMode::Solid(c) => *c,
                _ => Color32::TRANSPARENT,
            };
            path(svg, &p.points, p.closed, p.fill, line, p.stroke.width);
        }
        Shape::Rect(r) => {
            let _ = write!(
                svg,
                r#"<rect {} rx="{}" {} {}/>"#,
                rect(r.rect),
                r.corner_radius.nw,
                color(r.fill, "fill"),
                stroke(r.stroke.color, r.stroke.width)
            );
        }
        Shape::Circle(c) => {
            let _ = write!(
                svg,
                r#"<circle cx="{}" cy="{}" r="{}" {} {}/>"#,
                c.center.x,
                c.center.y,
                c.radius,
                color(c.fill, "fill"),
                stroke(c.stroke.color, c.stroke.width)
            );
        }
        Shape::Mesh(m) => {
            for tri in m.indices.chunks_exact(3) {
                let vertices = [tri[0], tri[1], tri[2]].map(|i| m.vertices[i as usize]);
                path(
                    svg,
                    &vertices.map(|v| v.pos),
                    true,
                    vertices[0].color,
                    Color32::TRANSPARENT,
                    0.0,
                );
            }
        }
        Shape::Text(t) => {
            let Some(section) = t.galley.job.sections.first() else {
                return;
            };
            let mut ink = t.override_text_color.unwrap_or(section.format.color);
            if ink == Color32::PLACEHOLDER {
                ink = t.fallback_color;
            }
            let _ = write!(
                svg,
                r#"<g transform="translate({} {}) rotate({})" {}>"#,
                t.pos.x,
                t.pos.y,
                t.angle.to_degrees(),
                color(ink, "fill")
            );
            let size = f64::from(section.format.font_id.size);
            for row in &t.galley.rows {
                for glyph in &row.glyphs {
                    let origin = row.pos.to_vec2() + glyph.pos.to_vec2();
                    let mut utf8 = [0; 4];
                    let d = pd_core::text::text_path(
                        glyph.chr.encode_utf8(&mut utf8),
                        size,
                        f64::from(origin.x),
                        f64::from(origin.y),
                    );
                    if !d.is_empty() {
                        let _ = write!(svg, r#"<path d="{d}"/>"#);
                    }
                }
            }
            svg.push_str("</g>");
        }
        _ => {}
    }
}
