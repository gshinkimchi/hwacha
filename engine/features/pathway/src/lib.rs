//! Pathway editing on the Antimony text (port of server/features/pathway.py, pathway_layout.py,
//! pathway_render.py and the pathway.searchAnnotation part of annotate.py).
//!
//! Structure is read from the SBML that `antimony` writes. Edits are careful text edits, so comments
//! and metadata survive. Annotations are Antimony CV-term lines (`S1 identity "http://..."`).
//! Imported Layout and Render packages and node position overrides live in Antimony comments
//! (`/* @sbml-layout <base64> */`, `/* @layout {json} */`).
//!
//! For SBML export with the drawing: [`export_sbml`] (SBML + Antimony in), drawn by PathwayDesigner
//! (`pd-core`), the editor the Pathway tab embeds; a drawing stored by SBML import and not yet
//! redrawn there is replayed by [`sbml_with_layout`]. For SBML import keeping the drawing: [`preserve`].
use hwacha_engine::{serde_json, Ctx, Error, Handler};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashSet;

pub mod annotate;
pub mod layout;
pub mod xml;

pub use layout::preserve;
use xml::Doc;

pub fn handlers() -> Vec<(&'static str, Handler)> {
    vec![("pathway.graph", graph), ("pathway.edit", edit), ("pathway.validateEdit", validate_edit),
         ("pathway.searchAnnotation", search_annotation)]
}

// ---------------------------------------------------------------- public library API (stable names)

/// Antimony -> SBML L3V2 text (the same writer the engine loads).
pub fn antimony_to_sbml(source: &str) -> Result<String, Error> {
    let loaded = antimony::parse(source);
    if loaded.has_errors() { return Err(Error::value(loaded.diagnostics.to_string())) }
    Ok(antimony::sbml::write_sbml(&loaded.document))
}

/// `sbml` (the current model's SBML) with the Layout and Render packages for `antimony`: the
/// PathwayDesigner drawing (its `/* diagram */` comment, else its automatic layout), or the drawing
/// SBML import stored (`@sbml-layout`, `@layout`) while the model has no PathwayDesigner diagram yet.
pub fn export_sbml(sbml: &str, antimony: &str) -> Result<String, Error> {
    if stored_only(antimony) { return stored_drawing(sbml, antimony) }
    match designer(antimony) {
        Ok(v) => Ok(graft(sbml, &v.export_sbml().xml)),
        Err(_) => stored_drawing(sbml, antimony), // Antimony that PathwayDesigner cannot read still exports
    }
}

/// `antimony` with the units after numbers (`k1 = 0.1 per_s`) blanked: PathwayDesigner does not read them.
fn no_units(antimony: &str) -> String {
    let unit = Regex::new(r"(?:^|[^\w.])(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?[ \t]+([A-Za-z_]\w*)").unwrap();
    let value = Regex::new(r"=([^=>;\n][^;\n]*)").unwrap(); // not `=>`: there `2 S1` is a stoichiometry
    let mut out = antimony.to_string();
    for v in value.captures_iter(&mask(antimony)).map(|c| c.get(1).unwrap().range()) {
        for u in unit.captures_iter(&mask(antimony)[v.clone()]).map(|c| c.get(1).unwrap()) {
            out.replace_range(v.start + u.start()..v.start + u.end(), &" ".repeat(u.len()));
        }
    }
    out
}

/// What the Pathway tab opens for `antimony`, as (file name, text): a drawing stored by SBML
/// import and not yet redrawn becomes SBML with that drawing, which PathwayDesigner reads; else the
/// Antimony itself (with PathwayDesigner's diagram comment, if any).
pub fn designer_file(antimony: &str) -> (&'static str, String) {
    match stored_only(antimony).then(|| sbml_with_layout(antimony)) {
        Some(Ok(sbml)) => ("model.xml", sbml),
        _ => ("model.ant", no_units(antimony)),
    }
}

/// `antimony` has a drawing stored by SBML import (or old `@layout` moves) and no PathwayDesigner diagram.
fn stored_only(antimony: &str) -> bool {
    (antimony.contains("@sbml-layout") || layout_re().is_match(antimony)) && pd_core::diagram_format::find(antimony).is_none()
}

/// The model as PathwayDesigner draws it in the Pathway tab: its diagram, else laid out with the
/// tab's settings and seed, so the export matches what the tab shows.
pub fn designer(antimony: &str) -> Result<pd_core::view::DiagramView, Error> {
    let mut v = pd_core::view::DiagramView::default();
    let (_, _, needs_layout) = v.import_antimony(&no_units(antimony), &pd_core::antimony::ImportOptions { seed: 1 })
        .map_err(|e| Error::value(e.iter().map(|d| d.to_string()).collect::<Vec<_>>().join("; ")))?;
    if needs_layout {
        v.start_layout(pd_core::layout::LayoutParams { separate_cofactors: true, ..Default::default() }, 1);
        while v.is_laying_out() { v.layout_step(1000); }
    }
    Ok(v)
}

/// The model text after diagram edits in PathwayDesigner (`drawn`), for one proposed diff.
/// Drawing-only edits keep `old` and swap its drawing comments for PathwayDesigner's diagram;
/// a changed model is `old` edited by pathway.edit ops (species, reactions, values) when they give
/// exactly the drawn model, so the user's text, order and comments stay and the diff is the change.
/// Otherwise it is PathwayDesigner's Antimony with the diagram, plus `old`'s heading `//` lines
/// and own `/* @… */` comments (simulation and plot settings). Stored SBML drawings give way to the diagram.
pub fn with_diagram(old: &str, drawn: &pd_core::model::Model) -> String {
    let plain = pd_core::antimony::export(drawn);
    let full = pd_core::antimony::export_with_diagram(drawn);
    let drawing = Regex::new(r"(?s)\n?/\*\s*(?:diagram|sbml|@sbml-layout|@layout)\b.*?\*/\n?").unwrap();
    let opts = pd_core::antimony::ImportOptions { seed: 1 };
    let same = |t: &str| pd_core::antimony::import(&no_units(t), &opts).map(|i| pd_core::antimony::export(&i.model)).as_deref() == Ok(plain.as_str());
    let keep = |t: &str| format!("{}\n{}", drawing.replace_all(t, "\n").trim_end(), full[plain.len()..].trim_start());
    if same(old) { return keep(old) }
    if let Some(t) = pd_core::antimony::import(&no_units(old), &opts).ok().and_then(|was| as_ops(old, &was.model, drawn)).filter(|t| same(t)) {
        return keep(&t);
    }
    let own = Regex::new(r"(?s)/\*\s*@[\w-]+.*?\*/").unwrap();
    let kept: Vec<&str> = own.find_iter(old).map(|m| m.as_str()).filter(|c| !drawing.is_match(c)).collect();
    // The `//` lines heading the old text (title, citation) stay at the top.
    let head: String = old.lines().take_while(|l| l.trim_start().starts_with("//")).map(|l| format!("{l}\n")).collect();
    let body = if kept.is_empty() { full } else { format!("{}\n{}\n", full.trim_end(), kept.join("\n")) };
    format!("{head}{body}")
}

/// `old` with the model changes from `was` (old as PathwayDesigner reads it) to `drawn`, made by
/// pathway.edit ops; None when an op fails. The caller checks the result is the drawn model.
fn as_ops(old: &str, was: &pd_core::model::Model, drawn: &pd_core::model::Model) -> Option<String> {
    use pd_core::model::{Model, Participant, Reaction};
    let species = |m: &Model| m.species().iter().filter(|s| !s.is_alias() && !s.is_null_node).map(|s| s.id.clone()).collect::<Vec<_>>();
    let side = |m: &Model, ps: &[Participant]| ps.iter()
        .map(|p| (m.find_species(&p.species).map_or(p.species.as_str(), |s| s.primary_id()).to_string(), p.stoichiometry)).collect::<Vec<_>>();
    let shape = |m: &Model, r: &Reaction| (side(m, &r.reactants), side(m, &r.products), r.is_reversible);
    let (a, b) = (species(was), species(drawn));
    let (mut ops, mut added) = (vec![], vec![]);
    for r in drawn.reactions() {
        match was.find_reaction(&r.id) {
            Some(o) if shape(was, o) == shape(drawn, r) => if o.kinetic_law != r.kinetic_law { ops.push(json!({"op": "setRateLaw", "id": r.id, "rate": r.kinetic_law})) },
            Some(_) => { ops.push(json!({"op": "removeReaction", "id": r.id})); added.push(r) }
            None => added.push(r),
        }
    }
    ops.extend(was.reactions().iter().filter(|r| drawn.find_reaction(&r.id).is_none()).map(|r| json!({"op": "removeReaction", "id": r.id})));
    ops.extend(a.iter().filter(|s| !b.contains(s)).map(|s| json!({"op": "removeSpecies", "id": s})));
    for s in b.iter().filter_map(|s| drawn.find_species(s)) {
        if !a.contains(&s.id) {
            let comp = Some(s.compartment.as_str()).filter(|c| was.find_compartment(c).is_some());
            ops.push(json!({"op": "addSpecies", "id": s.id, "compartment": comp, "boundary": s.is_boundary, "initial": s.initial_value}));
        } else if was.find_species(&s.id).is_some_and(|o| o.initial_value != s.initial_value) {
            ops.push(json!({"op": "setValue", "id": s.id, "value": s.initial_value}));
        }
    }
    for p in &drawn.parameters {
        let Some(v) = p.value else { continue };
        if was.parameters.iter().find(|o| o.variable == p.variable).and_then(|o| o.value) != Some(v) {
            ops.push(json!({"op": "setValue", "id": p.variable, "value": v}));
        }
    }
    let rx = |ps: Vec<(String, f64)>| ps.into_iter().map(|(id, n)| json!({"id": id, "stoich": n})).collect::<Vec<_>>();
    ops.extend(added.into_iter().map(|r| json!({"op": "addReaction", "id": r.id, "reactants": rx(side(drawn, &r.reactants)),
        "products": rx(side(drawn, &r.products)), "reversible": r.is_reversible, "rate": r.kinetic_law})));
    apply_ops(old, &ops).ok()
}

/// `sbml` with the `listOfLayouts` (Layout + Render) of PathwayDesigner's `drawn` SBML: the model
/// part stays the engine's own, so export simulates exactly what Hwacha simulates.
fn graft(sbml: &str, drawn: &str) -> String {
    const END: &str = "</layout:listOfLayouts>";
    let (Some(a), Some(b), Some(end)) = (drawn.find("<layout:listOfLayouts"), drawn.find(END), sbml.rfind("</model>"))
        else { return sbml.to_string() };
    let mut out = sbml.to_string();
    out.insert_str(end, &format!("{}\n  ", &drawn[a..b + END.len()]));
    if !out.contains("xmlns:layout=") {
        if let Some(i) = out.find("<sbml ") {
            out.insert_str(i + 6, &format!("xmlns:layout=\"{}\" xmlns:render=\"{}\" layout:required=\"false\" render:required=\"false\" ", layout::LAYOUT, layout::RENDER));
        }
    }
    out
}

/// The hand-ported drawing: the stored imported drawing, `@layout` moves, and automatic
/// placement of missing glyphs.
fn stored_drawing(sbml: &str, antimony: &str) -> Result<String, Error> {
    let mut d = Doc::default();
    let root = d.parse(sbml).map_err(Error::value)?;
    let p = layout::prepare(&mut d, root, antimony, &layout_of(antimony));
    Ok(layout::write_sbml(&mut d, root, p.layouts))
}

/// SBML with the hand-ported (stored) drawing for an Antimony model; the Pathway tab opens an
/// imported drawing through it.
pub fn sbml_with_layout(antimony: &str) -> Result<String, Error> { stored_drawing(&antimony_to_sbml(antimony)?, antimony) }

/// The `/* @layout {...} */` position overrides of `text` ({} when absent or unreadable).
pub fn layout_of(text: &str) -> Map<String, Value> {
    layout_re().captures(text).and_then(|c| serde_json::from_str::<Value>(&c[1]).ok())
        .and_then(|v| v.as_object().cloned()).unwrap_or_default()
}

// ---------------------------------------------------------------- Python formatting helpers

/// Python `repr(float)`.
pub fn py(v: f64) -> String {
    if v.is_nan() { return "nan".into() }
    if v.is_infinite() { return if v > 0.0 { "inf" } else { "-inf" }.into() }
    if v == 0.0 { return if v.is_sign_negative() { "-0.0" } else { "0.0" }.into() }
    let s = format!("{v:e}");
    let (mant, exp) = s.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let neg = mant.starts_with('-');
    let digits: String = mant.trim_start_matches('-').replace('.', "");
    let body = if (-4..16).contains(&exp) {
        if exp >= 0 {
            let int = exp as usize + 1;
            if digits.len() <= int { format!("{digits}{}.0", "0".repeat(int - digits.len())) } else { format!("{}.{}", &digits[..int], &digits[int..]) }
        } else {
            format!("0.{}{digits}", "0".repeat((-exp - 1) as usize))
        }
    } else {
        let m = if digits.len() > 1 { format!("{}.{}", &digits[..1], &digits[1..]) } else { digits.clone() };
        format!("{m}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
    };
    if neg { format!("-{body}") } else { body }
}

/// Python `'%.3g' % v`.
fn g3(v: f64) -> String {
    if !v.is_finite() { return py(v) }
    if v == 0.0 { return "0".into() }
    let s = format!("{v:.2e}");
    let (mant, exp) = s.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let strip = |s: String| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
    if (-4..3).contains(&exp) { strip(format!("{v:.*}", (2 - exp) as usize)) } else {
        format!("{}e{}{:02}", strip(mant.to_string()), if exp < 0 { '-' } else { '+' }, exp.abs())
    }
}

/// Python `repr(str)` (enough for ids and op names).
fn repr(v: &Value) -> String {
    match v {
        Value::String(s) if s.contains('\'') && !s.contains('"') => format!("\"{s}\""),
        Value::String(s) => format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'")),
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        v => v.to_string(),
    }
}

/// `json.dumps(v, sort_keys=True, separators=(",", ":"))`.
fn dumps(v: &Value, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) if n.is_f64() => out.push_str(&py(n.as_f64().unwrap())),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => {
            out.push('"');
            for c in s.chars() {
                match c {
                    '"' => out.push_str("\\\""), '\\' => out.push_str("\\\\"), '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"), '\t' => out.push_str("\\t"), '\u{8}' => out.push_str("\\b"), '\u{c}' => out.push_str("\\f"),
                    c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                        let mut b = [0u16; 2];
                        for u in c.encode_utf16(&mut b) { out.push_str(&format!("\\u{u:04x}")) }
                    }
                    c => out.push(c),
                }
            }
            out.push('"');
        }
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() { if i > 0 { out.push(',') } dumps(x, out) }
            out.push(']');
        }
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 { out.push(',') }
                dumps(&json!(k), out);
                out.push(':');
                dumps(&m[*k], out);
            }
            out.push('}');
        }
    }
}

// ---------------------------------------------------------------- structure (from SBML)

/// bqbiol qualifier -> every Antimony keyword that means it (first is what we write)
const QUALIFIERS: [(&str, [&str; 2]); 13] = [
    ("is", ["identity", "biological_entity_is"]), ("hasPart", ["hasPart", "part"]), ("isPartOf", ["isPartOf", "parthood"]),
    ("isVersionOf", ["isVersionOf", "hypernym"]), ("hasVersion", ["hasVersion", "version"]),
    ("isHomologTo", ["isHomologTo", "homolog"]), ("isDescribedBy", ["isDescribedBy", "description"]),
    ("isEncodedBy", ["isEncodedBy", "encoder"]), ("encodes", ["encodes", "encodement"]),
    ("occursIn", ["occursIn", "container"]), ("hasProperty", ["hasProperty", "property"]),
    ("isPropertyOf", ["isPropertyOf", "propertyBearer"]), ("hasTaxon", ["hasTaxon", "taxon"]),
];
fn all_keywords() -> Vec<&'static str> { QUALIFIERS.iter().flat_map(|q| q.1).collect() }
const DECL: &str = "(?:species|const|var|compartment|substanceOnly)\\b";

#[derive(Clone, Debug)]
pub struct Species { pub id: String, pub compartment: Option<String>, pub boundary: bool, pub annotations: Vec<Value> }
#[derive(Clone, Debug)]
pub struct Reaction { pub id: String, pub reactants: Vec<(String, f64)>, pub products: Vec<(String, f64)>, pub modifiers: Vec<String>, pub annotations: Vec<Value> }
#[derive(Default, Debug)]
pub struct Structure { pub species: Vec<Species>, pub reactions: Vec<Reaction>, pub parameters: HashSet<String> }

impl Structure {
    pub fn sp(&self, id: &str) -> Option<&Species> { self.species.iter().find(|s| s.id == id) }
    pub fn rx(&self, id: &str) -> Option<&Reaction> { self.reactions.iter().find(|s| s.id == id) }
    fn taken(&self, id: &str) -> bool { self.sp(id).is_some() || self.rx(id).is_some() || self.parameters.contains(id) }
}

fn annotations(d: &Doc, el: usize) -> Vec<Value> {
    let mut out = vec![];
    for desc in d.iter(el).into_iter().filter(|&e| d.name(e) == "Description") {
        for &q in &d.n[desc].kids {
            for li in d.iter(q).into_iter().filter(|&e| d.name(e) == "li") {
                if let Some(uri) = d.attr(li, "resource").filter(|u| !u.is_empty()) {
                    out.push(json!({"qualifier": d.name(q), "uri": uri}));
                }
            }
        }
    }
    out
}

fn structure_of(d: &Doc, root: usize) -> Structure {
    let mut st = Structure::default();
    let id = |e: usize| d.get(e, "id").unwrap_or("").to_string();
    for e in d.iter(root) {
        match d.name(e) {
            "species" => {
                let s = Species { id: id(e), compartment: d.get(e, "compartment").map(String::from),
                                  boundary: d.get(e, "boundaryCondition") == Some("true"), annotations: annotations(d, e) };
                match st.species.iter_mut().find(|x| x.id == s.id) { Some(x) => *x = s, None => st.species.push(s) }
            }
            "parameter" => { st.parameters.insert(id(e)); }
            "reaction" => {
                let side = |lst: &str| -> Vec<(String, f64)> {
                    d.n[e].kids.iter().filter(|&&l| d.name(l) == lst).flat_map(|&l| d.n[l].kids.clone()).map(|sr| {
                        let n = d.get(sr, "stoichiometry").filter(|s| !s.is_empty()).map_or(1.0, |s| s.trim().parse().unwrap_or(f64::NAN));
                        (d.get(sr, "species").unwrap_or("").to_string(), n)
                    }).collect()
                };
                let r = Reaction { id: id(e), reactants: side("listOfReactants"), products: side("listOfProducts"),
                                   modifiers: side("listOfModifiers").into_iter().map(|m| m.0).collect(), annotations: annotations(d, e) };
                match st.reactions.iter_mut().find(|x| x.id == r.id) { Some(x) => *x = r, None => st.reactions.push(r) }
            }
            _ => {}
        }
    }
    st
}

/// Antimony -> species, reactions, parameters (through the SBML).
pub fn structure(antimony: &str) -> Result<Structure, Error> {
    let sbml = antimony_to_sbml(antimony)?;
    let mut d = Doc::default();
    let root = d.parse(&sbml).map_err(Error::value)?;
    Ok(structure_of(&d, root))
}

// ---------------------------------------------------------------- text helpers

fn layout_re() -> Regex { Regex::new(r"(?s)/\*\s*@layout\s*(\{.*?\})\s*\*/").unwrap() }

/// Same-length copy with comments blanked and string contents as "___", so regexes only see code.
fn mask(text: &str) -> String {
    let b = text.as_bytes();
    let (mut out, mut i, n) = (b.to_vec(), 0, b.len());
    let find = |pat: &str, from: usize| text.get(from..).and_then(|s| s.find(pat)).map(|k| k + from);
    while i < n {
        let j = if text[i..].starts_with("//") || b[i] == b'#' {
            find("\n", i).unwrap_or(n)
        } else if text[i..].starts_with("/*") {
            find("*/", i + 2).map_or(n, |j| j + 2)
        } else if b[i] == b'"' {
            find("\"", i + 1).map_or(n, |j| j + 1)
        } else {
            i += 1;
            while i < n && !text.is_char_boundary(i) { i += 1 }
            continue;
        };
        let fill = if b[i] == b'"' { b'_' } else { b' ' }; // strings stay part of the statement, comments do not
        for k in out.iter_mut().take(j).skip(i) {
            if *k != b'\n' && *k != b'"' { *k = fill }
        }
        i = j;
    }
    String::from_utf8(out).unwrap()
}

/// Start of the `end` that closes the main model in masked text: the `*` model, else the last one.
/// None for a flat model; the `end` of a function definition does not count.
fn main_end(masked: &str) -> Option<usize> {
    let (mut open, mut last, mut starred) = (None, None, None);
    let mut at = 0;
    for w in masked.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
        match w {
            "function" => open = None,
            "model" | "module" if open.is_none() => open = Some(masked[at + w.len()..].trim_start().starts_with('*')),
            "end" => if let Some(star) = open.take() {
                last = Some(at);
                if star { starred = last }
            },
            _ => {}
        }
        at += w.len() + masked[at + w.len()..].chars().next().map_or(0, char::len_utf8);
    }
    starred.or(last)
}

/// `new` with the unit of the value it replaces: `0.1 per_s` -> `0.3 per_s`.
fn with_unit(old: &str, new: &str) -> String {
    match old.trim().split_once([' ', '\t']) {
        Some((n, unit)) if n.parse::<f64>().is_ok() && unit.trim().chars().all(|c| c.is_alphanumeric() || c == '_') => format!("{new} {}", unit.trim()),
        _ => new.to_string(),
    }
}

/// End of the statement starting at or before i: next ';' or newline (masked text).
fn stmt_end(m: &str, i: usize) -> usize {
    let mut j = [m[i..].find(';'), m[i..].find('\n')].into_iter().flatten().min().map_or(m.len(), |k| k + i);
    while j > i && matches!(m.as_bytes()[j - 1], b' ' | b'\t') { j -= 1 }
    j
}

/// `stmt_end`, over the lines a CV term continues on: `S1 identity "a",\n  "b"`.
fn cv_end(t: &str, s: usize) -> usize {
    let mut e = stmt_end(&mask(t), s);
    while t[e..].starts_with('\n') && t[..e].trim_end().ends_with(',') { e = stmt_end(&mask(t), e + 1) }
    e
}

/// Delete text[s..e] plus a following ';', and the whole line if nothing else is left on it.
fn delete(text: &str, s: usize, mut e: usize) -> String {
    let m = mask(text);
    let mut e2 = e;
    while e2 < text.len() && matches!(text.as_bytes()[e2], b' ' | b'\t') { e2 += 1 }
    if e2 < text.len() && m.as_bytes()[e2] == b';' { e = e2 + 1 }
    let ls = text[..s].rfind('\n').map_or(0, |k| k + 1);
    let le = text[e..].find('\n').map_or(text.len(), |k| k + e);
    if (text[ls..s].to_string() + &text[e..le]).trim().is_empty() {
        return format!("{}{}", &text[..ls], text.get(le + 1..).unwrap_or(""));
    }
    format!("{}{}", &text[..s], text[e..].trim_start_matches([' ', '\t']))
}

/// Statements whose code starts with regex `head` (on the masked text): (start, end of head, head text).
/// `no_eq_after`: drop a match followed by '=' (Python's `(?!=)`).
fn statements(text: &str, head: &str, no_eq_after: bool) -> Vec<(usize, usize, String)> {
    let m = mask(text);
    let re = Regex::new(&format!(r"(?m)(?:^|;|^[ \t]*model[ \t]+\*?\w+\([^)\n]*\))[ \t]*(?P<h>{head})")).unwrap();
    re.captures_iter(&m).filter_map(|c| {
        let h = c.name("h").unwrap();
        if no_eq_after && m.as_bytes().get(h.end()) == Some(&b'=') && !h.as_str().ends_with(":=") { return None }
        Some((h.start(), h.end(), h.as_str().to_string()))
    }).collect()
}

/// Positions of `id` as a whole word not preceded by one of `before` (Python's lookbehind). A number may stand
/// against it: `2X` is 2 X.
fn word_hits(m: &str, pat: &str, before: &str) -> Vec<usize> {
    let num = Regex::new(r"^(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?").unwrap();
    Regex::new(&format!(r"{pat}\b")).unwrap().find_iter(m).map(|x| x.start()).filter(|&s| {
        let run = m[..s].trim_end_matches(|c: char| c.is_alphanumeric() || c == '_' || before.contains(c)).len();
        run == s || num.find(&m[run..]).is_some_and(|n| run + n.end() == s)
    }).collect()
}

/// Add a line at the end of the main model block (before its `end`), else at the end of the code.
fn insert(text: &str, line: &str) -> String {
    let m = mask(text);
    let (at, indent) = match main_end(&m) {
        Some(e) => (text[..e].trim_end_matches([' ', '\t']).len(), "  "),
        None => (layout_re().find(text).map_or(text.len(), |l| l.start()), ""),
    };
    let mut before = text[..at].to_string();
    if !before.is_empty() && !before.ends_with('\n') { before.push('\n') }
    format!("{before}{indent}{line}\n{}", &text[at..])
}

fn op_num(v: Option<&Value>, field: &str) -> Result<f64, String> {
    match v {
        Some(Value::Number(n)) => Ok(n.as_f64().unwrap()),
        Some(Value::Bool(b)) => Ok(*b as u8 as f64),
        Some(Value::String(s)) => s.trim().parse().map_err(|_| format!("could not convert string to float: {}", repr(&json!(s)))),
        _ => Err(format!("missing or bad field '{field}'")),
    }
}

fn fmt(v: f64) -> Result<String, String> {
    if !v.is_finite() { return Err(format!("value must be finite, got {}", py(v))) }
    Ok(if v == v.trunc() && v.abs() < 1e15 { format!("{}", v as i64) } else { py(v) })
}

fn need_id(v: &Value) -> Result<&str, String> {
    match v.as_str() {
        Some(s) if Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").unwrap().is_match(s) => Ok(s),
        _ => Err(format!("{} is not a valid id (letters, digits, _; not starting with a digit)", repr(v))),
    }
}

fn side(items: Option<&Value>) -> Result<String, String> {
    match items {
        Some(Value::String(s)) => Ok(s.trim().to_string()),
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::Array(a)) => {
            let mut parts = vec![];
            for it in a {
                let it = if it.is_string() { json!({"id": it}) } else { it.clone() };
                let id = need_id(it.get("id").ok_or("missing or bad field 'id'")?)?.to_string();
                let st = match it.get("stoich") { None => 1.0, v => op_num(v, "stoich")? };
                parts.push(if st == 1.0 { id } else { format!("{} {id}", fmt(st)?) });
            }
            Ok(parts.join(" + "))
        }
        _ => Err("missing or bad field 'reactants'".into()),
    }
}

/// (start, arrow_end, rate_start, end) of reaction `rid: ... -> ...; rate`.
fn reaction_span(text: &str, rid: &str) -> Result<(usize, usize, Option<usize>, usize), String> {
    if let Some((s, _, _)) = statements(text, &(regex::escape(rid) + r"[ \t]*:"), true).into_iter().next() {
        let m = mask(text);
        let nl = m[s..].find('\n').map_or(m.len(), |k| k + s);
        let nl = s + m[s..nl].trim_end().len();
        let Some(semi) = m[s..nl].find(';').map(|k| k + s) else { return Ok((s, nl, None, nl)) };
        return Ok((s, semi, Some(semi + 1), stmt_end(&m, semi + 1)));
    }
    // the engine names an unnamed reaction _J0, _J1, ..: there is no such text to edit
    let hint = if rid.starts_with("_J") { ". An unnamed reaction cannot be edited: write a name in front of it, as in J1: S1 -> S2; k*S1" } else { "" };
    Err(format!("reaction {rid} not found in the Antimony text{hint}"))
}

fn write_layout(t: &str, lay: &Map<String, Value>) -> String {
    let mut j = String::new();
    dumps(&Value::Object(lay.clone()), &mut j);
    let block = format!("/* @layout {j} */");
    let re = layout_re();
    if re.is_match(t) { return re.replace(t, regex::NoExpand(&block)).into_owned() }
    format!("{t}{}{block}\n", if t.ends_with('\n') || t.is_empty() { "" } else { "\n" })
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

fn field<'a>(op: &'a Value, k: &str) -> Result<&'a Value, String> { op.get(k).ok_or_else(|| format!("missing or bad field '{k}'")) }
fn str_field<'a>(op: &'a Value, k: &str) -> Result<&'a str, String> { field(op, k)?.as_str().ok_or_else(|| format!("missing or bad field '{k}'")) }
fn opt_str<'a>(op: &'a Value, k: &str) -> Result<&'a str, String> {
    match op.get(k) { None | Some(Value::Null) => Ok(""), Some(Value::String(s)) => Ok(s), _ => Err(format!("missing or bad field '{k}'")) }
}

// ---------------------------------------------------------------- ops

type Op = fn(&str, &Value, &Structure) -> Result<String, String>;

fn add_species(t: &str, op: &Value, st: &Structure) -> Result<String, String> {
    let sid = need_id(field(op, "id")?)?;
    if st.taken(sid) { return Err(format!("{sid} already exists")) }
    let comp = op.get("compartment").filter(|c| truthy(Some(c)));
    let comp = comp.map(need_id).transpose()?;
    let decl = format!("species {}{sid}{}", if truthy(op.get("boundary")) { "$" } else { "" }, comp.map(|c| format!(" in {c}")).unwrap_or_default());
    let initial = match op.get("initial") { None => 0.0, v => op_num(v, "initial")? };
    Ok(insert(t, &format!("{decl}; {sid} = {}", fmt(initial)?)))
}

fn remove_species(t: &str, op: &Value, st: &Structure) -> Result<String, String> {
    let sid = str_field(op, "id")?;
    if st.sp(sid).is_none() { return Err(format!("species {sid} not found")) }
    let uses: Vec<&str> = st.reactions.iter().filter(|r| r.reactants.iter().chain(&r.products).any(|x| x.0 == sid) || r.modifiers.iter().any(|m| m == sid))
        .map(|r| r.id.as_str()).collect();
    if !uses.is_empty() && !truthy(op.get("cascade")) {
        return Err(format!("{sid} takes part in {}; remove those reactions first or pass cascade: true", uses.join(", ")));
    }
    let mut t = t.to_string();
    for r in uses { t = remove_reaction(&t, &json!({"id": r}), st)? }
    t = strip_id(&t, sid);
    if let Some(&left) = word_hits(&mask(&t), &format!(r"\$?{}", regex::escape(sid)), ".$").first() {
        let line = t[..left].matches('\n').count() + 1;
        return Err(format!("{sid} is still referred to (line {line}, e.g. a rule or event); edit that by hand first"));
    }
    let mut lay = layout_of(&t);
    if lay.remove(sid).is_some() { t = write_layout(&t, &lay) }
    Ok(t)
}

/// Remove assignments, declarations, the name (`S1 is "..."`) and CV terms of `sid`.
fn strip_id(t: &str, sid: &str) -> String {
    let mut t = t.to_string();
    let w = regex::escape(sid);
    let head = format!(r#"\$?{w}[ \t]*(?:=|\b[A-Za-z_]+[ \t]*")"#); // any qualifier: `is "..."`, `identity "..."`
    // `S1 = 5`, `S1 identity "..."` (not `S1 == ...`)
    while let Some((s, _, _)) = statements(&t, &head, false).into_iter().find(|(_, e, h)| !(h.ends_with('=') && mask(&t).as_bytes().get(*e) == Some(&b'='))) {
        t = delete(&t, s, cv_end(&t, s));
    }
    let item = Regex::new(&format!(r"^\s*\$?{w}\b")).unwrap();
    'outer: loop {
        // `species $X0, S1 in c` -> drop the S1 item
        for (s, body_s, _) in statements(&t, DECL, false) {
            let e = stmt_end(&mask(&t), s);
            let items: Vec<&str> = t[body_s..e].split(',').collect();
            let keep: Vec<&str> = items.iter().copied().filter(|it| !item.is_match(it)).collect();
            if keep.len() < items.len() {
                t = if keep.is_empty() { delete(&t, s, e) } else { format!("{} {}{}", &t[..body_s], keep.join(",").trim(), &t[e..]) };
                continue 'outer;
            }
        }
        break;
    }
    t
}

fn rename_species(t: &str, op: &Value, st: &Structure) -> Result<String, String> {
    let old = str_field(op, "id")?;
    let new = need_id(field(op, "newId")?)?;
    if st.sp(old).is_none() { return Err(format!("species {old} not found")) }
    if st.taken(new) { return Err(format!("{new} is already used in this model")) }
    let mut t = t.to_string();
    for h in word_hits(&mask(&t), &regex::escape(old), ".").into_iter().rev() {
        t.replace_range(h..h + old.len(), new);
    }
    let mut lay = layout_of(&t);
    if let Some(v) = lay.remove(old) {
        lay.insert(new.into(), v);
        t = write_layout(&t, &lay);
    }
    Ok(layout::rename_species(&t, old, new))
}

fn add_reaction(t: &str, op: &Value, st: &Structure) -> Result<String, String> {
    // no name given: the next free J number
    let free = || (1..).map(|n| format!("J{n}")).find(|n| !st.taken(n)).unwrap();
    let rid = &match op.get("id") { None => free(), Some(id) => need_id(id)?.to_string() };
    if st.taken(rid) { return Err(format!("{rid} already exists")) }
    let arrow = if op.get("reversible") == Some(&Value::Bool(false)) || truthy(op.get("irreversible")) { "=>" } else { "->" };
    let rate = opt_str(op, "rate")?.trim();
    if rate.is_empty() { return Err(format!("reaction {rid} needs a rate law")) }
    if rate.contains([';', '\n']) { return Err("rate law must be one non-empty expression".into()) }
    Ok(insert(t, &format!("{rid}: {} {arrow} {}; {rate};", side(op.get("reactants"))?, side(op.get("products"))?)))
}

fn remove_reaction(t: &str, op: &Value, _: &Structure) -> Result<String, String> {
    let rid = str_field(op, "id")?;
    let (s, _, _, e) = reaction_span(t, rid)?;
    let mut t = delete(t, s, e);
    let mut lay = layout_of(&t);
    if lay.remove(rid).is_some() { t = write_layout(&t, &lay) }
    Ok(t)
}

fn set_rate(t: &str, op: &Value, _: &Structure) -> Result<String, String> {
    let rate = opt_str(op, "rate")?.trim();
    if rate.is_empty() || rate.contains(';') || rate.contains('\n') { return Err("rate law must be one non-empty expression".into()) }
    let (_, a, rs, e) = reaction_span(t, str_field(op, "id")?)?;
    Ok(match rs {
        None => format!("{}; {rate}{}", &t[..a], &t[a..]),
        Some(rs) => format!("{} {rate}{}", &t[..rs], &t[e..]),
    })
}

fn set_value(t: &str, op: &Value, _: &Structure) -> Result<String, String> {
    let vid = need_id(field(op, "id")?)?;
    let val = fmt(op_num(op.get("value"), "value")?)?;
    let hits = statements(t, &(regex::escape(vid) + r"[ \t]*(?::=|=)"), true);
    if hits.iter().any(|h| h.2.contains(":=")) { return Err(format!("{vid} is set by an assignment rule (:=); edit the rule instead")) }
    let m = mask(t);
    let at = hits.last().map(|h| (h.1, stmt_end(&m, h.1))).max(declared(&m, vid));
    let Some((vs, e)) = at else { return Ok(insert(t, &format!("{vid} = {val};"))) }; // the last assignment wins
    Ok(format!("{} {}{}", &t[..vs], with_unit(&t[vs..e], &val), &t[e..]))
}

/// Where the last declaration that gives `id` a value has it: `const k1 = 0.1, k2 = 0.2` (masked text; commas in a call
/// do not separate).
fn declared(m: &str, id: &str) -> Option<(usize, usize)> {
    let head = Regex::new(r"(?m)(?:^|;)[ \t]*(?:(?:const|ext|var|species|compartment|formula|substanceOnly)[ \t]+)+").unwrap();
    let item = Regex::new(&format!(r"^\s*\$?{}(?:\s+in\s+\w+)?\s*=", regex::escape(id))).unwrap();
    let mut found = None;
    for h in head.find_iter(m) {
        let (end, mut s, mut depth) = (stmt_end(m, h.end()), h.end(), 0);
        for (i, c) in m[s..end].char_indices().map(|(i, c)| (h.end() + i, c)).chain([(end, ',')]) {
            depth += (c == '(') as i32 - (c == ')') as i32;
            if c != ',' || (depth != 0 && i != end) { continue }
            if let Some(x) = item.find(&m[s..i]) { found = Some((s + x.end(), i)) }
            s = i + 1;
        }
    }
    found
}

/// Set values in the model text, the one way Hwacha writes them (sliders, fits, MCP): each id's last assignment is
/// replaced and comments stay, an id without one gets one, and an id set by a rule is refused. `init([S])` and `[S]`
/// are S: its assignment is the initial value. -> (text, ids that had no assignment)
pub fn set_values(src: &str, values: &[(String, f64)]) -> Result<(String, Vec<String>), Error> {
    let (mut text, mut added) = (src.to_string(), vec![]);
    for (id, v) in values {
        let bare = id.strip_prefix("init(").and_then(|s| s.strip_suffix(')')).unwrap_or(id);
        let bare = bare.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(bare);
        let new = set_value(&text, &json!({"id": bare, "value": v}), &Structure::default()).map_err(|e| Error::value(format!("{id}: {e}")))?;
        if new.lines().count() > text.lines().count() { added.push(id.clone()); }
        text = new;
    }
    Ok((text, added))
}

fn annotate(t: &str, op: &Value, st: &Structure) -> Result<String, String> {
    let eid = str_field(op, "id")?;
    let uri = field(op, "uri")?;
    let q = match op.get("qualifier") { None => "is", Some(v) => v.as_str().unwrap_or("") };
    let Some(kw) = QUALIFIERS.iter().find(|x| x.0 == q).map(|x| x.1[0]) else {
        return Err(format!("unknown qualifier {}; one of {}", repr(op.get("qualifier").unwrap()), QUALIFIERS.map(|x| x.0).join(", ")));
    };
    let have = match (st.sp(eid), st.rx(eid)) {
        (Some(s), _) => &s.annotations,
        (_, Some(r)) => &r.annotations,
        _ => return Err(format!("{eid} not found")),
    };
    let uri = uri.as_str().filter(|u| !u.contains('"') && !u.trim().is_empty()).ok_or("uri must be a non-empty string without quotes")?;
    if have.iter().any(|a| a["qualifier"] == q && a["uri"] == uri) { return Ok(t.into()) }
    Ok(insert(t, &format!("{eid} {kw} \"{uri}\"")))
}

fn unannotate(t: &str, op: &Value, _: &Structure) -> Result<String, String> {
    let eid = str_field(op, "id")?;
    let uri = str_field(op, "uri")?;
    let kws: Vec<&str> = match op.get("qualifier").and_then(|q| q.as_str()).filter(|q| !q.is_empty()) {
        Some(q) => QUALIFIERS.iter().find(|x| x.0 == q).ok_or_else(|| format!("missing or bad field '{q}'"))?.1.to_vec(),
        None => all_keywords(),
    };
    let quoted = Regex::new(r#""([^"]*)""#).unwrap();
    for (s, _, _) in statements(t, &format!(r"{}[ \t]+(?:{})\b", regex::escape(eid), kws.join("|")), false) {
        let e = cv_end(t, s);
        let seg = &t[s..e];
        let uris: Vec<&str> = quoted.captures_iter(seg).map(|c| c.get(1).unwrap().as_str()).collect();
        if !uris.contains(&uri) { continue }
        let rest: Vec<String> = uris.iter().filter(|u| **u != uri).map(|u| format!("\"{u}\"")).collect();
        if rest.is_empty() { return Ok(delete(t, s, e)) }
        let head = &seg[..seg.find('"').unwrap()];
        return Ok(format!("{}{head}{}{}", &t[..s], rest.join(", "), &t[e..]));
    }
    Ok(t.into()) // nothing to remove: no-op
}

fn set_layout(t: &str, op: &Value, _: &Structure) -> Result<String, String> {
    let mut lay = layout_of(t);
    if let Some(pos) = op.get("positions").filter(|p| truthy(Some(p))) {
        let pos = pos.as_object().ok_or("missing or bad field 'positions'")?;
        for (k, p) in pos {
            if p.is_null() { lay.remove(k); continue }
            let (x, y) = (op_num(p.get("x"), "x")?, op_num(p.get("y"), "y")?);
            if !(x.is_finite() && y.is_finite()) { return Err("layout positions must be finite".into()) }
            let f = |v: f64| Value::Number(serde_json::Number::from_f64(v).unwrap());
            lay.insert(k.clone(), json!({"x": f(x), "y": f(y)}));
        }
    }
    Ok(write_layout(t, &lay))
}

fn op_fn(name: &str) -> Option<Op> {
    Some(match name {
        "addSpecies" => add_species, "removeSpecies" => remove_species, "renameSpecies" => rename_species,
        "addReaction" => add_reaction, "removeReaction" => remove_reaction, "setRateLaw" => set_rate,
        "setValue" => set_value, "annotate" => annotate, "unannotate" => unannotate, "setLayout" => set_layout,
        _ => return None,
    })
}

/// Apply `ops` (the pathway.edit list) to Antimony text; errors name the op index.
pub fn apply_ops(text: &str, ops: &[Value]) -> Result<String, Error> {
    let (mut text, mut were) = (text.to_string(), Vec::<String>::new());
    for (i, op) in ops.iter().enumerate() {
        let name = op.get("op").and_then(|o| o.as_str()).unwrap_or("");
        let Some(f) = op_fn(name) else {
            return Err(Error::value(format!("op {i}: unknown op {}", repr(op.get("op").unwrap_or(&Value::Null)))));
        };
        let mut st = if name == "setLayout" { Structure::default() } else { structure(&text)? };
        st.parameters.retain(|p| !were.contains(p)); // the name left of a removed reaction: its id is free
        text = f(&text, op, &st).map_err(|e| Error::value(format!("op {i} ({name}): {e}")))?;
        if name.starts_with("remove") { were.extend(st.reactions.into_iter().map(|r| r.id)) }
    }
    // The name and annotations of a reaction that is gone declare it again, with no value. Done last: a changed
    // reaction is removed and added with the same id, and keeps them.
    for r in were { if reaction_span(&text, &r).is_err() { text = strip_id(&text, &r) } }
    Ok(text)
}

/// Python str.splitlines().
fn splitlines(s: &str) -> Vec<&str> {
    let mut out = vec![];
    let (b, mut start, mut i) = (s, 0, 0);
    let chars: Vec<(usize, char)> = b.char_indices().collect();
    while i < chars.len() {
        let (at, c) = chars[i];
        if matches!(c, '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}') {
            out.push(&s[start..at]);
            let mut next = at + c.len_utf8();
            if c == '\r' && s[next..].starts_with('\n') { next += 1; i += 1 }
            start = next;
        }
        i += 1;
    }
    if start < s.len() { out.push(&s[start..]) }
    out
}

/// difflib.SequenceMatcher(None, a, b, autojunk=False).get_opcodes()
fn opcodes<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<(&'static str, usize, usize, usize, usize)> {
    let mut b2j: std::collections::HashMap<&str, Vec<usize>> = Default::default();
    for (j, x) in b.iter().enumerate() { b2j.entry(x).or_default().push(j) }
    let longest = |alo: usize, ahi: usize, blo: usize, bhi: usize| {
        let (mut bi, mut bj, mut bs) = (alo, blo, 0);
        let mut j2len: std::collections::HashMap<usize, usize> = Default::default();
        for i in alo..ahi {
            let mut new: std::collections::HashMap<usize, usize> = Default::default();
            for &j in b2j.get(a[i]).map(|v| v.as_slice()).unwrap_or(&[]) {
                if j < blo { continue }
                if j >= bhi { break }
                let k = j.checked_sub(1).and_then(|p| j2len.get(&p)).copied().unwrap_or(0) + 1;
                new.insert(j, k);
                if k > bs { (bi, bj, bs) = (i + 1 - k, j + 1 - k, k) }
            }
            j2len = new;
        }
        while bi > alo && bj > blo && a[bi - 1] == b[bj - 1] { bi -= 1; bj -= 1; bs += 1 }
        while bi + bs < ahi && bj + bs < bhi && a[bi + bs] == b[bj + bs] { bs += 1 }
        (bi, bj, bs)
    };
    let mut queue = vec![(0, a.len(), 0, b.len())];
    let mut blocks = vec![];
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = longest(alo, ahi, blo, bhi);
        if k > 0 {
            blocks.push((i, j, k));
            if alo < i && blo < j { queue.push((alo, i, blo, j)) }
            if i + k < ahi && j + k < bhi { queue.push((i + k, ahi, j + k, bhi)) }
        }
    }
    blocks.sort();
    let (mut i1, mut j1, mut k1) = (0, 0, 0);
    let mut merged = vec![];
    for (i2, j2, k2) in blocks {
        if i1 + k1 == i2 && j1 + k1 == j2 { k1 += k2 } else {
            if k1 > 0 { merged.push((i1, j1, k1)) }
            (i1, j1, k1) = (i2, j2, k2);
        }
    }
    if k1 > 0 { merged.push((i1, j1, k1)) }
    merged.push((a.len(), b.len(), 0));
    let (mut i, mut j, mut out) = (0, 0, vec![]);
    for (ai, bj, size) in merged {
        let tag = if i < ai && j < bj { "replace" } else if i < ai { "delete" } else if j < bj { "insert" } else { "" };
        if !tag.is_empty() { out.push((tag, i, ai, j, bj)) }
        (i, j) = (ai + size, bj + size);
        if size > 0 { out.push(("equal", ai, i, bj, j)) }
    }
    out
}

/// [{kind:"add"|"remove"|"change", oldLine, newLine, old, new}] with 1-based line numbers.
pub fn diff(old: &str, new: &str) -> Vec<Value> {
    let (a, b) = (splitlines(old), splitlines(new));
    let mut out = vec![];
    for (tag, i1, i2, j1, j2) in opcodes(&a, &b) {
        if tag == "replace" && i2 - i1 == j2 - j1 {
            for (i, j) in (i1..i2).zip(j1..j2) { out.push(json!({"kind": "change", "oldLine": i + 1, "newLine": j + 1, "old": a[i], "new": b[j]})) }
            continue;
        }
        if tag == "delete" || tag == "replace" {
            for i in i1..i2 { out.push(json!({"kind": "remove", "oldLine": i + 1, "newLine": null, "old": a[i], "new": null})) }
        }
        if tag == "insert" || tag == "replace" {
            for j in j1..j2 { out.push(json!({"kind": "add", "oldLine": null, "newLine": j + 1, "old": null, "new": b[j]})) }
        }
    }
    out
}

// ---------------------------------------------------------------- validation

/// Quick check of a candidate model: compiles, simulates t = 0..10, dangling species, empty reactions.
/// The val.* tools of the validation crate are not run here.
pub fn validate(antimony: &str) -> Value {
    let t0 = std::time::Instant::now();
    let mut findings: Vec<Value> = vec![];
    let mut limitations: Vec<&str> = vec![];
    let rep = |verdict: &str, summary: String, findings: Vec<Value>, limitations: Vec<&str>| json!({
        "tool": "pathway.validateEdit", "verdict": verdict, "summary": summary, "findings": findings,
        "limitations": limitations, "runtimeSec": (t0.elapsed().as_secs_f64() * 1e4).round() / 1e4});
    let loaded = structure(antimony).and_then(|st| Ok((st, hwacha_engine::load(antimony)?)));
    let (st, mut rr) = match loaded {
        Ok(x) => x,
        Err(e) => {
            findings.push(json!({"severity": "error", "message": format!("does not compile: {}", e.message), "where": null, "evidence": {}}));
            return rep("fail", "The edited model does not compile.".into(), findings, limitations);
        }
    };
    let mut used: HashSet<&str> = HashSet::new();
    for r in &st.reactions {
        used.extend(r.reactants.iter().chain(&r.products).map(|x| x.0.as_str()));
        used.extend(r.modifiers.iter().map(|m| m.as_str()));
    }
    for s in &st.species {
        if !used.contains(s.id.as_str()) && !s.boundary {
            findings.push(json!({"severity": "warning", "message": format!("{} is in no reaction (dangling species)", s.id), "where": format!("species {}", s.id), "evidence": {}}));
        }
    }
    for r in &st.reactions {
        if r.reactants.is_empty() && r.products.is_empty() {
            findings.push(json!({"severity": "warning", "message": format!("{} has no reactants or products", r.id), "where": format!("reaction {}", r.id), "evidence": {}}));
        }
    }
    (rr.start, rr.end, rr.points) = (0.0, 10.0, 51);
    match rr.simulate() {
        Ok(m) => {
            let col = |k: usize| (0..m.nr).map(move |r| m.data[r * m.nc + k]);
            let bad: Vec<&String> = (0..m.nc).filter(|&k| !col(k).all(f64::is_finite)).map(|k| &m.cols[k]).collect();
            if !bad.is_empty() {
                findings.push(json!({"severity": "error", "message": format!("non-finite values (NaN/Inf) in {}", bad.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")), "where": null, "evidence": {"columns": bad}}));
            }
            for k in 1..m.nc {
                let vals: Vec<f64> = col(k).filter(|v| !v.is_nan()).collect();
                let lo = if col(k).any(f64::is_finite) { vals.iter().copied().fold(f64::INFINITY, f64::min) } else { 0.0 };
                let hi = vals.iter().map(|v| v.abs()).fold(f64::NAN, f64::max);
                let scale = if hi > 1.0 { hi } else { 1.0 };
                if lo < -1e-9 * scale {
                    let c = &m.cols[k];
                    findings.push(json!({"severity": "warning", "message": format!("{c} goes negative (min {})", g3(lo)), "where": c, "evidence": {"min": lo}}));
                }
            }
        }
        Err(e) => findings.push(json!({"severity": "error", "message": format!("simulation 0..10 failed: {e}"), "where": null, "evidence": {}})),
    }
    limitations.push("Short simulation only (t = 0..10, 51 points); later failures are not detected.");
    limitations.push("Mass balance is not checked: no offline formula source for annotated species.");
    limitations.push("The val.* tools are not part of this quick check; run them in the Validate tab.");
    let count = |s: &str| findings.iter().filter(|f| f["severity"] == s).count();
    let (errs, warns) = (count("error"), count("warning"));
    if errs > 0 { return rep("fail", format!("{errs} error(s), {warns} warning(s)."), findings, limitations) }
    rep("pass", format!("Compiles and simulates; {warns} warning(s)."), findings, limitations)
}

// ---------------------------------------------------------------- handlers

fn source(ctx: &Ctx, p: &Value) -> Result<String, Error> {
    match p.get("antimony").and_then(|a| a.as_str()).filter(|a| !a.is_empty()) {
        Some(a) => Ok(a.into()),
        None => ctx.source().filter(|s| !s.is_empty()).ok_or_else(|| Error::runtime("No model loaded.")),
    }
}

/// pathway.graph for an Antimony text.
pub fn graph_of(src: &str) -> Result<Value, Error> {
    let sbml = antimony_to_sbml(src)?;
    let mut d = Doc::default();
    let root = d.parse(&sbml).map_err(Error::value)?;
    let st = structure_of(&d, root);
    let p = layout::prepare(&mut d, root, src, &layout_of(src));
    let (mut nodes, mut edges) = (vec![], vec![]);
    for s in &st.species {
        let c = p.centers[&s.id];
        nodes.push(json!({"id": s.id, "kind": if s.boundary { "boundary" } else { "species" }, "label": s.id,
                          "compartment": s.compartment, "annotations": s.annotations, "x": c.x, "y": c.y}));
    }
    for r in &st.reactions {
        let c = p.centers[&r.id];
        nodes.push(json!({"id": r.id, "kind": "reaction", "label": r.id, "compartment": null, "annotations": r.annotations, "x": c.x, "y": c.y}));
        edges.extend(r.reactants.iter().map(|(x, n)| json!({"source": x, "target": r.id, "role": "reactant", "stoich": n})));
        edges.extend(r.products.iter().map(|(x, n)| json!({"source": r.id, "target": x, "role": "product", "stoich": n})));
        edges.extend(r.modifiers.iter().map(|x| json!({"source": x, "target": r.id, "role": "modifier", "stoich": 0})));
    }
    Ok(json!({"nodes": nodes, "edges": edges}))
}

fn graph(ctx: &Ctx, p: &Value) -> Result<Value, Error> { graph_of(&source(ctx, p)?) }

fn edit(ctx: &Ctx, p: &Value) -> Result<Value, Error> {
    let old = source(ctx, p)?;
    let ops = p.get("ops").and_then(|o| o.as_array()).cloned().unwrap_or_default();
    let new = apply_ops(&old, &ops)?;
    Ok(json!({"antimony": new, "diff": diff(&old, &new), "validation": validate(&new)}))
}

fn validate_edit(_: &Ctx, p: &Value) -> Result<Value, Error> {
    let a = p.get("antimony").and_then(|a| a.as_str()).filter(|a| !a.is_empty()).ok_or_else(|| Error::value("antimony is required"))?;
    Ok(validate(a))
}

fn search_annotation(_: &Ctx, p: &Value) -> Result<Value, Error> {
    annotate::search(p.get("query").and_then(|q| q.as_str()).unwrap_or(""), p.get("db").and_then(|q| q.as_str()).unwrap_or("chebi")).map_err(Error::value)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn main_model_end() {
        let end = |t: &str| main_end(&mask(t)).map(|i| t[..i].matches('\n').count());
        assert_eq!(end("function f(x)\n x\nend\nk = 1"), None);
        assert_eq!(end("model m()\n k = 1 // end\nend // end\nfunction f(x)\n x\nend"), Some(2));
        assert_eq!(end("model *a()\nend\nmodel b()\nend"), Some(1));
        assert_eq!(end("model a()\nend\nmodel b() k = 1; end"), Some(2));
    }

    #[test]
    fn units_stay() {
        assert_eq!(with_unit(" 0.1 per_s", "3"), "3 per_s");
        assert_eq!(with_unit("0.1", "3"), "3");
        assert_eq!(with_unit("2 * a", "3"), "3");
        assert_eq!(with_unit("a b", "3"), "3");
    }

    #[test]
    fn python_number_formats() {
        for (v, s) in [(10.0, "10.0"), (0.1, "0.1"), (1e-7, "1e-07"), (1e16, "1e+16"), (-2.5, "-2.5"), (123456.789, "123456.789"), (0.0001, "0.0001"), (1.5e-5, "1.5e-05")] {
            assert_eq!(py(v), s);
        }
        for (v, s) in [(-9.0, "-9"), (-0.000123456, "-0.000123"), (-99.0, "-99"), (-1234.0, "-1.23e+03"), (-1e-5, "-1e-05"), (0.5, "0.5")] {
            assert_eq!(g3(v), s);
        }
        let mut o = String::new();
        dumps(&json!({"b": {"y": 2.0, "x": 1}, "a": "é"}), &mut o);
        assert_eq!(o, r#"{"a":"\u00e9","b":{"x":1,"y":2.0}}"#);
    }
    #[test]
    fn diff_matches_difflib() {
        let d = diff("a\nb\nc\n", "a\nB\nc\nd");
        assert_eq!(d.iter().map(|x| x["kind"].as_str().unwrap()).collect::<Vec<_>>(), ["change", "add"]);
        assert_eq!(splitlines("a\r\nb\rc\n"), ["a", "b", "c"]);
    }
}
