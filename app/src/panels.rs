//! Task panel (left), Model tab (editor + sliders) and the Results tabs.
use crate::jobs::Job;
use crate::app::{Action, CopyFeedback, ModelStatus, NumField, State, Task, ago, range_for, save_file};
use crate::sim::{self, Outcome};
use crate::workspaces::stochastic;
use crate::workspaces::{self, Series, num};
use egui::RichText;
use elegance::{
    Accent, Button, Callout, CalloutTone, Checkbox, CollapsingSection, ColorPicker, ProgressBar, ResponseCommitExt,
    SegmentedControl, Select, Slider, TextInput, Theme, glyphs,
};
use hwacha_engine::NamedMatrix;
use std::borrow::Cow;
use std::collections::HashMap;

/// A number box: on Enter / focus loss the text is checked; a bad value is refused with a reason
/// and the previous value kept (§7.1); the bad text stays in the box with its reason until fixed (#35).
/// Returns true when `value` changed.
/// A `label` starting with `#` names the box for screen readers without drawing it.
fn num_field(ui: &mut egui::Ui, fields: &mut HashMap<String, NumField>, key: &str, label: &str, width: f32, value: &mut f64, int: bool,
             check: impl Fn(f64) -> Result<(), String>) -> bool {
    let f = fields.entry(key.to_string()).or_default();
    let mut changed = false;
    ui.vertical(|ui| {
        ui.set_width(width);
        let id = egui::Id::unique(("num", key));
        let focused = ui.memory(|m| m.has_focus(id.with("elegance_text_input")) || m.has_focus(id));
        if !focused && f.synced != Some(*value) { f.text = num(*value); f.synced = Some(*value); }
        let r = match label.strip_prefix('#') {
            Some(name) => ui.add(TextInput::new(&mut f.text).desired_width(width).id_salt(id)).accessible_name(name),
            None => ui.add(TextInput::new(&mut f.text).label(label).desired_width(width).id_salt(id)),
        };
        if r.lost_focus() {
            let old = num(*value);
            let t = f.text.trim();
            let parsed: Result<f64, String> = t.parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| format!("Not a number (digits only, e.g. 1000 or 1e3); kept {old}"))
                .and_then(|v| if int && v.fract() != 0.0 { Err(format!("Must be a whole number; kept {old}")) } else { Ok(v) })
                .and_then(|v| check(v).map(|_| v).map_err(|e| format!("{e}; kept {old}")));
            match parsed {
                Ok(v) => { f.msg = None; if v != *value { *value = v; changed = true; } f.synced = Some(*value); f.text = num(v); }
                // keep the bad text: egui can report lost_focus twice, and re-checking a reverted
                // text would pass and wipe the message in the next frame (#35)
                Err(e) => f.msg = Some(e),
            }
        }
        if let Some(m) = &f.msg { ui.label(RichText::new(m).small().color(Theme::current(ui.ctx()).palette.danger)); }
    });
    changed
}

/// A tick step box: blank (shown as the hint "Automatic") is 0, else a number above 0; a bad value is refused as in
/// [`num_field`]. Returns true when `value` changed.
fn step_field(ui: &mut egui::Ui, fields: &mut HashMap<String, NumField>, key: &str, label: &str, width: f32, value: &mut f64) -> bool {
    let f = fields.entry(key.to_string()).or_default();
    let shown = |v: f64| if v > 0.0 { num(v) } else { String::new() };
    let mut changed = false;
    ui.vertical(|ui| {
        ui.set_width(width);
        let id = egui::Id::unique(("num", key));
        let focused = ui.memory(|m| m.has_focus(id.with("elegance_text_input")) || m.has_focus(id));
        if !focused && f.synced != Some(*value) { f.text = shown(*value); f.synced = Some(*value); }
        let r = ui.add(TextInput::new(&mut f.text).label(label).hint("Automatic").desired_width(width).id_salt(id));
        if r.lost_focus() {
            let t = f.text.trim();
            let parsed = if t.is_empty() { Ok(0.0) } else {
                t.parse::<f64>().ok().filter(|v| v.is_finite() && *v > 0.0)
                    .ok_or_else(|| format!("A number above 0, or blank for automatic; kept {}", if *value > 0.0 { num(*value) } else { "automatic".into() }))
            };
            match parsed {
                Ok(v) => { f.msg = None; if v != *value { *value = v; changed = true; } f.synced = Some(*value); f.text = shown(v); }
                Err(e) => f.msg = Some(e),
            }
        }
        if let Some(m) = &f.msg { ui.label(RichText::new(m).small().color(Theme::current(ui.ctx()).palette.danger)); }
    });
    changed
}

/// A numeric table (Text View, data table) with headers tinted per column, scrolling within `max`.
/// Text is `size` pt and cells scale with it (13 pt: 104 px wide). Rows where `sel` is true are highlighted; returns the clicked row.
fn table(ui: &mut egui::Ui, id: &str, t: &sim::Table, tint: &[Option<egui::Color32>], max: egui::Vec2, size: f32, sel: impl Fn(usize) -> bool) -> Option<usize> {
    let pal = Theme::current(ui.ctx()).palette;
    let fill = ui.visuals().selection.bg_fill;
    let w = 8.0 * size;
    let h = ui.fonts_mut(|f| f.row_height(&egui::FontId::monospace(size))) + 2.0;
    let mut clicked = None;
    egui::ScrollArea::horizontal().id_salt((id, "h")).max_width(max.x).show(ui, |ui| {
        ui.vertical(|ui| {
            ui.horizontal(|ui| for (i, c) in t.columns.iter().enumerate() {
                let head = RichText::new(c).strong().monospace().size(size);
                let head = match tint.get(i).copied().flatten() { Some(c) => head.color(c), None => head };
                ui.add_sized([w, h + 4.0], egui::Label::new(head).truncate());
            });
            egui::ScrollArea::vertical().id_salt((id, "v")).max_height(max.y).auto_shrink([false, max.y.is_finite()]).show_rows(ui, h, t.rows.len(), |ui, range| {
                for i in range {
                    // a row is one click target
                    let row = egui::Frame::new().fill(if sel(i) { fill } else { egui::Color32::TRANSPARENT }).show(ui, |ui| ui.horizontal(|ui| for v in &t.rows[i] {
                        ui.add_sized([w, h], egui::Label::new(RichText::new(num(*v)).monospace().size(size).color(pal.text)).selectable(false));
                    })).response.interact(egui::Sense::click());
                    if row.clicked() { clicked = Some(i); }
                }
            });
        });
    });
    clicked
}

/// `parse_data` output as a table: time, then one column per variable (missing = NaN).
fn data_table(d: &hwacha_engine::serde_json::Value) -> sim::Table {
    let f = |v: &hwacha_engine::serde_json::Value| v.as_f64().unwrap_or(f64::NAN);
    let cols: Vec<(&String, &Vec<_>)> = d["series"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((k, v.as_array()?))).collect();
    let time = d["time"].as_array().cloned().unwrap_or_default();
    sim::Table {
        columns: std::iter::once("time".to_string()).chain(cols.iter().map(|c| c.0.clone())).collect(),
        rows: time.iter().enumerate().map(|(r, t)| std::iter::once(f(t)).chain(cols.iter().map(|c| c.1.get(r).map_or(f64::NAN, f))).collect()).collect(),
    }
}

/// Measured data as markers over the curves: a column named like a curve takes that curve's colour slot and
/// override (so [`workspaces::color_of`] gives both the same colour); other columns take the next palette slots.
/// A data column and a curve are the same variable: names alike but for case, spaces and `[ ]` ("[glucose]" is "Glucose").
pub(crate) fn same_name(a: &str, b: &str) -> bool {
    let k = |s: &str| s.trim().trim_start_matches('[').trim_end_matches(']').trim().to_lowercase();
    k(a) == k(b)
}

/// The legend name of a data column's markers: the column, then its file (two files may share a column name).
pub(crate) fn data_name(column: &str, file: &str) -> String { format!("{column} ({file})") }

/// Markers for every column of every shown data file, after the curves in `s`: a column named like a curve takes
/// that curve's colour; other columns the next palette colour, shared by columns of that name in other files.
/// Each file draws with its own marker shape and size.
pub(crate) fn data_series(s: &mut Vec<Series>, sets: &[crate::project::Dataset]) {
    let (n, mut next) = (s.len(), s.len());
    let mut unmatched: Vec<(String, usize)> = vec![];
    for d in sets.iter().filter(|d| d.shown) {
        let t = data_table(&d.data);
        for (i, c) in t.columns.iter().enumerate().skip(1) {
            let pts = t.column(0).zip(t.column(i)).filter(|(a, b)| a.is_finite() && b.is_finite()).map(|(a, b)| [a, b]).collect();
            let mut m = Series { shape: d.marker, radius: d.size, ..Series::markers(data_name(c, &d.file), pts) };
            match s[..n].iter().position(|l| same_name(&l.name, c)) {
                Some(j) => (m.color, m.rgb) = (Some(s[j].color.unwrap_or(j)), s[j].rgb),
                None => m.color = Some(match unmatched.iter().find(|u| same_name(&u.0, c)) {
                    Some(u) => u.1,
                    None => { unmatched.push((c.clone(), next)); next += 1; next - 1 }
                }),
            }
            s.push(m);
        }
    }
}

/// The "Graph options" toggle of plot `id`, in its toolbar row.
pub(crate) fn graph_options_button(ui: &mut egui::Ui, id: &str) {
    let b = ui.add(Button::new("Graph options").outline()).on_hover_text("Y axis limits, grid, line width, colours and measured data");
    if b.clicked() { ui.data_mut(|d| { let o = d.get_temp_mut_or(egui::Id::unique((id, "graph_options_open")), false); *o = !*o; }); }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum GraphKind { Standard, Scan, Bode }

/// The Graph options pane of plot `id`: the project's one set of plot settings, shared by every plot that shows it.
/// Drawn in place, between the plot's button row and the plot, so the plot stays in view (only shorter) while
/// settings change, and no other pane changes width. Tabs keep it one short strip of
/// fixed height however many settings there are, so the plot does not jump when the tab changes.
/// `series`: one colour swatch per non-marker entry (markers tint the data table); `scan` adds the scan gradients.
/// Err: a data file that did not load.
pub(crate) fn graph_options(ui: &mut egui::Ui, id: &str, p: &mut crate::project::Project, fields: &mut HashMap<String, NumField>,
                            settings: &mut crate::project::Settings, series: &[Series], kind: GraphKind) -> Result<(), String> {
    let open_id = egui::Id::unique((id, "graph_options_open"));
    let mut open = ui.data(|d| d.get_temp(open_id).unwrap_or(false));
    if open && ui.input(|i| i.key_pressed(egui::Key::Escape)) { open = false; }
    let mut load = false;
    if open {
        let dark = crate::workspaces::plot_dark(ui.ctx());
        let view: Option<[f64; 2]> = ui.data(|d| d.get_temp(egui::Id::unique(format!("{id}_view"))));
        let tab_id = egui::Id::unique((id, "graph_options_tab"));
        let mut tab: usize = ui.data(|d| d.get_temp(tab_id).unwrap_or(0));
        // one height for every tab (the plot keeps most of the pane); a tab with more scrolls inside it
        let h = (ui.available_height() * 0.3).clamp(110.0, 220.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let options: &[&str] = if kind == GraphKind::Bode { &["General", "Grid", "Lines"] }
                                  else { &["General", "Axes", "Grid", "Lines", "Data"] };
            ui.add(SegmentedControl::new(&mut tab, options.iter().copied()).id_salt((id, "graph_options_tabs")));
            ui.add_space(4.0);
            // both ways: a data file's row is as long as its column names, and must not push the plot out of the pane
            egui::ScrollArea::both().id_salt((id, "graph_options", tab)).min_scrolled_height(h).max_height(h).auto_shrink([false, false]).show(ui, |ui| {
                let panel = if kind == GraphKind::Bode && tab > 0 { tab + 1 } else { tab };
                match panel {
                    0 => {
                        ui.horizontal(|ui| {
                            let label = ui.label("Plot background");
                            let mut color = workspaces::plot_bg(ui.ctx()).unwrap_or(ui.visuals().extreme_bg_color);
                            if ui.add(ColorPicker::new("plot_bg", &mut color).alpha(false)).labelled_by(label.id).changed() {
                                let [r, g, b, _] = color.to_srgba_unmultiplied();
                                settings.plot_bg = Some([r, g, b]);
                            }
                            if ui.add_enabled(settings.plot_bg.is_some(), Button::new("Reset").outline())
                                .accessible_name("Reset plot background").on_hover_text("Use the theme background").clicked()
                            {
                                settings.plot_bg = None;
                            }
                        });
                    }
                    1 => ui.horizontal_top(|ui| {
                        ui.vertical(|ui| {
                            ui.set_max_width(210.0);
                            section(ui, "Y axis");
                            if ui.add(Checkbox::new(&mut p.y_fixed, "Fix y-axis")).on_hover_text("Hold the y axis still while sliders move or runs repeat").changed()
                                && p.y_fixed && let Some([lo, hi]) = view { (p.y_min, p.y_max) = (lo, hi); }
                            ui.horizontal(|ui| {
                                let (lo, hi) = (p.y_min, p.y_max);
                                num_field(ui, fields, "y_min", "Min", 90.0, &mut p.y_min, false, |v| if v < hi { Ok(()) } else { Err("Must be below Max".into()) });
                                num_field(ui, fields, "y_max", "Max", 90.0, &mut p.y_max, false, |v| if v > lo { Ok(()) } else { Err("Must be above Min".into()) });
                            });
                            if ui.add(Button::new("Use current view").outline()).on_hover_text("Copy the plot's present y range into Min and Max").clicked()
                                && let Some([lo, hi]) = view { (p.y_min, p.y_max) = (lo, hi); }
                            section(ui, "Scale");
                            // the log checkboxes, then the tick steps below them (numbered ticks and major grid lines;
                            // a log axis keeps its powers of 10): one row would be wider than this column and push the titles out
                            ui.horizontal(|ui| {
                                ui.add(Checkbox::new(&mut p.log_x, "Log x axis")).on_hover_text("Powers of 10 along x. Values at or below 0 are not drawn.");
                                ui.add(Checkbox::new(&mut p.log_y, "Log y axis")).on_hover_text("Powers of 10 along y. Values at or below 0 are not drawn.");
                            });
                            ui.horizontal(|ui| {
                                let [sx, sy] = &mut p.tick_step;
                                ui.add_enabled_ui(!p.log_x, |ui| step_field(ui, fields, "tick_step_x", "X tick step", 90.0, sx))
                                    .response.on_hover_text("Distance between numbered x ticks. Blank: chosen to fit. Too fine to fit: automatic.");
                                ui.add_enabled_ui(!p.log_y, |ui| step_field(ui, fields, "tick_step_y", "Y tick step", 90.0, sy))
                                    .response.on_hover_text("Distance between numbered y ticks. Blank: chosen to fit. Too fine to fit: automatic.");
                            });
                            if p.log_x || p.log_y {
                                ui.label(RichText::new("A log axis cannot show 0 or negative values: those points are left out.").small().color(Theme::current(ui.ctx()).palette.text_muted));
                            }
                        });
                        ui.add_space(12.0);
                        ui.vertical(|ui| {
                            for (i, (axis, title)) in ["X", "Y"].into_iter().zip(&mut p.axis_titles).enumerate() {
                                ui.horizontal_top(|ui| {
                                    ui.add(TextInput::new(&mut title.text).label(format!("{axis}-axis title"))
                                        .hint("Automatic").desired_width(112.0).id_salt((id, "axis_title", i)));
                                    ui.vertical(|ui| {
                                        ui.label(RichText::new("Font size").small());
                                        crate::app::font_spin(ui, &mut title.size);
                                    });
                                });
                            }
                        });
                    }).inner,
                    2 => {
                        ui.add(Checkbox::new(&mut p.grid, "Show grid"));
                        ui.add_enabled_ui(p.grid, |ui| {
                            // per axis: its lines at the numbered ticks, and the minor lines between them
                            egui::Grid::new((id, "grid_lines")).spacing([24.0, 4.0]).show(ui, |ui| {
                                ui.add(Checkbox::new(&mut p.grid_x, "X grid")).on_hover_text("Vertical lines, at the x axis ticks");
                                ui.add_enabled(p.grid_x, Checkbox::new(&mut p.grid_minor_x, "X minor lines")).on_hover_text("Off: only the vertical lines at the numbered ticks");
                                ui.end_row();
                                ui.add(Checkbox::new(&mut p.grid_y, "Y grid")).on_hover_text("Horizontal lines, at the y axis ticks");
                                ui.add_enabled(p.grid_y, Checkbox::new(&mut p.grid_minor_y, "Y minor lines")).on_hover_text("Off: only the horizontal lines at the numbered ticks");
                                ui.end_row();
                            });
                            ui.add(Slider::new(&mut p.grid_strength, 0.1..=1.0).label("Grid strength").desired_width(160.0));
                        });
                    }
                    3 => {
                        // one row of fixed height, every control centred in it: a plain ui.horizontal centres each control on the
                        // row as tall as it is so far, so the slider (shorter than the button after it) would sit higher
                        let row = egui::vec2(ui.available_width(), 32.0);
                        ui.allocate_ui_with_layout(row, egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.set_min_height(row.y);
                            // every curve at once: a change here drops the curves' own widths
                            // the label beside the slider, not above it, so the row's controls line up with its groove
                            ui.label("All lines");
                            // elegance draws its slider inside a ui.vertical, which egui places at the top of the row, not centred
                            // like the label and button: push it down by half the difference (its height is elegance's row_h)
                            let slider_h = 14f32.max(Theme::current(ui.ctx()).typography.label + 2.0);
                            let changed = ui.vertical(|ui| {
                                ui.add_space(((row.y - slider_h) / 2.0).max(0.0));
                                ui.add(Slider::new(&mut p.line_width, 0.5..=6.0).desired_width(140.0)).accessible_name("All lines").on_hover_text("Width of every line").changed()
                            }).inner;
                            if changed {
                                for st in p.line_styles.values_mut() { st.width = None; }
                            }
                            ui.add_space(24.0);
                            if ui.add(Button::new("Reset styles").outline()).on_hover_text("Every curve back to its default colour, width and style").clicked() {
                                p.colors.clear();
                                p.line_styles.clear();
                            }
                            if kind == GraphKind::Scan {
                                ui.add(Select::new("scan_colors", &mut p.scan_colors).options(workspaces::SCAN_GRADIENTS.iter().enumerate().map(|(i, g)| (i, g.0)))
                                    .label("Scan colours")).on_hover_text("First scan value at the start, last at the end.");
                            }
                        });
                        // one row per curve: its colour, width and dash; data markers take their curve's colour
                        egui::Grid::new((id, "line_styles")).num_columns(4).spacing([16.0, 4.0]).striped(true).show(ui, |ui| {
                            for h in ["Curve", "Colour", "Width", "Style"] { ui.label(RichText::new(h).small().strong()); }
                            ui.end_row();
                            for (i, s) in series.iter().enumerate().filter(|s| !s.1.markers) {
                                let l = ui.add(egui::Label::new(s.name.as_str()).truncate());
                                let mut c = workspaces::color_of(s, i, dark);
                                if ui.add(ColorPicker::new(("series_color", i), &mut c)).labelled_by(l.id).changed() { p.colors.insert(s.name.clone(), [c.r(), c.g(), c.b()]); }
                                let st = p.line_styles.entry(s.name.clone()).or_default();
                                let mut w = st.width.unwrap_or(p.line_width);
                                if crate::app::spin(ui, &mut w, 0.5..=6.0, 0.5, 1, "") { st.width = Some(w); }
                                let mut d = st.dash.unwrap_or(s.dash % 3);
                                if ui.add(Select::new(("line_dash", i), &mut d).options([(0u8, "Solid"), (1, "Dashed"), (2, "Dotted")]).width(96.0)).changed() { st.dash = Some(d); }
                                ui.end_row();
                            }
                        });
                        p.line_styles.retain(|_, st| *st != Default::default());
                    }
                    _ => {
                        ui.horizontal(|ui| {
                            load = ui.add(Button::new("Add data\u{2026}").outline())
                                .on_hover_text("Add one or more CSV files over the plot. A time column, then one column per variable \
                                                named like its curve; blank cells are missing").clicked();
                            if ui.add_enabled(!p.datasets.is_empty(), Button::new("Clear all").outline()).on_hover_text("Remove every data file from the plot").clicked() {
                                p.datasets.clear();
                            }
                        });
                        if p.datasets.is_empty() {
                            ui.label(RichText::new("No data yet. Columns named like a curve are drawn in its colour.").small().color(Theme::current(ui.ctx()).palette.text_muted));
                        }
                        // the curves a column can match, and the data file whose table shows below (by index)
                        let curves: Vec<&str> = series.iter().filter(|s| !s.markers).map(|s| s.name.as_str()).collect();
                        let table_id = egui::Id::unique((id, "graph_data_table"));
                        let mut shown_table: Option<usize> = ui.data(|m| m.get_temp(table_id)).flatten();
                        let mut remove = None;
                        egui::Grid::new((id, "datasets")).num_columns(6).spacing([14.0, 4.0]).striped(true).show(ui, |ui| {
                            for (i, d) in p.datasets.iter_mut().enumerate() {
                                ui.add(Checkbox::new(&mut d.shown, d.file.as_str())).on_hover_text("Show this file's data on the plot");
                                ui.add(Select::new(("data_marker", i), &mut d.marker)
                                    .options(workspaces::MARKERS.iter().enumerate().map(|(k, m)| (k as u8, m.0))).width(96.0));
                                crate::app::spin(ui, &mut d.size, 1.0..=8.0, 0.5, 1, "");
                                // which columns found their curve: those take its colour
                                let cols = data_table(&d.data).columns.into_iter().skip(1).collect::<Vec<_>>();
                                let (hit, miss): (Vec<_>, Vec<_>) = cols.iter().partition(|c| curves.iter().any(|v| same_name(v, c)));
                                let mut text = if hit.is_empty() { "no column matches a curve".to_string() } else { format!("matched: {}", hit.iter().map(|c| c.as_str()).collect::<Vec<_>>().join(", ")) };
                                if !miss.is_empty() { text += &format!("; no curve: {}", miss.iter().map(|c| c.as_str()).collect::<Vec<_>>().join(", ")); }
                                // full width (the grid sizes its column to it), not truncated under the buttons after it
                                ui.add(egui::Label::new(RichText::new(text).small().color(Theme::current(ui.ctx()).palette.text_muted)).extend());
                                let open_table = shown_table == Some(i);
                                if ui.add(Button::new(if open_table { "Hide table" } else { "Table" }).outline()).clicked() { shown_table = if open_table { None } else { Some(i) }; }
                                if ui.add(Button::icon(glyphs::X, format!("Remove {}", d.file)).outline()).clicked() { remove = Some(i); }
                                ui.end_row();
                            }
                        });
                        if let Some(i) = remove {
                            p.datasets.remove(i);
                            shown_table = shown_table.filter(|&t| t != i).map(|t| if t > i { t - 1 } else { t });
                        }
                        ui.data_mut(|m| m.insert_temp(table_id, shown_table));
                        if let Some(d) = shown_table.and_then(|i| p.datasets.get(i)) {
                            let t = data_table(&d.data);
                            // each header in its plot colour, to match table to plot
                            let tint: Vec<_> = t.columns.iter().map(|c| series.iter().enumerate()
                                .find(|s| s.1.markers && s.1.name == data_name(c, &d.file)).map(|(i, s)| workspaces::color_of(s, i, dark))).collect();
                            table(ui, "graph_data", &t, &tint, egui::vec2(420.0, 220.0), settings.text_font, |_| false);
                        }
                    }
                }
            });
        });
        ui.data_mut(|d| d.insert_temp(tab_id, tab));
    }
    ui.data_mut(|d| d.insert_temp(open_id, open));
    // every picked file is added over what is there; each new file takes the next marker shape. A file that does not
    // load is reported (the others still load)
    let mut failed = vec![];
    for path in if load { rfd::FileDialog::new().add_filter("Data table", &["csv", "tsv", "txt"]).pick_files().unwrap_or_default() } else { vec![] } {
        let file = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| workspaces::validation::parse_data(&t)) {
            Ok(data) => { let marker = (p.datasets.len() % workspaces::MARKERS.len()) as u8; p.datasets.push(crate::project::Dataset { file, data, marker, ..Default::default() }); }
            Err(e) => failed.push(format!("{file}: {e}")),
        }
    }
    if !failed.is_empty() { return Err(failed.join("\n")); }
    Ok(())
}

/// [`workspaces::plot_y`] with the project's Graph options (fixed y axis, grid); keeps the y range shown for "Use current view".
pub(crate) fn plot_styled(ui: &mut egui::Ui, id: &str, x: &str, y: &str, series: &[Series], p: Option<&crate::project::Project>) -> egui_plot::PlotResponse<()> {
    let fixed = p.filter(|p| p.y_fixed && p.y_min < p.y_max).map(|p| [p.y_min, p.y_max]);
    let grid = workspaces::Grid::project(p);
    let log = p.map_or([false, false], |p| [p.log_x, p.log_y]);
    let title = |i: usize, fallback: &str| {
        let Some(title) = p.map(|p| &p.axis_titles[i]) else { return RichText::new(fallback) };
        let text = title.text.trim();
        RichText::new(if text.is_empty() { fallback } else { text }).size(title.size.clamp(8.0, 32.0))
    };
    let step = p.map_or([0.0, 0.0], |p| p.tick_step);
    let r = workspaces::plot_y(ui, id, title(0, x), title(1, y), series, fixed, grid, log, step);
    // the y range shown, in real values (a log axis is drawn in log10 units)
    let b = r.transform.bounds();
    let real = |v: f64| if log[1] { 10f64.powf(v) } else { v };
    ui.data_mut(|d| d.insert_temp(egui::Id::unique(format!("{id}_view")), [real(b.min()[1]), real(b.max()[1])]));
    r
}

/// The "Simulation" heading, with the Solver settings gear at its right (`gear`) when the panel runs the ODE solver.
/// The gear carries a dot while any setting differs from the default, so changed settings are never out of sight.
fn simulation_heading(ui: &mut egui::Ui, fields: &mut HashMap<String, NumField>, solver: &mut hwacha_engine::IntegratorSettings, gear: bool) {
    if !gear { return section(ui, "Simulation"); }
    let default = hwacha_engine::IntegratorSettings::default();
    let changed = *solver != default;
    let tip = if changed { "Solver settings (changed from the defaults)" } else { "Solver settings: tolerances and step sizes" };
    gear_heading(ui, "Simulation", changed, tip, |ui| solver_settings(ui, fields, solver, &default));
}

/// A panel heading with the steady-state solver's gear at its right (Steady State, and steady-state scans).
fn steady_heading(ui: &mut egui::Ui, title: &str, fields: &mut HashMap<String, NumField>, solver: &mut hwacha_engine::SteadyStateSettings) {
    let default = hwacha_engine::SteadyStateSettings::default();
    let changed = *solver != default;
    let tip = if changed { "Steady-state solver settings (changed from the defaults)" } else { "Steady-state solver settings" };
    gear_heading(ui, title, changed, tip, |ui| steady_settings(ui, fields, solver, &default));
}

/// A section heading with a settings gear at its right that opens `popover` beside it. The gear carries a dot
/// while `changed`, so settings that differ from the defaults are never out of sight.
fn gear_heading(ui: &mut egui::Ui, title: &str, changed: bool, tip: &str, popover: impl FnOnce(&mut egui::Ui)) {
    let pal = Theme::current(ui.ctx()).palette;
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).strong().size(12.0).color(pal.text_muted));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let b = ui.add(Button::icon(glyphs::SETTINGS, tip).outline());
            if changed { ui.painter().circle_filled(b.rect.right_top() + egui::vec2(-4.0, 4.0), 3.5, pal.focus); }
            egui::Popup::from_toggle_button_response(&b)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .align(egui::RectAlign::RIGHT_START)
                .show(popover);
        });
    });
}

/// The steady-state solver popover: which solver, and its relative tolerance (nleq1/nleq2 only).
fn steady_settings(ui: &mut egui::Ui, fields: &mut HashMap<String, NumField>, s: &mut hwacha_engine::SteadyStateSettings, d: &hwacha_engine::SteadyStateSettings) {
    let pal = Theme::current(ui.ctx()).palette;
    ui.set_width(260.0);
    ui.label(RichText::new("Steady-state solver").strong());
    ui.label(RichText::new("Used by Steady State and steady-state parameter scans. Applied from the next run.").small().color(pal.text_muted));
    ui.add_space(4.0);
    let w = ui.available_width();
    let mut solver = s.solver.clone();
    // radio buttons, not a dropdown: a dropdown's list is a popup of its own, and clicking in it closed this one
    ui.label("Solver");
    for (k, l) in [("nleq2", "NLEQ2-like (default)"), ("nleq1", "NLEQ1-like"), ("newton", "Newton (KINSOL-like)"), ("newton_linesearch", "Newton with line search (KINSOL-like)")] {
        ui.radio_value(&mut solver, k.to_string(), l);
    }
    // each solver has its own defaults: start from them
    if solver != s.solver { *s = hwacha_engine::SteadyStateSettings::for_solver(&solver); fields.retain(|k, _| !k.starts_with("steady.")); }
    if s.has_tolerance() {
        num_field(ui, fields, "steady.rtol", "Relative tolerance", w, &mut s.relative_tolerance, false,
                  |v| if v > 0.0 && v.is_finite() { Ok(()) } else { Err("Must be above 0".into()) });
    } else {
        ui.label(RichText::new("The Newton solvers use their own fixed tolerance.").small().color(pal.text_muted));
    }
    ui.add_space(4.0);
    if ui.add(Button::icon_text(glyphs::REFRESH, "Restore defaults").outline().enabled(s != d)).clicked() {
        *s = d.clone();
        fields.retain(|k, _| !k.starts_with("steady."));
    }
}

/// The Solver settings popover: the ODE integrator's tolerances, method and step limits.
fn solver_settings(ui: &mut egui::Ui, fields: &mut HashMap<String, NumField>, s: &mut hwacha_engine::IntegratorSettings, d: &hwacha_engine::IntegratorSettings) {
    let pal = Theme::current(ui.ctx()).palette;
    ui.set_width(240.0);
    ui.label(RichText::new("Solver settings").strong());
    ui.label(RichText::new("Used by Time Course and Parameter Scan. Applied from the next run.").small().color(pal.text_muted));
    ui.add_space(4.0);
    let w = ui.available_width();
    let positive = |v: f64| if v > 0.0 && v.is_finite() { Ok(()) } else { Err("Must be above 0".to_string()) };
    let at_least_0 = |v: f64| if v >= 0.0 && v.is_finite() { Ok(()) } else { Err("Must be 0 or more".to_string()) };
    num_field(ui, fields, "solver.rtol", "Relative tolerance", w, &mut s.relative_tolerance, false, positive);
    num_field(ui, fields, "solver.atol", "Absolute tolerance", w, &mut s.absolute_tolerance, false, positive);
    ui.add(Checkbox::new(&mut s.stiff, "Stiff solver (BDF)")).on_hover_text("Off: the non-stiff solver (Rodas4)");
    let mut order = s.maximum_bdf_order as f64;
    if num_field(ui, fields, "solver.order", "Maximum BDF order", w, &mut order, true,
                 |v| if (1.0..=5.0).contains(&v) { Ok(()) } else { Err("Must be 1 to 5".into()) }) { s.maximum_bdf_order = order as u32; }
    let mut steps = s.maximum_num_steps as f64;
    if num_field(ui, fields, "solver.steps", "Maximum steps per output interval", w, &mut steps, true,
                 |v| if (1.0..=1e9).contains(&v) { Ok(()) } else { Err("Must be 1 to 1,000,000,000".into()) }) { s.maximum_num_steps = steps as u32; }
    num_field(ui, fields, "solver.hmax", "Maximum step size (0: no limit)", w, &mut s.maximum_time_step, false, at_least_0);
    num_field(ui, fields, "solver.hmin", "Minimum step size (0: no limit)", w, &mut s.minimum_time_step, false, at_least_0);
    num_field(ui, fields, "solver.h0", "Initial step size (0: estimated)", w, &mut s.initial_time_step, false, at_least_0);
    ui.add_space(4.0);
    if ui.add(Button::icon_text(glyphs::REFRESH, "Restore defaults").outline().enabled(s != d)).clicked() {
        *s = d.clone();
        fields.retain(|k, _| !k.starts_with("solver."));
    }
}

pub(crate) fn section(ui: &mut egui::Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(text).strong().size(12.0).color(Theme::current(ui.ctx()).palette.text_muted));
}

/// What the panels keep between frames that belongs to no project.
pub(crate) struct PanelUi {
    pub(crate) fields: HashMap<String, NumField>,
    var_filter: String,
    var_group: usize,
    slider_filter: String,
    add_slider: String,
    decimals: usize,
    /// Text View's Python view: (model + settings it was made from, the export.python job).
    python: Option<(String, Job<Vec<u8>>)>,
    text_python: bool,
    /// Text View: selected rows and the shift-click anchor.
    text_sel: std::collections::BTreeSet<usize>,
    text_anchor: usize,
}

impl Default for PanelUi {
    fn default() -> Self {
        PanelUi { fields: HashMap::new(), var_filter: String::new(), var_group: 1, slider_filter: String::new(), add_slider: String::new(), decimals: 4,
                  python: None, text_python: false, text_sel: Default::default(), text_anchor: 0 }
    }
}

impl State {
    pub(crate) fn task_panel(&mut self, ui: &mut egui::Ui) {
        let pal = Theme::current(ui.ctx()).palette;
        // the panel is chosen on the toolbar (#4)
        if self.task != Task::History {
            let slider_refresh = self.task == Task::TimeCourse && self.runs.current.as_ref().is_some_and(|r| r.slider_refresh);
            if self.runs.current.is_some() && !slider_refresh {
                if crate::jobs::stop_clicked(&ui.add(Button::icon_text(glyphs::STOP, "Stop").accent(Accent::Red).full_width()).on_hover_text("Cancel the run (⌘.)")) { self.push(Action::Stop); }
                if let Some((d, t)) = self.runs.progress { ui.add(ProgressBar::new(d as f32 / t as f32).text(format!("{d} of {t}"))); }
            } else {
                let label = match self.task { Task::TimeCourse => "Simulate", Task::Stochastic => "Run stochastic", Task::Steady => "Compute", _ => "Run Scan" };
                let button = Button::icon_text(glyphs::PLAY, label).full_width().enabled(!slider_refresh);
                let button = if self.task == Task::Stochastic {
                    let why = self.project.as_ref().unwrap().stochastic.run_settings().err();
                    button.accent(Accent::Green).enabled(why.is_none()).disabled_reason(why)
                } else { button };
                if ui.add(button).on_hover_text("Run (⌘↵)").clicked() { self.push(Action::Run); }
                if self.task == Task::TimeCourse && ui.add(Button::icon_text(glyphs::REFRESH, "Reset").outline().full_width().enabled(!slider_refresh))
                    .on_hover_text("Simulate again from the model's initial conditions").clicked() {
                    self.start_run(Task::TimeCourse, true, false);
                }
            }
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.task {
            Task::TimeCourse => { self.time_fields(ui, "tc"); self.y_axis(ui, true); }
            Task::Stochastic => {
                let seed = self.results.stochastic.as_ref().and_then(|(t, _, _)| t.seed);
                self.project.as_mut().unwrap().stochastic.controls(ui, self.runs.current.is_some(), seed);
                self.y_axis(ui, true);
            }
            Task::Steady => {
                if let Some(p) = &mut self.project { steady_heading(ui, "Steady state", &mut self.panel.fields, &mut p.steady_state); }
                ui.label(RichText::new("Finds the steady state from the model's starting values (with slider values applied), then the eigenvalues, Jacobian and control coefficients.").color(pal.text_muted));
            }
            Task::Scan => self.scan_panel(ui),
            Task::History => self.history_panel(ui),
        });
    }

    fn time_fields(&mut self, ui: &mut egui::Ui, key: &str) {
        let Some(p) = &mut self.project else { return };
        let tc = &mut p.time_course;
        if key == "tc" { simulation_heading(ui, &mut self.panel.fields, &mut tc.solver, true); }
        let w = ((ui.available_width() - 2.0 * ui.spacing().item_spacing.x) / 3.0).floor();
        let (start, end) = (tc.start, tc.end);
        ui.horizontal_top(|ui| {
            num_field(ui, &mut self.panel.fields, &format!("{key}.start"), "Start Time", w, &mut tc.start, false, |v| {
                if !(0.0..=1e7).contains(&v) { Err("Must be between 0 and 10,000,000".into()) } else if v >= end { Err(format!("Must be below End Time ({})", num(end))) } else { Ok(()) }
            });
            num_field(ui, &mut self.panel.fields, &format!("{key}.end"), "End Time", w, &mut tc.end, false, |v| {
                if !(0.0..=1e7).contains(&v) { Err("Must be between 0 and 10,000,000".into()) } else if v <= start { Err(format!("Must be above Start Time ({})", num(start))) } else { Ok(()) }
            });
            let mut pts = tc.points as f64;
            if num_field(ui, &mut self.panel.fields, &format!("{key}.points"), "Points", w, &mut pts, true, |v| {
                if v < 2.0 { Err("Must be at least 2".into()) } else if v > 1e7 { Err("Must be at most 10,000,000".into()) } else { Ok(()) }
            }) { tc.points = pts as usize; }
        });
        if key != "tc" { return; }
        ui.add(Checkbox::new(&mut tc.reset, "Always reset initial conditions"));
    }

    /// X Axis (time course only) and the grouped Y Axis list (§7.1).
    pub(crate) fn y_axis(&mut self, ui: &mut egui::Ui, x_axis: bool) {
        let Some(info) = &self.model.info else {
            if let ModelStatus::Error(_) = self.model.status { ui.label(RichText::new("Fix the model error to choose variables.").color(Theme::current(ui.ctx()).palette.text_muted)); }
            return;
        };
        let groups = sim::variable_groups(info);
        let p = self.project.as_mut().unwrap();
        let x_before = p.x_axis.clone();
        if x_axis {
            let mut opts = vec![("time".to_string(), "time".to_string())];
            opts.extend(groups.iter().take(2).flat_map(|g| g.1.iter().map(|v| (v.clone(), v.clone()))));
            ui.add(Select::new("xaxis", &mut p.x_axis).options(opts).label("X Axis").width(ui.available_width()));
        }
        section(ui, "Y Axis");
        let mut names = vec![(0usize, "All".to_string())];
        names.extend(groups.iter().enumerate().filter(|g| !g.1.1.is_empty()).map(|(i, g)| (i + 1, g.0.to_string())));
        // Fall back to All when the chosen group is absent, so ODE-only models show their defaults.
        if !names.iter().any(|n| n.0 == self.panel.var_group) { self.panel.var_group = 0; }
        ui.add(Select::new("show", &mut self.panel.var_group).options(names).label("Show").width(ui.available_width()));
        ui.add(TextInput::new(&mut self.panel.var_filter).hint("Variable Name").desired_width(ui.available_width()).id_salt("varfilter")).accessible_name("Filter variables");
        let f = self.panel.var_filter.to_lowercase();
        let shown: Vec<(usize, Vec<String>)> = groups.iter().enumerate()
            .filter(|(i, _)| self.panel.var_group == 0 || self.panel.var_group == i + 1)
            .map(|(i, g)| (i, g.1.iter().filter(|v| v.to_lowercase().contains(&f)).cloned().collect::<Vec<_>>()))
            .filter(|g| !g.1.is_empty()).collect();
        let before = if p.selection.is_empty() { sim::default_variables(info) } else { p.selection.clone() };
        let mut selection = before.clone();
        ui.horizontal(|ui| {
            if ui.add(Button::new("Select All").outline()).clicked() {
                for v in shown.iter().flat_map(|g| &g.1) { if !selection.contains(v) { selection.push(v.clone()); } }
            }
            if ui.add(Button::new("Unselect All").outline()).clicked() {
                selection.retain(|s| !shown.iter().any(|g| g.1.contains(s)));
            }
        });
        for (gi, vars) in &shown {
            let n_on = vars.iter().filter(|v| selection.contains(v)).count();
            let mut all = n_on == vars.len();
            if ui.add(Checkbox::new(&mut all, RichText::new(groups[*gi].0).strong()).indeterminate(n_on > 0 && n_on < vars.len())).changed() {
                selection.retain(|s| !vars.contains(s));
                if all { selection.extend(vars.iter().cloned()); }
            }
            ui.indent(*gi, |ui| {
                for v in vars {
                    let mut on = selection.contains(v);
                    if ui.add(Checkbox::new(&mut on, v)).changed() {
                        if on { selection.push(v.clone()); } else { selection.retain(|s| s != v); }
                    }
                }
            });
        }
        // the run only returns the variables selected when it started: a changed selection re-runs it, as a slider does
        let changed = selection != before;
        if changed {
            // A blank marker records an explicit Unselect All.
            if selection.is_empty() { selection.push(String::new()); }
            p.selection = selection;
        }
        if (changed || p.x_axis != x_before) && self.task == Task::TimeCourse { self.start(Task::TimeCourse); }
    }

    fn scan_panel(&mut self, ui: &mut egui::Ui) {
        let set = self.model.info.as_ref().map(sim::settable).unwrap_or_default();
        {
            let Some(p) = &mut self.project else { return };
            // the solver the scan runs: the ODE one (shared with Time Course) or the steady-state one (shared with Steady State)
            if p.scan.steady { steady_heading(ui, "Simulation", &mut self.panel.fields, &mut p.steady_state); }
            else { simulation_heading(ui, &mut self.panel.fields, &mut p.time_course.solver, true); }
            let mut mode = p.scan.steady as usize;
            ui.add(SegmentedControl::new(&mut mode, ["Time Course", "Steady State"]).fill().id_salt("scanmode"));
            p.scan.steady = mode == 1;
        }
        if !self.project.as_ref().unwrap().scan.steady { self.time_fields(ui, "scan"); }
        let p = self.project.as_mut().unwrap();
        let s = &mut p.scan;
        if set.is_empty() { ui.label("The model has nothing to vary."); } else {
            let before = s.parameter.clone();
            ui.add(Select::new("scanparam", &mut s.parameter).options(set.iter().map(|(n, l, _)| (n.clone(), l.clone()))).label("Varying Parameter").width(ui.available_width()));
            if s.parameter != before && let Some((_, _, v)) = set.iter().find(|x| x.0 == s.parameter) { (s.min, s.max) = range_for(*v); }
        }
        ui.add(Checkbox::new(&mut s.use_list, "Use number list"));
        if s.use_list {
            ui.add(TextInput::new(&mut s.list).label("Numbers (separate by spaces)").desired_width(ui.available_width()).id_salt("scanlist"));
        } else {
            let w = ((ui.available_width() - 2.0 * ui.spacing().item_spacing.x) / 3.0).floor();
            let (lo, hi, log) = (s.min, s.max, s.log);
            ui.horizontal_top(|ui| {
                num_field(ui, &mut self.panel.fields, "scan.min", "Min", w, &mut s.min, false, |v| {
                    if v >= hi { Err(format!("Min must be below Max ({})", num(hi))) } else if log && v <= 0.0 { Err("Min must be above 0 on a log scale".into()) } else { Ok(()) }
                });
                num_field(ui, &mut self.panel.fields, "scan.max", "Max", w, &mut s.max, false, |v| if v <= lo { Err(format!("Max must be above Min ({})", num(lo))) } else { Ok(()) });
                let mut n = s.count as f64;
                if num_field(ui, &mut self.panel.fields, "scan.count", "Values", w, &mut n, true, |v| if !(2.0..=1000.0).contains(&v) { Err("Use a whole number, 2 to 1000 values".into()) } else { Ok(()) }) { s.count = n as usize; }
            });
            ui.add(Checkbox::new(&mut s.log, "Use logarithmic distribution"));
        }
        self.y_axis(ui, false);
    }

    fn history_panel(&mut self, ui: &mut egui::Ui) {
        let pal = Theme::current(ui.ctx()).palette;
        let Some(p) = &self.project else { return };
        if p.history.is_empty() { ui.label(RichText::new("Runs appear here. Click one to restore its model and settings.").color(pal.text_muted)); }
        let mut pick = None;
        for (i, h) in p.history.iter().enumerate() {
            let r = ui.add(egui::Button::new(RichText::new(format!("{}\n{} · {}", p.name, h.summary(), ago(h.when)))).frame(false).wrap())
                .on_hover_text("Restore this run (⌘Z undoes the model text)");
            if r.clicked() { pick = Some(Action::Restore(i, false)); }
            if h.settings.as_ref().is_some_and(|s| s.stochastic.is_some()) && ui.add(Button::new("Run again").outline()).clicked() {
                pick = Some(Action::Restore(i, true));
            }
            ui.separator();
        }
        if let Some(a) = pick { self.push(a); }
    }

    pub(crate) fn model_tab(&mut self, ui: &mut egui::Ui) {
        let pal = Theme::current(ui.ctx()).palette;
        if self.settings.show_sliders {
            egui::Panel::bottom("sliders").resizable(true).default_size(190.0).min_size(80.0)
                .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 4)))
                .show(ui, |ui| self.sliders(ui));
        } else {
            // closed by default (#10): large models have too many sliders to show unasked
            let n = self.project.as_ref().map_or(0, |p| p.sliders.len());
            egui::Panel::bottom("sliders_closed").resizable(false).frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 4))).show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.add(Button::icon_text(glyphs::CHEVRON_RIGHT, "Show sliders").outline()).clicked() { self.push(Action::ToggleSliders); }
                    ui.label(RichText::new(format!("{n} slider{}", if n == 1 { "" } else { "s" })).small().color(pal.text_muted));
                });
            });
        }
        if self.example_undo_hint {
            let undo = ui.ctx().format_shortcut(&crate::editor::UNDO);
            ui.label(RichText::new(format!("Example loaded. {undo} brings your model back.")).small().color(pal.text_muted));
        }
        let err = if let ModelStatus::Error(e) = &self.model.status { Some(e.clone()) } else { None };
        if let Some(e) = &err {
            let line = sim::error_line(e);
            let title = match line { Some(l) => format!("Model error on line {l}"), None => "Model error".into() };
            // scrolls in half the room above the sliders: the engine's text can be long, and must not cover the editor
            egui::ScrollArea::vertical().id_salt("model_error").max_height(ui.available_height() * 0.5).show(ui, |ui| {
                Callout::new(CalloutTone::Danger).title(title).body(RichText::new(e).monospace().size(12.0)).multiline().tinted().show(ui, |_| {});
            });
        }
        let line = err.as_deref().and_then(sim::error_line);
        egui::Frame::NONE.fill(pal.input_bg).corner_radius(4.0).inner_margin(egui::Margin::same(6)).show(ui, |ui| {
            if self.model.editor.ui(ui, line, self.settings.editor_font.clamp(8.0, 32.0)) { self.model_changed(0.4); }
        });
    }

    fn sliders(&mut self, ui: &mut egui::Ui) {
        let pal = Theme::current(ui.ctx()).palette;
        let (mut rerun, mut reload, mut hide) = (false, false, false);
        let scanned = match &self.results.outcome { Some(Outcome::Scan { .. }) if self.task != Task::Stochastic => self.project.as_ref().map(|p| p.scan.parameter.clone()), _ => None };
        let addable: Vec<(String, String, f64)> = self.model.info.as_ref().map(sim::slidable).unwrap_or_default().into_iter()
            .filter(|(n, _, _)| !self.project.as_ref().unwrap().sliders.iter().any(|s| &s.name == n)).collect();
        let ok = !matches!(self.model.status, ModelStatus::Error(_));
        let Some(p) = &mut self.project else { return };
        ui.horizontal(|ui| {
            ui.label(RichText::new("Sliders").strong().size(12.0).color(pal.text_muted));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(Button::icon(glyphs::CHEVRON_DOWN, "Hide sliders").outline()).clicked() { hide = true; }
                if ui.add(Button::icon(glyphs::REFRESH, "Reset every slider to its model value").outline()).clicked() {
                    for s in &mut p.sliders { s.value = s.model_value; }
                    rerun = true;
                }
                ui.add(TextInput::new(&mut self.panel.slider_filter).hint("Filter parameters…").desired_width(ui.available_width()).id_salt("sfilter")).accessible_name("Filter sliders");
            });
        });
        if !ok && !p.sliders.is_empty() { ui.label(RichText::new("Sliders of the last model that loaded; fix the model error to use them.").color(pal.text_muted)); }
        // above the list (#37): below a long list it scrolled out of sight
        if !addable.is_empty() || !p.sliders.is_empty() {
            // wrapped, not right-aligned: in a narrow pane a right-aligned button overlapped Add
            ui.horizontal_wrapped(|ui| {
                if !addable.is_empty() {
                    if !addable.iter().any(|a| a.0 == self.panel.add_slider) { self.panel.add_slider = addable[0].0.clone(); }
                    // a narrow pane keeps the row on one line without the words
                    let room = ui.available_width();
                    if room > 400.0 { ui.label(RichText::new("Add a slider for").color(pal.text_muted)); }
                    ui.add(Select::new("addslider", &mut self.panel.add_slider).options(addable.iter().map(|(n, l, _)| (n.clone(), l.clone()))).width((room - 130.0).clamp(100.0, 180.0)))
                        .accessible_name("Value to add a slider for");
                    let add = ui.add(Button::icon(glyphs::PLUS, "Add slider").outline()).clicked();
                    let all = ui.add(Button::new("Add All").outline()).clicked();
                    if add || all {
                        for (name, label, value) in addable.iter().filter(|(name, _, _)| all || *name == self.panel.add_slider) {
                            let (min, max) = range_for(*value);
                            p.sliders.push(crate::project::SliderState { name: name.clone(), label: label.clone(), value: *value, min, max, model_value: *value });
                        }
                        if all { self.panel.slider_filter.clear(); }
                    }
                }
                // in this wrapped row, so a narrow pane leaves the filter above room to type in
                if ui.add(Button::new("Copy Slider Values to Model").outline())
                    .on_hover_text("Write the values of the moved sliders into the model").clicked() {
                    match slider_model_text(p, &self.model.editor.text) {
                        Ok(Some(text)) => { self.model.editor.replace(text); reload = true; }
                        Ok(None) => elegance::Toast::new("Sliders unchanged").show(ui.ctx()),
                        Err(e) => elegance::Toast::new("Sliders not copied").tone(elegance::BadgeTone::Danger).description(e).show(ui.ctx()),
                    }
                }
                // #40: one click instead of an X per slider
                if !p.sliders.is_empty() && ui.add(Button::icon_text(glyphs::TRASH, "Remove All").outline()).clicked() {
                    rerun |= p.sliders.drain(..).any(|s| s.value != s.model_value);
                }
            });
        }
        let f = self.panel.slider_filter.to_lowercase();
        let mut remove = None;
        // right of each slider: three 64 px number boxes and two 30 px icon buttons
        let sp = ui.spacing().item_spacing.x;
        let fixed = 3.0 * (64.0 + sp) + 2.0 * (30.0 + sp);
        // both ways: a row's boxes do not shrink, and a pane under 350 px would cut them off
        egui::ScrollArea::both().auto_shrink([false, false]).min_scrolled_height(40.0).id_salt("slider_scroll").show(ui, |ui| {
            if !p.sliders.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space((ui.available_width() - fixed - ui.spacing().item_spacing.x).max(48.0));
                    for h in ["Value", "Min", "Max"] { ui.add_sized([64.0, 14.0], egui::Label::new(RichText::new(h).small().color(pal.text_faint))); }
                });
            }
            for (i, s) in p.sliders.iter_mut().enumerate() {
                if !s.label.to_lowercase().contains(&f) { continue; }
                let enabled = ok && scanned.as_deref() != Some(&s.name);
                let name_col = RichText::new(&s.label).monospace().color(if s.value != s.model_value { pal.focus } else { pal.text });
                // a narrow pane puts the name above its slider so the slider keeps a usable length
                let narrow = ui.available_width() < 128.0 + 120.0 + fixed;
                if narrow { ui.add_enabled(enabled, egui::Label::new(name_col.clone()).truncate()).on_hover_text(&s.name); }
                ui.add_enabled_ui(enabled, |ui| ui.horizontal(|ui| {
                    if !narrow {
                        ui.allocate_ui_with_layout(egui::vec2(120.0, 20.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(egui::Label::new(name_col).truncate()).on_hover_text(&s.name);
                        });
                        ui.add_space(8.0);
                    }
                    let w = (ui.available_width() - fixed - ui.spacing().item_spacing.x).max(48.0);
                    let r = ui.add(Slider::new(&mut s.value, s.min..=s.max).show_value(false).desired_width(w)).accessible_name(&s.label);
                    if r.changed() { rerun = true; }
                    if r.committed() && (s.value <= s.min || s.value >= s.max) && s.value != 0.0 { (s.min, s.max) = range_for(s.value); }
                    let (lo, hi) = (s.min, s.max);
                    if num_field(ui, &mut self.panel.fields, &format!("sv.{}", s.name), &format!("#{} value", s.label), 64.0, &mut s.value, false, |_| Ok(())) {
                        if s.value < s.min || s.value > s.max { (s.min, s.max) = range_for(s.value); }
                        rerun = true;
                    }
                    num_field(ui, &mut self.panel.fields, &format!("smin.{}", s.name), &format!("#{} minimum", s.label), 64.0, &mut s.min, false, |v| if v >= hi { Err(format!("Must be below max ({})", num(hi))) } else { Ok(()) });
                    num_field(ui, &mut self.panel.fields, &format!("smax.{}", s.name), &format!("#{} maximum", s.label), 64.0, &mut s.max, false, |v| if v <= lo { Err(format!("Must be above min ({})", num(lo))) } else { Ok(()) });
                    if ui.add(Button::icon(glyphs::REFRESH, format!("Reset {} to model value ({})", s.label, num(s.model_value))).outline()).clicked() { s.value = s.model_value; rerun = true; }
                    // any slider can go (#10); a removed parameter slider stays off until added back
                    if ui.add(Button::icon(glyphs::X, format!("Remove {} slider", s.label)).outline()).clicked() { remove = Some(i); }
                }));
            }
        });
        if let Some(i) = remove { rerun |= p.remove_slider(i); }
        if reload { self.model_changed(0.0); }
        if hide { self.push(Action::ToggleSliders); }
        // a drag is one change from press to release; any other edit is one of its own
        let (pressed, held) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down() || i.pointer.primary_released()));
        if pressed || rerun && !held { self.runs.slider_change += 1; }
        if rerun && self.task != Task::Stochastic { self.start_run(Task::TimeCourse, false, true); }
    }

    /// The time axis carries the unit the model declares.
    fn x_label(&self, x: String) -> String {
        match self.model.info.as_ref().and_then(|i| i.time_unit.as_deref()) { Some(u) if x == "time" => format!("time ({u})"), _ => x }
    }

    /// The value axis: a concentration with the model's unit when every curve is a species, `name` otherwise.
    fn y_label(&self, name: &str) -> String {
        let (Some(i), Some(t)) = (&self.model.info, self.results.outcome.as_ref().and_then(Outcome::table)) else { return name.into() };
        let Some(unit) = &i.concentration_unit else { return name.into() };
        let species = |c: &str| i.floating_species.iter().chain(&i.boundary_species).any(|s| s.0 == c) || i.rule_species.iter().any(|s| s == c);
        let all = t.columns.iter().skip(1).all(|c| species(c.rsplit_once(" [").map_or(c.as_str(), |(v, _)| v)));
        if all { format!("{} ({unit})", name.replace("value", "concentration")) } else { name.into() }
    }

    /// (x name, series) of the current outcome, as the Plotting tab draws it.
    pub(crate) fn series(&self) -> (String, Vec<Series>) {
        let Some(t) = self.results.outcome.as_ref().and_then(Outcome::table) else { return (String::new(), vec![]) };
        let x_name = self.project.as_ref().map(|p| p.x_axis.clone()).unwrap_or_default();
        let x = match &self.results.outcome { Some(Outcome::TimeCourse(_)) => t.columns.iter().position(|c| *c == x_name).unwrap_or(0), _ => 0 };
        let xs: Vec<f64> = t.column(x).collect();
        let per = match &self.results.outcome { Some(Outcome::Scan { per_value, .. }) => *per_value, _ => 0 };
        // a scan keeps the variables selected when it ran: the Y Axis checkboxes hide the rest without a re-run (#44)
        // (empty: the text has an error now, so there are no defaults to go by)
        let sel = match &self.results.outcome { Some(Outcome::Scan { .. }) if self.project.is_some() => Some(self.selection()).filter(|v| !v.is_empty()), _ => None };
        let shown = |c: &String| sel.as_ref().is_none_or(|v| v.contains(&c.rsplit_once(" [").map_or(c.clone(), |(v, _)| v.to_string())));
        // column 0 is time (or the scanned value): never a curve, also when another variable is the x axis (#34)
        let mut s: Vec<Series> = t.columns.iter().enumerate().filter(|(i, c)| *i != x && *i != 0 && shown(c)).map(|(i, c)| {
            let pts = xs.iter().zip(t.column(i)).filter(|(a, b)| a.is_finite() && b.is_finite()).map(|(a, b)| [*a, b]).collect();
            if per == 0 { return Series::line(c.clone(), pts); }
            // time-course scan: every variable on the chosen gradient across the scan values; legend reads "[k1=0.1] S1"
            let name = c.rsplit_once(" [").map_or(c.clone(), |(v, k)| format!("[{k} {v}"));
            let g = self.project.as_ref().map_or(0, |p| p.scan_colors);
            Series { rgb: Some(workspaces::scan_color(g, (i - 1) / per, (t.columns.len() - 1) / per)), ..Series::line(name, pts).styled((i - 1) / per, 0) }
        }).map(|mut s: Series| {
            if let Some(p) = &self.project { s.apply_style(p); }
            s
        }).collect();
        if t.columns[x] == "time" && let Some(p) = &self.project && !p.datasets.is_empty() { data_series(&mut s, &p.datasets); }
        (t.columns[x].clone(), s)
    }

    fn empty(ui: &mut egui::Ui, text: &str) {
        let pal = Theme::current(ui.ctx()).palette;
        ui.centered_and_justified(|ui| ui.label(RichText::new(text).color(pal.text_muted)));
    }

    /// Before a first result: the button of the panel in use, or the way to the simulation panel.
    fn no_result(&self, ui: &mut egui::Ui, what: &str) {
        let button = match self.task {
            Task::TimeCourse => "Simulate", Task::Stochastic => "Run stochastic", Task::Scan => "Run Scan",
            Task::Steady | Task::History => "",
        };
        let how = if self.ws_view.is_some() || button.is_empty() { "Open Time Course and press Simulate.".into() } else { format!("Press {button} (⌘↵).") };
        Self::empty(ui, &format!("No {what} yet. {how}"));
    }

    fn results_header(&mut self, ui: &mut egui::Ui) {
        // the text of the model the result in view came from
        let (src, button) = match (&self.results.stochastic, &self.results.outcome) {
            (Some((_, _, model)), _) if self.task == Task::Stochastic => (model, "Run stochastic"),
            (_, Some(o)) if self.task != Task::Stochastic => (&self.results.outcome_src, if matches!(o, Outcome::Scan { .. }) { "Run Scan" } else { "Simulate" }),
            _ => (&self.model.editor.text, ""),
        };
        workspaces::stale_note(ui, self.runs.current.is_none() && *src != self.model.editor.text, button);
        if self.runs.current.as_ref().is_some_and(|r| r.task == Task::Scan) && let Some((d, t)) = self.runs.progress {
            ui.add(ProgressBar::new(d as f32 / t as f32).text(format!("Scan {d} of {t}")));
        }
        // the plot shows the stochastic run on Stochastic, the ODE result otherwise: only the error of the run it shows
        if let Some((task, e)) = &self.runs.error && (*task == Task::Stochastic) == (self.task == Task::Stochastic) {
            Callout::new(CalloutTone::Danger).title("Run failed").body(RichText::new(e).monospace().size(12.0)).multiline().tinted().show(ui, |_| {});
        }
    }

    fn plot_options(&mut self, ui: &mut egui::Ui, id: &str, series: &[Series], scan: bool) {
        let Some(p) = &mut self.project else { return };
        let before = self.settings.plot_bg;
        let kind = if scan { GraphKind::Scan } else { GraphKind::Standard };
        if let Err(e) = graph_options(ui, id, p, &mut self.panel.fields, &mut self.settings, series, kind) {
            self.error("Data not loaded", e);
        }
        if self.settings.plot_bg != before {
            workspaces::set_plot_bg(ui.ctx(), &self.settings);
            let _ = self.store.save_settings(&self.settings);
            ui.ctx().request_repaint();
        }
    }

    pub(crate) fn plot_tab(&mut self, ui: &mut egui::Ui) {
        if self.task == Task::Stochastic { return self.stochastic_plot(ui); }
        self.results_header(ui);
        let (x, series) = self.series();
        let kind = self.results.outcome.as_ref().map(Outcome::kind).unwrap_or("");
        if !kind.is_empty() {
            ui.label(RichText::new(format!("{kind} (ODE)")).strong());
        }
        if series.is_empty() { return self.no_result(ui, "plot"); }
        ui.horizontal_wrapped(|ui| {
            if ui.add(Button::icon_text(glyphs::FILE_IMAGE, "Export PNG").outline()).clicked() { self.push(Action::ExportPng); }
            if ui.add(Button::icon_text(glyphs::FILE_IMAGE, "Export PDF").outline()).on_hover_text("Vector PDF, for publication").clicked() { self.push(Action::ExportPdf); }
            let copy = CopyFeedback::new(ui, "plot_png");
            if ui.add(copy.button(ui, "Copy PNG").outline()).on_hover_text("Copy the plot to the clipboard as an image").clicked() {
                self.push(Action::CopyPng(copy));
            }
            if ui.add(Button::icon_text(glyphs::DOWNLOAD, "Export CSV").outline()).clicked() { self.push(Action::ExportCsv); }
            workspaces::reset_view_button(ui);
            graph_options_button(ui, "results_plot");
            let pal = Theme::current(ui.ctx()).palette;
            ui.add(egui::Label::new(RichText::new("Click a legend entry to hide it, or drag the legend to move it. Drag the plot to pan, scroll to zoom, double-click to fit.").small().color(pal.text_faint)).truncate());
        });
        let scan = matches!(self.results.outcome, Some(Outcome::Scan { per_value: 1.., .. }));
        self.plot_options(ui, "results_plot", &series, scan);
        let y = if kind.starts_with("Steady") { "steady-state value" } else { "value" };
        let top = ui.cursor().min;
        plot_styled(ui, "results_plot", &self.x_label(x), &self.y_label(y), &series, self.project.as_ref());
        // the whole widget, axes and their labels included (response.rect is only the data area)
        self.record_plot_rect(egui::Rect::from_min_max(top, ui.min_rect().max));
    }

    /// The selected stochastic series and their graph options, shared by the Plotting and 3D tabs.
    pub(crate) fn stochastic_series(&self) -> (String, Vec<Series>, Vec<Series>) {
        let (Some((tc, settings, _)), Some(p)) = (&self.results.stochastic, &self.project) else { return Default::default() };
        let x = tc.column_names.iter().find(|c| **c == p.x_axis).map_or("time", String::as_str);
        let dark = workspaces::plot_dark(&self.runner.egui);
        let mut series = stochastic::series(tc, x, p.stochastic.display(settings.stochastic.as_ref().is_some_and(|run| !run.fixed_grid)), dark);
        let selection = self.selection();
        series.retain(|s| selection.iter().any(|v| v == stochastic::variable(s)));
        let mut rows = stochastic::style(&mut series, p);
        if x == "time" && !p.datasets.is_empty() {
            data_series(&mut rows, &p.datasets);
            series.extend(rows.iter().filter(|r| r.markers).cloned());
        }
        (x.into(), series, rows)
    }

    fn stochastic_plot(&mut self, ui: &mut egui::Ui) {
        let Some((tc, _, _)) = &self.results.stochastic else { return self.no_result(ui, "plot") };
        let repeats = tc.replicates.unwrap_or(1);
        let suffix = if tc.cancelled == Some(true) { " (stopped early)" } else { "" };
        ui.label(RichText::new(format!("Stochastic, {repeats} repeats, seed {}{suffix}", tc.seed.unwrap_or(0))).strong());
        let (x, series, rows) = self.stochastic_series();
        let id = "stochastic_plot";
        ui.horizontal(|ui| { workspaces::reset_view_button(ui); graph_options_button(ui, id); });
        self.plot_options(ui, id, &rows, false);
        let top = ui.cursor().min;
        plot_styled(ui, id, &self.x_label(x), "molecules", &series, self.project.as_ref());
        self.record_plot_rect(egui::Rect::from_min_max(top, ui.min_rect().max));
    }

    /// The 3D results tab: the plotted series drawn in depth.
    pub(crate) fn trajectory_variables(&self) -> Vec<String> {
        let mut opts = vec!["time".to_string()];
        opts.extend(self.model.info.iter().flat_map(sim::default_variables));
        if let Some(Outcome::TimeCourse(table)) = &self.results.outcome {
            for column in &table.columns {
                if !opts.contains(column) { opts.push(column.clone()); }
            }
        }
        opts
    }

    pub(crate) fn plot3d_tab(&mut self, ui: &mut egui::Ui) {
        self.results_header(ui);
        let stochastic = self.task == Task::Stochastic;
        let (x, series) = if stochastic {
            let (x, series, _) = self.stochastic_series();
            (x, series)
        } else { self.series() };
        if series.is_empty() {
            return self.no_result(ui, "plot");
        }
        let z = if stochastic { "molecules" }
            else if matches!(self.results.outcome, Some(Outcome::Scan { steady: true, .. })) { "steady-state value" } else { "value" };
        // Offer default variables for a trajectory even if the current run omitted them.
        let table = match &self.results.outcome { Some(Outcome::TimeCourse(t)) if !stochastic => Some(t), _ => None };
        let opts = self.trajectory_variables();
        let traj = table.map(|t| (t, opts.as_slice()));
        let Some(r) = crate::plot3d::tab(ui, crate::plot3d::Source::Lines { x: &x, z, series: &series, traj }) else { return };
        self.record_plot_rect(r.rect);
        if let Some(k) = r.export { self.push(plot_action(k, r.copy_feedback)); }
        // a newly chosen variable the run did not keep (unticked in Y Axis): run again with it (request() adds self.traj)
        if !stochastic && r.traj != self.traj {
            let missing = r.traj.as_ref().is_some_and(|n| self.results.outcome.as_ref().and_then(Outcome::table).is_some_and(|t| n.iter().any(|v| !t.columns.contains(v))));
            self.traj = r.traj;
            if missing { self.start(Task::TimeCourse); }
        }
    }

    /// The table used by Text View and CSV export.
    pub(crate) fn results_table(&self) -> Option<Cow<'_, sim::Table>> {
        if self.task != Task::Stochastic { return self.results.outcome.as_ref().and_then(Outcome::table).map(Cow::Borrowed); }
        let (tc, settings, _) = self.results.stochastic.as_ref()?;
        let selection = self.selection();
        let x = &self.project.as_ref()?.x_axis;
        let indices: Vec<_> = tc.column_names.iter().enumerate()
            .filter(|(i, c)| *i == 0 || *c == x || selection.contains(c))
            .map(|(i, _)| i).collect();
        let rows = if settings.stochastic.as_ref().is_some_and(|run| !run.fixed_grid) {
            tc.runs.first().unwrap_or(&tc.rows)
        } else { &tc.rows };
        Some(Cow::Owned(sim::Table {
            columns: indices.iter().map(|&i| tc.column_names[i].clone()).collect(),
            rows: rows.iter().map(|row| indices.iter().map(|&i| row[i]).collect()).collect(),
        }))
    }

    pub(crate) fn text_tab(&mut self, ui: &mut egui::Ui) {
        self.results_header(ui);
        let mut i = self.panel.text_python as usize;
        ui.add(SegmentedControl::new(&mut i, ["Results", "Python"]).id_salt("text_view"));
        self.panel.text_python = i == 1;
        if self.panel.text_python { return self.python_view(ui); }
        let Some(t) = self.results_table().map(Cow::into_owned) else {
            return self.no_result(ui, "results");
        };
        ui.horizontal_wrapped(|ui| {
            if ui.add(Button::icon_text(glyphs::DOWNLOAD, "Download CSV").outline()).clicked() { self.push(Action::ExportCsv); }
            if self.task == Task::Stochastic && self.results.stochastic.as_ref().is_some_and(|(_, settings, _)| {
                settings.stochastic.as_ref().is_some_and(|run| !run.fixed_grid)
            }) {
                ui.label("First trajectory");
            }
            ui.label(RichText::new(format!("{} rows × {} columns", t.rows.len(), t.columns.len())).small().color(Theme::current(ui.ctx()).palette.text_muted));
            ui.label("Text size");
            let before = self.settings.text_font;
            crate::app::font_spin(ui, &mut self.settings.text_font);
            if self.settings.text_font != before { let _ = self.store.save_settings(&self.settings); }
            self.panel.text_sel.retain(|&i| i < t.rows.len()); // a new run may have fewer rows
            if ui.add(Button::new("Select all").outline()).clicked() { self.panel.text_sel = (0..t.rows.len()).collect(); }
            let copy_key = ui.memory(|m| m.focused().is_none()) && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy)));
            let copy = CopyFeedback::new(ui, "text_rows");
            let clicked = ui.add(copy.button(ui, "Copy").outline()).on_hover_text("Copy the selected rows, or all, as tab-separated text (⌘C)").clicked();
            if clicked || copy_key {
                let sel = &self.panel.text_sel;
                ui.ctx().copy_text(sim::tsv(&t.columns, t.rows.iter().enumerate().filter(|(i, _)| sel.is_empty() || sel.contains(i)).map(|(_, r)| r)));
                if clicked { copy.copied(ui.ctx()); }
            }
        });
        // click selects, shift-click a range, ⌘-click toggles
        if let Some(i) = table(ui, "text", &t, &[], egui::Vec2::INFINITY, self.settings.text_font, |i| self.panel.text_sel.contains(&i)) {
            let m = ui.input(|x| x.modifiers);
            if m.shift { self.panel.text_sel = (self.panel.text_anchor.min(i)..=self.panel.text_anchor.max(i)).collect(); }
            else if m.command { if !self.panel.text_sel.remove(&i) { self.panel.text_sel.insert(i); } self.panel.text_anchor = i; }
            else { self.panel.text_sel = [i].into(); self.panel.text_anchor = i; }
        }
    }

    /// Preview the script written by Export > Python script.
    fn python_view(&mut self, ui: &mut egui::Ui) {
        if self.task == Task::Stochastic && self.results.stochastic.is_none() {
            return Self::empty(ui, "Run a stochastic simulation to export its Python script.");
        }
        let (model, payload) = match self.export_model("python") { Ok(m) => m, Err(e) => return Self::empty(ui, &e) };
        let key = format!("{model}\n{payload}");
        if self.panel.python.as_ref().is_none_or(|p| p.0 != key) { self.panel.python = Some((key, self.export_job("python"))); }
        let text = match self.panel.python.as_mut().unwrap().1.poll() {
            None => { ui.spinner(); return; }
            Some(Err(e)) => { Callout::new(CalloutTone::Danger).title("No script: the model has an error").body(RichText::new(e).monospace().size(12.0)).multiline().tinted().show(ui, |_| {}); return; }
            Some(Ok(b)) => String::from_utf8_lossy(b).into_owned(),
        };
        ui.horizontal(|ui| {
            let copy = CopyFeedback::new(ui, "python_script");
            if ui.add(copy.button(ui, "Copy").outline()).clicked() {
                ui.ctx().copy_text(text.clone());
                copy.copied(ui.ctx());
            }
            if ui.add(Button::icon_text(glyphs::DOWNLOAD, "Save .py").outline()).clicked() { self.push(Action::Export("python")); }
            ui.label(RichText::new("For your own Python with tellurium. Hwacha does not run it.").small().color(Theme::current(ui.ctx()).palette.text_muted));
        });
        egui::ScrollArea::both().id_salt("python_text").auto_shrink([false, false]).show(ui, |ui| {
            ui.add(egui::TextEdit::multiline(&mut text.as_str()).code_editor().desired_width(f32::INFINITY));
        });
    }

    pub(crate) fn steady_tab(&mut self, ui: &mut egui::Ui) {
        if self.runs.current.as_ref().is_some_and(|r| r.task == Task::Steady) { ui.spinner(); }
        if let Some((Task::Steady, e)) = &self.runs.error { Callout::new(CalloutTone::Danger).title("Run failed").body(RichText::new(e).monospace().size(12.0)).multiline().tinted().show(ui, |_| {}); }
        let Some(ss) = self.results.steady.clone() else { return Self::empty(ui, if self.task == Task::Steady && self.ws_view.is_none() { "No steady state yet. Press Compute (⌘↵)." } else { "No steady state yet. Open Steady and press Compute." }) };
        workspaces::stale_note(ui, self.runs.current.is_none() && self.results.steady_src != self.model.editor.text, "Compute");
        if let Some(r) = crate::plot3d::tab(ui, crate::plot3d::Source::Steady(&ss)) {
            self.record_plot_rect(r.rect);
            if let Some(k) = r.export { self.push(plot_action(k, r.copy_feedback)); }
            return;
        }
        let pal = Theme::current(ui.ctx()).palette;
        ui.horizontal(|ui| {
            let mut d = self.panel.decimals as u32;
            ui.add(Slider::new(&mut d, 0..=12).label("Decimal Places").desired_width(160.0));
            self.panel.decimals = d as usize;
            let bad = !(ss.value.abs() < 1e-6);
            ui.label(RichText::new(format!("Residual: {:.3e}", ss.value)).monospace().color(if bad { pal.warning } else { pal.text_muted }))
                .on_hover_text("Size of the remaining rates of change at the point found. Near 0: a true steady state. Large: do not trust these tables.");
        });
        for n in &ss.notes { ui.label(RichText::new(n).color(pal.warning)); }
        let d = self.panel.decimals;
        // a concentration of 4e-7 or a slow eigenvalue must not read as 0; in the matrices such values are rounding noise
        let f = |title: &str, v: f64| {
            let small = matches!(title, "Concentrations" | "Eigenvalues") && v != 0.0 && v.abs() < 0.5 * 10f64.powi(-(d as i32));
            if !v.is_finite() { String::new() } else if small { format!("{v:.d$e}") } else { format!("{v:.d$}") }
        };
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let conc = NamedMatrix { rows: ss.concentrations.iter().map(|c| c.name.clone()).collect(), columns: vec!["Value".into()], values: ss.concentrations.iter().map(|c| vec![c.value]).collect() };
            let eig = NamedMatrix { rows: (1..=ss.eigen_values.len()).map(|i| i.to_string()).collect(), columns: vec!["Real".into(), "Imaginary".into()], values: ss.eigen_values.iter().map(|e| vec![e.0, e.1]).collect() };
            for (title, m, corner) in [("Concentrations", &conc, "Symbol"), ("Eigenvalues", &eig, "#"), ("Jacobian", &ss.jacobian, ""), ("Flux Control", &ss.flux_control, ""),
                                       ("Concentration Control", &ss.concentration_control, ""), ("Elasticities", &ss.elasticities, "")] {
                CollapsingSection::new(title, title).default_open(true).show(ui, |ui| {
                    if m.rows.is_empty() { ui.label(RichText::new("Not available: the model needs floating species (and reactions for control coefficients).").color(pal.text_muted)); return; }
                    // row selection (click, shift-click range, cmd-click toggle) and the table cmd+C copies, kept in egui memory
                    let (sel_id, active_id) = (egui::Id::unique(("ss_sel", title)), egui::Id::unique("ss_active"));
                    let (mut sel, mut anchor): (Vec<usize>, usize) = ui.data(|d| d.get_temp(sel_id)).unwrap_or_default();
                    sel.retain(|&i| i < m.rows.len());
                    let copy = CopyFeedback::new(ui, ("steady_rows", title));
                    let clicked = ui.horizontal(|ui| {
                        if ui.add(Button::icon_text(glyphs::DOWNLOAD, "CSV").outline()).on_hover_text(format!("Download {title} as CSV")).clicked() {
                            let cols: Vec<String> = std::iter::once(if corner.is_empty() { String::new() } else { corner.to_string() }).chain(m.columns.iter().cloned()).collect();
                            let mut body = sim::csv(&cols, &[]);
                            for (r, row) in m.rows.iter().zip(&m.values) { body.push_str(&format!("{r},{}\n", row.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(","))); }
                            save_file(self, "CSV", &["csv"], &format!("{}.csv", title.to_lowercase().replace(' ', "_")), || Ok(body.into_bytes()));
                        }
                        if ui.add(Button::new("Select all").outline()).on_hover_text("Select every row").clicked() {
                            sel = (0..m.rows.len()).collect();
                            ui.data_mut(|d| d.insert_temp(active_id, title));
                        }
                        ui.add(copy.button(ui, "Copy").outline())
                            .on_hover_text("Copy the selected rows (or the whole table) with headers, tab separated, for Excel or Numbers (⌘C)").clicked()
                    }).inner;
                    let active = ui.data(|d| d.get_temp::<&str>(active_id)) == Some(title);
                    let copy_key = active && !ui.ctx().egui_wants_keyboard_input() && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy)));
                    if clicked || copy_key {
                        let rows: Vec<usize> = if sel.is_empty() { (0..m.rows.len()).collect() } else { sel.clone() };
                        ui.ctx().copy_text(tsv(corner, m, &rows));
                        if clicked { copy.copied(ui.ctx()); }
                    }
                    egui::ScrollArea::horizontal().id_salt(title).show(ui, |ui| {
                        egui::Grid::new(("grid", title)).striped(true).spacing([14.0, 2.0]).show(ui, |ui| {
                            ui.label(RichText::new(corner).strong());
                            for c in &m.columns { ui.label(RichText::new(c).strong().monospace()); }
                            ui.end_row();
                            for (i, (r, row)) in m.rows.iter().zip(&m.values).enumerate() {
                                let on = sel.contains(&i);
                                let mut cell = |t: RichText| ui.add(egui::Label::new(if on { t.background_color(pal.blue.gamma_multiply(0.35)) } else { t }).sense(egui::Sense::click())).clicked();
                                let mut hit = cell(RichText::new(r).monospace().strong());
                                for v in row { hit |= cell(RichText::new(f(title, *v)).monospace()); }
                                ui.end_row();
                                if hit {
                                    let k = ui.input(|i| i.modifiers);
                                    if k.shift && !sel.is_empty() { sel = (anchor.min(i)..=anchor.max(i)).collect(); }
                                    else if k.command { if on { sel.retain(|&j| j != i); } else { sel.push(i); sel.sort_unstable(); } anchor = i; }
                                    else { sel = vec![i]; anchor = i; }
                                    ui.data_mut(|d| d.insert_temp(active_id, title));
                                }
                            }
                        });
                    });
                    ui.data_mut(|d| d.insert_temp(sel_id, (sel, anchor)));
                });
            }
        });
    }
}

/// Rows `rows` of `m` as tab-separated text with a header row and the row names, for pasting into a spreadsheet.
fn tsv(corner: &str, m: &NamedMatrix, rows: &[usize]) -> String {
    let mut s = std::iter::once(corner).chain(m.columns.iter().map(String::as_str)).collect::<Vec<_>>().join("\t");
    for &i in rows {
        s.push('\n');
        s.push_str(&m.rows[i]);
        for v in &m.values[i] { s.push('\t'); s.push_str(&v.to_string()); }
    }
    s + "\n"
}

#[cfg(test)]
#[test]
fn steady_tsv() {
    let m = NamedMatrix { rows: vec!["J1".into(), "J2".into()], columns: vec!["S1".into(), "S2".into()], values: vec![vec![1.0, -0.5], vec![0.25, 2.0]] };
    assert_eq!(tsv("", &m, &[0, 1]), "\tS1\tS2\nJ1\t1\t-0.5\nJ2\t0.25\t2\n");
    assert_eq!(tsv("#", &m, &[1]), "#\tS1\tS2\nJ2\t0.25\t2\n");
}

/// A 3D view's export button to its action.
fn plot_action(k: &str, copy: CopyFeedback) -> Action {
    match k { "pdf" => Action::ExportPdf, "copy" => Action::CopyPng(copy), _ => Action::ExportPng }
}


/// The model as the runs use it: `antimony` with the moved sliders' values. None: no slider is moved.
pub(crate) fn slider_model_text(project: &crate::project::Project, antimony: &str) -> Result<Option<String>, String> {
    let moved: Vec<_> = project.sliders.iter().filter(|s| s.value != s.model_value).map(|s| (s.name.clone(), s.value)).collect();
    if moved.is_empty() { return Ok(None) }
    hwacha_pathway::set_values(antimony, &moved).map(|(text, _)| Some(text)).map_err(|e| e.to_string())
}
