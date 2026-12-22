//! In-place annotation review. The Model editor owns both the source and its history.
use super::{AppCtx, Job, ModelEdit, Workspace};
use annot_engine::Confidence;
use egui::{Color32, Key, Modifiers, RichText, Sense};
use elegance::{Button, Palette, Select, TextInput};
use hwacha_engine::serde_json::Value;

mod online;
mod suggestions;
use hwacha_sbml_import::annotations::{
    Annotation, Creator, Element, ExtraQualifier, Kind, Qualifier, Reaction, Review, Subject, Term,
};
use online::search_controls;
use suggestions::{Choice, RowSuggestions, Suggestions};

const TABS: [(&str, Kind); 4] = [
    ("Molecules", Kind::Molecule),
    ("Reactions", Kind::Reaction),
    ("Compartments", Kind::Compartment),
    ("Model", Kind::Other),
];
const FILTERS: [&str; 4] = ["All", "To review", "Identified", "No suggestion"];
const FRAMEWORKS: [(u32, &str); 7] = [
    (293, "Non-spatial continuous"),
    (62, "Continuous"),
    (292, "Spatial continuous"),
    (63, "Discrete"),
    (624, "Flux balance"),
    (234, "Logical"),
    (4, "Modelling framework"),
];

#[derive(Default)]
pub struct Annotate {
    source: String,
    review: Option<Result<Review, String>>,
    suggestions: Option<Result<Suggestions, String>>,
    pinned_chip: Option<(String, String)>,
    tab: usize,
    filter: usize,
    cursor: Option<String>,
    open: Option<String>,
    back_to_reaction: Option<String>,
    scroll_to: bool,
    details: Option<Details>,
    import_summary: Option<(Vec<String>, Vec<String>)>,
}

type PaperTitles = std::collections::HashMap<String, Option<annot_online::Paper>>;

struct Details {
    subject: Subject,
    qualifier: TermQualifier,
    term: String,
    sbo: String,
    notes: String,
    created: String,
    modified: String,
    creators: Vec<Creator>,
    search_text: String,
    database: usize,
    taxon: String,
    search: Option<Job<Vec<annot_online::Hit>>>,
    results: Option<Result<Vec<annot_online::Hit>, String>>,
    reference: String,
    papers: Option<Job<PaperTitles>>,
    paper_titles: PaperTitles,
    paper_error: Option<String>,
    organism: String,
}

impl Details {
    fn new(subject: Subject, annotation: &Annotation, query: &str, taxon: String) -> Self {
        Self {
            subject,
            qualifier: TermQualifier::Native(Qualifier::Is),
            term: String::new(),
            sbo: annotation.sbo.map(|v| v.to_string()).unwrap_or_default(),
            notes: annotation.notes.clone().unwrap_or_default(),
            created: annotation.history.created.clone().unwrap_or_default(),
            modified: annotation.history.modified.join("\n"),
            creators: annotation.history.creators.clone(),
            search_text: query.to_owned(),
            database: 0,
            organism: taxon.clone(),
            taxon,
            reference: String::new(),
            papers: None,
            paper_titles: PaperTitles::new(),
            paper_error: None,
            search: None,
            results: None,
        }
    }
}

fn identified(a: &Annotation) -> bool {
    !a.terms.is_empty() || !a.extra_terms.is_empty()
}

fn term_label(q: Qualifier, model: bool) -> &'static str {
    match q {
        Qualifier::Is => "Is",
        Qualifier::HasPart => "Has part",
        Qualifier::IsPartOf => "Is part of",
        Qualifier::IsVersionOf => "Is a version of",
        Qualifier::HasVersion => "Has version",
        Qualifier::IsHomologTo => "Is homologous to",
        Qualifier::IsDescribedBy if model => "Is described by (model)",
        Qualifier::IsDescribedBy => "Is described by",
        Qualifier::IsEncodedBy => "Is encoded by",
        Qualifier::Encodes => "Encodes",
        Qualifier::OccursIn => "Occurs in",
        Qualifier::HasProperty => "Has property",
        Qualifier::IsPropertyOf => "Is property of",
        Qualifier::HasTaxon => "Has taxon",
        Qualifier::ModelIs => "Is (model)",
        Qualifier::IsDerivedFrom => "Is derived from",
    }
}

fn add_term(annotation: &mut Annotation, qualifier: Qualifier, uri: String) {
    let term = Term { qualifier, uri };
    if !annotation.terms.contains(&term) {
        annotation.terms.push(term);
    }
}

fn edit(ctx: &mut AppCtx, subject: &Subject, apply: impl FnOnce(&mut Annotation)) {
    match Review::edit(ctx.antimony(), subject, apply) {
        Ok(text) => ctx.model_edit = Some(ModelEdit::Replace(text)),
        Err(error) => ctx.error(error),
    }
}

fn outline(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(Button::new(label).outline())
}

fn input(ui: &mut egui::Ui, label: &str, value: &mut String, width: f32) -> egui::Response {
    let response = ui.add(
        TextInput::new(value)
            .hint(label)
            .desired_width(width)
            .id_salt(label),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, label));
    response
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TermQualifier {
    Native(Qualifier),
    Extra(ExtraQualifier),
}

impl TermQualifier {
    fn label(self, model: bool) -> &'static str {
        match self {
            Self::Native(qualifier) => term_label(qualifier, model),
            Self::Extra(ExtraQualifier::BiologicalDescription) => "Is described by (biology)",
            Self::Extra(ExtraQualifier::ModelIdentity) => "Is (model)",
            Self::Extra(ExtraQualifier::ModelDescription) => "Is described by (model)",
            Self::Extra(ExtraQualifier::ModelOrigin) => "Is derived from",
            Self::Extra(ExtraQualifier::HasInstance) => "Has instance",
            Self::Extra(ExtraQualifier::IsInstanceOf) => "Is instance of",
        }
    }

    fn remove(self, annotation: &mut Annotation, uri: &str) {
        match self {
            Self::Native(q) => annotation
                .terms
                .retain(|term| term.qualifier != q || term.uri != uri),
            Self::Extra(q) => annotation
                .extra_terms
                .retain(|(qualifier, term)| *qualifier != q || term != uri),
        }
    }

    fn add(self, annotation: &mut Annotation, uri: String) {
        match self {
            Self::Native(q) => add_term(annotation, q, uri),
            Self::Extra(q) => {
                let term = (q, uri);
                if !annotation.extra_terms.contains(&term) {
                    annotation.extra_terms.push(term);
                }
            }
        }
    }
}

fn term_menu(ui: &mut egui::Ui, id: &str, q: &mut TermQualifier, model: bool) {
    let current = *q;
    let native = Qualifier::ALL
        .into_iter()
        .filter(|q| model || !q.is_model_only())
        .map(TermQualifier::Native);
    let extra = ExtraQualifier::ALL
        .into_iter()
        .map(TermQualifier::Extra)
        .filter(|q| {
            *q == current
                || match q {
                    TermQualifier::Extra(ExtraQualifier::BiologicalDescription) => model,
                    TermQualifier::Extra(
                        ExtraQualifier::HasInstance | ExtraQualifier::IsInstanceOf,
                    ) => true,
                    _ => !model,
                }
        });
    ui.add(
        Select::new(id, q)
            .width(165.0)
            .options(native.chain(extra).map(|q| (q, q.label(model)))),
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Identified,
    Suggested(Confidence),
    Unknown,
}

impl Status {
    const ALL: [Self; 5] = [
        Self::Identified,
        Self::Suggested(Confidence::High),
        Self::Suggested(Confidence::Likely),
        Self::Suggested(Confidence::Uncertain),
        Self::Unknown,
    ];

    fn for_row(element: &Element, suggestions: &RowSuggestions) -> Self {
        if identified(&element.annotation) {
            Self::Identified
        } else if let Some(level) = suggestions.confidence {
            Self::Suggested(level)
        } else {
            Self::Unknown
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Identified => "Identified",
            Self::Suggested(Confidence::High) => "High",
            Self::Suggested(Confidence::Likely) => "Likely",
            Self::Suggested(Confidence::Uncertain) => "Uncertain",
            Self::Unknown => "No suggestion",
        }
    }

    fn color(self, ui: &egui::Ui, palette: &Palette) -> Color32 {
        let (r, g, b) = match (self, ui.visuals().dark_mode) {
            (Self::Identified, false) => (36, 110, 108),
            (Self::Identified, true) => (75, 185, 180),
            (Self::Suggested(Confidence::High), false) => (38, 115, 54),
            (Self::Suggested(Confidence::High), true) => (89, 193, 110),
            (Self::Suggested(Confidence::Likely), false) => (133, 89, 7),
            (Self::Suggested(Confidence::Likely), true) => (232, 177, 69),
            (Self::Suggested(Confidence::Uncertain), false) => (166, 65, 22),
            (Self::Suggested(Confidence::Uncertain), true) => (241, 137, 87),
            (Self::Unknown, _) => return palette.text_muted,
        };
        Color32::from_rgb(r, g, b)
    }
}

fn overview(ui: &mut egui::Ui, review: &Review, suggestions: &Suggestions, palette: &Palette) {
    for (name, kind) in TABS.into_iter().take(2) {
        let mut counts = [0; 5];
        for element in review.elements.iter().filter(|e| e.kind == kind) {
            let status = Status::for_row(element, suggestions.row(&element.id));
            counts[Status::ALL.iter().position(|item| *item == status).unwrap()] += 1;
        }
        let total: usize = counts.iter().sum();
        ui.horizontal_wrapped(|ui| {
            ui.add_sized([83.0, 16.0], egui::Label::new(RichText::new(name).strong()));
            let (bar, _) = ui.allocate_exact_size(egui::vec2(95.0, 9.0), Sense::hover());
            ui.painter().rect_filled(bar, 3, palette.card);
            let painter = ui.painter().with_clip_rect(bar);
            let mut x = bar.left();
            for (status, count) in Status::ALL.into_iter().zip(counts) {
                if count == 0 {
                    continue;
                }
                let end = x + bar.width() * count as f32 / total as f32;
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(x, bar.top()),
                        egui::pos2(end, bar.bottom()),
                    ),
                    0,
                    status.color(ui, palette),
                );
                x = end;
            }
            for (status, count) in Status::ALL.into_iter().zip(counts) {
                ui.label(
                    RichText::new(format!("{count} {}", status.label().to_lowercase()))
                        .small()
                        .color(status.color(ui, palette)),
                );
            }
        });
    }
}

fn change_choice(ctx: &mut AppCtx, id: &str, choice: Choice, accept: bool, pack: &kpack::Pack) {
    if accept {
        edit(ctx, &Subject::Element(id.to_owned()), |annotation| {
            choice.accept(pack, annotation)
        });
    } else if let Some(key) = choice.key(pack) {
        ctx.model_edit = Some(ModelEdit::Replace(suggestions::set_rejected(
            ctx.antimony(),
            id,
            &key,
            true,
        )));
    }
}

impl Annotate {
    fn reload(&mut self, text: &str) {
        if self.review.is_some() && self.source == text {
            return;
        }
        let next = Review::read(text);
        self.suggestions = next.as_ref().ok().map(|_| Suggestions::read(text));
        // Preserve an active search when Antimony changes elsewhere. Refresh editable
        // values after undo/redo or a change to this element's annotation.
        if let Some(details) = &mut self.details {
            let before = self
                .review
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .and_then(|r| r.annotation(&details.subject));
            if let Some(after) = next
                .as_ref()
                .ok()
                .and_then(|r| r.annotation(&details.subject))
            {
                if before != Some(after) {
                    details.sbo = after.sbo.map(|n| n.to_string()).unwrap_or_default();
                    details.notes = after.notes.clone().unwrap_or_default();
                    details.created = after.history.created.clone().unwrap_or_default();
                    details.modified = after.history.modified.join("\n");
                    details.creators.clone_from(&after.history.creators);
                    if details.subject == Subject::Model {
                        details.organism = model_taxon(after);
                    }
                }
            } else {
                self.details = None;
            }
        }
        self.review = Some(next);
        self.source = text.to_owned();
    }

    fn show(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &mut AppCtx,
        review: &Review,
        suggestions: &Suggestions,
        pack: Option<&'static kpack::Pack>,
        error: Option<&str>,
    ) {
        let palette = ctx.theme().palette.clone();
        let scope = ui.interact(
            ui.max_rect(),
            ui.scope_id().with("annotation-review"),
            Sense::focusable_noninteractive(),
        );
        let picked_tab = ui
            .horizontal_wrapped(|ui| {
                ui.heading("Annotation review");
                if ui
                    .add(Button::new("Undo").outline().enabled(ctx.editor_history.0))
                    .clicked()
                {
                    ctx.model_edit = Some(ModelEdit::Undo);
                    scope.request_focus();
                }
                if ui
                    .add(Button::new("Redo").outline().enabled(ctx.editor_history.1))
                    .clicked()
                {
                    ctx.model_edit = Some(ModelEdit::Redo);
                    scope.request_focus();
                }
                if outline(ui, "Import annotations from SBML…").clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("SBML", &["xml", "sbml"])
                        .pick_file()
                {
                    let imported = std::fs::read_to_string(path)
                        .map_err(|e| e.to_string())
                        .and_then(|xml| {
                            hwacha_sbml_import::annotations::import_annotations(
                                ctx.antimony(),
                                &xml,
                            )
                        });
                    match imported {
                        Ok((text, copied, missing)) => {
                            ctx.model_edit = Some(ModelEdit::Replace(text));
                            self.import_summary = Some((copied, missing));
                        }
                        Err(error) => ctx.error(error),
                    }
                }
                if outline(ui, "Export annotated SBML…").clicked() {
                    ctx.export_sbml = true;
                }
                ui.end_row();
                overview(ui, review, suggestions, &palette);
                if let Some(error) = error {
                    ui.end_row();
                    ui.label(format!("Offline suggestions unavailable: {error}"));
                }
                if let Some(pack) = pack {
                    ui.end_row();
                    let high: Vec<_> = review
                        .elements
                        .iter()
                        .filter_map(|element| {
                            let row = suggestions.row(&element.id);
                            (Status::for_row(element, row) == Status::Suggested(Confidence::High))
                                .then(|| row.choices.first().map(|choice| (&element.id, *choice)))
                                .flatten()
                        })
                        .collect();
                    if ui
                        .add(
                            Button::new("Accept all high-confidence")
                                .outline()
                                .enabled(!high.is_empty()),
                        )
                        .clicked()
                    {
                        match Review::revise(ctx.antimony(), |review| {
                            let choices: std::collections::HashMap<_, _> =
                                high.into_iter().collect();
                            for element in &mut review.elements {
                                if let Some(choice) = choices.get(&element.id) {
                                    choice.accept(pack, &mut element.annotation);
                                }
                            }
                            Ok(true)
                        }) {
                            Ok(text) => ctx.model_edit = Some(ModelEdit::Replace(text)),
                            Err(error) => ctx.error(error),
                        }
                        scope.request_focus();
                    }
                }
                ui.end_row();
                let old = self.tab;
                for (i, (name, _)) in TABS.iter().enumerate() {
                    if ui.selectable_value(&mut self.tab, i, *name).clicked() {
                        scope.request_focus();
                    }
                }
                old != self.tab
            })
            .inner;
        ui.separator();

        if scope.has_focus() {
            let (tab, escape, undo, redo) = ui.input_mut(|i| {
                (
                    [Key::Num1, Key::Num2, Key::Num3, Key::Num4]
                        .into_iter()
                        .position(|key| i.consume_key(Modifiers::NONE, key)),
                    i.consume_key(Modifiers::NONE, Key::Escape),
                    i.consume_shortcut(&crate::editor::UNDO)
                        || i.consume_key(Modifiers::CTRL, Key::Z),
                    i.consume_shortcut(&crate::editor::REDO)
                        || i.consume_shortcut(&crate::editor::REDO_Y)
                        || i.consume_key(Modifiers::CTRL, Key::Y),
                )
            });
            if let Some(tab) = tab {
                self.tab = tab;
                self.cursor = None;
            }
            if escape {
                self.open = None;
                self.pinned_chip = None;
            }
            if undo {
                ctx.model_edit = Some(ModelEdit::Undo);
            }
            if redo {
                ctx.model_edit = Some(ModelEdit::Redo);
            }
        }
        if picked_tab {
            self.cursor = None;
        }

        if self.tab == 0
            && let Some(reaction) = &self.back_to_reaction
            && outline(ui, &format!("Back to reaction {reaction}")).clicked()
        {
            self.tab = 1;
            self.open = self.back_to_reaction.take();
            self.cursor.clone_from(&self.open);
            self.scroll_to = true;
            scope.request_focus();
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt(("annotation-rows", self.tab))
            .show(ui, |ui| {
                if let Some((copied, missing)) = &self.import_summary {
                    egui::CollapsingHeader::new(format!(
                        "Import summary · {} annotated · {} unmatched",
                        copied.len(),
                        missing.len()
                    ))
                    .default_open(true)
                    .show(ui, |ui| {
                        if !copied.is_empty() {
                            ui.label(format!("Annotated {}", copied.join(", ")));
                        }
                        if !missing.is_empty() {
                            ui.label(format!("Unmatched IDs {}", missing.join(", ")));
                        }
                    });
                }
                if self.tab == 3 {
                    let details = self.details_for(review, Subject::Model, "");
                    ui.heading(review.model_name.as_deref().unwrap_or("Model"));
                    annotation_controls(ui, ctx, details, &review.model, Kind::Other);
                    model_controls(ui, ctx, details, &review.model);
                    search_controls(ui, ctx, details, None, suggestions, pack);
                    return;
                }
                let (_, kind) = TABS[self.tab];
                ui.horizontal_wrapped(|ui| {
                    for (i, name) in FILTERS.iter().enumerate() {
                        if ui.selectable_value(&mut self.filter, i, *name).clicked() {
                            scope.request_focus();
                        }
                    }
                });
                let rows: Vec<_> = review
                    .elements
                    .iter()
                    .filter(|e| e.kind == kind)
                    .filter(|e| match self.filter {
                        1 => matches!(
                            Status::for_row(e, suggestions.row(&e.id)),
                            Status::Suggested(_)
                        ),
                        2 => identified(&e.annotation),
                        3 => Status::for_row(e, suggestions.row(&e.id)) == Status::Unknown,
                        _ => true,
                    })
                    .collect();

                if rows.is_empty() {
                    ui.label(
                        RichText::new("No elements match this filter.").color(palette.text_muted),
                    );
                }
                if scope.has_focus() && !rows.is_empty() {
                    self.navigate(ui, ctx, &rows, suggestions, pack);
                }

                for element in rows {
                    let open = self.open.as_deref() == Some(&element.id);
                    let selected = self.cursor.as_deref() == Some(&element.id);
                    let selected_bg = palette.card.lerp_to_gamma(palette.focus, 0.14);
                    let hover_bg = palette.card.lerp_to_gamma(palette.text, 0.07);
                    let candidates = suggestions.row(&element.id);
                    let mut action = None;
                    let (button, response) = ui
                        .scope_builder(
                            egui::UiBuilder::new()
                                .id_salt(("annotation-row", &element.id))
                                .sense(Sense::click()),
                            |ui| {
                                let response = ui.response();
                                let mut row = egui::Frame::NONE
                                    .inner_margin(egui::Margin::symmetric(10, 7))
                                    .corner_radius(6)
                                    .fill(if open || selected {
                                        selected_bg
                                    } else {
                                        palette.card
                                    })
                                    .begin(ui);
                                let row_ui = &mut row.content_ui;
                                row_ui.style_mut().interaction.selectable_labels = false;
                                row_ui.set_min_width(row_ui.available_width());
                                let status = Status::for_row(element, candidates);
                                let color = status.color(row_ui, &palette);
                                let button = row_ui
                                    .horizontal_wrapped(|ui| {
                                        let (dot, _) = ui.allocate_exact_size(
                                            egui::vec2(10.0, 10.0),
                                            Sense::hover(),
                                        );
                                        ui.painter().circle_filled(dot.center(), 3.5, color);
                                        if element.name == element.id {
                                            ui.label(
                                                RichText::new(&element.id).strong().monospace(),
                                            );
                                        } else {
                                            ui.strong(&element.name);
                                            ui.label(
                                                RichText::new(&element.id)
                                                    .monospace()
                                                    .color(palette.text_muted),
                                            );
                                        }
                                        let choice = if status == Status::Identified {
                                            candidates.identified.first()
                                        } else {
                                            candidates.choices.first()
                                        };
                                        if let (Some(pack), Some(choice)) = (pack, choice) {
                                            let label = choice.label(pack);
                                            if let Some(uri) = choice.uris(pack).first() {
                                                source_link(ui, label, uri);
                                            } else {
                                                ui.label(label);
                                            }
                                            if let Some(other) = choice
                                                .synonyms(pack)
                                                .find(|syn| !syn.eq_ignore_ascii_case(label))
                                            {
                                                ui.label(
                                                    RichText::new(format!("also {other}"))
                                                        .color(palette.text_muted),
                                                );
                                            }
                                        }
                                        if matches!(status, Status::Suggested(_)) {
                                            egui::Frame::NONE
                                                .inner_margin(egui::Margin::symmetric(5, 1))
                                                .corner_radius(4)
                                                .stroke(egui::Stroke::new(1.0, color))
                                                .show(ui, |ui| {
                                                    ui.label(
                                                        RichText::new(status.label())
                                                            .small()
                                                            .color(color),
                                                    )
                                                });
                                            if outline(ui, "Accept").clicked() {
                                                action = Some(true);
                                            }
                                            if outline(ui, "Reject").clicked() {
                                                action = Some(false);
                                            }
                                        } else {
                                            ui.label(RichText::new(status.label()).color(color));
                                        }
                                        outline(ui, if open { "Hide" } else { "Details" }).clicked()
                                    })
                                    .inner;
                                if response.contains_pointer() && !open && !selected {
                                    row.frame.fill = hover_bg;
                                }
                                row.end(ui);
                                (button, response)
                            },
                        )
                        .inner;
                    if let (Some(accept), Some(pack), Some(choice)) =
                        (action, pack, candidates.choices.first())
                    {
                        change_choice(ctx, &element.id, *choice, accept, pack);
                        self.cursor = Some(element.id.clone());
                        scope.request_focus();
                    }
                    if (response.clicked() && action.is_none()) || button {
                        self.cursor = Some(element.id.clone());
                        self.open = (!open).then(|| element.id.clone());
                        scope.request_focus();
                    }
                    if selected && self.scroll_to {
                        response.scroll_to_me(Some(egui::Align::Center));
                        self.scroll_to = false;
                    }
                    if let Some(reaction) = review.reactions.iter().find(|r| r.id == element.id)
                        && let Some(id) = reaction_equation(
                            ui,
                            ctx,
                            review,
                            reaction,
                            suggestions,
                            pack,
                            &mut self.pinned_chip,
                        )
                    {
                        self.back_to_reaction = Some(element.id.clone());
                        self.tab = 0;
                        self.filter = 0;
                        self.open = Some(id.clone());
                        self.cursor = Some(id);
                        self.scroll_to = true;
                        scope.request_focus();
                        break;
                    }
                    if open {
                        ui.indent(("annotation-details", &element.id), |ui| {
                            let details = self.details_for(
                                review,
                                Subject::Element(element.id.clone()),
                                &if element.kind == Kind::Reaction {
                                    element
                                        .annotation
                                        .terms
                                        .iter()
                                        .find_map(|term| {
                                            let (_, id) = kpack::split_resource(&term.uri)?;
                                            annot_online::ec_from_text(&id)
                                        })
                                        .or_else(|| {
                                            (element.name != element.id)
                                                .then(|| element.name.clone())
                                        })
                                        .unwrap_or_default()
                                } else if element.name == element.id {
                                    annot_online::query_from_id(&element.id)
                                } else {
                                    element.name.clone()
                                },
                            );
                            annotation_controls(
                                ui,
                                ctx,
                                details,
                                &element.annotation,
                                element.kind,
                            );
                            if element.annotation.notes.is_some() {
                                egui::CollapsingHeader::new("Element notes").show(ui, |ui| {
                                    notes_controls(ui, ctx, details, "Save element notes");
                                });
                            }
                            if let Some(pack) = pack {
                                candidate_controls(ui, ctx, element, candidates, pack);
                            }
                            search_controls(ui, ctx, details, Some(element), suggestions, pack);
                        });
                    }
                }
            });
    }

    fn details_for(&mut self, review: &Review, subject: Subject, query: &str) -> &mut Details {
        if self
            .details
            .as_ref()
            .is_none_or(|details| details.subject != subject)
        {
            let taxon = model_taxon(&review.model);
            self.details = Some(Details::new(
                subject.clone(),
                review.annotation(&subject).unwrap(),
                query,
                taxon,
            ));
        }
        self.details.as_mut().unwrap()
    }

    fn navigate(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &mut AppCtx,
        rows: &[&Element],
        suggestions: &Suggestions,
        pack: Option<&kpack::Pack>,
    ) {
        let (next, previous, toggle, review_next, accept, reject) = ui.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::J)
                    || i.consume_key(Modifiers::NONE, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::K)
                    || i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::Enter),
                i.consume_key(Modifiers::NONE, Key::N),
                i.consume_key(Modifiers::NONE, Key::A),
                i.consume_key(Modifiers::NONE, Key::R),
            )
        });
        let cursor = self
            .cursor
            .as_ref()
            .and_then(|id| rows.iter().position(|e| &e.id == id));
        if next || previous {
            let at = cursor.map_or(0, |at| {
                if next {
                    (at + 1).min(rows.len() - 1)
                } else {
                    at.saturating_sub(1)
                }
            });
            self.cursor = Some(rows[at].id.clone());
            self.scroll_to = true;
        }
        if review_next {
            let start = cursor.map_or(0, |index| index + 1);
            if let Some(element) =
                rows.iter()
                    .cycle()
                    .skip(start)
                    .take(rows.len())
                    .find(|element| {
                        matches!(
                            Status::for_row(element, suggestions.row(&element.id)),
                            Status::Suggested(_)
                        )
                    })
            {
                self.cursor = Some(element.id.clone());
                self.scroll_to = true;
            }
        }
        let element = rows
            .iter()
            .find(|element| self.cursor.as_ref() == Some(&element.id))
            .copied()
            .unwrap_or(rows[0]);
        if toggle {
            self.cursor = Some(element.id.clone());
            self.open = (self.open.as_ref() != Some(&element.id)).then(|| element.id.clone());
        }
        if (accept || reject)
            && !identified(&element.annotation)
            && let Some(pack) = pack
            && let Some(choice) = suggestions.row(&element.id).choices.first()
        {
            self.cursor = Some(element.id.clone());
            change_choice(ctx, &element.id, *choice, accept, pack);
        }
    }
}

impl Workspace for Annotate {
    fn bridge_start(&mut self, ctx: &mut AppCtx, action: &str, args: &Value) -> Result<Option<Value>, String> {
        use serde_json::json;
        self.reload(ctx.antimony());
        let review = self.review.as_ref().ok_or("Annotation review is unavailable.")?.as_ref().map_err(Clone::clone)?;
        let suggestions = self.suggestions.as_ref().ok_or("Annotation suggestions are unavailable.")?.as_ref().map_err(Clone::clone)?;
        let pack = suggestions::pack()?;
        match action {
            "run" => {
                let elements = review.elements.iter().map(|element| {
                    let row = suggestions.row(&element.id);
                    let choices = row.choices.iter().filter_map(|choice| choice.key(pack)).collect::<Vec<_>>();
                    json!({"id": element.id, "name": element.name, "suggestions": choices,
                        "annotations": element.annotation.terms.iter().map(|term| &term.uri).collect::<Vec<_>>()})
                }).collect::<Vec<_>>();
                Ok(Some(json!({"elements": elements})))
            }
            "apply" => {
                let ids: Option<Vec<String>> = crate::bridge_actions::read(&args["ids"])?;
                let mut model = ctx.antimony().to_owned();
                let mut applied = Vec::new();
                let eligible = |element: &Element| !identified(&element.annotation)
                    && suggestions.row(&element.id).choices.first().is_some();
                for id in ids.iter().flatten() {
                    if !review.elements.iter().any(|element| element.id == *id && eligible(element)) {
                        return Err(format!("No annotation suggestion for {id:?}."));
                    }
                }
                for element in review.elements.iter().filter(|element| eligible(element)
                    && ids.as_ref().is_none_or(|ids| ids.contains(&element.id)))
                {
                    let choice = suggestions.row(&element.id).choices[0];
                    model = Review::edit(&model, &Subject::Element(element.id.clone()), |annotation| choice.accept(pack, annotation))?;
                    applied.push(&element.id);
                }
                if !applied.is_empty() { ctx.model_edit = Some(ModelEdit::Replace(model.clone())); }
                Ok(Some(json!({"antimony": model, "applied": applied})))
            }
            _ => Err(format!("Unknown annotation action {action:?}.")),
        }
    }

    fn name(&self) -> &'static str {
        "annotate"
    }
    fn tab_label(&self) -> &str {
        "Annotate"
    }
    fn can_run(&self) -> bool { false }
    fn wide(&self) -> bool {
        true
    }
    fn controls(&mut self, _: &mut egui::Ui, _: &mut AppCtx) {}

    fn output(&mut self, ui: &mut egui::Ui, ctx: &mut AppCtx) {
        self.reload(ctx.antimony());
        let review = self.review.take().unwrap();
        let suggestions = self.suggestions.take();
        match &review {
            Ok(review) => {
                let empty = Suggestions::default();
                let data = suggestions
                    .as_ref()
                    .and_then(|result| result.as_ref().ok())
                    .unwrap_or(&empty);
                let error = suggestions
                    .as_ref()
                    .and_then(|result| result.as_ref().err())
                    .map(String::as_str);
                self.show(ui, ctx, review, data, suggestions::pack().ok(), error);
            }
            Err(error) => {
                ui.heading("Annotation review");
                ui.label("Fix the Antimony errors to review annotations.");
                egui::ScrollArea::vertical().show(ui, |ui| ui.monospace(error));
            }
        }
        self.review = Some(review);
        self.suggestions = suggestions;
    }

    fn restore(&mut self, _: Option<&Value>) {
        *self = Self::default();
    }
}

fn source_link(ui: &mut egui::Ui, label: &str, uri: &str) {
    if uri.starts_with("https://") || uri.starts_with("http://") {
        ui.hyperlink_to(label, uri);
    } else {
        ui.label(label);
    }
}

fn candidate_controls(
    ui: &mut egui::Ui,
    ctx: &mut AppCtx,
    element: &Element,
    row: &RowSuggestions,
    pack: &kpack::Pack,
) {
    if !row.choices.is_empty() {
        ui.strong("Suggestions");
    }
    for choice in row.choices.iter().take(5).copied() {
        ui.group(|ui| {
            ui.strong(choice.label(pack));
            let synonyms = choice.synonyms(pack).collect::<Vec<_>>();
            if !synonyms.is_empty() {
                ui.label(format!("Also known as {}", synonyms.join(", ")));
            }
            for evidence in row.evidence(choice) {
                ui.label(evidence);
            }
            if matches!(choice, Choice::Compartment(_)) {
                ui.label("Compartment name matches the knowledge pack’s Gene Ontology names.");
            }
            ui.horizontal_wrapped(|ui| {
                for uri in choice.uris(pack) {
                    source_link(ui, uri.trim_start_matches("https://identifiers.org/"), &uri);
                }
                if row.identified.contains(&choice) {
                    ui.label("Accepted");
                } else {
                    let label = if identified(&element.annotation) {
                        "Use this instead"
                    } else {
                        "Accept"
                    };
                    if outline(ui, label).clicked() {
                        change_choice(ctx, &element.id, choice, true, pack);
                    }
                    if outline(ui, "Reject").clicked() {
                        change_choice(ctx, &element.id, choice, false, pack);
                    }
                }
            });
        });
    }
    if !row.rejected.is_empty() {
        ui.strong("Rejected suggestions");
        for choice in &row.rejected {
            ui.push_id(choice.label(pack), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(choice.label(pack));
                    if outline(ui, "Restore").clicked()
                        && let Some(key) = choice.key(pack)
                    {
                        ctx.model_edit = Some(ModelEdit::Replace(suggestions::set_rejected(
                            ctx.antimony(),
                            &element.id,
                            &key,
                            false,
                        )));
                    }
                })
            });
        }
    }
}

fn reaction_equation(
    ui: &mut egui::Ui,
    ctx: &mut AppCtx,
    review: &Review,
    reaction: &Reaction,
    suggestions: &Suggestions,
    pack: Option<&kpack::Pack>,
    pinned: &mut Option<(String, String)>,
) -> Option<String> {
    let mut jump = None;
    let palette = ctx.theme().palette.clone();
    ui.horizontal_wrapped(|ui| {
        let mut side = |ui: &mut egui::Ui, participants: &[(String, String)]| {
            if participants.is_empty() {
                ui.label("∅");
            }
            for (i, (id, coefficient)) in participants.iter().enumerate() {
                if i > 0 {
                    ui.label("+");
                }
                if !coefficient.is_empty() && coefficient != "1" {
                    ui.label(coefficient);
                }
                let Some(element) = review.elements.iter().find(|e| &e.id == id) else {
                    ui.label(id);
                    continue;
                };
                let row = suggestions.row(id);
                let status = Status::for_row(element, row);
                let color = status.color(ui, &palette);
                let chip = ui.add(egui::Button::new(RichText::new(&element.name).color(color)));
                let key = (reaction.id.clone(), id.clone());
                if chip.clicked() {
                    *pinned = (pinned.as_ref() != Some(&key)).then(|| key.clone());
                }
                let mut card = |ui: &mut egui::Ui| {
                    ui.strong(&element.name);
                    ui.monospace(id);
                    if let Some(compartment) = &element.compartment {
                        ui.label(compartment);
                    }
                    ui.label(RichText::new(status.label()).color(color));
                    for term in &element.annotation.terms {
                        source_link(ui, &term.uri, &term.uri);
                    }
                    if let (Some(pack), Some(choice)) =
                        (pack, row.identified.first().or_else(|| row.choices.first()))
                    {
                        ui.label(choice.label(pack));
                        let names = choice.synonyms(pack).take(4).collect::<Vec<_>>();
                        if !names.is_empty() {
                            ui.label(names.join(", "));
                        }
                        if let Some(uri) = choice.uris(pack).first() {
                            source_link(
                                ui,
                                uri.trim_start_matches("https://identifiers.org/"),
                                uri,
                            );
                        }
                        if matches!(status, Status::Suggested(_)) {
                            if outline(ui, "Accept").clicked() {
                                change_choice(ctx, id, *choice, true, pack);
                            }
                            if outline(ui, "Reject").clicked() {
                                change_choice(ctx, id, *choice, false, pack);
                            }
                        }
                    }
                    if outline(ui, "Show in Molecules list").clicked() {
                        jump = Some(id.clone());
                    }
                };
                if pinned.as_ref() == Some(&key) {
                    egui::Popup::from_response(&chip).open(true).show(&mut card);
                } else {
                    chip.on_hover_ui(card);
                }
            }
        };
        side(ui, &reaction.reactants);
        ui.label(if reaction.reversible { "⇌" } else { "→" });
        side(ui, &reaction.products);
    });
    jump
}

fn annotation_controls(
    ui: &mut egui::Ui,
    ctx: &mut AppCtx,
    details: &mut Details,
    annotation: &Annotation,
    kind: Kind,
) {
    ui.strong("Current annotation");
    let subject = &details.subject;
    let model = *subject == Subject::Model;
    if !identified(annotation) {
        ui.label("No database terms.");
    }
    let terms = annotation
        .terms
        .iter()
        .map(|term| (TermQualifier::Native(term.qualifier), &term.uri))
        .chain(
            annotation
                .extra_terms
                .iter()
                .map(|(q, uri)| (TermQualifier::Extra(*q), uri)),
        );
    for (i, (qualifier, uri)) in terms.enumerate() {
        ui.push_id(i, |ui| {
            ui.horizontal_wrapped(|ui| {
                let mut chosen = qualifier;
                term_menu(ui, "qualifier", &mut chosen, model);
                if chosen != qualifier {
                    edit(ctx, subject, |a| {
                        qualifier.remove(a, uri);
                        chosen.add(a, uri.clone());
                    });
                }
                source_link(ui, uri, uri);
                if outline(ui, "Remove").clicked() {
                    edit(ctx, subject, |a| qualifier.remove(a, uri));
                }
            });
        });
    }
    ui.horizontal_wrapped(|ui| {
        term_menu(ui, "new-qualifier", &mut details.qualifier, model);
        let field = input(ui, "Database identifier", &mut details.term, 180.0);
        let submitted = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        if outline(ui, "Add term").clicked() || submitted {
            match annot_model::uri_from_text(&details.term) {
                Ok(uri) => {
                    edit(ctx, subject, |a| details.qualifier.add(a, uri));
                    if ctx.model_edit.is_some() {
                        details.term.clear();
                    }
                }
                Err(error) => ctx.error(error),
            }
        }
    });
    ui.horizontal_wrapped(|ui| {
        let choices: &[(u32, &str)] = match kind {
            Kind::Molecule => &[
                (247, "Simple chemical"),
                (327, "Non-macromolecular ion"),
                (252, "Polypeptide chain"),
                (297, "Protein complex"),
                (253, "Non-covalent complex"),
                (245, "Macromolecule"),
                (250, "RNA"),
                (278, "Messenger RNA"),
                (251, "DNA"),
                (243, "Gene"),
                (240, "Material entity"),
                (285, "Unspecified material entity"),
            ],
            Kind::Reaction => &[
                (176, "Biochemical reaction"),
                (185, "Transport"),
                (167, "Biochemical or transport reaction"),
                (627, "Exchange"),
                (632, "Sink"),
                (628, "Demand"),
                (177, "Non-covalent binding"),
                (180, "Dissociation"),
                (182, "Conversion"),
                (200, "Redox reaction"),
                (216, "Phosphorylation"),
                (179, "Degradation"),
                (183, "Transcription"),
                (184, "Translation"),
                (375, "Process"),
            ],
            Kind::Compartment => &[
                (290, "Physical compartment"),
                (289, "Functional compartment"),
                (410, "Implicit compartment"),
            ],
            Kind::Other => &FRAMEWORKS,
        };
        let mut selected = annotation.sbo.unwrap_or(0);
        ui.add(
            Select::new("sbo-choice", &mut selected).options(
                [(0, if model { "No framework" } else { "No SBO term" })]
                    .into_iter()
                    .chain(choices.iter().copied())
                    .chain(
                        annotation
                            .sbo
                            .filter(|n| !choices.iter().any(|(sbo, _)| sbo == n))
                            .map(|n| (n, "Custom SBO term")),
                    ),
            ),
        );
        let value = (selected != 0).then_some(selected);
        if value != annotation.sbo {
            edit(ctx, subject, |a| a.sbo = value);
        }
        input(ui, "SBO term", &mut details.sbo, 85.0);
        if outline(ui, "Set SBO term").clicked() {
            match details.sbo.trim().trim_start_matches("SBO:") {
                "" => edit(ctx, subject, |a| a.sbo = None),
                number => match number.parse::<u32>() {
                    Ok(sbo) if sbo > 0 && sbo <= 9_999_999 => {
                        edit(ctx, subject, |a| a.sbo = Some(sbo))
                    }
                    _ => ctx.error("Enter a valid SBO number."),
                },
            }
        }
    });
}

fn model_controls(
    ui: &mut egui::Ui,
    ctx: &mut AppCtx,
    details: &mut Details,
    annotation: &Annotation,
) {
    ui.strong("Papers");
    ui.horizontal_wrapped(|ui| {
        input(ui, "PubMed ID or DOI", &mut details.reference, 200.0);
        if outline(ui, "Add paper").clicked() {
            match annot_model::reference_uri(&details.reference) {
                Ok(uri) => {
                    edit(ctx, &Subject::Model, |annotation| {
                        add_term(annotation, Qualifier::IsDescribedBy, uri)
                    });
                    details.reference.clear();
                }
                Err(error) => ctx.error(error),
            }
        }
    });
    if let Some(result) = details.papers.as_mut().and_then(Job::take) {
        details.papers = None;
        match result {
            Ok(papers) => details.paper_titles.extend(papers),
            Err(error) => details.paper_error = Some(error),
        }
    }
    let mut lookups = Vec::new();
    for term in annotation
        .terms
        .iter()
        .filter(|term| term.qualifier == Qualifier::IsDescribedBy)
    {
        let Some(url) = annot_online::paper_url(&term.uri) else {
            continue;
        };
        if let Some(Some(paper)) = details.paper_titles.get(&term.uri) {
            source_link(ui, &paper.title, &term.uri);
            ui.label(paper.citation());
        } else if !details.paper_titles.contains_key(&term.uri) {
            lookups.push((term.uri.clone(), url));
        }
    }
    if !lookups.is_empty() || details.papers.is_some() {
        ui.horizontal_wrapped(|ui| {
            if ui
                .add(
                    Button::new("Show paper titles")
                        .outline()
                        .enabled(details.papers.is_none()),
                )
                .clicked()
            {
                details.paper_error = None;
                details.papers = Some(ctx.runner.spawn(move |_| {
                    lookups
                        .into_iter()
                        .map(|(uri, url)| {
                            let response =
                                hwacha_export::annotate::fetch_text(&url, &[], "application/json")?;
                            let paper = annot_online::parse_paper(&response)?;
                            Ok((uri, paper))
                        })
                        .collect::<Result<_, String>>()
                        .map_err(hwacha_engine::Error::value)
                }));
            }
            ui.label("Show paper titles sends the reference IDs to Europe PMC.");
        });
    }
    if let Some(error) = &details.paper_error {
        ui.label(error);
    }
    ui.horizontal_wrapped(|ui| {
        input(
            ui,
            "Model organism taxonomy ID",
            &mut details.organism,
            190.0,
        );
        organism_menu(ui, &mut details.organism);
        if outline(ui, "Set organism").clicked() {
            let id = details.organism.trim();
            let update = if id.is_empty() {
                Ok(None)
            } else {
                id.parse::<u32>()
                    .ok()
                    .filter(|id| *id > 0)
                    .map(Some)
                    .ok_or("Use a positive numeric NCBI taxonomy ID.")
            };
            match update {
                Ok(value) => edit(ctx, &Subject::Model, |annotation| {
                    annotation
                        .terms
                        .retain(|term| term.qualifier != Qualifier::HasTaxon);
                    if let Some(value) = value {
                        add_term(
                            annotation,
                            Qualifier::HasTaxon,
                            format!("https://identifiers.org/taxonomy:{value}"),
                        );
                    }
                }),
                Err(error) => ctx.error(error),
            }
        }
    });
    ui.add_space(8.0);
    ui.strong("Model history");
    input(ui, "Created date", &mut details.created, 240.0);
    ui.label("Modified dates, one W3CDTF date per line");
    ui.add(
        egui::TextEdit::multiline(&mut details.modified)
            .desired_rows(2)
            .desired_width(320.0),
    );
    let mut remove = None;
    for (i, creator) in details.creators.iter_mut().enumerate() {
        ui.push_id(i, |ui| {
            ui.horizontal_wrapped(|ui| {
                input(
                    ui,
                    "Given name",
                    creator.given_name.get_or_insert_default(),
                    100.0,
                );
                input(
                    ui,
                    "Family name",
                    creator.family_name.get_or_insert_default(),
                    100.0,
                );
                input(
                    ui,
                    "Organization",
                    creator.organization.get_or_insert_default(),
                    120.0,
                );
                input(ui, "Email", creator.email.get_or_insert_default(), 140.0);
                if outline(ui, "Remove creator").clicked() {
                    remove = Some(i);
                }
            });
        });
    }
    if let Some(i) = remove {
        details.creators.remove(i);
    }
    ui.horizontal_wrapped(|ui| {
        if outline(ui, "Add creator").clicked() {
            let index = details
                .creators
                .iter()
                .map(|c| c.index)
                .max()
                .unwrap_or(0)
                .saturating_add(1);
            details.creators.push(Creator {
                index,
                ..Default::default()
            });
        }
        if outline(ui, "Save model history").clicked() {
            edit(ctx, &Subject::Model, |a| {
                a.history.created = nonempty(&details.created);
                a.history.modified = details.modified.lines().filter_map(nonempty).collect();
                a.history.creators = details
                    .creators
                    .iter()
                    .cloned()
                    .filter_map(|mut c| {
                        for field in [
                            &mut c.given_name,
                            &mut c.family_name,
                            &mut c.organization,
                            &mut c.email,
                        ] {
                            *field = field.as_deref().and_then(nonempty);
                        }
                        (!c.is_empty()).then_some(c)
                    })
                    .collect();
                if !a.history.is_empty() {
                    let now = time::OffsetDateTime::now_utc();
                    if let Ok(stamp) = now.format(&time::format_description::well_known::Rfc3339) {
                        a.history.created.get_or_insert_with(|| stamp.clone());
                        let today = &stamp[..10];
                        if !a
                            .history
                            .modified
                            .iter()
                            .any(|date| date.starts_with(today))
                        {
                            a.history.modified.push(stamp);
                        }
                    }
                }
            });
        }
    });
    ui.add_space(8.0);
    ui.strong("Model notes");
    notes_controls(ui, ctx, details, "Save model notes");
}

fn notes_controls(ui: &mut egui::Ui, ctx: &mut AppCtx, details: &mut Details, save: &str) {
    ui.add(
        egui::TextEdit::multiline(&mut details.notes)
            .desired_rows(5)
            .desired_width(480.0),
    );
    if outline(ui, save).clicked() {
        edit(ctx, &details.subject, |annotation| {
            annotation.notes = nonempty(&details.notes)
        });
    }
}

fn organism_menu(ui: &mut egui::Ui, taxon: &mut String) {
    let mut selected = taxon.parse::<u32>().ok();
    let current =
        selected.filter(|id| !annot_online::ORGANISMS.iter().any(|(known, _)| known == id));
    let options = [(None, "Choose organism")]
        .into_iter()
        .chain(
            annot_online::ORGANISMS
                .iter()
                .map(|&(id, name)| (Some(id), name)),
        )
        .chain(current.map(|id| (Some(id), "Custom taxonomy ID")));
    let previous = selected;
    ui.add(Select::new("organism", &mut selected).options(options));
    if selected != previous {
        *taxon = selected.map(|id| id.to_string()).unwrap_or_default();
    }
}

fn model_taxon(annotation: &Annotation) -> String {
    annotation
        .terms
        .iter()
        .find(|term| term.qualifier == Qualifier::HasTaxon)
        .and_then(|term| term.uri.rsplit(['/', ':']).next())
        .unwrap_or_default()
        .to_owned()
}

fn nonempty(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}
