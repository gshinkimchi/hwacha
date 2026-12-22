//! Fast structural checks on the editor's model (port of server/features/val_structure.py): stoichiometry,
//! reachability, flux, parameters, sign, stiffness. Everything here is a heuristic screen, not a proof;
//! each finding says what it measured.
use crate::common::{counts, finding, g};
use hwacha_engine::{Ctx, Error, RoadRunner};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::time::Instant;

pub const TOOL: crate::Tool = crate::Tool {
    id: "structure", name: "Structural checks",
    question: "Are there dead species, dead reactions, unused parameters, negative values or stiffness?",
    inputs: &["model"], status: "prototype", ported: true,
    help: &[
        "Stoichiometry: a floating species in no reaction (note), only consumed (note), or only produced (warning). Net stoichiometry, so a catalyst on both sides counts as in no reaction.",
        "Reachability: starting from species above 0 and boundary species, fire every reaction whose reactants are all present; a reaction that can run backwards also fires from its products. Species never produced and reactions never fired are warnings. Rate laws and modifiers are ignored.",
        "Unused parameters: a global parameter that no math in the SBML refers to (note).",
        "Negative values: simulate 0 to 100 (200 points); a species below -1e-8 x max(1, its largest magnitude) at an output point is an error. The only check that can fail the model.",
        "Stiffness: Jacobian eigenvalues at the initial state; a largest to smallest |real part| ratio above 1000 is a warning. Heuristic.",
        "Zero flux: reaction rates at steady state (or at t = 1000 if the solver fails); a rate with |v| <= 1e-12 x max(1, largest |v|) is a note.",
    ],
};

const LIMITATIONS: [&str; 4] = [
    "Reachability only follows reactants to products (and back, where the rate can be negative); a reaction gated to zero by a modifier is caught only by the flux check.",
    "Zero-flux and stiffness use the default initial state and one steady state (or the end of a simulation if the solver fails); other states may differ.",
    "Stiffness ratio uses Jacobian eigenvalues at t=0 and is a heuristic.",
    "Parameter use is read from the SBML math; parameters only referenced in comments or plots count as unused.",
];

fn sp(s: &str) -> Option<String> { Some(format!("species {s}")) }

fn simulate(rr: &mut RoadRunner, t_end: f64) -> Result<hwacha_engine::Matrix, String> {
    let sel: Vec<String> = std::iter::once("time".into()).chain(rr.floating_ids().iter().map(|s| format!("[{s}]"))).collect();
    rr.set_selections(&sel)?;
    (rr.start, rr.end, rr.points) = (0.0, t_end, 200);
    rr.simulate().cloned()
}

/// Which reactions can run backwards: the rate is negative with the reactants gone and every other species present
/// (boundary species as they are, or gone too).
fn runs_backwards(rr: &mut RoadRunner, s: &hwacha_engine::Matrix, init: &[f64]) -> Result<Vec<bool>, String> {
    let sel = hwacha_engine::selectors(rr, &s.rows);
    let bnd = hwacha_engine::selectors(rr, &rr.boundary_ids());
    let mut back = vec![false; s.nc];
    for gone in [false, true] {
        // a species that a rule sets cannot be set here: it keeps its own value
        if gone { for b in &bnd { let _ = rr.set_value(b, 0.0); } }
        for (x, v) in sel.iter().zip(init) { let _ = rr.set_value(x, v.max(1.0)); }
        for j in 0..s.nc {
            let reactants: Vec<usize> = (0..s.nr).filter(|&i| s.get(i, j) < 0.0).collect();
            for &i in &reactants { let _ = rr.set_value(&sel[i], 0.0); }
            back[j] |= rr.reaction_rates()?[j] < 0.0;
            for &i in &reactants { let _ = rr.set_value(&sel[i], init[i].max(1.0)); }
        }
    }
    rr.reset_all()?;
    Ok(back)
}

fn checks(rr: &mut RoadRunner, out: &mut Vec<Value>, t_end: f64) -> Result<String, String> {
    rr.reset_all()?;
    let s = rr.stoichiometry_matrix()?;
    let (rows, cols) = (&s.rows, &s.cols);
    let rated: HashSet<String> = rr.rate_rule_ids().into_iter().chain(hwacha_engine::rule_species(rr)).collect();
    let init = rr.values(&hwacha_engine::selectors(rr, rows))?;
    let back = runs_backwards(rr, &s, &init)?;

    // stoichiometry: floating species that are only consumed, only produced, or in no reaction
    for (i, sid) in rows.iter().enumerate() {
        if rated.contains(sid) { continue; }
        let prod: Vec<&String> = (0..s.nc).filter(|&j| s.get(i, j) > 0.0 || (back[j] && s.get(i, j) < 0.0)).map(|j| &cols[j]).collect();
        let cons: Vec<&String> = (0..s.nc).filter(|&j| s.get(i, j) < 0.0 || (back[j] && s.get(i, j) > 0.0)).map(|j| &cols[j]).collect();
        if prod.is_empty() && cons.is_empty() {
            out.push(finding("info", format!("{sid} takes part in no reaction (net stoichiometry 0); it stays constant."), sp(sid), json!({})));
        } else if prod.is_empty() {
            out.push(finding("info", format!("{sid} is consumed but never produced; it can only deplete."), sp(sid), json!({"consumedBy": cons})));
        } else if cons.is_empty() {
            out.push(finding("warning", format!("{sid} is produced but never consumed; it can only accumulate."), sp(sid), json!({"producedBy": prod})));
        }
    }

    // reachability: species that start at 0 and no chain of firable reactions (either way, if it can reverse) can produce
    let mut have: HashSet<&String> = rows.iter().zip(&init).filter(|(_, v)| **v > 0.0).map(|(s, _)| s).collect();
    let boundary = rr.boundary_ids();
    have.extend(boundary.iter());
    let mut fired: HashSet<usize> = HashSet::new();
    let mut changed = true;
    while changed {
        changed = false;
        for j in 0..s.nc {
            if fired.contains(&j) { continue; }
            let side = |sign: f64| (0..s.nr).filter(|&i| s.get(i, j) * sign > 0.0).map(|i| &rows[i]).collect::<Vec<_>>();
            if !side(-1.0).iter().all(|x| have.contains(x)) && !(back[j] && side(1.0).iter().all(|x| have.contains(x))) { continue; }
            fired.insert(j);
            have.extend(side(1.0));
            if back[j] { have.extend(side(-1.0)); }
            changed = true;
        }
    }
    for sid in rows.iter().filter(|s| !have.contains(s) && !rated.contains(*s)) {
        out.push(finding("warning", format!("{sid} starts at 0 and no reaction chain from the initial state can produce it."), sp(sid), json!({})));
    }
    for (_, rid) in cols.iter().enumerate().filter(|(j, _)| !fired.contains(j)) {
        out.push(finding("warning", format!("Reaction {rid} can never fire: a reactant is unreachable."), Some(format!("reaction {rid}")), json!({})));
    }

    // unused parameters: never inside a <ci> of the SBML math
    let sbml = rr.get_current_sbml()?;
    let used: HashSet<&str> = sbml.split("<ci>").skip(1).filter_map(|c| c.split_once("</ci>")).map(|c| c.0.trim()).collect();
    for p in rr.global_parameter_ids() {
        if !used.contains(p.as_str()) {
            out.push(finding("info", format!("Parameter {p} is not used in any rate law, rule or event."), Some(format!("parameter {p}")),
                             json!({"value": rr.get_value(&p)?})));
        }
    }

    // negativity over a simulation
    rr.reset_all()?;
    let a = simulate(rr, t_end)?;
    for k in 1..a.nc {
        let col: Vec<f64> = (0..a.nr).map(|i| a.get(i, k)).collect();
        let scale = col.iter().fold(1.0f64, |m, x| m.max(x.abs()));
        let i = (0..col.len()).fold(0, |b, i| if col[i] < col[b] { i } else { b });
        if col[i] < -1e-8 * scale {
            let name = a.cols[k].trim_matches(|c| c == '[' || c == ']');
            out.push(finding("error", format!("{name} goes negative (min {} at t={}).", g(col[i], 3), g(a.get(i, 0), 3)), sp(name),
                             json!({"min": col[i], "time": a.get(i, 0)})));
        }
    }

    // stiffness (heuristic): eigenvalue real-part ratio at t=0
    rr.reset_all()?;
    if !rr.floating_ids().is_empty() {
        let ev = rr.full_eigenvalues()?;
        // a conserved moiety's zero eigenvalue comes back as rounding noise of the largest one
        let cut = ev.iter().fold(1e-12f64, |m, e| m.max(1e-14 * e.0.hypot(e.1)));
        let re: Vec<f64> = ev.iter().map(|e| e.0.abs()).filter(|x| *x > cut).collect();
        if re.len() >= 2 {
            let ratio = re.iter().fold(f64::MIN, |a, &b| a.max(b)) / re.iter().fold(f64::MAX, |a, &b| a.min(b));
            if ratio > 1e3 {
                out.push(finding("warning", format!("Stiff at t=0 (heuristic): eigenvalue real-part ratio {}. Use an implicit solver (CVODE).", g(ratio, 2)),
                                 None, json!({"ratio": ratio, "eigenvalues": ev.iter().map(|e| [e.0, e.1]).collect::<Vec<_>>()})));
            }
        }
    }

    // flux at steady state, or after a long run if the solver fails (common, e.g. depleting species)
    let t_long = 10.0 * t_end;
    rr.reset_all()?;
    let where_from = match hwacha_engine::find_steady_state(rr) {
        Ok(_) => "steady state".to_string(),
        Err(e) => {
            rr.reset_all()?;
            simulate(rr, t_long)?;
            out.push(finding("info", format!("Steady-state solver failed, flux read at t={} instead.", g(t_long, 6)), None, json!({"error": e.message})));
            format!("t={} (no steady state found)", g(t_long, 6))
        }
    };
    let v = rr.reaction_rates()?;
    if !v.iter().all(|x| x.is_finite()) {
        out.push(finding("warning", format!("Reaction rates at {where_from} are not finite."), None, json!({"rates": v})));
        return Ok(where_from);
    }
    let tol = 1e-12 * v.iter().fold(1.0f64, |m, x| m.max(x.abs()));
    for (rid, x) in cols.iter().zip(&v) {
        if x.abs() <= tol {
            out.push(finding("info", format!("Reaction {rid} carries zero flux at {where_from}."), Some(format!("reaction {rid}")), json!({"rate": x})));
        }
    }
    Ok(where_from)
}

pub fn run(ctx: &Ctx, payload: &Value) -> Result<Value, Error> {
    let t0 = Instant::now();
    let t_end = payload["timeEnd"].as_f64().filter(|t| *t != 0.0).unwrap_or(100.0);
    let mut out = vec![];
    let res = ctx.fresh_model().and_then(|mut rr| checks(&mut rr, &mut out, t_end).map_err(Error::value));
    let report = |verdict: &str, summary: String, out: Vec<Value>| json!({"tool": "structure", "verdict": verdict, "summary": summary,
        "findings": out, "limitations": LIMITATIONS, "runtimeSec": t0.elapsed().as_secs_f64()});
    Ok(match res {
        Err(e) => report("error", e.to_string(), out),
        Ok(where_from) => {
            let (e, w, i) = counts(&out);
            report(if e > 0 { "fail" } else { "pass" }, format!("{e} errors, {w} warnings, {i} notes (flux read at {where_from})."), out)
        }
    })
}
