//! Signed interaction map (#41): who activates or inhibits whom, from the engine's reduced Jacobian.
//! An edge Xj -> Xi exists when J[i][j] = d(dXi/dt)/dXj is not 0; J > 0 activates, J < 0 inhibits.
//! All numbers come from roadrunner_nitro (steady state, reduced Jacobian, elasticities, stoichiometry);
//! this module only reads signs off them and lists the feedback loops.
use crate::session::{apply, rows};
use crate::{load, Error, Named, Values};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

/// Where J is evaluated: `"steady_state"`, `"initial"` or `{"time": t}` (a time course from the initial state to t).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Point { #[default] SteadyState, Initial, Time(f64) }

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InteractionRequest {
    /// setValue names, as in a time course: "k1", "init([S1])"
    pub variable_values: Values,
    pub point: Point,
    /// (start, end, points): also check each edge's sign along this time course from the initial state
    pub orbit: Option<(f64, f64, usize)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Contribution { pub reaction: String, pub sign: i8 }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Edge {
    pub source: String,
    pub target: String,
    /// J[target][source]
    pub value: f64,
    /// |J| * X_source / X_target
    pub scaled: f64,
    pub sign: i8,
    /// reactions whose rate depends on the source and whose stoichiometry moves the target: sign of N[target][r] * dv_r/dX_source
    pub contributing_reactions: Vec<Contribution>,
    /// "always_positive", "always_negative" or "changes" along the orbit (with the point itself); "unchecked" without an orbit
    pub sign_constancy: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackLoop {
    /// in edge order: species[0] -> species[1] -> .. -> species[0]
    pub species: Vec<String>,
    pub sign: i8,
    /// product of the Jacobian entries along the loop; not comparable between loops of different lengths
    pub gain_product: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractionMap {
    /// which Jacobian, in words
    pub jacobian: String,
    /// where it was evaluated, in words
    pub point: String,
    /// species of the (reduced) Jacobian with their concentrations at the point
    pub nodes: Vec<Named>,
    /// self-loops (source == target) included
    pub edges: Vec<Edge>,
    /// elementary cycles of two or more species (self-loops are the diagonal edges)
    pub loops: Vec<FeedbackLoop>,
}

/// ponytail: elementary cycles by plain DFS, exponential on dense graphs; Johnson's algorithm if a big model needs it
pub const MAX_LOOPS: usize = 1000;

fn sign(v: f64) -> i8 { if v > 0.0 { 1 } else if v < 0.0 { -1 } else { 0 } }

/// Signs of the entries above `eps` relative to the largest |J| (exact zeros stay zero).
fn signs(j: &[f64]) -> Vec<i8> {
    let eps = 1e-9 * j.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    j.iter().map(|&v| if v.abs() > eps { sign(v) } else { 0 }).collect()
}

/// The map of `source` (a private model, so the GUI's session is untouched). `stop` ends it with an error.
pub fn interaction_map(source: &str, p: &InteractionRequest, stop: &AtomicBool) -> Result<InteractionMap, Error> {
    let mut rr = load(source)?;
    // moiety analysis on, so reduced_jacobian removes the dependent species (refused with events on species)
    let cma = rr.set_conservation_laws(true).is_ok();
    apply(&mut rr, &p.variable_values, &None, true)?; // init(...) values and moiety totals into the state
    let ids = rr.reduced_jacobian()?.rows;
    let n = ids.len();
    // (positive, negative) counts per entry along the orbit
    let mut seen = vec![(0usize, 0usize); n * n];
    let count = |j: &[f64], seen: &mut Vec<(usize, usize)>| for (s, c) in signs(j).iter().zip(seen.iter_mut()) {
        if *s > 0 { c.0 += 1 } else if *s < 0 { c.1 += 1 }
    };
    if let Some((t0, t1, pts)) = p.orbit {
        let sel: Vec<String> = std::iter::once("time".into()).chain(ids.iter().map(|s| format!("[{s}]"))).collect();
        rr.set_selections(&sel)?;
        (rr.start, rr.end, rr.points) = (t0, t1, pts);
        for r in rows(rr.simulate()?) {
            if stop.load(Ordering::Relaxed) { return Err(Error::runtime("Stopped.")); }
            for (s, v) in sel[1..].iter().zip(&r[1..]) { rr.set_value(s, *v)?; }
            count(&rr.reduced_jacobian()?.data, &mut seen);
        }
        // reset() alone keeps the parameters an event changed on the way
        rr.reset_all()?;
        apply(&mut rr, &p.variable_values, &None, true)?;
    }
    let point = match p.point {
        Point::SteadyState => { crate::session::find_steady_state(&mut rr)?; "steady state".to_string() }
        Point::Initial => "initial conditions".to_string(),
        Point::Time(t) => {
            if t > 0.0 {
                rr.set_selections(&["time".into()])?;
                (rr.start, rr.end, rr.points) = (0.0, t, 2);
                rr.simulate()?;
            }
            format!("time {t}")
        }
    };
    let j = rr.reduced_jacobian()?;
    count(&j.data, &mut seen);
    let deps = if cma { rr.dependent_ids() } else { vec![] };
    let jacobian = match (cma, deps.is_empty()) {
        (false, _) => "full Jacobian (conserved-moiety analysis refused by the engine for this model)".to_string(),
        (true, true) => "reduced Jacobian (no conserved moieties, so it equals the full Jacobian)".to_string(),
        (true, false) => format!("reduced Jacobian (dependent species left out: {})", deps.join(", ")),
    };
    let x: Vec<f64> = ids.iter().map(|s| rr.get_value(&format!("[{s}]"))).collect::<Result<_, _>>()?;
    let (e, st) = (rr.elasticity_matrix(false)?, rr.stoichiometry_matrix()?);
    let sg = signs(&j.data);
    let mut edges = vec![];
    for (i, target) in ids.iter().enumerate() {
        for (k, src) in ids.iter().enumerate() {
            if sg[i * n + k] == 0 { continue; }
            let v = j.get(i, k);
            // direct terms only: with dependent species J also has paths through them, not listed here
            let (si, ek) = (st.rows.iter().position(|r| r == target), e.cols.iter().position(|c| c == src));
            let contributing_reactions = match (si, ek) {
                (Some(si), Some(ek)) => e.rows.iter().enumerate()
                    .filter_map(|(r, name)| { let s = sign(st.get(si, st.cols.iter().position(|c| c == name)?) * e.get(r, ek));
                                              (s != 0).then(|| Contribution { reaction: name.clone(), sign: s }) }).collect(),
                _ => vec![],
            };
            let (pos, neg) = seen[i * n + k];
            let sign_constancy = if p.orbit.is_none() { "unchecked" } else if neg == 0 { "always_positive" } else if pos == 0 { "always_negative" } else { "changes" };
            edges.push(Edge { source: src.clone(), target: target.clone(), value: v, scaled: v.abs() * x[k] / x[i], sign: sg[i * n + k],
                              contributing_reactions, sign_constancy: sign_constancy.into() });
        }
    }
    // adj[k]: targets of k (no self-loops)
    let adj: Vec<Vec<usize>> = (0..n).map(|k| (0..n).filter(|&i| i != k && sg[i * n + k] != 0).collect()).collect();
    let loops = cycles(&adj).into_iter().map(|c| {
        let gain: f64 = (0..c.len()).map(|q| j.get(c[(q + 1) % c.len()], c[q])).product();
        FeedbackLoop { species: c.iter().map(|&q| ids[q].clone()).collect(), sign: sign(gain), gain_product: gain }
    }).collect();
    let nodes = ids.into_iter().zip(x).map(|(name, value)| Named { name, value }).collect();
    Ok(InteractionMap { jacobian, point, nodes, edges, loops })
}

/// Elementary cycles of two or more nodes, each once, rooted at its smallest node.
pub fn cycles(adj: &[Vec<usize>]) -> Vec<Vec<usize>> {
    fn dfs(s: usize, v: usize, adj: &[Vec<usize>], path: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        for &w in &adj[v] {
            if out.len() >= MAX_LOOPS { return; }
            if w == s && path.len() > 1 { out.push(path.clone()); }
            else if w > s && !path.contains(&w) { path.push(w); dfs(s, w, adj, path, out); path.pop(); }
        }
    }
    let mut out = vec![];
    for s in 0..adj.len() { dfs(s, s, adj, &mut vec![s], &mut out); }
    out
}
