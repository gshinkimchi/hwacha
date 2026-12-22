//! Antimony text helpers shared by the tools that edit the model's source.

/// Same-length copy with comments blanked and string contents as "___", so regexes only see code.
pub fn mask(text: &str) -> String {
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
pub fn main_end(masked: &str) -> Option<usize> {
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
pub fn with_unit(old: &str, new: &str) -> String {
    match old.trim().split_once([' ', '\t']) {
        Some((n, unit)) if n.parse::<f64>().is_ok() && unit.trim().chars().all(|c| c.is_alphanumeric() || c == '_') => format!("{new} {}", unit.trim()),
        _ => new.to_string(),
    }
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
}
