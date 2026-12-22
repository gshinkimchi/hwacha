//! `bifurcation.run`: branches of equilibria of the model as one parameter varies, by
//! bifurcata (pseudo-arclength continuation, LP / BP / Hopf detection, normal forms, branch
//! switching) over a private RoadRunner. The state is the **reduced** one (independent floating
//! species, concentrations) so a model with conserved moieties is not singular everywhere; full
//! species values are rebuilt for output. Contract: `docs/CONTRACTS.md`, "Bifurcation".
use bifurcata::branch_switch::BranchSwitcher;
use bifurcata::continuation::{ContinuationEngine, ContinuationOptions};
use bifurcata::derivatives::find_hidden_conservation;
use bifurcata::equilibrium::EquilibriumCurve;
use bifurcata::matrix::Matrix;
use bifurcata::problem::{numerical_jacobian, BifurcationProblem};
use bifurcata::runspec::RunSpec;
use bifurcata::serialise::{run_to_json, RunMetadata, SerialiseOptions};
use bifurcata::types::{BifurcationInfo, BifurcationKind, Branch, Classification, CurvePoint, StepResult, TerminationReason};
use hwacha_engine::serde_json::{json, Value};
use hwacha_engine::{assignment_rule_ids, selector, Ctx, Error, Handler, RoadRunner};
use std::cell::RefCell;

pub fn handlers() -> Vec<(&'static str, Handler)> { vec![("bifurcation.run", run), ("bifurcation.setup", setup)] }

/// What the setup form offers: variable parameters with their values, the species, the model's `[bifurcation]` block.
fn setup(ctx: &Ctx, _: &Value) -> Result<Value, Error> {
    let spec = RunSpec::parse(&ctx.source().unwrap_or_default());
    ctx.with_model(|rr| {
        let rules = assignment_rule_ids(rr);
        let ids: Vec<String> = rr.global_parameter_ids().into_iter().chain(rr.boundary_ids()).filter(|p| !rules.contains(p) && !rr.rate_rule_ids().contains(p)).collect();
        let params: Vec<Value> = ids.iter().map(|p| Ok(json!({"id": p, "value": rr.get_value(&selector(rr, p))?}))).collect::<Result<_, String>>()?;
        Ok(json!({"parameters": params, "species": rr.floating_ids(),
            "block": {"parameter": spec.parameter, "range": spec.range.map(|(a, b)| [a, b])}}))
    })
}

/// du/dt = F(u, λ) over a RoadRunner: u = independent states, λ = the one active parameter.
struct Model { rr: RefCell<RoadRunner>, param: String, key: String, set: Vec<String>, rate: Vec<String>, names: Vec<String>, out: Vec<String> }

impl Model {
    fn put(&self, u: &[f64], lambda: f64) -> Result<(), String> {
        let mut rr = self.rr.borrow_mut();
        rr.set_value(&self.key, lambda)?; // first: a conserved total sets the dependents
        self.set.iter().zip(u).try_for_each(|(s, &v)| rr.set_value(s, v))
    }
    /// Every variable (floating species concentrations, rate-rule values) at (u, λ).
    fn full(&self, u: &[f64], lambda: f64) -> Vec<f64> {
        self.put(u, lambda).and_then(|_| self.rr.borrow_mut().values(&self.out)).unwrap_or_else(|_| vec![f64::NAN; self.out.len()])
    }
}

impl BifurcationProblem for Model {
    fn state_dim(&self) -> usize { self.set.len() }
    fn parameter_count(&self) -> usize { 1 }
    fn residual(&self, u: &[f64], lambda: &[f64], r: &mut [f64]) {
        let v = self.put(u, lambda[0]).and_then(|_| self.rr.borrow_mut().values(&self.rate));
        match v { Ok(v) => r.copy_from_slice(&v), Err(_) => r.fill(f64::NAN) } // NaN: Newton fails, the step is refused
    }
    /// RoadRunner's exact reduced Jacobian (concentrations, independent species). Central
    /// differences only where the engine has none: rate-rule states or rule-set species.
    fn jacobian(&self, u: &[f64], lambda: &[f64], j: &mut Matrix) {
        let exact = self.put(u, lambda[0]).and_then(|_| self.rr.borrow_mut().reduced_jacobian()).ok().and_then(|m| {
            let at: Option<Vec<usize>> = self.names.iter().map(|s| m.rows.iter().position(|r| r == s)).collect();
            at.filter(|at| at.len() == m.nr).map(|at| Matrix::from_fn(at.len(), at.len(), |a, b| m.get(at[a], at[b])))
        });
        *j = exact.unwrap_or_else(|| numerical_jacobian(self, u, lambda));
    }
    fn state_name(&self, i: usize) -> String { self.names[i].clone() }
    fn parameter_name(&self, _: usize) -> String { self.param.clone() }
}

fn kind(k: BifurcationKind) -> &'static str {
    match k {
        BifurcationKind::Fold => "fold",
        BifurcationKind::BranchPoint => "branchPoint",
        BifurcationKind::Hopf => "hopf",
        BifurcationKind::NeutralSaddle => "neutralSaddle",
        other => other.as_str(),
    }
}

fn eig(p: &CurvePoint) -> Value { p.eigenvalues.iter().map(|z| json!([z.re, z.im])).collect() }

fn point(m: &Model, p: &CurvePoint) -> Value {
    json!({"p": p.lambda[0], "u": m.full(&p.u, p.lambda[0]), "unstable": p.unstable_dim, "stable": p.unstable_dim == 0, "eig": eig(p)})
}

fn special(m: &Model, b: &BifurcationInfo) -> Value {
    let nf = |k: &str| b.normal_form.get(k).map_or(Value::Null, Value::from);
    let degenerate = b.classification == Classification::Degenerate;
    let mut v = json!({"id": b.id, "branch": b.branch_id, "kind": kind(b.kind), "label": b.kind.abbreviation(),
        "p": b.point.lambda[0], "u": m.full(&b.point.u, b.point.lambda[0]), "eig": eig(&b.point), "stable": b.point.unstable_dim == 0,
        "classification": b.classification.as_str(), "detail": b.detail});
    match b.kind {
        BifurcationKind::Hopf => { v["omega"] = nf("omega"); v["l1"] = nf("l1"); v["l1MatCont"] = nf("l1MatCont"); }
        BifurcationKind::Fold => { v["a"] = nf("a"); v["cuspSuspected"] = degenerate.into(); }
        _ => {}
    }
    v
}

fn num(p: &Value, k: &str) -> Result<Option<f64>, Error> {
    match &p[k] { Value::Null => Ok(None), v => v.as_f64().filter(|x| x.is_finite()).map(Some).ok_or_else(|| Error::value(format!("{k} must be a number"))) }
}

fn run(ctx: &Ctx, p: &Value) -> Result<Value, Error> {
    let source = ctx.source().ok_or_else(|| Error::runtime("No model loaded."))?;
    let spec = RunSpec::parse(&source); // a websim/bifurcata `[bifurcation]` block supplies defaults
    let param = p["parameter"].as_str().map(String::from).or(spec.parameter.clone())
        .ok_or_else(|| Error::value("Choose the parameter to vary."))?;
    let (lo, hi) = match (num(p, "min")?, num(p, "max")?, spec.range) {
        (Some(a), Some(b), _) => (a, b),
        (None, None, Some(r)) => r,
        _ => return Err(Error::value("Give both ends of the parameter range (min and max).")),
    };
    if !(lo < hi) { return Err(Error::value(format!("The range is empty: min ({lo}) must be below max ({hi})."))); }
    let direction = match p["direction"].as_str().unwrap_or("both") {
        "both" => 0, "+" => 1, "-" => -1,
        d => return Err(Error::value(format!("direction must be \"both\", \"+\" or \"-\", not \"{d}\""))),
    };
    let switch = p["switch"].as_bool().unwrap_or(false);

    let mut rr = ctx.fresh_model()?;
    let floating = rr.floating_ids();
    let species: Vec<String> = floating.iter().cloned().chain(rr.rate_rule_ids().into_iter().filter(|r| !floating.contains(r))).collect();
    if species.is_empty() { return Err(Error::value("The model has no floating species (and no rate rules), so it has no equilibrium to follow.")); }
    if assignment_rule_ids(&rr).contains(&param) {
        return Err(Error::value(format!("'{param}' is set by an assignment rule, so it cannot be varied. Vary a parameter it depends on.")));
    }
    if rr.rate_rule_ids().contains(&param) {
        return Err(Error::value(format!("'{param}' changes by a rate rule: it is a state of the model, not a parameter.")));
    }
    rr.set_conservation_laws(true)?;
    if !rr.global_parameter_ids().contains(&param) && !rr.boundary_ids().contains(&param) {
        return Err(Error::value(format!("The model has no parameter '{param}' (names are case-sensitive).")));
    }
    let key = selector(&rr, &param);
    let start = rr.get_value(&key)?;
    if !(lo..=hi).contains(&start) {
        return Err(Error::value(format!("The run starts at the model's value {param} = {start}, which is outside the range [{lo}, {hi}]. Widen the range or change {param} in the model.")));
    }
    if let Err(e) = rr.steady_state() {
        return Err(Error::value(format!("No steady state found at the start ({param} = {start}): {e}")));
    }
    let names: Vec<String> = rr.rates_of_change_ids().iter().map(|s| s.trim_end_matches('\'').to_string()).collect();
    let fl = |s: &String, f: &str| if floating.contains(s) { f.replace('S', s) } else { f.replace("[S]", s) };
    let set: Vec<String> = names.iter().map(|s| fl(s, "[S]")).collect();
    let rate: Vec<String> = names.iter().map(|s| fl(s, "[S]'")).collect();
    let u0 = rr.values(&set)?;
    let model = Model { rr: RefCell::new(rr), param: param.clone(), key, set, rate, names, out: species.iter().map(|s| fl(s, "[S]")).collect() };

    if let Some(c) = find_hidden_conservation(&model, &u0, &[start]) {
        let big = c.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        let terms: Vec<String> = c.iter().zip(&model.names).filter(|(w, _)| w.abs() > 1e-6 * big).map(|(w, n)| format!("{w:+.4}*{n}")).collect();
        return Err(Error::value(format!("The start point is singular: the equations conserve {} = constant, which the reactions do not show, so the Jacobian is singular everywhere. Write the model with real reactions, or drop one variable and use the total.", terms.join(" "))));
    }

    let mut options = ContinuationOptions::default();
    spec.apply_to(&mut options);
    (options.parameter_min, options.parameter_max) = (lo, hi);
    if let Some(n) = p["maxPoints"].as_u64() { options.max_points = n.max(2) as usize; }
    if let Some(s) = num(p, "maxStep")? {
        if s <= 0.0 { return Err(Error::value("maxStep must be positive.")); }
        options.max_step = s; options.initial_step = options.initial_step.min(s);
    }
    let curve = EquilibriumCurve::new(&model, &[start], 0, &options).map_err(|e| Error::value(e.to_string()))?;

    let mut branches: Vec<Branch> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    let mut next_id = 0; // bifurcation ids unique across branches
    // One branch, streamed point by point; false when the user stopped it.
    let mut follow = |x0: &[f64], dir: i32, mut b: Branch, branches: &mut Vec<Branch>| -> Result<bool, String> {
        let mut engine = ContinuationEngine::with_branch(&curve, options.clone(), std::mem::replace(&mut b, Branch::new(0)));
        engine.set_next_bifurcation_id(next_id);
        engine.initialise(x0, dir).map_err(|e| e.detail)?;
        let (mut sent, mut seen) = (0, 0);
        let stopped = loop {
            let br = engine.branch();
            ctx.progress(json!({"branch": br.id, "parentId": br.parent_id,
                "points": br.points[sent..].iter().map(|q| point(&model, q)).collect::<Vec<_>>(),
                "special": br.bifurcations[seen..].iter().map(|s| special(&model, s)).collect::<Vec<_>>()}));
            (sent, seen) = (br.points.len(), br.bifurcations.len());
            if ctx.cancelled() { break true; }
            if engine.step() != StepResult::Ok { break false; }
        };
        next_id = engine.next_bifurcation_id();
        let mut br = engine.into_branch();
        if stopped { br.termination = TerminationReason::UserAborted; }
        branches.push(br);
        Ok(!stopped)
    };

    let dirs: &[i32] = if direction == 0 { &[1, -1] } else if direction > 0 { &[1] } else { &[-1] };
    let x0 = curve.pack(&u0, start);
    let mut going = true;
    for &d in dirs {
        if !going { break; }
        going = follow(&x0, d, Branch::new(branches.len()), &mut branches).map_err(|e| {
            Error::value(format!("The start point ({param} = {start}) is singular or could not be corrected onto the curve: {e}"))
        })?;
    }
    if switch {
        let bps: Vec<BifurcationInfo> = branches.iter().flat_map(|b| b.bifurcations.clone())
            .filter(|b| b.kind == BifurcationKind::BranchPoint && !b.point.tangent.is_empty()).collect();
        for bp in bps {
            if !going { break; }
            let x = curve.pack(&bp.point.u, bp.point.lambda[0]);
            let x1 = match BranchSwitcher::new(&curve, &options).switch_from(&x, &bp.point.tangent, options.initial_step) {
                Ok(x1) => x1,
                Err(e) => { failures.push(format!("BP at {param} = {:.10}: {e}", bp.point.lambda[0])); continue; }
            };
            for d in [1, -1] {
                if !going { break; }
                let mut b = Branch::new(branches.len());
                (b.parent_id, b.origin_bifurcation_id) = (Some(bp.branch_id), Some(bp.id));
                match follow(&x1, d, b, &mut branches) {
                    Ok(g) => going = g,
                    Err(e) => failures.push(format!("BP at {param} = {:.10}, direction {d:+}: {e}", bp.point.lambda[0])),
                }
            }
        }
    }

    let state_names: Vec<String> = (0..model.state_dim()).map(|i| model.state_name(i)).collect();
    for b in &mut branches { (b.state_names, b.parameter_names) = (state_names.clone(), vec![param.clone()]); }
    let message = branches.iter().map(|b| format!("branch {}: {}{}", b.id, b.termination.as_str(),
        if b.termination_detail.is_empty() { String::new() } else { format!(" ({})", b.termination_detail) })).collect::<Vec<_>>().join("; ");
    let meta = RunMetadata { model_name: "hwacha".into(), model_source: "editor".into(), state_names, independent_count: model.state_dim(),
        active_parameter_names: vec![param.clone()], active_parameter_indices: vec![0], range_lo: lo, range_hi: hi, direction,
        exit_code: branches.iter().map(|b| b.termination.exit_code()).max().unwrap_or(0), message: message.clone() };
    let raw = run_to_json(&branches, &meta, &options, &SerialiseOptions::default());
    Ok(json!({
        "parameter": param, "species": species, "start": start, "range": [lo, hi],
        "branches": branches.iter().map(|b| json!({"id": b.id, "parentId": b.parent_id, "originId": b.origin_bifurcation_id,
            "stop": b.termination.as_str(), "stopDetail": b.termination_detail,
            "points": b.points.iter().map(|q| point(&model, q)).collect::<Vec<_>>()})).collect::<Vec<_>>(),
        "special": branches.iter().flat_map(|b| b.bifurcations.iter().map(|s| special(&model, s))).collect::<Vec<_>>(),
        "switchFailures": failures, "message": message, "cancelled": !going, "bifurcata": raw,
    }))
}
