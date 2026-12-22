mod png;

use super::{Figure, Layout, magnitude};
use crate::{
    project::Project,
    workspaces::{
        Grid, Series, color_of, copy_plot_bg, draw_plot_axes, grid_spacer, log_spacer,
        log_tick_text, num, on_plot_bg, plot_palette, tick_text,
    },
};
use egui::{Color32, Id, Rect, RichText, Stroke, Ui, vec2};
use egui_plot::{GridInput, GridMark, HoverPosition, Line, LineStyle, Plot};
use elegance::{Callout, CalloutTone, Theme};
use hwacha_engine::BodeResult;
use std::{
    ops::Range,
    sync::{Arc, atomic::AtomicU64},
};

type Bounds = [f64; 2];

const CELL_WIDTH: f32 = 240.0;
const CELL_PLOT_HEIGHT: f32 = 150.0;

#[derive(Clone, Default)]
pub(super) struct View {
    run: u64,
    revision: u64,
    x: Option<Bounds>,
    y: Vec<[Option<Bounds>; 2]>,
    overlay_y: [Option<Bounds>; 2],
    exporting: bool,
}

impl View {
    pub(super) fn new(run: u64) -> Self {
        Self {
            run,
            ..Self::default()
        }
    }

    pub(super) fn reset(&mut self) {
        self.revision += 1;
        self.x = None;
        self.y.clear();
        self.overlay_y = [None; 2];
    }

    fn group(&self) -> Id {
        Id::unique(("bode_frequency", self.run, self.revision))
    }
}

pub(super) struct FigurePlot<'a> {
    pub figure: &'a Figure,
    pub linear: bool,
    pub project: Option<&'a Project>,
}

impl FigurePlot<'_> {
    pub(super) fn show(&self, ui: &mut Ui, view: &mut View) {
        let unstable = self
            .figure
            .results
            .iter()
            .map(|r| r.unstable)
            .max()
            .unwrap_or(0);
        if unstable > 0 {
            Callout::new(CalloutTone::Warning).title(format!(
                "The steady state is unstable ({unstable} eigenvalues with positive real part)"
            )).body("The frequency response describes small oscillations about a stable steady state only.")
                .multiline().tinted().show(ui, |_| {});
        }
        on_plot_bg(ui, |ui| {
            if self.figure.layout == Layout::Grid {
                if view.exporting {
                    self.grid(ui, view);
                } else {
                    egui::ScrollArea::both()
                        .id_salt("bode_grid")
                        .auto_shrink([false; 2])
                        .show(ui, |ui| self.grid(ui, view));
                }
            } else {
                let result = &self.figure.results[0];
                ui.strong(format!("Input: {}", result.input));
                ui.horizontal_wrapped(|ui| {
                    for (i, name) in result.outputs.iter().enumerate() {
                        ui.horizontal(|ui| {
                            let (color, width, _) = self.style(ui, name, i);
                            let (rect, _) =
                                ui.allocate_exact_size(vec2(14.0, 14.0), egui::Sense::hover());
                            ui.painter().hline(
                                rect.x_range(),
                                rect.center().y,
                                Stroke::new(width, color),
                            );
                            ui.label(name);
                        });
                    }
                });
                let available = (ui.available_height() - ui.spacing().item_spacing.y) / 2.0;
                let scroll = available < 120.0 && !view.exporting;
                let mut draw = |ui: &mut Ui| {
                    self.pair(
                        ui,
                        view,
                        result,
                        0..result.outputs.len(),
                        None,
                        available.max(120.0),
                    );
                };
                if scroll {
                    egui::ScrollArea::vertical()
                        .id_salt("bode_overlay")
                        .show(ui, draw);
                } else {
                    draw(ui);
                }
            }
        });
    }

    fn grid(&self, ui: &mut Ui, view: &mut View) {
        let results = &self.figure.results;
        let outputs = &results[0].outputs;
        view.y.resize(outputs.len(), [None; 2]);
        let label_width = 64.0;
        let width = ((ui.available_width() - label_width - 8.0 * results.len() as f32)
            / results.len() as f32)
            .max(CELL_WIDTH);
        egui::Grid::new("bode_matrix")
            .spacing([8.0, 8.0])
            .show(ui, |ui| {
                ui.allocate_space(vec2(label_width, 0.0));
                for result in results {
                    ui.strong(format!("from {}", result.input));
                }
                ui.end_row();
                for (row, name) in outputs.iter().enumerate() {
                    let home = [false, true].map(|phase| self.row_bounds(row, phase));
                    ui.add_sized(
                        [label_width, 20.0],
                        egui::Label::new(RichText::new(name).strong()).truncate(),
                    )
                    .on_hover_text(name);
                    for (col, result) in results.iter().enumerate() {
                        ui.push_id((row, col), |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(width);
                                self.pair(
                                    ui,
                                    view,
                                    result,
                                    row..row + 1,
                                    Some((row, home)),
                                    CELL_PLOT_HEIGHT,
                                );
                            });
                        });
                    }
                    ui.end_row();
                }
            });
    }

    fn row_bounds(&self, row: usize, phase: bool) -> Bounds {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for result in &self.figure.results {
            for &value in &self.values(result, phase)[row] {
                let value = self.plot_y(value, phase);
                if value.is_finite() {
                    lo = lo.min(value);
                    hi = hi.max(value);
                }
            }
        }
        if lo > hi {
            return if phase { [-45.0, 45.0] } else { [-1.0, 1.0] };
        }
        let margin = if hi > lo {
            (hi - lo) * 0.05
        } else if phase {
            45.0
        } else {
            1.0
        };
        [lo - margin, hi + margin]
    }

    fn values<'r>(&self, result: &'r BodeResult, phase: bool) -> &'r [Vec<f64>] {
        if phase {
            &result.phase
        } else {
            magnitude(result, self.linear)
        }
    }

    fn plot_y(&self, value: f64, phase: bool) -> f64 {
        if self.linear && !phase {
            value.log10()
        } else {
            value
        }
    }

    fn style(&self, ui: &Ui, name: &str, index: usize) -> (Color32, f32, LineStyle) {
        let mut series = Series::line(name, vec![]);
        if let Some(project) = self.project {
            series.apply_style(project);
        }
        let style = match series.dash {
            1 => LineStyle::dashed_dense(),
            2 => LineStyle::dotted_dense(),
            _ => LineStyle::Solid,
        };
        (
            color_of(&series, index, ui.visuals().dark_mode),
            series.width,
            style,
        )
    }

    fn pair(
        &self,
        ui: &mut Ui,
        view: &mut View,
        result: &BodeResult,
        outputs: Range<usize>,
        row: Option<(usize, [Bounds; 2])>,
        height: f32,
    ) {
        let group = view.group();
        for phase in [false, true] {
            let index = usize::from(phase);
            let row_y = row.map(|(row, home)| view.y[row][index].unwrap_or(home[index]));
            let export_y = view.exporting.then_some(view.overlay_y[index]).flatten();
            let initial_y = row_y.or(export_y);
            let log_y = self.linear && !phase;
            let x_label = if result.hz {
                "Frequency (Hz)"
            } else {
                "Frequency (rad/s)"
            };
            let y_label = if phase {
                "Phase (degrees)"
            } else if log_y {
                "|H|"
            } else {
                "Magnitude (dB)"
            };
            let grid = Grid::project(self.project);
            let (ticks, formatter) = {
                let major = Arc::new(AtomicU64::new(0));
                (
                    grid_spacer(grid.is_none_or(|g| g.minor_y), 0.0, 20.0, major.clone()),
                    major,
                )
            };
            let first_x = result.frequency[0].log10();
            let last_x = result.frequency.last().unwrap().log10();
            let visible = outputs.clone();
            let id = group.with((&result.input, row.map(|(row, _)| row), phase));
            let plot = Plot::new(id)
                .id(id)
                .height(height)
                .y_axis_min_width(46.0)
                .include_x(first_x)
                .include_x(last_x)
                .link_axis(group, [true, false])
                .link_cursor(group, [true, false])
                .show_x(true)
                .show_y(false)
                // In Grid the surrounding scroll area owns trackpad scrolling. Drag to pan a plot.
                .allow_scroll([row.is_none(), false])
                .x_axis_label(x_label)
                .y_axis_label(y_label)
                .show_grid(grid.map_or([false, false], |g| [g.x, g.y]))
                .grid_color(
                    ui.visuals()
                        .text_color()
                        .gamma_multiply(0.5 * grid.map_or(1.0, |g| g.strength)),
                )
                .grid_spacing(8.0..=61.0)
                .x_grid_spacer(log_spacer(grid.is_none_or(|g| g.minor_x), 60.0))
                .x_axis_formatter(|mark, _| log_tick_text(mark))
                .y_grid_spacer(move |input| {
                    if phase {
                        phase_ticks(input, grid.is_none_or(|g| g.minor_y))
                    } else if log_y {
                        log_spacer(grid.is_none_or(|g| g.minor_y), 20.0)(input)
                    } else {
                        ticks(input)
                    }
                })
                .y_axis_formatter(move |mark, _| {
                    if phase {
                        num(mark.value)
                    } else if log_y {
                        log_tick_text(mark)
                    } else {
                        tick_text(mark, &formatter)
                    }
                })
                .label_formatter(move |hover| {
                    let HoverPosition::Elsewhere { position } = hover else {
                        return None;
                    };
                    let frequency = 10_f64.powf(position.x);
                    let mut label = format!("{x_label} = {}", num(frequency));
                    // Read the drawn line at the cursor's frequency, using the same log-space
                    // interpolation as the segments on screen.
                    if (first_x..=last_x).contains(&position.x) {
                        let upper = result
                            .frequency
                            .partition_point(|&f| f.log10() < position.x)
                            .max(1);
                        let lo = result.frequency[upper - 1].log10();
                        let hi = result.frequency[upper].log10();
                        let t = (position.x - lo) / (hi - lo);
                        let nearest = visible
                            .clone()
                            .filter_map(|i| {
                                let row = &self.values(result, phase)[i];
                                let (a, b) = (
                                    self.plot_y(row[upper - 1], phase),
                                    self.plot_y(row[upper], phase),
                                );
                                let y = egui::lerp(a..=b, t);
                                y.is_finite().then_some((i, y))
                            })
                            .min_by(|a, b| {
                                (a.1 - position.y)
                                    .abs()
                                    .total_cmp(&(b.1 - position.y).abs())
                            });
                        if let Some((i, y)) = nearest {
                            let y = if log_y { 10_f64.powf(y) } else { y };
                            label =
                                format!("{}\n{label}\n{y_label} = {}", result.outputs[i], num(y));
                        }
                    }
                    Some(label)
                });

            let lines = outputs
                .clone()
                .map(|i| {
                    let name = &result.outputs[i];
                    let style = self.style(ui, name, i);
                    let points: Vec<_> = result
                        .frequency
                        .iter()
                        .zip(&self.values(result, phase)[i])
                        .map(|(&x, &y)| [x.log10(), self.plot_y(y, phase)])
                        .collect();
                    (name, style, points)
                })
                .collect::<Vec<_>>();
            let plotted = plot.show(ui, |plot| {
                if view.exporting
                    && let Some([lo, hi]) = view.x
                {
                    plot.set_plot_bounds_x(lo..=hi);
                }
                if let Some([lo, hi]) = initial_y {
                    plot.set_plot_bounds_y(lo..=hi);
                }
                for (name, (color, width, style), points) in lines {
                    // Zero gain has undefined phase and no finite dB or log magnitude.
                    // Keep those samples as gaps so the chart agrees with the exported table.
                    for (segment, points) in points.split(|p| !p[1].is_finite()).enumerate() {
                        if !points.is_empty() {
                            plot.line(
                                Line::new(name, points.to_vec())
                                    .id((name, segment))
                                    .color(color)
                                    .width(width)
                                    .style(style)
                                    .allow_band(false)
                                    .allow_hover(false),
                            );
                        }
                    }
                }
            });
            draw_plot_axes(ui, plotted.transform.frame());
            if !view.exporting {
                let bounds = plotted.transform.bounds();
                let y = [bounds.min()[1], bounds.max()[1]];
                let x = [bounds.min()[0], bounds.max()[0]];
                if view.x != Some(x) {
                    view.x = Some(x);
                    ui.ctx().request_repaint();
                }
                if let Some((row, home)) = row {
                    let next = if plotted.response.double_clicked() {
                        home[index]
                    } else {
                        y
                    };
                    if Some(next) != initial_y {
                        view.y[row][index] = Some(next);
                        ui.ctx().request_repaint();
                    }
                } else {
                    view.overlay_y[index] = Some(y);
                }
            }
        }
    }

    pub(super) fn export(&self, ui: &Ui, view: &View, format: &str) -> Result<Vec<u8>, String> {
        // Paint the same figure into an offscreen context with enough room for every row and column.
        let context = egui::Context::default();
        Theme::current(ui.ctx()).install(&context);
        copy_plot_bg(ui.ctx(), &context);
        let size = if self.figure.layout == Layout::Grid {
            let cols = self.figure.results.len() as f32;
            let rows = self.figure.results[0].outputs.len() as f32;
            vec2(
                88.0 + (CELL_WIDTH + 8.0) * cols,
                115.0 + (2.0 * CELL_PLOT_HEIGHT + 18.0) * rows,
            )
        } else {
            vec2(
                ui.available_width().max(550.0),
                ui.available_height().max(520.0),
            )
        };
        let rect = Rect::from_min_size(egui::Pos2::ZERO, size);
        let mut input = egui::RawInput {
            screen_rect: Some(rect),
            ..Default::default()
        };
        let mut export_view = View {
            exporting: true,
            ..view.clone()
        };
        let (palette, _) = plot_palette(&context);
        let mut draw = |ui: &mut Ui, bounds: &mut Rect| {
            *bounds = egui::Frame::NONE
                .fill(palette.card)
                .inner_margin(8.0)
                .show(ui, |ui| self.show(ui, &mut export_view))
                .response
                .rect;
        };
        // Measure grid columns, axis gutters, and any legend that exceeds the initial canvas.
        let mut bounds = rect;
        context
            .run_ui(input.clone(), |ui| draw(ui, &mut bounds))
            .textures_delta
            .clear();
        let canvas = rect.union(bounds.expand(8.0));
        input.screen_rect = Some(canvas);
        let mut output = context.run_ui(input, |ui| draw(ui, &mut bounds));
        output.textures_delta.clear();
        let bounds = bounds.intersect(canvas);
        match format {
            "pdf" => Ok(crate::pdf::from_shapes(&output.shapes, bounds)),
            _ => png::from_shapes(&output.shapes, bounds),
        }
    }
}

fn phase_ticks(input: GridInput, minor: bool) -> Vec<GridMark> {
    let px_per_degree = 8.0 / input.base_step_size;
    if !px_per_degree.is_finite() || px_per_degree <= 0.0 {
        return vec![];
    }
    let step = if 45.0 * px_per_degree >= 20.0 {
        45.0
    } else {
        90.0 * (20.0 / (90.0 * px_per_degree)).ceil().max(1.0)
    };
    let (lo, hi) = input.bounds;
    let marks = |step: f64| {
        ((lo / step).ceil() as i64..=(hi / step).floor() as i64).map(move |i| i as f64 * step)
    };
    let mut out: Vec<_> = marks(step)
        .map(|value| GridMark {
            value,
            step_size: step.max(61.0 / px_per_degree),
        })
        .collect();
    if minor && step > 45.0 && 45.0 * px_per_degree >= 8.0 {
        out.extend(
            marks(45.0)
                .filter(|v| v % step != 0.0)
                .map(|value| GridMark {
                    value,
                    step_size: 19.0 / px_per_degree,
                }),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::interaction::bode::compute;
    use egui::{Context, Event, RawInput, pos2};
    use egui_plot::PlotMemory;
    use hwacha_engine::BodeRequest;

    fn lag(layout: Layout) -> Figure {
        let source = "J0: $X -> S1; k0*X\nJ1: S1 -> ; k1*S1\nX = 2; k0 = 0.5; k1 = 0.3; S1 = 1";
        let inputs = if layout == Layout::Grid {
            vec!["k0".into(), "k1".into()]
        } else {
            vec!["k0".into()]
        };
        compute(
            source,
            inputs,
            BodeRequest {
                outputs: vec!["S1".into(), "J1".into()],
                ..Default::default()
            },
            layout,
            &hwacha_engine::Ctx::new(Default::default(), |_| {}, Default::default()),
        )
        .unwrap()
    }

    #[test]
    fn hovering_at_the_lag_corner_shows_frequency_and_phase() {
        let figure = lag(Layout::Overlay);
        let plot = FigurePlot {
            figure: &figure,
            linear: false,
            project: None,
        };
        let context = Context::default();
        let mut view = View::default();
        let phase_id = view.group().with(("k0", None::<usize>, true));
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(820.0, 600.0))),
            ..Default::default()
        };
        for _ in 0..4 {
            context
                .run_ui(input.clone(), |ui| plot.show(ui, &mut view))
                .textures_delta
                .clear();
        }
        let transform = PlotMemory::load(&context, phase_id).unwrap().transform();
        let cursor =
            transform.position_from_point(&egui_plot::PlotPoint::new(0.3_f64.log10(), -45.0));
        let mut moved = input.clone();
        moved.events.push(Event::PointerMoved(cursor));
        context
            .run_ui(moved, |ui| plot.show(ui, &mut view))
            .textures_delta
            .clear();
        let mut output = context.run_ui(input, |ui| plot.show(ui, &mut view));
        output.textures_delta.clear();
        let text = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text.contains("Phase (degrees) =") => {
                    Some(&text.galley.job.text)
                }
                _ => None,
            })
            .expect("hover tooltip");
        let value = |line: usize| -> f64 {
            text.lines()
                .nth(line)
                .unwrap()
                .rsplit_once(" = ")
                .unwrap()
                .1
                .parse()
                .unwrap()
        };
        assert!(text.starts_with("S1\n"));
        assert!((value(1) - 0.3).abs() < 0.001, "{text}");
        assert!((value(2) + 45.0).abs() < 0.1, "{text}");
    }

    #[test]
    fn axes_link_frequency_and_only_share_y_in_grid_rows() {
        for layout in [Layout::Overlay, Layout::Grid] {
            let figure = lag(layout);
            let plot = FigurePlot {
                figure: &figure,
                linear: false,
                project: None,
            };
            let context = Context::default();
            let mut view = View::default();
            let group = view.group();
            let row = (layout == Layout::Grid).then_some(0);
            let memory = |input: &str, row, phase| {
                PlotMemory::load(&context, group.with((input, row, phase))).unwrap()
            };
            let draw = |view: &mut View, events| {
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(820.0, 800.0))),
                    events,
                    ..Default::default()
                };
                context
                    .run_ui(input, |ui| plot.show(ui, view))
                    .textures_delta
                    .clear();
            };
            for _ in 0..4 {
                draw(&mut view, vec![]);
            }
            let top = memory("k0", row, false);
            let panned = top.transform().frame().center();
            let old_x = top.bounds().range_x();
            let old_phase_y = memory("k0", row, true).bounds().range_y();
            draw(&mut view, vec![Event::PointerMoved(panned)]);
            draw(&mut view, vec![Event::Zoom(1.4)]);
            for _ in 0..4 {
                draw(&mut view, vec![]);
            }
            let x = memory("k0", row, false).bounds().range_x();
            assert_ne!(x, old_x);
            assert_eq!(memory("k0", row, true).bounds().range_x(), x);
            assert_eq!(memory("k0", row, true).bounds().range_y(), old_phase_y);
            if layout == Layout::Grid {
                for row in [Some(0), Some(1)] {
                    for phase in [false, true] {
                        let left = memory("k0", row, phase);
                        let right = memory("k1", row, phase);
                        assert_eq!(left.bounds().range_x(), x);
                        assert_eq!(right.bounds().range_x(), x);
                        assert_eq!(left.bounds().range_y(), right.bounds().range_y());
                    }
                }
            }
        }
    }

    #[test]
    fn exports_the_entire_grid_from_a_small_panel() {
        let figure = lag(Layout::Grid);
        let mut project = Project::default();
        project.colors.insert("S1".into(), [19, 103, 233]);
        project.colors.insert("J1".into(), [235, 64, 81]);
        let plot = FigurePlot {
            figure: &figure,
            linear: false,
            project: Some(&project),
        };
        let context = Context::default();
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 250.0))),
            ..Default::default()
        };
        context
            .run_ui(input, |ui| {
                let png = plot.export(ui, &View::default(), "png").unwrap();
                let image = image::load_from_memory(&png).unwrap().to_rgb8();
                assert!(image.width() > 500 && image.height() > 650);
                for (pattern, y_range) in [([19, 103, 233], 0..340), ([235, 64, 81], 340..650)] {
                    for x_range in [75..305, 315..545] {
                        assert!(
                            image
                                .enumerate_pixels()
                                .any(|(x, y, p)| x_range.contains(&x)
                                    && y_range.contains(&y)
                                    && p.0 == pattern),
                            "missing curve in {x_range:?} by {y_range:?}"
                        );
                    }
                }
                let pdf = plot.export(ui, &View::default(), "pdf").unwrap();
                let content = String::from_utf8(pdf).unwrap();
                assert!(content.starts_with("%PDF-1.4"));
                assert!(
                    content.matches("(F) Tj").count() >= 8,
                    "PDF contains the frequency labels of all eight plots"
                );
            })
            .textures_delta
            .clear();
    }
}
