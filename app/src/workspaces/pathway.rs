//! Pathway workspace: PathwayDesigner (sys-bio/PathwayDesigner-rs, by Herbert Sauro) embedded whole,
//! from `vendor/pathway-designer` (pd-app with a small embedding patch, drawn with Hwacha's renderer).
//! The tab opens the model text (its PathwayDesigner diagram comment, or a drawing SBML import
//! stored); diagram edits stay in the diagram until "Apply to model", which proposes them as one
//! diff (`hwacha_pathway::with_diagram`). The model never changes without that confirmation.
use super::{AppCtx, Workspace};
use elegance::{Accent, Button, Theme};
use pd_app::PathwayApp;
use serde_json::{Value, json};

#[derive(Default)]
pub struct Pathway {
    pd: Option<PathwayApp>,
    /// The model text the diagram was opened from.
    opened: String,
    /// Opened and laying out: that first layout is the drawing, not an edit.
    settling: bool,
    /// The text proposed by the last Apply, until the editor has it.
    proposed: Option<String>,
    staged: Option<(String, String)>,
}

impl Pathway {
    fn open(&mut self, text: &str) {
        let Some(pd) = &mut self.pd else { return };
        let (name, file) = hwacha_pathway::designer_file(text);
        // A text that doesn't read (half-typed) leaves the diagram as it was; PathwayDesigner says why.
        pd.open(name, &file);
        pd.view_mut().mark_saved();
        (self.opened, self.settling) = (text.to_string(), true);
    }
    fn pending_model(&self, source: &str) -> Result<String, String> {
        let base = match &self.staged {
            Some((original, edited)) if original == source => edited,
            Some(_) => return Err("The model changed since the pathway edit began. Discard the edit and try again.".into()),
            None => source,
        };
        if let Some(pd) = self.pd.as_ref().filter(|pd| pd.view().is_modified() && !self.settling) {
            Ok(hwacha_pathway::with_diagram(base, pd.view().model()))
        } else if self.staged.is_some() {
            Ok(base.to_owned())
        } else {
            Err("No pending pathway edit.".into())
        }
    }

    fn apply_model(&self, source: &str) -> Result<String, String> {
        let text = self.pending_model(source)?;
        hwacha_engine::load(&text).map_err(|e| e.to_string())?;
        Ok(text)
    }

}

impl Workspace for Pathway {
    fn bridge_start(&mut self, ctx: &mut AppCtx, action: &str, args: &Value) -> Result<Option<Value>, String> {
        let source = ctx.antimony();
        let result = match action {
            "graph" => {
                let shown = self.pending_model(source).unwrap_or_else(|_| source.to_owned());
                hwacha_pathway::graph_of(&shown).map_err(|e| e.to_string())?
            }
            "edit" => {
                let ops: Vec<Value> = crate::bridge_actions::read(&args["ops"])?;
                if ops.iter().any(|op| matches!(op["op"].as_str(), Some("removeSpecies" | "removeReaction"))) {
                    crate::bridge_actions::confirmed(args)?;
                }
                let current = if self.staged.is_some() { self.pending_model(source)? }
                    else { self.pending_model(source).unwrap_or_else(|_| source.to_owned()) };
                let text = hwacha_pathway::apply_ops(&current, &ops).map_err(|e| e.to_string())?;
                let result = json!({"diff": hwacha_pathway::diff(source, &text), "validation": hwacha_pathway::validate(&text)});
                self.staged = Some((source.to_owned(), text));
                // Open the edited diagram on the next frame, even if the earlier diagram was edited.
                self.opened.clear();
                if let Some(pd) = &mut self.pd { pd.view_mut().mark_saved(); }
                result
            }
            "apply" => {
                let text = self.apply_model(source)?;
                let diagram_is_current = self.staged.take()
                    .is_none_or(|(_, staged)| staged == self.opened);
                self.proposed = diagram_is_current.then(|| text.clone());
                ctx.model_edit = Some(super::ModelEdit::Replace(text.clone()));
                json!({"antimony": text})
            }
            "discard" => {
                self.staged = None;
                self.proposed = None;
                self.open(source);
                json!({"discarded": true})
            }
            _ => return Err(format!("Unknown pathway action {action:?}.")),
        };
        Ok(Some(result))
    }

    fn restore(&mut self, _: Option<&Value>) {
        self.staged = None;
        self.proposed = None;
        self.opened.clear();
        if let Some(pd) = &mut self.pd { pd.view_mut().mark_saved(); }
    }

    fn name(&self) -> &'static str { "pathway" }
    fn tab_label(&self) -> &str { "Pathway" }
    /// PathwayDesigner's palette and inspector take about 470 px; the canvas needs the rest.
    fn can_run(&self) -> bool { false }
    fn wide(&self) -> bool { true }

    /// Apply and Reload: the diagram's edits against the model text, in a bar above the canvas.
    fn controls(&mut self, ui: &mut egui::Ui, ctx: &mut AppCtx) {
        let Some(pd) = &mut self.pd else {
            // Its diagram fonts are added now and usable from the next frame.
            self.pd = Some(PathwayApp::embedded(ui.ctx()));
            ui.ctx().request_repaint();
            return;
        };
        if self.settling && !pd.view().is_laying_out() {
            pd.view_mut().mark_saved();
            self.settling = false;
        }
        let text = ctx.antimony().to_string();
        if self.proposed.as_deref() == Some(text.as_str()) {
            self.staged = None;
            self.pd.as_mut().unwrap().view_mut().mark_saved();
            (self.opened, self.proposed) = (text.clone(), None);
        } else {
            let shown = self.staged.as_ref().filter(|(base, _)| *base == text)
                .map_or_else(|| text.clone(), |(_, edited)| edited.clone());
            let edited = self.pd.as_ref().unwrap().view().is_modified() && !self.settling;
            if shown != self.opened && !edited { self.open(&shown); }
        }
        let edited = self.staged.is_some() || self.pd.as_ref().unwrap().view().is_modified() && !self.settling;
        let stale = self.staged.as_ref().map_or(text != self.opened, |(base, _)| *base != text);
        let pal = Theme::current(ui.ctx()).palette;
        let mut reload = false;
        ui.horizontal_wrapped(|ui| {
            let apply = ui.add_enabled(edited, Button::new("Apply to model").accent(Accent::Green))
                .on_hover_text("Propose the diagram's edits as one change to the model text (shown as a diff first)");
            if apply.clicked() {
                match self.apply_model(ctx.antimony()) {
                    Ok(new) => { ctx.propose_model("Diagram edits", new.clone()); self.proposed = Some(new); }
                    Err(e) => ctx.error(format!("The diagram's model does not load in the engine, so it was not proposed: {e}")),
                }
            }
            if stale || self.staged.is_some() {
                if stale { ui.colored_label(pal.warning, "The model text changed since the diagram opened."); }
                else { ui.label("Diagram edits not in the model yet"); }
                reload = ui.add(Button::new("Reload diagram").outline()).on_hover_text("Drop the diagram's edits and open the model text").clicked();
            } else {
                ui.label(egui::RichText::new(if edited { "Diagram edits not in the model yet" } else { "Diagram matches the model" }).color(pal.text_muted));
            }
        });
        if reload { self.staged = None; self.open(&text); }
    }

    fn output(&mut self, ui: &mut egui::Ui, _ctx: &mut AppCtx) {
        // the bar above (controls) opens PathwayDesigner on the first frame
        let Some(pd) = &mut self.pd else { return };
        ui.push_id("pathway-designer", |ui| pd.show(ui));
    }
}
