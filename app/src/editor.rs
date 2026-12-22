//! Antimony editor: monospace text with line numbers, syntax colours and an undo history that
//! also covers edits made by the app (examples, history restore, proposals, slider sets).
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, Key, KeyboardShortcut, Modifiers};
use elegance::Theme;

const KEYWORDS: &[&str] = &[
    "model", "module", "end", "species", "compartment", "const", "var", "in", "at", "after", "function", "unit", "is",
    "import", "formula", "reaction", "gene", "operator", "substanceOnly", "has", "delete", "priority", "t0", "fromTrigger",
    "persistent", "DNA", "event", "true", "false", "time",
];

#[derive(Default)]
pub struct Editor {
    pub text: String,
    undo: Vec<String>,
    redo: Vec<String>,
    last_typed: f64,
    /// Another model was opened: show it from line 1.
    pub top: bool,
}

pub const UNDO: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Z);
pub const REDO: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::Z);
pub const REDO_Y: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Y);

impl Editor {
    pub fn new(text: String) -> Editor { Editor { text, top: true, ..Default::default() } }

    /// An edit made by the app: one undo step.
    pub fn replace(&mut self, text: String) {
        if text != self.text {
            self.undo.push(std::mem::replace(&mut self.text, text));
            self.redo.clear();
            self.last_typed = 0.0;
        }
    }
    // typing after a step starts an undo step of its own, however soon it comes
    pub fn undo(&mut self) -> bool { self.last_typed = 0.0; step(&mut self.undo, &mut self.redo, &mut self.text) }
    pub fn redo(&mut self) -> bool { self.last_typed = 0.0; step(&mut self.redo, &mut self.undo, &mut self.text) }

    pub fn history(&self) -> (bool, bool) { (!self.undo.is_empty(), !self.redo.is_empty()) }

    /// The text field's id (focus requests).
    pub fn id() -> egui::Id { egui::Id::unique("antimony_editor") }

    /// Returns true when the text changed. `error_line` (1-based) is tinted.
    pub fn ui(&mut self, ui: &mut egui::Ui, error_line: Option<usize>, font_size: f32) -> bool {
        let id = Editor::id();
        let ours = ui.memory(|m| m.focused().is_none_or(|f| f == id));
        let mut changed = false;
        if ours {
            let (u, r) = ui.input_mut(|i| (i.consume_shortcut(&UNDO), i.consume_shortcut(&REDO) || i.consume_shortcut(&REDO_Y)));
            if r { changed |= self.redo(); } else if u { changed |= self.undo(); }
        }
        let p = Theme::current(ui.ctx()).palette;
        let font = FontId::monospace(font_size);
        let lines = self.text.split('\n').count().max(1);
        let before = self.text.clone();
        let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, _wrap: f32| {
            ui.fonts_mut(|f| f.layout_job(highlight(buf.as_str(), &font, &p, error_line)))
        };
        let row_height = line_height(&font).unwrap_or(font.size);
        // fills the pane, no more: a short model must not scroll
        let view = ui.available_height();
        let rows = lines.max((view / row_height) as usize);
        let mut scroll = egui::ScrollArea::both().auto_shrink([false, false]).id_salt("editor_scroll");
        if std::mem::take(&mut self.top) { scroll = scroll.scroll_offset(egui::Vec2::ZERO); }
        scroll.show(ui, |ui| {
            ui.horizontal_top(|ui| {
                let digits = lines.to_string().len().max(2);
                let gutter: String = (1..=lines).map(|n| format!("{n:>digits$}\n")).collect();
                let mut job = LayoutJob::default();
                for (n, l) in gutter.lines().enumerate() {
                    let c = if error_line == Some(n + 1) { p.danger } else { p.text_faint };
                    job.append(&format!("{l}\n"), 0.0, TextFormat { font_id: font.clone(), color: c, line_height: line_height(&font), ..Default::default() });
                }
                // the gutter sits on a slightly different shade from the text, as long as the editor (#13)
                egui::Frame::NONE.fill(gutter_bg(&p)).inner_margin(egui::Margin { left: 4, right: 6, top: 0, bottom: 0 }).show(ui, |ui| {
                    ui.set_min_height(view.max(rows as f32 * row_height));
                    ui.add(egui::Label::new(job).selectable(false));
                });
                let out = egui::TextEdit::multiline(&mut self.text)
                    .id(id)
                    .code_editor()
                    .frame(egui::Frame::NONE)
                    .desired_width(f32::INFINITY)
                    .desired_rows(rows)
                    .lock_focus(true)
                    .layouter(&mut layouter)
                    .show(ui);
                out.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::MultilineTextInput, true, "Antimony model"));
            });
        });
        if self.text != before {
            let now = ui.input(|i| i.time);
            // ponytail: whole-text snapshots per typing burst; fine for models up to ~1 MB
            if now - self.last_typed > 1.0 || self.undo.is_empty() { self.undo.push(before); }
            self.last_typed = now;
            self.redo.clear();
            changed = true;
        }
        changed
    }
}

fn step(from: &mut Vec<String>, to: &mut Vec<String>, text: &mut String) -> bool {
    match from.pop() { Some(t) => { to.push(std::mem::replace(text, t)); true } None => false }
}

/// Code reads easier at 1.5x leading; gutter and text share it so line numbers stay aligned.
fn line_height(font: &FontId) -> Option<f32> { Some((font.size * 1.5).round()) }

/// The line-number gutter: the editor background moved 6% toward the text colour.
fn gutter_bg(p: &elegance::Palette) -> Color32 { p.input_bg.lerp_to_gamma(p.text, 0.06) }

/// Colour Antimony: comments, strings, numbers, keywords, `$` boundary marks and arrows.
pub fn highlight(src: &str, font: &FontId, p: &elegance::Palette, error_line: Option<usize>) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    let (kw, num, com, st) = if p.is_dark {
        (Color32::from_rgb(0xc4, 0x9b, 0xf5), Color32::from_rgb(0xf0, 0xb4, 0x6b), p.text_faint, Color32::from_rgb(0x8f, 0xd1, 0x9e))
    } else {
        (Color32::from_rgb(0x7a, 0x2d, 0xc4), Color32::from_rgb(0xa8, 0x4a, 0x00), Color32::from_rgb(0x6a, 0x73, 0x7d), Color32::from_rgb(0x1f, 0x7a, 0x3a))
    };
    let err_bg = p.danger.gamma_multiply(0.18);
    let b = src.as_bytes();
    let (mut i, mut line) = (0, 1);
    while i < b.len() {
        let start = i;
        let c = b[i];
        let color = if c == b'/' && b.get(i + 1) == Some(&b'/') || c == b'#' {
            while i < b.len() && b[i] != b'\n' { i += 1; }
            com
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i < b.len() && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) { i += 1; }
            i = (i + 2).min(b.len());
            com
        } else if c == b'"' {
            i += 1;
            while i < b.len() && b[i] != b'"' && b[i] != b'\n' { i += 1; }
            i = (i + 1).min(b.len());
            st
        } else if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'.' || ((b[i] == b'-' || b[i] == b'+') && matches!(b[i - 1], b'e' | b'E'))) { i += 1; }
            num
        } else if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') { i += 1; }
            if KEYWORDS.contains(&&src[start..i]) { kw } else { p.text }
        } else if c == b'$' || (c == b'-' && b.get(i + 1) == Some(&b'>')) || (c == b'=' && b.get(i + 1) == Some(&b'>')) {
            i += if c == b'$' { 1 } else { 2 };
            kw
        } else {
            // advance one whole char (UTF-8 safe)
            i += src[i..].chars().next().map_or(1, char::len_utf8);
            p.text_muted
        };
        // split at newlines so the error-line background stays on its line
        for piece in src[start..i].split_inclusive('\n') {
            let bg = if error_line == Some(line) { err_bg } else { Color32::TRANSPARENT };
            job.append(piece, 0.0, TextFormat { font_id: font.clone(), color, background: bg, line_height: line_height(font), ..Default::default() });
            if piece.ends_with('\n') { line += 1; }
        }
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_covers_app_edits() {
        let mut e = Editor::new("a".into());
        e.replace("b".into());
        e.replace("c".into());
        assert!(e.undo() && e.text == "b");
        assert!(e.undo() && e.text == "a");
        assert!(!e.undo());
        assert!(e.redo() && e.text == "b");
    }

    #[test]
    fn highlight_keeps_text() {
        let src = "// c\nJ1: $A -> B; k*A \"x\"\nk = 1.5e-3 /* m\nn */ é";
        let job = highlight(src, &FontId::monospace(12.0), &elegance::Palette::slate(), Some(2));
        assert_eq!(job.text, src);
    }

    #[test]
    fn gutter_has_its_own_shade() {
        for p in [crate::app::theme(false).palette, crate::app::theme(true).palette] { assert_ne!(gutter_bg(&p), p.input_bg); }
    }
}
