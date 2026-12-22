//! The tools that `hwacha mcp` offers: name, description, input schema, and the call on the [`Server`].
use super::*;

pub(super) fn tools(reg: &Registry) -> Vec<Tool> {
    let names = reg.names();
    let has = |h: &str| names.contains(&h);
    let any = json!({"type": "object", "additionalProperties": true});
    let values_s = json!({"type": "object", "additionalProperties": {"type": "number"},
        "description": "Values to set before running, keyed by id: parameter 'k1', initial value 'init([S1])'."});
    let path_s = json!({"type": "string", "description": "Path relative to the project root (absolute paths must also lie under it)."});
    let write_s = json!({"type": "boolean", "default": false, "description": "Write the file under the root. Default: return a proposal only."});
    let problem = json!({"type": "object", "description": "Calibration problem as in docs/CONTRACTS.md: experiments, parameters, objective, method, options.",
        "properties": {"experiments": {"type": "array", "items": any}, "parameters": {"type": "array", "items": any},
                       "objective": {"enum": ["sse", "wlsq", "gauss_nll"]}, "method": {"type": "string"}, "options": any},
        "required": ["experiments", "parameters"]});
    let sel = json!({"type": "array", "items": {"type": "string"}});
    let course = json!({"startTime": {"type": "number", "default": 0}, "endTime": {"type": "number", "default": 20},
        "numberOfPoints": {"type": "integer", "default": 200, "minimum": 2}, "selections": sel});
    let est = json!({"type": "object", "additionalProperties": {"type": "number"}, "description": "The fit's estimates by parameter id, in model units."});
    let mut t: Vec<Tool> = vec![];
    let mut add = |name: &str, desc: &str, schema: Value, run: Run| t.push(Tool { name: name.into(), desc: desc.into(), schema, run });

    add("load_model", "Load a model from Antimony text, SBML text, or an Antimony/SBML file under the root (SBML is converted to \
        Antimony as File > Import does; conversion notes come back in importNotes). Returns species, reactions and parameter values.",
        obj(json!({"antimony": {"type": "string"}, "sbml": {"type": "string"}, "path": path_s}), &[]), Box::new(|s, a, _| {
        match (a["path"].as_str(), a["antimony"].as_str(), a["sbml"].as_str()) {
            (Some(p), ..) => {
                let q = s.path(p)?;
                let text = std::fs::read_to_string(&q).map_err(|e| Error::new("OSError", format!("{}: {e}", q.display())))?;
                let ext = q.extension().and_then(|e| e.to_str()).unwrap_or_default().to_lowercase();
                s.load_text(&text, ext == "xml" || ext == "sbml")
            }
            (None, Some(t), _) => s.load_text(t, false),
            (None, None, Some(t)) => s.load_text(t, true),
            _ => Err(Error::value("Give antimony, sbml or path.")),
        }
    }));
    add("list_examples", "The example models (File > Examples): bundled ones, then the user's (user: true), with their time-course presets.", obj(json!({}), &[]),
        Box::new(|s, _, _| Ok(json!({"examples": s.store().examples().iter().map(example).collect::<Vec<_>>()}))));
    add("load_example", "Load an example by name (see list_examples). Returns the model and the example's time-course preset \
        (pass it to simulate as start/end/points).", obj(json!({"name": {"type": "string"}}), &["name"]), Box::new(|s, a, _| {
        let name = a["name"].as_str().unwrap_or_default();
        let ex = s.store().examples().into_iter().find(|e| e.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| Error::new("LookupError", format!("No example named '{name}'; see list_examples.")))?;
        let mut v = example(&ex);
        v["model"] = s.load_text(&ex.model().map_err(Error::value)?, false)?;
        Ok(v)
    }));
    add("biomodels_search", "Search BioModels (File > Open from BioModels). Digits alone are a model number. Needs the internet.",
        obj(json!({"query": {"type": "string"}}), &["query"]), Box::new(|_, a, _| {
        let hits = hwacha_sbml_import::biomodels::search(a["query"].as_str().unwrap_or_default()).map_err(Error::runtime)?;
        Ok(json!({"hits": hits.iter().map(|h| json!({"id": h.id, "name": h.name})).collect::<Vec<_>>()}))
    }));
    add("load_biomodel", "Download a BioModels model's SBML by id (e.g. BIOMD0000000010) and load it. path: also save the SBML under the root.",
        obj(json!({"id": {"type": "string"}, "path": path_s}), &["id"]), Box::new(|s, a, _| {
        let sbml = hwacha_sbml_import::biomodels::download(a["id"].as_str().unwrap_or_default()).map_err(Error::runtime)?;
        let mut v = s.load_text(&sbml, true)?;
        if let Some(p) = a["path"].as_str() { v["written"] = json!(s.write(p, &sbml)?); }
        Ok(v)
    }));
    add("list_projects", "The app's saved projects (the start screen list), newest first.", obj(json!({}), &[]), Box::new(|s, _, _| {
        Ok(json!({"projects": s.store().list().iter().map(|p| json!({"id": p.id, "name": p.name, "created": p.created, "updated": p.updated})).collect::<Vec<_>>()}))
    }));
    add("open_project", "Load a saved app project's model. Returns the model and the project's settings (time course, scan, \
        selection, sliders) to pass to simulate / parameter_scan.", obj(json!({"id": {"type": "string"}}), &["id"]), Box::new(|s, a, _| {
        let p = s.store().load(a["id"].as_str().unwrap_or_default()).map_err(|e| Error::new("LookupError", e))?;
        Ok(json!({"id": p.id, "name": p.name, "model": s.load_text(&p.model, false)?, "timeCourse": p.time_course, "scan": p.scan,
                  "selection": p.selection, "xAxis": p.x_axis, "sliders": p.sliders}))
    }));
    add("save_project", "Save the loaded model as an app project, shown on the start screen. With id: update that project's model; \
        else create a new project named name.", obj(json!({"id": {"type": "string"}, "name": {"type": "string", "default": "MCP Project"}}), &[]),
        Box::new(|s, a, _| {
        let (src, store) = (s.source()?, s.store());
        let p = match a["id"].as_str() {
            Some(id) => {
                let mut p = store.load(id).map_err(|e| Error::new("LookupError", e))?;
                (p.model, p.updated) = (src, hwacha::project::now());
                store.save(&p).map_err(|e| Error::new("OSError", e))?;
                p
            }
            None => store.create(a["name"].as_str().unwrap_or("MCP Project"), &src).map_err(|e| Error::new("OSError", e))?,
        };
        Ok(json!({"id": p.id, "name": p.name}))
    }));
    add("get_model", "Current model Antimony source and its ids/values.", obj(json!({}), &[]), Box::new(|s, _, _| {
        let src = s.source()?;
        let mut v = s.info(None)?;
        v["antimony"] = json!(src);
        Ok(v)
    }));
    add("inspect_model", "Structure of the loaded model: species, reactions, parameters with values, compartments, stoichiometry, the plottable variables by group (variables) and the ids sliders and scans can set (settable).",
        obj(json!({}), &[]), Box::new(|s, _, _| {
        let mut v = s.info(None)?;
        let mi = s.model_info()?;
        let mut ses = s.session();
        v["variables"] = Value::Object(hwacha::sim::variable_groups(&mi).into_iter().map(|(g, ids)| (g.to_string(), json!(ids))).collect());
        v["settable"] = json!(hwacha::sim::settable(&mi).into_iter().map(|(name, label, value)| json!({"name": name, "label": label, "value": value})).collect::<Vec<_>>());
        let rr = ses.model(None)?;
        v["compartments"] = json!(rr.compartment_ids());
        v["stoichiometry"] = if rr.reaction_ids().is_empty() { Value::Null } else {
            let m = rr.stoichiometry_matrix()?;
            json!({"rows": m.rows, "columns": m.cols, "values": m.data.chunks(m.nc.max(1)).collect::<Vec<_>>()})
        };
        Ok(v)
    }));
    add("simulate", "Time-course simulation of the loaded model (ODE, or Gillespie with stochastic:true). Returns columnNames and rows; \
        more than 2000 rows are downsampled and the result says so in `note`.", obj(json!({
        "start": {"type": "number", "default": 0}, "end": {"type": "number", "default": 10},
        "points": {"type": "integer", "default": 101, "minimum": 2, "maximum": 100000},
        "selections": {"type": "array", "items": {"type": "string"},
                       "description": "Ids to record: species (concentration), reaction (flux), parameter, \"S1'\" rate. Default: floating species and ODE states."},
        "values": values_s, "reset": {"type": "boolean", "default": true},
        "stochastic": {"type": "boolean", "default": false, "description": "Gillespie SSA instead of ODE."},
        "replicates": {"type": "integer", "default": 1, "minimum": 1, "description": "Stochastic: >1 returns mean and mean ± sd columns."},
        "seed": {"type": "integer", "default": 0, "minimum": 0, "description": "Stochastic: replicate i uses seed + i."},
        "csv": {"type": "string", "description": "Also write the full result as CSV to this path under the root (Export CSV); returns written."}}), &[]),
        Box::new(|s, a, c| s.simulate(a, c)));
    add("export_file", "Write the loaded model to a file under the root, as File > Export does: antimony (.ant), sbml (.xml, with the \
        diagram's Layout/Render), sedml, omex (COMBINE archive) or python (a script reproducing the time course). Returns written.",
        obj(json!({"kind": {"enum": ["antimony", "sbml", "sedml", "omex", "python"]}, "path": path_s,
            "startTime": course["startTime"], "endTime": course["endTime"],
            "numberOfPoints": course["numberOfPoints"], "selections": course["selections"]}), &["kind", "path"]),
        Box::new(|s, a, c| {
        let kind = a["kind"].as_str().unwrap_or_default();
        let body = if kind == "omex" { hwacha_export::omex_bytes(c, a)? } else {
            let v = s.reg.call(&format!("export.{kind}"), c, a)?;
            v[kind].as_str().ok_or_else(|| Error::value(format!("Unknown kind '{kind}'.")))?.as_bytes().to_vec()
        };
        Ok(json!({"written": s.write(a["path"].as_str().unwrap_or_default(), body)?}))
    }));
    add("steady_state", "Steady state: concentrations, eigenvalues, Jacobian and scaled MCA matrices.",
        obj(json!({"values": values_s}), &[]), Box::new(|s, a, _| s.steady(a)));
    let point_s = json!({"description": "Where J is evaluated: \"steady_state\" (default), \"initial\", or {\"time\": t} (a time course from the initial state to t).",
        "oneOf": [{"enum": ["steady_state", "initial"]}, {"type": "object", "properties": {"time": {"type": "number"}}, "required": ["time"]}]});
    let orbit_s = json!({"type": "object", "description": "Also classify each edge's sign along this time course from the initial state.",
        "properties": {"start": {"type": "number"}, "end": {"type": "number"}, "points": {"type": "integer", "minimum": 2, "maximum": 100000}}});
    add("interaction_graph", "Signed interaction map from the engine's reduced Jacobian J (which Jacobian is named in jacobian): nodes, edges \
        {source, target, value = J[target][source], scaled, sign, contributingReactions {reaction, sign}, signConstancy} (self-loops have \
        source == target) and feedback loops {species, sign, gainProduct}. Gain products of loops of different lengths are not comparable. \
        No symbolic expressions: the engine gives J numerically.",
        obj(json!({"values": values_s, "point": point_s, "orbit": orbit_s}), &[]), Box::new(|s, a, ctx| Ok(serde_json::to_value(s.interaction(a, ctx)?)?)));
    add("mca", "Metabolic control analysis at steady state: scaled flux and concentration control coefficients and elasticities.",
        obj(json!({"values": values_s}), &[]), Box::new(|s, a, _| {
        let ss = s.steady(a)?;
        Ok(json!({"value": ss["value"], "concentrations": ss["concentrations"], "fluxControl": ss["fluxControl"],
                  "concentrationControl": ss["concentrationControl"], "elasticities": ss["elasticities"]}))
    }));
    add("parameter_scan", "Vary one parameter over values (or start/stop/steps); steady_state mode returns selected species concentrations and ODE states per value, \
        time_course mode one trajectory per value. Both default to floating species and ODE states. Reports progress; cancellable (returns the points done); stops at the reply size limit with truncated: true and the points done.", obj(json!({
        "parameter": {"type": "string", "description": "Id to vary, e.g. 'k1' or 'init([S1])'."},
        "values": {"type": "array", "items": {"type": "number"}}, "start": {"type": "number"}, "stop": {"type": "number"},
        "steps": {"type": "integer", "default": 11, "minimum": 2, "maximum": 1000}, "log": {"type": "boolean", "default": false},
        "mode": {"enum": ["steady_state", "time_course"], "default": "steady_state"}, "selections": sel,
        "end": {"type": "number", "default": 10}, "points": {"type": "integer", "default": 101, "minimum": 2, "maximum": 100000}}), &["parameter"]),
        Box::new(|s, a, c| s.scan(a, c)));

    if has("calib.parseData") {
        add("import_dataset", "Read an experimental dataset (CSV/TSV/JSON file under the root, or text) and parse it into columns and rows; \
            includes suggested column-to-model mappings when a model is loaded.", obj(json!({"path": path_s, "text": {"type": "string"},
            "format": {"enum": ["csv", "tsv", "json"]}}), &[]), Box::new(|s, a, c| {
            let mut p = json!({"format": a["format"]});
            if let Some(path) = a["path"].as_str() {
                let q = s.path(path)?;
                let raw = std::fs::read(&q).map_err(|e| Error::new("OSError", format!("{}: {e}", q.display())))?;
                p["filename"] = json!(q.file_name().and_then(|n| n.to_str()));
                p["text"] = json!(String::from_utf8_lossy(&raw));
            } else if a["text"].is_string() { p["text"] = a["text"].clone(); } else { return Err(Error::value("Give path or text.")); }
            let mut res = s.reg.call("calib.parseData", c, &p)?;
            if s.session().source().is_some() && s.reg.names().contains(&"calib.suggestMapping") && res["columns"].is_array() {
                res["mapping"] = s.reg.call("calib.suggestMapping", c, &json!({"columns": res["columns"]})).unwrap_or_else(|e| json!({"error": e.to_string()}));
            }
            Ok(res)
        }));
    }
    if has("calib.validate") {
        add("validate_calibration_problem", "Check a calibration problem for errors and warnings.", obj(json!({"problem": problem}), &["problem"]),
            Box::new(|s, a, c| s.reg.call("calib.validate", c, a)));
    }
    if has("calib.fit") {
        for (name, method, desc) in [
            ("run_local_fit", "trf", "Local fit (default trf; method may be trf, lm, lbfgsb, nelder)."),
            ("run_multistart_fit", "multistart", "Multistart local fits from sampled starts (options.starts, sampler, seed)."),
            ("run_global_fit", "de", "Global fit (default de, differential evolution; or pso, shade)."),
            ("run_hybrid_fit", "hybrid", "Global search followed by local refinement.")] {
            add(name, &format!("{desc} Long; reports progress; result is stored for get_fit_results."),
                obj(json!({"problem": problem, "method": {"type": "string", "default": method}}), &["problem"]), Box::new(move |s, a, c| {
                let mut problem = a["problem"].clone();
                problem["method"] = json!(a["method"].as_str().or(problem["method"].as_str()).unwrap_or(method));
                let t0 = std::time::Instant::now();
                let res = s.reg.call("calib.fit", c, &json!({"problem": problem}))?;
                let mut fits = s.fits.lock().unwrap();
                fits.push(json!({"problem": problem, "result": res, "wallSec": t0.elapsed().as_secs_f64()}));
                let mut out = if res.is_object() { res } else { json!({"result": res}) };
                out["fit_id"] = json!(fits.len() - 1);
                Ok(out)
            }));
        }
        add("get_fit_results", "Results of a fit run in this MCP session.",
            obj(json!({"fit_id": {"type": "integer", "minimum": 0, "description": "Default: latest."}}), &[]), Box::new(|s, a, _| s.fit(&a["fit_id"])));
    }
    let bifurcation_props = json!({"parameter": {"type": "string"}, "min": {"type": "number"}, "max": {"type": "number"},
        "direction": {"enum": ["both", "+", "-"], "default": "both"}, "maxPoints": {"type": "integer", "default": 1000, "minimum": 2},
        "switch": {"type": "boolean", "default": false}, "maxStep": {"type": "number", "default": 0.1}});
    let mut png_props = json!({"kind": {"enum": ["plot", "pathway", "interaction", "bifurcation"], "default": "plot"}, "path": path_s,
        "title": {"type": "string"}, "xLabel": {"type": "string"}, "yLabel": {"type": "string"}, "x": {"type": "array", "items": {"type": ["number", "null"]}},
        "series": {"type": "object", "additionalProperties": {"type": "array", "items": {"type": ["number", "null"]}}},
        "start": {"type": "number"}, "end": {"type": "number"}, "points": {"type": "integer", "minimum": 2, "maximum": 100000}, "selections": sel.clone(), "values": values_s.clone(),
        "point": point_s, "orbit": orbit_s, "y": {"type": "string", "description": "Bifurcation y-axis state variable. Default: the first state variable."}});
    png_props.as_object_mut().unwrap().extend(bifurcation_props.as_object().unwrap().clone());
    add("export_png", "Draw a figure as PNG and return it as an image in the reply. With path, also write it to a NEW file under \
        the root (refuses an existing file). kind plot (default): a line \
        chart of series you give (x: numbers, series: {name: numbers}, xLabel, yLabel, title), or without series a time course of the \
        loaded model (start, end, points, selections, values as in simulate). kind pathway: the loaded model's reaction network diagram. \
        kind interaction: the signed interaction map (values, point and orbit as in interaction_graph). \
        kind bifurcation: the continuation diagram with stable and unstable branches and labelled special points. Takes the \
        bifurcation_run arguments plus y and title, and reports the special points and branch stop reasons. \
        Returns the image, and written (the absolute path) when path is given.", obj(png_props, &[]),
        Box::new(|s, a, c| s.png(a, c)));
    add("propose_parameter_update", "Propose new Antimony with updated parameter values; returns the text and a diff. Never changes the \
        loaded model; writes a file under the root only with write:true.", obj(json!({
        "parameters": {"type": "object", "additionalProperties": {"type": "number"}, "description": "New values by id, for example {\"k1\": 0.3}."},
        "fit_id": {"type": "integer", "minimum": 0, "description": "Use estimates from this fit (default latest) if parameters is absent."},
        "path": path_s, "write": write_s}), &[]), Box::new(|s, a, _| s.propose(a)));

    // every other registered handler as <area>_<verb>; ai.* / script.* never
    let schemas: HashMap<&str, Value> = HashMap::from([
        ("calib.parseData", obj(json!({"text": {"type": "string"}, "filename": {"type": "string"}, "format": {"enum": ["csv", "tsv", "json"]}}), &[])),
        ("calib.suggestMapping", obj(json!({"columns": {"type": "array", "items": {"type": "string"}}}), &["columns"])),
        ("calib.suggestParameters", obj(json!({}), &[])),
        ("calib.validate", obj(json!({"problem": problem}), &["problem"])),
        ("calib.fit", obj(json!({"problem": problem}), &["problem"])),
        ("calib.profile", obj(json!({"problem": problem, "estimate": est, "params": sel.clone(),
            "level": {"type": "number", "default": 0.95, "description": "Confidence level of the threshold."}}), &["problem", "estimate"])),
        ("calib.bootstrap", obj(json!({"problem": problem, "estimate": est, "n": {"type": "integer", "default": 200, "minimum": 1},
            "kind": {"enum": ["nonparametric", "parametric"], "default": "nonparametric"}, "seed": {"type": "integer", "default": 0},
            "level": {"type": "number", "default": 0.95}}), &["problem", "estimate"])),
        ("val.tools", obj(json!({}), &[])),
        ("val.runAll", json!({"type": "object", "properties": {"tools": {"type": "array", "items": {"type": "string"}}, "data": any, "options": any}, "additionalProperties": true})),
        ("pathway.graph", obj(json!({}), &[])),
        ("pathway.edit", json!({"type": "object", "properties": {"ops": edit_ops()}, "required": ["ops"], "additionalProperties": true})),
        ("pathway.validateEdit", obj(json!({"antimony": {"type": "string"}}), &["antimony"])),
        ("pathway.searchAnnotation", obj(json!({"query": {"type": "string"}, "db": {"enum": ["chebi", "uniprot", "go"]}}), &["query"])),
        ("export.antimony", obj(json!({}), &[])),
        ("export.sbml", obj(json!({}), &[])),
        ("export.sedml", obj(course.clone(), &[])),
        ("export.omex", obj(course.clone(), &[])),
        ("export.python", json!({"type": "object", "properties": course, "additionalProperties": true})),
        ("export.csv", json!({"type": "object", "properties": {"columnNames": {"type": "array"}, "rows": {"type": "array", "items": {"type": "array"}}},
            "required": ["columnNames", "rows"], "additionalProperties": true})),
        ("model.info", obj(json!({}), &[])),
        ("bifurcation.setup", obj(json!({}), &[])),
        ("bifurcation.run", obj(bifurcation_props, &[])),
    ]);
    let descs: HashMap<&str, &str> = HashMap::from([
        ("calib.fit", "Fit model parameters to data (any method in the calibration contract). Long; reports progress."),
        ("calib.validate", "Check a calibration problem for errors and warnings before fitting."),
        ("calib.profile", "Profile likelihood of a fit: each parameter's objective curve around the estimate, its confidence interval \
            and whether it is identifiable. Long; reports progress."),
        ("calib.bootstrap", "Bootstrap a fit: refit n resampled datasets; each parameter's median and confidence interval. Long; reports progress."),
        ("calib.parseData", "Parse CSV/TSV/JSON experimental data text into columns and rows."),
        ("calib.suggestMapping", "Suggest which model observable each data column maps to, with confidence."),
        ("calib.suggestParameters", "Suggest fit parameters and heuristic bounds for the loaded model."),
        ("val.runAll", "Run model validation tools on the loaded model; returns one report per tool. Cancellable."),
        ("val.tools", "List available model validation tools."),
        ("pathway.edit", "Propose a model edit (returns new Antimony and a diff; never applies it)."),
        ("model.info", "Ids of species, parameters and reactions in the loaded model."),
        ("bifurcation.setup", "Parameters and boundary species (with values) and floating species the bifurcation run can use; the model's [bifurcation] block."),
        ("bifurcation.run", "Equilibrium continuation in one parameter over [min, max] from the model's steady state: branches with \
            stability and special points (fold LP, Hopf H, branch points). Contract: docs/CONTRACTS.md, Bifurcation."),
    ]);
    for h in names.into_iter().filter(|h| !EXCLUDED.iter().any(|x| h.starts_with(x))) {
        add(&tool_name(h), descs.get(h).copied().unwrap_or(&format!("Hwacha handler {h}.")),
            schemas.get(h).cloned().unwrap_or_else(|| any.clone()), Box::new(move |s, a, c| s.reg.call(h, c, a)));
    }
    t.extend(app_bridge::tools());
    t
}
