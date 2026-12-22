//! Bridge entry points for the Calibrate workspace.
use super::*;
use crate::bridge_actions::{confirmed, read, required};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) enum Pending {
    #[default]
    None,
    Parse(String, Job),
    Mapping(String),
    Parameters(Value),
    Run(Value),
    Script(Job),
    Fit,
}

#[derive(Deserialize)]
struct DataEdit {
    id: String,
    mapping: Option<BTreeMap<String, Option<String>>>,
    conditions: Option<BTreeMap<String, Option<f64>>>,
    exclude: Option<Vec<usize>>,
    missing: Option<String>,
    rename: Option<String>,
    undo: Option<bool>,
    remove: Option<bool>,
}

#[derive(Deserialize)]
struct ParameterEdit {
    id: String,
    fit: Option<bool>,
    value: Option<f64>,
    lower: Option<f64>,
    upper: Option<f64>,
    scale: Option<String>,
}

impl Experiment {
    fn summary(&self) -> Value {
        let conditions: BTreeMap<_, _> = self
            .cond
            .iter()
            .map(|(id, value)| {
                (
                    id,
                    parse_num(value).map_or_else(|| json!(value), |number| json!(number)),
                )
            })
            .collect();
        json!({
            "id": self.id, "filename": self.file, "timePoints": self.json(false)["time"].as_array().map_or(0, Vec::len),
            "mapping": self.map, "conditions": conditions, "transforms": self.transform,
        })
    }

    fn edit(&mut self, edit: DataEdit) -> Result<(), String> {
        let mut mapping = self.map.clone();
        for (column, target) in edit.mapping.into_iter().flatten() {
            let entry = mapping
                .iter_mut()
                .find(|m| m.column == column && !matches!(m.role.as_str(), "time" | "sd" | "se"))
                .ok_or_else(|| format!("Unknown measurement column {column:?}."))?;
            if target
                .as_ref()
                .is_some_and(|target| target.trim().is_empty())
            {
                return Err(format!(
                    "Specify a model variable or expression for {column:?}."
                ));
            }
            entry.target = target.unwrap_or_default();
            entry.expr.clear();
        }
        let mut conditions: BTreeMap<_, _> = self.cond.iter().cloned().collect();
        for (id, value) in edit.conditions.into_iter().flatten() {
            if id.trim().is_empty() {
                return Err("A condition id cannot be empty.".into());
            }
            if let Some(value) = value {
                conditions.insert(id, value.to_string());
            } else {
                conditions.remove(&id);
            }
        }
        let mut transform = self.transform.clone();
        let mut undo = self.transform_undo.clone();
        if edit.undo == Some(true) {
            transform = undo.pop().ok_or("There is no transform to undo.")?;
        }
        let before = transform.clone();
        if let Some(exclude) = edit.exclude {
            if exclude.iter().any(|row| *row >= self.cells.len()) {
                return Err("Excluded row is outside the experiment.".into());
            }
            transform.exclude = exclude.into_iter().collect();
        }
        if let Some(missing) = edit.missing {
            transform.drop_missing = match missing.as_str() {
                "keepGaps" => false,
                "dropMissingRows" => true,
                _ => return Err("Missing values must be keepGaps or dropMissingRows.".into()),
            };
        }
        if before != transform {
            undo.push(before);
        }
        if let Some(name) = edit.rename {
            self.id = name;
        }
        (self.map, self.cond) = (mapping, conditions.into_iter().collect());
        (self.transform, self.transform_undo) = (transform, undo);
        Ok(())
    }
}

impl Calibrate {
    pub(super) fn bridge_begin(
        &mut self,
        ctx: &mut AppCtx,
        action: &str,
        args: &Value,
    ) -> Result<Option<Value>, String> {
        self.poll(ctx);
        if self.fit.is_some()
            && matches!(action, "import" | "data" | "parameters" | "run" | "apply")
        {
            return Err("A calibration fit is already running.".into());
        }
        match action {
            "import" => {
                let text = required(args, "csv")?;
                let name = args["name"].as_str().unwrap_or("experiment.csv");
                self.tab = Tab::Data;
                let job = ctx.spawn("calib.parseData", json!({"text": text, "filename": name}));
                self.bridge_pending = Pending::Parse(name.into(), job);
                Ok(None)
            }
            "data" => self.bridge_data(args).map(Some),
            "parameters" => {
                if self.suggest.is_some() {
                    self.bridge_pending = Pending::Parameters(args.clone());
                    Ok(None)
                } else {
                    self.bridge_parameters(args).map(Some)
                }
            }
            "run" if self.suggest.is_some() => {
                self.bridge_pending = Pending::Run(args.clone());
                Ok(None)
            }
            "run" => {
                if self.stat.is_some() {
                    return Err("Wait for the profile or bootstrap to finish.".into());
                }
                if let Some(error) = self.cell_error() {
                    return Err(error);
                }
                let method: Option<String> = read(&args["method"])?;
                if method.as_deref().is_some_and(|method| !hwacha_calibration::METHODS.contains(&method)) {
                    return Err("Unknown calibration method.".into());
                }
                let objective: Option<String> = read(&args["objective"])?;
                if objective.as_deref().is_some_and(|objective| !matches!(objective, "sse" | "wlsq" | "gauss_nll")) {
                    return Err("Unknown calibration objective.".into());
                }
                if let Some(preset) = args["preset"].as_str() {
                    match preset {
                        "Quick" => {
                            self.method = "lm".into();
                            self.maxiter = "100".into();
                        }
                        "Balanced" => {
                            self.method = "lm".into();
                            self.maxiter.clear();
                        }
                        "Thorough" => {
                            self.method = "multistart".into();
                            self.starts = "20".into();
                            self.maxiter.clear();
                        }
                        "Ultra" => {
                            self.method = "ultra".into();
                            self.maxiter.clear();
                        }
                        _ => return Err("Unknown calibration preset.".into()),
                    }
                }
                if let Some(method) = method {
                    self.method = method;
                    self.polish = false;
                }
                if let Some(objective) = objective {
                    self.estimate = objective == "gauss_nll";
                    self.objective = Some(objective);
                }
                self.bridge_reports.start();
                self.bridge_pending = Pending::Fit;
                self.start_fit(ctx);
                Ok(None)
            }
            "apply" => {
                self.bridge_run_index(args)?;
                let (_, text) = self.fitted_model()?;
                ctx.model_edit = Some(super::super::ModelEdit::Replace(text.clone()));
                Ok(Some(json!({"antimony": text})))
            }
            "export" => {
                let result = self.bridge_run_index(args)?;
                let (filename, text) = match required(args, "kind")? {
                    "json" => ("calibration.json", self.export_json(result)),
                    "trajectories" => ("calibration.csv", self.csv(result)),
                    "script" => {
                        self.bridge_pending = Pending::Script(
                            ctx.spawn("calib.script", json!({"problem": self.ran})),
                        );
                        return Ok(None);
                    }
                    _ => return Err("Unknown calibration export format.".into()),
                };
                Ok(Some(json!({"filename": filename, "text": text})))
            }
            _ => Err(format!("Unknown calibration action {action:?}.")),
        }
    }

    fn bridge_run_index(&self, args: &Value) -> Result<&Value, String> {
        let run: Option<usize> = read(&args["run"])?;
        self.result
            .as_ref()
            .filter(|_| run.unwrap_or(0) == 0)
            .ok_or_else(|| "Calibration run was not found.".into())
    }

    fn bridge_data(&mut self, args: &Value) -> Result<Value, String> {
        let mut removed = None;
        if args.get("id").is_some() {
            let edit: DataEdit = read(args)?;
            let index = self
                .exps
                .iter()
                .position(|experiment| experiment.id == edit.id)
                .ok_or("Experiment was not found.")?;
            if self.exps[index].map_job.is_some() {
                return Err("Experiment mapping is still being suggested.".into());
            }
            if edit.remove == Some(true) {
                confirmed(args)?;
                let removed_experiment = self.exps.remove(index);
                self.remove_condition_parameters(&removed_experiment);
                self.sel = self.sel.min(self.exps.len().saturating_sub(1));
                removed = Some(edit.id);
            } else {
                if let Some(id) = &edit.rename
                    && (obs_id(id) != *id
                        || self.exps.iter().any(|e| e.id == *id && e.id != edit.id))
                {
                    return Err(
                        "Choose a unique experiment id using letters, digits and underscores."
                            .into(),
                    );
                }
                self.exps[index].edit(edit)?;
                self.params.retain(|param| param.source != "condition" || self.exps.iter()
                    .any(|experiment| experiment.cond.iter().any(|(_, value)| *value == param.id)));
                self.sel = index;
            }
            self.tab = Tab::Data;
        }
        Ok(
            json!({"experiments": self.exps.iter().map(Experiment::summary).collect::<Vec<_>>(), "removed": removed}),
        )
    }

    fn bridge_parameters(&mut self, args: &Value) -> Result<Value, String> {
        let edits: Option<Vec<ParameterEdit>> = read(&args["parameters"])?;
        let mut rows = if args["reset"] == true {
            self.suggested_parameters()
        } else {
            self.params.clone()
        };
        for edit in edits.into_iter().flatten() {
            let param = rows
                .iter_mut()
                .find(|p| p.id == edit.id)
                .ok_or_else(|| format!("Unknown fit parameter {:?}.", edit.id))?;
            if let Some(fit) = edit.fit {
                param.fit = fit;
            }
            for (given, cell) in [
                (edit.value, &mut param.value),
                (edit.lower, &mut param.lower),
                (edit.upper, &mut param.upper),
            ] {
                if let Some(value) = given {
                    *cell = value.to_string();
                }
            }
            if let Some(scale) = edit.scale {
                param.log = match scale.as_str() {
                    "log10" => true,
                    "lin" => false,
                    _ => return Err("Scale must be log10 or lin.".into()),
                };
                param.by_hand = true;
            }
            if let Some(issue) = param.issue() {
                return Err(format!("{} {issue}.", param.id));
            }
        }
        self.params = rows;
        Ok(json!({"parameters": self.params.iter().map(Param::json).collect::<Vec<_>>()}))
    }

    pub(super) fn bridge_next(
        &mut self,
        ctx: &mut AppCtx,
        progress: &mut dyn FnMut(Value),
    ) -> Option<Result<Value, String>> {
        self.poll(ctx);
        let mut pending = std::mem::take(&mut self.bridge_pending);
        let result = match &mut pending {
            Pending::Parse(name, job) => match job.take() {
                Some(Ok(parsed)) => {
                    self.add_experiment(ctx, name.clone(), parsed);
                    pending = Pending::Mapping(self.exps[self.sel].id.clone());
                    None
                }
                Some(Err(error)) => Some(Err(error)),
                None => None,
            },
            Pending::Mapping(id) => {
                match self.exps.iter().find(|experiment| experiment.id == *id) {
                    Some(experiment) if experiment.map_job.is_none() => Some(Ok(json!({
                        "experiment": experiment.summary(), "mapping": experiment.map,
                    }))),
                    Some(_) => None,
                    None => Some(Err("The imported experiment was removed.".into())),
                }
            }
            Pending::Parameters(args) => {
                if self.suggest.is_none() {
                    Some(self.bridge_parameters(args))
                } else {
                    None
                }
            }
            Pending::Run(args) => {
                if self.suggest.is_some() {
                    None
                } else {
                    let started = self.bridge_begin(ctx, "run", args);
                    pending = std::mem::take(&mut self.bridge_pending);
                    started.transpose()
                }
            }
            Pending::Fit => self.bridge_reports.take(progress).map(|result| {
                result.map(|mut fit| {
                    if let Some(object) = fit.as_object_mut() {
                        object.remove("trajectories");
                    }
                    fit
                })
            }),
            Pending::Script(job) => job
                .take()
                .map(|r| r.map(|v| json!({"filename": "calibration_fit.py", "text": v["python"]}))),
            Pending::None => Some(Err("Calibration was interrupted.".into())),
        };
        if result.is_none() {
            self.bridge_pending = pending;
        }
        result
    }

    pub(super) fn stop_bridge(&mut self) {
        match std::mem::take(&mut self.bridge_pending) {
            Pending::Parse(_, job) | Pending::Script(job) => job.cancel(),
            Pending::Fit => {
                if let Some(fit) = &self.fit {
                    fit.cancel();
                }
            }
            _ => {}
        }
    }
}
