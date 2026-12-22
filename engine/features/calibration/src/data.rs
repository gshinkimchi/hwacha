//! Calibration data ingestion: `calib.parseData` (CSV / TSV / semicolon + decimal comma / JSON / PEtab
//! measurement tables) and `calib.suggestMapping` (column -> model id). Values are never dropped or
//! altered: missing cells become null and are reported in notes. Port of calibration_data.py;
//! XLSX is not read (save the sheet as CSV).
use crate::py_str;
use hwacha_engine::{serde_json::{json, Map, Value}, Ctx, Error};
use regex::Regex;
use std::sync::OnceLock;

const MISSING: [&str; 13] = ["", "na", "n/a", "nan", "null", "none", "-", ".", "#n/a", "#value!", "#div/0!", "?", "missing"];
const TIME_NAMES: [(&str, Option<&str>); 21] = [("time", None), ("t", None), ("times", None), ("timepoint", None), ("time_point", None),
    ("time point", None), ("hours", Some("h")), ("hour", Some("h")), ("hrs", Some("h")), ("hr", Some("h")), ("h", Some("h")),
    ("min", Some("min")), ("mins", Some("min")), ("minutes", Some("min")), ("minute", Some("min")), ("sec", Some("s")),
    ("secs", Some("s")), ("seconds", Some("s")), ("s", Some("s")), ("days", Some("d")), ("day", Some("d"))];
const SD_WORDS: [(&str, &str); 10] = [("sd", "sd"), ("std", "sd"), ("stdev", "sd"), ("stddev", "sd"), ("sigma", "sd"), ("error", "sd"),
    ("err", "sd"), ("se", "se"), ("sem", "se"), ("stderr", "se")];
const LONG_ID: [&str; 8] = ["observableid", "observable", "species", "variable", "analyte", "readout", "measured", "target"];
const LONG_VALUE: [&str; 6] = ["measurement", "value", "measuredvalue", "concentration", "signal", "y"];
const LONG_COND: [&str; 7] = ["simulationconditionid", "conditionid", "condition", "experiment", "experimentid", "dataset", "datasetid"];
const LONG_REP: [&str; 3] = ["replicateid", "replicate", "rep"];
const LONG_SD: [&str; 8] = ["noiseparameters", "sd", "std", "stdev", "sigma", "error", "se", "sem"];

fn is_missing(s: &str) -> bool { MISSING.contains(&s) }
fn time_name(k: &str) -> Option<Option<&'static str>> { TIME_NAMES.iter().find(|(n, _)| *n == k).map(|(_, u)| *u) }
fn sd_word(k: &str) -> Option<&'static str> { SD_WORDS.iter().find(|(n, _)| *n == k).map(|(_, u)| *u) }

macro_rules! re {
    ($s:expr) => {{ static R: OnceLock<Regex> = OnceLock::new(); R.get_or_init(|| Regex::new($s).unwrap()) }};
}

pub fn norm(s: &str) -> String { s.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect() }

/// 'S1 (uM)' -> ('S1', 'uM'); '[S1] (uM)' -> ('S1', 'uM'); '[S1]' -> ('S1', None); 'S1 [nM]' -> ('S1', 'nM').
pub fn split_header(h: &str) -> (String, Option<String>) {
    let mut h = h.trim().to_string();
    let mut unit = None;
    if let Some(m) = re!(r"\A(.*\S)\s*[(\[]\s*([^)\]]*?)\s*[)\]]\z").captures(&h) {
        if !re!(r"\A\[[^\]]+\]\z").is_match(&h) {
            let (base, inner) = (m[1].trim().to_string(), m[2].to_string());
            if sd_word(&norm(&base)).is_none() { unit = (!inner.is_empty()).then_some(inner); h = base; }
        }
    }
    if let Some(b) = re!(r"\A\[\s*([^\]]+?)\s*\]\z").captures(&h) { h = b[1].to_string(); }
    (h, unit)
}

/// 'S1_sd' / 'SD(S1)' / 'S1 sem' / 'sd_S1' -> ('S1', 'sd' | 'se').
pub fn sd_of(base: &str) -> Option<(String, &'static str)> {
    if let Some(m) = re!(r"(?i)\A(sd|se|sem|std|stdev|stddev|stderr|sigma|error|err)\s*[(\[]\s*(.+?)\s*[)\]]\z").captures(base) {
        return Some((split_header(&m[2]).0, sd_word(&m[1].to_lowercase()).unwrap()));
    }
    if let Some(m) = re!(r"(?i)\A(.+?)[\s_.\-]+(sd|se|sem|std|stdev|stddev|stderr|sigma|error|err)\z").captures(base) {
        return Some((split_header(&m[1]).0, sd_word(&m[2].to_lowercase()).unwrap()));
    }
    re!(r"(?i)\A(sd|se|sem|std|stdev|stddev|stderr|sigma)[\s_.\-]+(.+)\z").captures(base).map(|m| (split_header(&m[2]).0, sd_word(&m[1].to_lowercase()).unwrap()))
}

/// 'S1_rep2' / 'S1 replicate 2' / 'S1_r2' -> ('S1', 2). A bare r needs a separator: EGFR1 is a name.
pub fn replicate_of(base: &str) -> Option<(String, i64)> {
    re!(r"(?i)\A(.+?)(?:[\s_.\-]*(?:replicate|rep)|[\s_.\-]+r)[\s_.\-]*(\d+)\z").captures(base).map(|m| (m[1].to_string(), m[2].parse().unwrap_or(0)))
}

fn arbitrary(s: &str) -> bool { re!(r"(?i)(fluor|gfp|rfp|yfp|mcherry|\ba\.?u\.?\b|rfu|relative|fold|expression|normali[sz]ed|intensity|od\d*)").is_match(s) }

#[derive(Clone, Debug, PartialEq)]
enum Cell { Num(f64), Str(String), Missing }

/// A typed data cell: blank or a missing token -> None, 'v' -> (v, None), 'v +/- e' or 'v±e' -> (v, Some(e)).
pub fn cell(s: &str) -> Result<Option<(f64, Option<f64>)>, String> {
    let t = s.trim();
    if is_missing(&t.to_lowercase()) { return Ok(None); }
    let num = |x: &str| x.trim().parse::<f64>().ok().filter(|f| f.is_finite());
    let bad = || format!("not a number: '{t}'");
    match t.split_once("+/-").or_else(|| t.split_once('±')) {
        Some((v, e)) => Ok(Some((num(v).ok_or_else(bad)?, Some(num(e).ok_or_else(bad)?)))),
        None => num(t).map(|v| Some((v, None))).ok_or_else(bad),
    }
}

/// -> (value, used a decimal comma)
fn value_cell(v: &Value, decimal_comma: bool) -> (Cell, bool) {
    let s = match v {
        Value::Null => return (Cell::Missing, false),
        Value::Bool(b) => return (Cell::Num(*b as u8 as f64), false),
        Value::Number(n) => return (Cell::Num(n.as_f64().unwrap()), false),
        Value::String(s) => s.trim().to_string(),
        other => other.to_string(),
    };
    if is_missing(&s.to_lowercase()) { return (Cell::Missing, false); }
    if let Ok(f) = s.parse::<f64>() { return (if f.is_finite() { Cell::Num(f) } else { Cell::Missing }, false); }
    if decimal_comma && re!(r"\A[+-]?\d{1,3}(\.\d{3})*,\d+([eE][+-]?\d+)?\z|\A[+-]?\d+,\d+([eE][+-]?\d+)?\z").is_match(&s) {
        return (Cell::Num(s.replace('.', "").replace(',', ".").parse().unwrap()), true);
    }
    if let Ok(Some((f, Some(_)))) = cell(&s) { return (Cell::Num(f), false); }
    if let (true, Ok(Some((f, Some(_))))) = (decimal_comma, cell(&s.replace(',', "."))) { return (Cell::Num(f), true); }
    (Cell::Str(s), false)
}

fn blank(v: &Value) -> bool { match v { Value::Null => true, Value::String(s) => s.trim().is_empty(), _ => false } }

/// Python str.splitlines
fn splitlines(t: &str) -> Vec<&str> {
    let mut out = vec![];
    let mut st = 0;
    let mut it = t.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        if matches!(c, '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}') {
            out.push(&t[st..i]);
            st = i + c.len_utf8();
            if c == '\r' && it.peek().is_some_and(|(_, n)| *n == '\n') { it.next(); st += 1; }
        }
    }
    if st < t.len() { out.push(&t[st..]); }
    out
}

/// Python csv.reader (excel dialect, non-strict) over '\n'-separated text.
fn csv_rows(body: &str, delim: char) -> Vec<Vec<String>> {
    #[derive(PartialEq)]
    enum S { Rec, Field, InField, Quoted, QuoteInQuoted }
    let (mut rows, mut row, mut f, mut st) = (vec![], vec![], String::new(), S::Rec);
    for c in body.chars() {
        match st {
            S::Rec | S::Field => {
                if c == '\n' { if st == S::Field { row.push(std::mem::take(&mut f)); } rows.push(std::mem::take(&mut row)); st = S::Rec; }
                else if c == '"' { st = S::Quoted; }
                else if c == delim { row.push(std::mem::take(&mut f)); st = S::Field; }
                else { f.push(c); st = S::InField; }
            }
            S::InField => {
                if c == delim { row.push(std::mem::take(&mut f)); st = S::Field; }
                else if c == '\n' { row.push(std::mem::take(&mut f)); rows.push(std::mem::take(&mut row)); st = S::Rec; }
                else { f.push(c); }
            }
            S::Quoted => if c == '"' { st = S::QuoteInQuoted } else { f.push(c) },
            S::QuoteInQuoted => {
                if c == '"' { f.push('"'); st = S::Quoted; }
                else if c == delim { row.push(std::mem::take(&mut f)); st = S::Field; }
                else if c == '\n' { row.push(std::mem::take(&mut f)); rows.push(std::mem::take(&mut row)); st = S::Rec; }
                else { f.push(c); st = S::InField; }
            }
        }
    }
    if st != S::Rec { row.push(f); rows.push(row); }
    rows
}

fn read_delimited(text: &str, fmt: Option<&str>, notes: &mut Vec<String>) -> (Vec<Vec<Value>>, bool) {
    let lines = splitlines(text);
    let nc = lines.iter().filter(|l| l.trim_start().starts_with('#')).count();
    if nc > 0 { notes.push(format!("Skipped {nc} comment line(s) starting with '#'.")); }
    let body = lines.iter().filter(|l| !l.trim_start().starts_with('#')).copied().collect::<Vec<_>>().join("\n");
    // Excel's first line `sep=;` names the delimiter; it is not a row
    let sep = re!(r#"(?i)\A\s*"?sep=([;,\t])"?[^\n]*(?:\n|\z)"#).captures(&body).map(|m| (m[1].chars().next().unwrap(), m[0].len()));
    let body = &body[sep.map_or(0, |s| s.1)..];
    // the delimiter is in every line, a decimal comma only in some: count lines, not characters, and skip quoted text
    let sample: Vec<String> = splitlines(body).into_iter().filter(|l| !l.trim().is_empty()).take(20)
        .map(|l| l.split('"').step_by(2).collect()).collect();
    let lines_with = |d: char| sample.iter().filter(|l| l.contains(d)).count();
    let delim = match sep {
        Some((d, _)) => d,
        None if fmt == Some("tsv") && lines_with('\t') > 0 => '\t',
        None => ['\t', ';'].into_iter().filter(|&d| lines_with(d) > 0 && lines_with(d) >= lines_with(',')).max_by_key(|&d| (lines_with(d), d == '\t')).unwrap_or(','),
    };
    notes.push(format!("Delimiter: {}.", match delim { '\t' => "tab", ';' => "semicolon", _ => "comma" }));
    let mut rows = csv_rows(body, delim);
    // `# time,S1` above numbers (numpy.savetxt): the last comment names the columns
    let number = |c: &String| c.replace(',', ".").trim().parse::<f64>().is_ok();
    if let Some(first) = rows.iter().find(|r| r.iter().any(|c| !c.trim().is_empty())).filter(|r| r.len() > 1 && r.iter().all(number)) {
        let above = lines.iter().take_while(|l| l.trim().is_empty() || l.trim_start().starts_with('#')).filter(|l| !l.trim().is_empty()).last();
        let names = above.and_then(|l| csv_rows(l.trim_start().trim_start_matches('#').trim(), delim).into_iter().next());
        if let Some(names) = names.filter(|n| n.len() == first.len() && !n.iter().any(number)) {
            notes.push("Column names read from the comment line above the data.".into());
            rows.insert(0, names);
        }
    }
    (rows.into_iter().map(|r| r.into_iter().map(Value::String).collect()).collect(), delim != ',')
}

fn read_json(text: &str, notes: &mut Vec<String>) -> Result<Vec<Vec<Value>>, Error> {
    let mut d: Value = hwacha_engine::serde_json::from_str(text)?;
    if let (Some(c), Some(r)) = (d.get("columns").and_then(Value::as_array), d.get("rows").and_then(Value::as_array)) {
        let rows = r.iter().map(|r| match r { Value::Array(a) => a.clone(), Value::Object(o) => c.iter().map(|k| k.as_str().and_then(|k| o.get(k)).cloned().unwrap_or(Value::Null)).collect(), _ => vec![r.clone()] });
        return Ok(std::iter::once(c.clone()).chain(rows).collect());
    }
    if d.is_object() {
        if let Some(k) = ["data", "records", "measurements"].into_iter().find(|k| d[*k].is_array()) { d = d[k].take(); }
    }
    if let Value::Array(list) = &d {
        if !list.iter().all(Value::is_object) { return Err(Error::value("JSON array must contain objects (records).")); }
        let mut cols: Vec<String> = vec![];
        for r in list { for k in r.as_object().unwrap().keys() { if !cols.contains(k) { cols.push(k.clone()); } } }
        notes.push("JSON records format.".into());
        return Ok(std::iter::once(cols.iter().map(|c| json!(c)).collect())
            .chain(list.iter().map(|r| cols.iter().map(|c| r.get(c).cloned().unwrap_or(Value::Null)).collect())).collect());
    }
    if let Some(o) = d.as_object().filter(|o| !o.is_empty() && o.values().all(Value::is_array)) {
        let n = o.values().map(|v| v.as_array().unwrap().len()).max().unwrap();
        if o.values().any(|v| v.as_array().unwrap().len() != n) { notes.push(format!("JSON columns have unequal lengths; short columns padded with null (to {n} rows).")); }
        notes.push("JSON columns format.".into());
        return Ok(std::iter::once(o.keys().map(|k| json!(k)).collect())
            .chain((0..n).map(|i| o.values().map(|v| v.get(i).cloned().unwrap_or(Value::Null)).collect())).collect());
    }
    Err(Error::value("Unrecognised JSON layout: expected records [{...}], columns {col:[...]}, or {columns, rows}."))
}

/// First column (in `wanted` order) whose normalized base name is wanted; later duplicates win.
fn pick(cols: &[String], wanted: &[&str]) -> Option<String> {
    let mut m: Vec<(String, &String)> = vec![];
    for c in cols {
        let k = norm(&split_header(c).0);
        match m.iter_mut().find(|(x, _)| *x == k) { Some(e) => e.1 = c, None => m.push((k, c)) }
    }
    wanted.iter().find_map(|w| m.iter().find(|(k, _)| k == w).map(|(_, c)| (*c).clone()))
}

fn cell_json(c: &Cell) -> Value { match c { Cell::Num(f) => json!(f), Cell::Str(s) => json!(s), Cell::Missing => Value::Null } }

pub fn parse_data(_: &Ctx, payload: &Value) -> Result<Value, Error> {
    let mut notes: Vec<String> = vec![];
    let mut fmt = payload["format"].as_str().map(str::to_lowercase).filter(|s| !s.is_empty());
    let fname = payload["filename"].as_str().unwrap_or("").to_lowercase();
    if fmt.is_none() {
        let ext = fname.rsplit_once('.').map_or("", |p| p.1);
        fmt = match ext { "csv" => Some("csv"), "tsv" | "tab" => Some("tsv"), "json" => Some("json"), "xlsx" | "xlsm" => Some("xlsx"), _ => None }.map(String::from);
    }
    if matches!(fmt.as_deref(), Some("xls" | "xlsx")) || fname.ends_with(".xls") {
        return Err(Error::value("Spreadsheet files are not read; save the sheet as CSV (or TSV) and import that."));
    }
    let text = payload["text"].as_str().ok_or_else(|| Error::value("payload needs text."))?;
    let text = text.trim_start_matches('\u{feff}');
    if fmt.is_none() && matches!(text.trim_start().chars().next(), Some('[' | '{')) { fmt = Some("json".into()); }
    let (grid, decimal_comma) = if fmt.as_deref() == Some("json") { (read_json(text, &mut notes)?, false) } else { read_delimited(text, fmt.as_deref(), &mut notes) };

    let n0 = grid.len();
    let grid: Vec<Vec<Value>> = grid.into_iter().filter(|r| r.iter().any(|c| !blank(c))).collect();
    if grid.len() < n0 { notes.push(format!("Ignored {} completely empty row(s).", n0 - grid.len())); }
    if grid.is_empty() {
        notes.push("No data found.".into());
        return Ok(json!({"columns": [], "rows": [], "cells": [], "errors": [], "layout": "wide", "timeColumn": null, "notes": notes, "columnInfo": [], "sheets": null}));
    }
    let width = grid.iter().map(Vec::len).max().unwrap();
    let grid: Vec<Vec<Value>> = grid.into_iter().map(|mut r| { r.resize(width, Value::Null); r }).collect();
    let header_numeric = grid[0].iter().filter(|h| !blank(h) && !matches!(h, Value::String(s) if s.trim().is_empty()))
        .all(|h| matches!(value_cell(h, decimal_comma).0, Cell::Num(_)));
    let (header, body): (Vec<Value>, &[Vec<Value>]) = if header_numeric {
        notes.push("First row is numeric, so the file has no header; columns named col1..colN.".into());
        ((1..=width).map(|i| json!(format!("col{i}"))).collect(), &grid[..])
    } else { (grid[0].clone(), &grid[1..]) };
    let mut columns: Vec<String> = vec![];
    let mut seen: Vec<(String, usize)> = vec![];
    for (i, h) in header.iter().enumerate() {
        let s = if h.is_null() { String::new() } else { py_str(h).trim().to_string() };
        let mut h = if s.is_empty() { format!("col{}", i + 1) } else { s };
        if let Some(e) = seen.iter_mut().find(|(k, _)| *k == h) {
            e.1 += 1;
            let new = format!("{h}.{}", e.1);
            notes.push(format!("Duplicate column '{h}' renamed '{new}' (treated as a replicate)."));
            h = new;
        } else { seen.push((h.clone(), 1)); }
        columns.push(h);
    }
    let (mut missing, mut comma_used) = (vec![0usize; width], false);
    let rows: Vec<Vec<Cell>> = body.iter().map(|r| r.iter().enumerate().map(|(j, v)| {
        let (c, dc) = value_cell(v, decimal_comma);
        if c == Cell::Missing { missing[j] += 1; }
        comma_used |= dc;
        c
    }).collect()).collect();
    if comma_used { notes.push("Decimal commas (e.g. 1,5) read as decimal points.".into()); }
    for (j, n) in missing.iter().enumerate() { if *n > 0 { notes.push(format!("Column '{}': {n} missing value(s) kept as null.", columns[j])); } }
    let numeric: Vec<bool> = (0..width).map(|j| rows.iter().all(|r| !matches!(r[j], Cell::Str(_))) && rows.iter().any(|r| r[j] != Cell::Missing)).collect();
    let mut info: Vec<Map<String, Value>> = columns.iter().enumerate().map(|(j, c)| {
        let (base, unit) = split_header(c);
        let mut m = Map::new();
        for (k, v) in [("name", json!(c)), ("base", json!(base)), ("unit", json!(unit)), ("role", json!(if numeric[j] { "measurement" } else { "label" })),
                       ("numeric", json!(numeric[j])), ("missing", json!(missing[j]))] { m.insert(k.into(), v); }
        m
    }).collect();
    let s = |m: &Map<String, Value>, k: &str| m[k].as_str().unwrap_or("").to_string();

    // time column
    let mut time_col = None;
    // `s` and `h` are units but also species names: the time only when no other column is
    let unit_name = |ci: &Map<String, Value>| matches!(s(ci, "base").trim().to_lowercase().as_str(), "s" | "h");
    let (named, units): (Vec<_>, Vec<_>) = info.iter_mut().partition(|ci| !unit_name(ci));
    for ci in named.into_iter().chain(units) {
        let key = s(ci, "base").trim().to_lowercase();
        if time_name(&key).is_some() || key.starts_with("time") {
            time_col = Some(s(ci, "name"));
            ci["role"] = json!("time");
            if ci["unit"].is_null() { ci["unit"] = json!(time_name(&key).flatten()); }
            break;
        }
    }
    if time_col.is_none() && numeric[0] {
        let vals: Vec<f64> = rows.iter().filter_map(|r| if let Cell::Num(f) = r[0] { Some(f) } else { None }).collect();
        if vals.len() > 1 && vals.windows(2).all(|w| w[0] <= w[1]) {
            time_col = Some(columns[0].clone());
            info[0]["role"] = json!("time");
            notes.push(format!("Heuristic: no column named time; using '{}' because it is first and non-decreasing.", columns[0]));
        }
    }
    if time_col.is_none() { notes.push("No time column found (steady-state or dose-response data?).".into()); }

    // long vs wide
    let idx = |c: &str| columns.iter().position(|x| x == c).unwrap();
    let (id_col, val_col) = (pick(&columns, &LONG_ID), pick(&columns, &LONG_VALUE));
    let petab = pick(&columns, &["observableid"]).is_some() && pick(&columns, &["measurement"]).is_some();
    let mut long = Value::Null;
    match (&id_col, &val_col) {
        (Some(ic), Some(vc)) if !numeric[idx(ic)] && numeric[idx(vc)] => {
            let (cond, rep) = (pick(&columns, &LONG_COND), pick(&columns, &LONG_REP));
            let sd = columns.iter().find(|c| LONG_SD.contains(&norm(&split_header(c).0).as_str()) && *c != ic && *c != vc).cloned();
            let mut observables: Vec<Value> = vec![];
            for r in &rows { let v = cell_json(&r[idx(ic)]); if !v.is_null() && !observables.contains(&v) { observables.push(v); } }
            long = json!({"observableColumn": ic, "valueColumn": vc, "conditionColumn": cond, "replicateColumn": rep, "sdColumn": sd,
                          "observables": observables, "petab": petab});
            let roles = [(Some(ic.clone()), "observableId"), (Some(vc.clone()), "measurement"), (cond, "condition"), (rep, "replicate"), (sd.clone(), "sd")];
            for ci in info.iter_mut() {
                let name = s(ci, "name");
                let role = roles.iter().rev().find(|(c, _)| c.as_deref() == Some(name.as_str())).map(|r| r.1);
                if let (Some(r), false) = (role, s(ci, "role") == "time") { ci["role"] = json!(r); }
                else if role.is_none() && s(ci, "role") == "label" { ci["role"] = json!(if LONG_COND.contains(&norm(&s(ci, "base")).as_str()) { "condition" } else { "label" }); }
            }
            if petab {
                notes.push("PEtab measurement table detected (observableId, simulationConditionId, time, measurement).".into());
                if let Some(sd) = &sd { if rows.iter().any(|r| matches!(r[idx(sd)], Cell::Str(_))) { notes.push("Some noiseParameters are symbolic (parameter ids); they are not numeric SDs.".into()); } }
            }
            notes.push(format!("Long layout: {} observable(s) in '{ic}', values in '{vc}'.", observables.len()));
        }
        _ => {
            let bases: Vec<String> = info.iter().filter(|ci| s(ci, "role") == "measurement").map(|ci| s(ci, "base")).collect();
            for ci in info.iter_mut() {
                if s(ci, "role") != "measurement" { continue; }
                let base = s(ci, "base");
                if let Some((of, kind)) = sd_of(&base) {
                    if bases.contains(&of) || sd_word(&base.to_lowercase()).is_none() {
                        ci["role"] = json!(if kind == "se" { "se" } else { "sd" });
                        ci.insert("of".into(), json!(of));
                        ci.insert("kind".into(), json!(kind));
                        if !bases.contains(&of) { notes.push(format!("'{}' looks like an error column but no '{of}' column exists.", s(ci, "name"))); }
                        continue;
                    }
                }
                let name = s(ci, "name");
                let dup = re!(r"\A(.+)\.(\d+)\z").captures(&name).and_then(|m| columns.contains(&m[1].to_string()).then(|| (m[1].to_string(), m[2].parse().unwrap_or(0))));
                if let Some((b, r)) = replicate_of(&base).or(dup) {
                    ci["base"] = json!(split_header(&b).0);
                    ci.insert("replicate".into(), json!(r));
                }
            }
            let mut reps: Vec<String> = info.iter().filter(|ci| ci.contains_key("replicate")).map(|ci| s(ci, "base")).collect();
            reps.sort();
            reps.dedup();
            if !reps.is_empty() { notes.push(format!("Replicate columns detected for: {}.", reps.join(", "))); }
            let errs: Vec<String> = info.iter().filter(|ci| ["sd", "se"].contains(&s(ci, "role").as_str())).map(|ci| s(ci, "name")).collect();
            if !errs.is_empty() { notes.push(format!("Error columns: {}.", errs.join(", "))); }
        }
    }
    for ci in &info {
        if ["measurement", "observableId"].contains(&s(ci, "role").as_str()) && arbitrary(&s(ci, "name")) {
            notes.push(format!("'{}' looks like arbitrary units (fluorescence/relative); map it through an observable with scale/offset, not directly to a concentration.", s(ci, "name")));
        }
    }
    // raw text of every body cell, and each unreadable cell in a column that also holds numbers
    let cells: Vec<Vec<String>> = body.iter().map(|r| r.iter().map(|v| match v { Value::Null => String::new(), Value::String(s) if decimal_comma && matches!(cell(&s.replace(',', ".")), Ok(Some((_, Some(_))))) => s.replace(',', "."), // `10,5 ± 0,3`: its reader keeps the error
        Value::String(s) => s.clone(), o => py_str(o) }).collect()).collect();
    let mut errors: Vec<Value> = vec![];
    let has_num: Vec<bool> = (0..width).map(|j| rows.iter().any(|r| matches!(r[j], Cell::Num(_)))).collect();
    for (i, r) in rows.iter().enumerate() {
        for (j, c) in r.iter().enumerate() {
            if let (Cell::Str(_), true) = (c, has_num[j]) {
                if let Err(m) = cell(&cells[i][j]) { errors.push(json!({"row": i, "column": columns[j], "message": m})); }
            }
        }
    }
    // rows carry numbers or null (ParsedData contract); text cells were only needed for the analysis above
    for (j, c) in columns.iter().enumerate() {
        let bad: Vec<&String> = rows.iter().filter_map(|r| if let Cell::Str(x) = &r[j] { Some(x) } else { None }).collect();
        if let Some(b) = bad.first() { notes.push(format!("Column '{c}': {} non-numeric value(s) (e.g. \"{b}\") treated as missing.", bad.len())); }
    }
    let rows: Vec<Vec<Value>> = rows.iter().map(|r| r.iter().map(|c| if let Cell::Num(f) = c { json!(f) } else { Value::Null }).collect()).collect();
    Ok(json!({"columns": columns, "rows": rows, "cells": cells, "errors": errors, "layout": if long.is_null() { "wide" } else { "long" }, "timeColumn": time_col,
              "notes": notes, "columnInfo": info, "long": long, "sheets": null}))
}

// ---------------------------------------------------------------- mapping

/// difflib.SequenceMatcher(None, a, b).ratio() (no junk; autojunk only matters from 200 chars).
pub fn ratio(a: &str, b: &str) -> f64 {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len() + b.len() == 0 { return 1.0; }
    fn longest(a: &[char], b: &[char], alo: usize, ahi: usize, blo: usize, bhi: usize) -> (usize, usize, usize) {
        let (mut bi, mut bj, mut bs) = (alo, blo, 0);
        let mut j2len = std::collections::HashMap::new();
        for i in alo..ahi {
            let mut nj = std::collections::HashMap::new();
            for j in blo..bhi {
                if b[j] != a[i] { continue; }
                let k = j2len.get(&(j.wrapping_sub(1))).copied().unwrap_or(0) + 1;
                nj.insert(j, k);
                if k > bs { (bi, bj, bs) = (i + 1 - k, j + 1 - k, k); }
            }
            j2len = nj;
        }
        (bi, bj, bs)
    }
    let mut queue = vec![(0, a.len(), 0, b.len())];
    let mut matched = 0;
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = longest(&a, &b, alo, ahi, blo, bhi);
        if k > 0 {
            matched += k;
            if alo < i && blo < j { queue.push((alo, i, blo, j)); }
            if i + k < ahi && j + k < bhi { queue.push((i + k, ahi, j + k, bhi)); }
        }
    }
    2.0 * matched as f64 / (a.len() + b.len()) as f64
}

/// model id -> kind; later kinds win (an assignment-rule id is also a global parameter), first position kept.
pub fn model_targets(rr: &hwacha_engine::RoadRunner) -> Vec<(String, &'static str)> {
    let mut out: Vec<(String, &'static str)> = vec![];
    for (kind, ids) in [("floating", rr.floating_ids()), ("boundary", rr.boundary_ids()), ("reaction", rr.reaction_ids()),
                        ("parameter", rr.global_parameter_ids()), ("assignment", hwacha_engine::assignment_rule_ids(rr))] {
        for i in ids { match out.iter_mut().find(|(k, _)| *k == i) { Some(e) => e.1 = kind, None => out.push((i, kind)) } }
    }
    out
}

pub fn map_one(col: &str, targets: &[(String, &'static str)], role: Option<&str>) -> Value {
    let kind = |t: &str| targets.iter().find(|(k, _)| k == t).map(|(_, v)| *v);
    let (sh, _) = split_header(col);
    let key = sh.trim().to_lowercase();
    if role == Some("time") || (role.is_none() && time_name(&key).is_some() && key != "s" && key != "h" && kind(&sh).is_none()) {
        return json!({"column": col, "target": "time", "confidence": 1.0, "reason": "time column"});
    }
    let mut base = sh.clone();
    let mut suffix = String::new();
    if let Some((b, k)) = if matches!(role, None | Some("sd" | "se")) { sd_of(&base) } else { None } {
        base = b;
        suffix = format!(" ({} column)", if k == "se" { "standard error" } else { "standard deviation" });
    }
    if let Some((b, r)) = replicate_of(&base).filter(|_| kind(&base).is_none()) { base = split_header(&b).0; suffix += &format!(" (replicate {r})"); }
    let arb = if arbitrary(col) { " Looks like arbitrary units: define an observable with scale/offset." } else { "" };
    let hit = |t: &str, conf: f64, why: &str| {
        let c: f64 = format!("{:.3}", conf * if arb.is_empty() { 1.0 } else { 0.6 }).parse().unwrap();
        json!({"column": col, "target": t, "targetKind": kind(t), "confidence": c, "reason": format!("{why}{suffix}{arb}")})
    };
    let none = |why: String| json!({"column": col, "target": null, "confidence": 0.0, "reason": why});
    if kind(col).is_some() { return hit(col, 1.0, "exact id match"); }
    if kind(&base).is_some() { return hit(&base, 0.95, "exact id after stripping units/brackets"); }
    let ci: Vec<&String> = targets.iter().map(|t| &t.0).filter(|t| t.to_lowercase() == base.to_lowercase()).collect();
    if ci.len() == 1 { return hit(ci[0], 0.85, "case-insensitive id match"); }
    let nb = norm(&base);
    let nm: Vec<&String> = if nb.is_empty() { vec![] } else { targets.iter().map(|t| &t.0).filter(|t| norm(t) == nb).collect() };
    if ci.len() > 1 || nm.len() > 1 {
        let c = if ci.len() > 1 { &ci } else { &nm };
        return none(format!("ambiguous: candidates {}", c.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")));
    }
    if nm.len() == 1 { return hit(nm[0], 0.75, "match ignoring case and punctuation"); }
    let mut scored: Vec<(f64, &String)> = targets.iter().map(|t| &t.0).filter(|t| !norm(t).is_empty()).map(|t| (ratio(&nb, &norm(t)), t)).collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(a.1)));
    scored.retain(|s| s.0 >= 0.7);
    if scored.is_empty() { return none(format!("no model id resembles this column{suffix}")); }
    if scored.len() > 1 && scored[0].0 - scored[1].0 < 0.05 {
        return none(format!("ambiguous fuzzy match: candidates {}", scored.iter().take(4).map(|s| s.1.as_str()).collect::<Vec<_>>().join(", ")));
    }
    let (sc, t) = scored[0];
    hit(t, 0.7 * sc, &format!("heuristic fuzzy match (similarity {sc:.2})"))
}

pub fn suggest_mapping(ctx: &Ctx, payload: &Value) -> Result<Value, Error> {
    let cols = payload["columns"].as_array().cloned().unwrap_or_default();
    let targets = match ctx.with_model(|rr| Ok(model_targets(rr))) {
        Ok(t) => t,
        Err(e) => return Ok(json!({"mappings": cols.iter().map(|c| json!({"column": c.get("name").unwrap_or(c), "target": null, "confidence": 0.0, "reason": format!("no model: {}", e.message)})).collect::<Vec<_>>()})),
    };
    Ok(json!({"mappings": cols.iter().map(|c| match c {
        Value::Object(o) => {
            let role = o.get("role").and_then(Value::as_str);
            let name = o.get("name").map(py_str).unwrap_or_default();
            if let Some(r @ ("label" | "condition" | "replicate")) = role {
                json!({"column": name, "target": null, "confidence": 0.0, "reason": format!("{r} column, not a model quantity")})
            } else { map_one(&name, &targets, role.filter(|r| ["time", "sd", "se"].contains(r))) }
        }
        other => map_one(&py_str(other), &targets, None),
    }).collect::<Vec<_>>()}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn difflib_ratio() {
        assert_eq!(ratio("abcd", "bcde"), 0.75);
        assert!((ratio("xo", "x0") - 0.5).abs() < 1e-12);
        assert_eq!(ratio("ap", "atp"), 0.8);
    }
    #[test]
    fn csv_quotes() {
        assert_eq!(csv_rows("a,\"b,c\",\"d\"\"e\"\n\n1,2", ','), vec![vec!["a", "b,c", "d\"e"], vec![], vec!["1", "2"]]);
    }
}
