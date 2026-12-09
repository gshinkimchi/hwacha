//! Tool catalogue for requests that run in the open Hwacha window.
use super::{Tool, obj, tool_name};
use hwacha::bridge;
use hwacha_engine::{
    Error,
    serde_json::{Value, json},
};
use std::time::Duration;

pub(super) const PREFIX: &str = "app_";

pub(super) fn tools() -> impl Iterator<Item = Tool> {
    let string = json!({"type": "string"});
    let text = |description| json!({"type": "string", "description": description});
    let number = json!({"type": "number"});
    let integer = json!({"type": "integer", "minimum": 0});
    let boolean = json!({"type": "boolean"});
    let strings = json!({"type": "array", "items": string});
    let choices = |values: &[&str]| json!({"type": "string", "enum": values});
    let map = |values| json!({"type": "object", "additionalProperties": values});
    let list = |items| json!({"type": "array", "items": items});
    let confirm = json!({"type": "boolean", "const": true, "description": "Pass true after the user confirms deletion."});
    let empty = json!({});
    let clicks =
        json!({"label": string, "index": integer, "kind": choices(&["click", "double", "right"])});
    let views = json!({"view": text("window (default), plot, or a dock tab label such as 3D, Pathway, Bifurcation or Steady State.")});
    let points = json!({"type": "integer", "minimum": 2});
    let series_options = obj(
        json!({
            "color": {"type": "string", "pattern": "^#[0-9A-Fa-f]{6}$"},
            "dash": choices(&["solid", "dashed", "dotted"]), "width": number
        }),
        &[],
    );
    let fit_parameter = obj(
        json!({
            "id": string, "fit": boolean, "value": number, "lower": number, "upper": number,
            "scale": choices(&["log10", "lin"])
        }),
        &["id"],
    );
    let ops = json!({
        "type": "array", "items": {"type": "object", "required": ["op"], "properties": {
            "op": choices(&["addSpecies", "removeSpecies", "renameSpecies", "addReaction",
                "removeReaction", "setRateLaw", "setValue", "annotate", "unannotate", "setLayout"])
        }}, "description": "Pathway edit operations with their usual pathway_edit fields."
    });

    let entries: &[(&str, &str, Value, &[&str])] = &[
        (
            "app.status",
            "Read the active project, task, dock tabs, theme and model status. Check this first to see whether the app is open.",
            empty.clone(),
            &[],
        ),
        (
            "projects.list",
            "List saved projects with their ids, names and update times.",
            empty.clone(),
            &[],
        ),
        (
            "projects.create",
            "Create and open a project. Choose one of antimony, sbml, example or biomodelsId to supply a model.",
            json!({
                "name": string, "antimony": string, "sbml": string, "example": string, "biomodelsId": string,
                "simulate": {"type": "boolean", "default": true, "description": "Run a time course after opening the supplied model."}
            }),
            &[],
        ),
        (
            "projects.open",
            "Open a saved project by id or name.",
            json!({"id": string, "name": string}),
            &[],
        ),
        (
            "projects.rename",
            "Rename the active project.",
            json!({"name": string}),
            &["name"],
        ),
        (
            "projects.delete",
            "Permanently delete a saved project after the user confirms.",
            json!({"id": string, "confirm": confirm}),
            &["id", "confirm"],
        ),
        (
            "projects.close",
            "Save and close the active project.",
            empty.clone(),
            &[],
        ),
        (
            "model.get",
            "Read the Antimony text in the model editor, including unsaved edits.",
            empty.clone(),
            &[],
        ),
        (
            "model.set",
            "Replace the editor text with an undoable edit. Return the model's compile status and errors.",
            json!({"antimony": string}),
            &["antimony"],
        ),
        (
            "model.undo",
            "Undo or redo an edit in the model editor.",
            json!({"redo": boolean}),
            &[],
        ),
        (
            "examples.list",
            "List the names of available examples.",
            empty.clone(),
            &[],
        ),
        (
            "examples.load",
            "Load a named example into the active project's editor.",
            json!({"name": string}),
            &["name"],
        ),
        (
            "biomodels.search",
            "Search the BioModels catalogue by name, author or number.",
            json!({"query": string}),
            &["query"],
        ),
        (
            "biomodels.open",
            "Download a BioModels entry and open it as a project.",
            json!({"id": string}),
            &["id"],
        ),
        (
            "ui.show",
            "Switch the task, dock tab, slider panel or theme and return app status.",
            json!({
                "task": choices(&["TimeCourse", "Steady", "Stochastic", "Scan", "History"]),
                "tab": text("The displayed dock tab name."), "sliders": boolean, "theme": choices(&["light", "dark"])
            }),
            &[],
        ),
        (
            "ui.labels",
            "List visible clickable control labels and their rectangles in window coordinates.",
            empty.clone(),
            &[],
        ),
        (
            "ui.click",
            "Click a visible control by label. Pass a zero-based index when the label repeats.",
            clicks,
            &["label"],
        ),
        (
            "ui.screenshot",
            "Capture the live window or a dock view as a PNG image.",
            views,
            &[],
        ),
        (
            "sim.timeCourse",
            "Run and plot a time course. Return columns and up to 2,000 evenly sampled rows.",
            json!({
                "start": number, "end": number, "points": points, "selections": strings
            }),
            &[],
        ),
        (
            "sim.steadyState",
            "Compute and display steady state, including concentrations, eigenvalues and control coefficients.",
            empty.clone(),
            &[],
        ),
        (
            "sim.scan",
            "Run and plot a parameter scan. Enable steady to compute a steady state at each value.",
            json!({
                "parameter": string, "min": number, "max": number, "count": points, "log": boolean, "steady": boolean
            }),
            &["parameter", "min", "max", "count"],
        ),
        (
            "sim.stochastic",
            "Run and plot a Gillespie simulation with optional repeats and seed.",
            json!({
                "start": number, "end": number, "points": points, "repeats": {"type": "integer", "minimum": 1}, "seed": integer
            }),
            &[],
        ),
        (
            "sliders.set",
            "Set sliders by model variable id and re-run the time course.",
            json!({"values": map(number.clone())}),
            &["values"],
        ),
        (
            "sliders.reset",
            "Reset the named sliders, or all sliders, to model values and re-run the time course.",
            json!({"ids": strings}),
            &[],
        ),
        (
            "sliders.copyToModel",
            "Append the moved slider values to the model as a commented parameter set.",
            empty.clone(),
            &[],
        ),
        (
            "history.list",
            "List the active project's runs with their indexes, types and times.",
            empty.clone(),
            &[],
        ),
        (
            "history.restore",
            "Restore a run's model, settings and available results. Set run to true to simulate it again.",
            json!({"index": integer, "run": boolean}),
            &["index"],
        ),
        (
            "history.delete",
            "Delete a history entry after the user confirms.",
            json!({"index": integer, "confirm": confirm}),
            &["index", "confirm"],
        ),
        (
            "export",
            "Export the active model or results without opening a file dialog. PNG returns an image block.",
            json!({
                "kind": choices(&["sbml", "antimony", "python", "sedml", "omex", "csv", "png", "pdf"])
            }),
            &["kind"],
        ),
        (
            "calibrate.import",
            "Import CSV measurements and suggest a mapping in the Calibrate Data tab.",
            json!({"csv": string, "name": string}),
            &["csv"],
        ),
        (
            "calibrate.data",
            "List experiments or edit an experiment's mapping, conditions and row transforms. Remove one after user confirmation.",
            json!({
                "id": string,
                "mapping": map(json!({"type": ["string", "null"], "description": "Model id or expression. Null unmaps the column."})),
                "conditions": map(json!({"type": ["number", "null"], "description": "An override by model id. Null removes it."})),
                "exclude": list(integer.clone()), "missing": choices(&["keepGaps", "dropMissingRows"]),
                "undo": boolean, "rename": string, "remove": boolean, "confirm": confirm
            }),
            &[],
        ),
        (
            "calibrate.parameters",
            "Read or change the fitted parameters, starting values, bounds and scales. Reset restores suggestions.",
            json!({
                "parameters": list(fit_parameter), "reset": boolean
            }),
            &[],
        ),
        (
            "calibrate.run",
            "Fit the configured experiments and show the fit in Calibrate Results. Use a longer timeout for extended runs.",
            json!({
                "preset": choices(&["Quick", "Balanced", "Thorough", "Ultra"]),
                "method": choices(&hwacha_calibration::METHODS), "objective": choices(&["sse", "wlsq", "gauss_nll"])
            }),
            &[],
        ),
        (
            "calibrate.apply",
            "Apply the latest fitted estimates to the model as an undoable edit when requested by the user.",
            json!({
                "run": {"type": "integer", "const": 0}
            }),
            &[],
        ),
        (
            "calibrate.export",
            "Export the latest fit as JSON, trajectories CSV or a Python reproduction script.",
            json!({
                "kind": choices(&["json", "trajectories", "script"]), "run": {"type": "integer", "const": 0}
            }),
            &["kind"],
        ),
        (
            "validate.run",
            "Run the named validation tools, or all tools. Optionally supply measurements as CSV.",
            json!({"tools": strings, "csv": string}),
            &[],
        ),
        (
            "pathway.graph",
            "Read the displayed pathway graph, including staged diagram edits.",
            empty.clone(),
            &[],
        ),
        (
            "pathway.edit",
            "Stage pathway operations and return a diff and validation report. Removal operations require confirmation.",
            json!({
                "ops": ops, "confirm": confirm
            }),
            &["ops"],
        ),
        (
            "pathway.apply",
            "Apply pending diagram edits to the model as one undoable change.",
            empty.clone(),
            &[],
        ),
        (
            "pathway.discard",
            "Discard pending pathway edits and reload the diagram from the editor.",
            empty,
            &[],
        ),
        (
            "bifurcation.run",
            "Continue the equilibrium over a parameter range and display bifurcation branches and special points.",
            json!({
                "parameter": string, "min": number, "max": number, "direction": choices(&["both", "+", "-"]),
                "switch": boolean, "maxPoints": points, "maxStep": number
            }),
            &["parameter", "min", "max"],
        ),
        (
            "analyze.run",
            "Compute the interaction map or frequency response with the Analyze workspace's settings.",
            json!({
                "kind": choices(&["map", "frequencyResponse"])
            }),
            &["kind"],
        ),
        (
            "annotate.run",
            "Open Annotation Review and return model elements and their suggested identities.",
            json!({}),
            &[],
        ),
        (
            "annotate.apply",
            "Apply the first identity suggestion for each specified element, or for all eligible elements if ids are omitted.",
            json!({
                "ids": strings
            }),
            &[],
        ),
        (
            "plot3d.set",
            "Switch the 3D plot between series and trajectory. Supply three column names for trajectory axes.",
            json!({
                "mode": choices(&["series", "trajectory"]), "axes": {"type": "array", "items": string, "minItems": 3, "maxItems": 3}
            }),
            &["mode"],
        ),
        (
            "graph.options",
            "Set graph styles, log axes, the grid and a fixed Y range. Use null as yRange to restore autoscaling.",
            json!({
                "lineWidth": number, "series": map(series_options), "logX": boolean, "logY": boolean, "grid": boolean,
                "yRange": {"type": ["array", "null"], "items": number, "minItems": 2, "maxItems": 2}
            }),
            &[],
        ),
    ];

    let mut tools = Vec::new();
    for (action, description, properties, required) in entries {
        let mut properties = properties.clone();
        properties["timeoutSec"] = json!({
            "type": "number", "minimum": 1, "maximum": 3600, "default": 120,
            "description": "Seconds to wait for the open app."
        });
        let action = *action;
        let schema = obj(properties, required);
        let name = if action == "app.status" {
            tool_name(action)
        } else {
            format!("{PREFIX}{}", tool_name(action))
        };
        tools.push(tool(name, action, description, schema.clone()));
        // Use the shorter names advertised for the two window-wide operations as well.
        if let "ui.screenshot" | "ui.click" = action {
            tools.push(tool(
                format!("{PREFIX}{}", action.trim_start_matches("ui.")),
                action,
                description,
                schema,
            ));
        }
    }
    tools.into_iter()
}

fn tool(name: String, action: &'static str, description: &str, schema: Value) -> Tool {
    Tool {
        name,
        desc: format!("{description} Runs in the open Hwacha window; the user sees it happen."),
        schema,
        run: Box::new(move |_, args, ctx| {
            let seconds = match args.get("timeoutSec") {
                Some(value) => value
                    .as_f64()
                    .filter(|s| (1.0..=3600.0).contains(s))
                    .ok_or_else(|| Error::value("timeoutSec must be between 1 and 3600."))?,
                None => 120.0,
            };
            bridge::call(
                &bridge::bridge_dir(),
                action,
                args,
                Duration::from_secs_f64(seconds),
                &mut |progress| ctx.progress(progress),
                ctx.cancel_flag(),
            )
            .map_err(Error::runtime)
        }),
    }
}
