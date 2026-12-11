//! Guard against new hardcoded person-facing English in the Rust modules that word text for
//! people. Reports string literals outside `#[cfg(test)]` items that are at least 8 characters
//! long and either start with an uppercase letter and contain a space, or start with a
//! `{placeholder}` followed by lowercase words ("{name} is running").
//!
//! Exempt: a literal on a line that ends with `// i18n-ignore`; the literals of the one
//! statement, match arm or field that follows a line holding only that comment (it ends at a
//! `;` or `,` at its own depth, or where its enclosing bracket closes); and the arguments of
//! `log::` / `tracing::` macros. Say why after the marker.

use std::path::Path;

/// The modules that word text for people (Task 6 and Task 7 of the i18n plan).
const FILES: &[&str] = &[
    "tray", "toast", "copy", "task_copy", "task_outcome", "handback", "kernel_ui", "signin_gate", "shell", "lib",
    "task_runner", "app_update", "updater", "schedule", "approvals", "commands", "tasks", "settings", "projects",
    "unavailable", "account", "browsers", "chat", "downloads", "live", "secrets", "core_api", "real_core",
];

const MARKER: &str = "i18n-ignore";

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Str(String),
    Ident(String),
    Punct(char),
}

struct Lexed {
    toks: Vec<(Tok, usize)>,
    /// Lines (1-based) holding a `// i18n-ignore` comment, and whether the comment is alone on its line.
    marked: Vec<(usize, bool)>,
}

fn lex(src: &str) -> Lexed {
    let c: Vec<char> = src.chars().collect();
    let mut toks = Vec::new();
    let mut marked = Vec::new();
    let mut i = 0;
    let mut line = 1;
    while i < c.len() {
        let ch = c[i];
        if ch == '\n' {
            line += 1;
            i += 1;
        } else if ch.is_whitespace() {
            i += 1;
        } else if ch == '/' && c.get(i + 1) == Some(&'/') {
            let start = i;
            let alone = c[..start].iter().rev().take_while(|ch| **ch != '\n').all(|ch| ch.is_whitespace());
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
            let text: String = c[start..i].iter().collect();
            if text.contains(MARKER) {
                marked.push((line, alone));
            }
        } else if ch == '/' && c.get(i + 1) == Some(&'*') {
            i += 2;
            while i < c.len() && !(c[i] == '*' && c.get(i + 1) == Some(&'/')) {
                if c[i] == '\n' {
                    line += 1;
                }
                i += 1;
            }
            i += 2;
        } else if ch == '"' || ((ch == 'r' || ch == 'b') && starts_raw_or_byte(&c, i)) {
            let start_line = line;
            let (text, end, lines) = read_string(&c, i);
            line += lines;
            i = end;
            toks.push((Tok::Str(text), start_line));
        } else if ch == '\'' {
            // char literal or lifetime
            if c.get(i + 1) == Some(&'\\') {
                i += 2;
                while i < c.len() && c[i] != '\'' {
                    i += 1;
                }
                i += 1;
            } else if c.get(i + 2) == Some(&'\'') {
                i += 3;
            } else {
                i += 1;
            }
        } else if ch.is_alphanumeric() || ch == '_' {
            let start = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                i += 1;
            }
            toks.push((Tok::Ident(c[start..i].iter().collect()), line));
        } else {
            toks.push((Tok::Punct(ch), line));
            i += 1;
        }
    }
    Lexed { toks, marked }
}

/// `r"`, `r#"`, `b"`, `br"`, `br#"` at `i`, not part of a longer identifier.
fn starts_raw_or_byte(c: &[char], i: usize) -> bool {
    if i > 0 && (c[i - 1].is_alphanumeric() || c[i - 1] == '_') {
        return false;
    }
    let mut j = i;
    if c[j] == 'b' {
        j += 1;
    }
    if c.get(j) == Some(&'r') {
        j += 1;
        while c.get(j) == Some(&'#') {
            j += 1;
        }
    }
    j > i && c.get(j) == Some(&'"')
}

/// Reads the string literal at `i`; returns its content, the index after it and the newlines in it.
fn read_string(c: &[char], mut i: usize) -> (String, usize, usize) {
    let mut raw = false;
    let mut hashes = 0;
    if c[i] == 'b' {
        i += 1;
    }
    if c[i] == 'r' {
        raw = true;
        i += 1;
        while c[i] == '#' {
            hashes += 1;
            i += 1;
        }
    }
    i += 1; // opening quote
    let mut out = String::new();
    let mut lines = 0;
    while i < c.len() {
        let ch = c[i];
        if ch == '\n' {
            lines += 1;
        }
        if !raw && ch == '\\' {
            if let Some(&n) = c.get(i + 1) {
                if n == '\n' {
                    lines += 1;
                }
                out.push(match n {
                    'n' => '\n',
                    't' => '\t',
                    other => other,
                });
            }
            i += 2;
            continue;
        }
        if ch == '"' && (0..hashes).all(|k| c.get(i + 1 + k) == Some(&'#')) {
            return (out, i + 1 + hashes, lines);
        }
        out.push(ch);
        i += 1;
    }
    (out, i, lines)
}

/// Index after the item that starts at `i`: through the matching `}` of its first brace block,
/// or through `;` if that comes first.
fn skip_item(toks: &[(Tok, usize)], mut i: usize) -> usize {
    let mut depth = 0usize;
    while i < toks.len() {
        match toks[i].0 {
            Tok::Punct('{') => depth += 1,
            Tok::Punct('}') => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            Tok::Punct(';') if depth == 0 => return i + 1,
            _ => {}
        }
        i += 1;
    }
    i
}

fn matches(toks: &[(Tok, usize)], i: usize, pat: &[Tok]) -> bool {
    pat.iter().enumerate().all(|(k, p)| toks.get(i + k).map(|t| &t.0) == Some(p))
}

/// Index after the parenthesised arguments of the macro call whose `!` is at `i`.
fn skip_macro(toks: &[(Tok, usize)], i: usize) -> usize {
    let mut j = i + 1;
    let (open, close) = match toks.get(j).map(|t| &t.0) {
        Some(Tok::Punct('(')) => ('(', ')'),
        Some(Tok::Punct('[')) => ('[', ']'),
        Some(Tok::Punct('{')) => ('{', '}'),
        _ => return j,
    };
    let mut depth = 0usize;
    while j < toks.len() {
        if toks[j].0 == Tok::Punct(open) {
            depth += 1;
        } else if toks[j].0 == Tok::Punct(close) {
            depth -= 1;
            if depth == 0 {
                return j + 1;
            }
        }
        j += 1;
    }
    j
}

fn person_like(s: &str) -> bool {
    if s.chars().count() < 8 || !s.contains(' ') {
        return false;
    }
    if s.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
        return true;
    }
    // "{name} is running": a placeholder, then a lowercase word
    let Some(rest) = s.strip_prefix('{') else { return false };
    let Some(close) = rest.find('}') else { return false };
    let ident = &rest[..close];
    let after = &rest[close + 1..];
    !ident.is_empty()
        && ident.chars().all(|c| c.is_alphanumeric() || c == '_')
        && after.strip_prefix(' ').is_some_and(|w| w.chars().next().is_some_and(|c| c.is_ascii_lowercase()))
}

/// Index of the last token of the statement, arm or field that starts at `start`: before a `;`
/// or `,` at its own depth, or before the bracket that closes around it.
fn statement_end(toks: &[(Tok, usize)], start: usize) -> usize {
    let mut depth = 0i32;
    for (k, (t, _)) in toks.iter().enumerate().skip(start) {
        match t {
            Tok::Punct('(' | '[' | '{') => depth += 1,
            Tok::Punct(')' | ']' | '}') => {
                depth -= 1;
                if depth < 0 {
                    return k.saturating_sub(1);
                }
            }
            Tok::Punct(';' | ',') if depth == 0 => return k,
            _ => {}
        }
    }
    toks.len()
}

/// The reported literals of one file as (line, text).
fn scan(src: &str) -> Vec<(usize, String)> {
    let Lexed { toks, marked } = lex(src);
    let cfg_test: Vec<Tok> = ["#", "[", "cfg", "(", "test", ")", "]"]
        .iter()
        .map(|s| if s.len() == 1 && !s.chars().all(char::is_alphanumeric) { Tok::Punct(s.chars().next().unwrap()) } else { Tok::Ident(s.to_string()) })
        .collect();
    // token ranges covered by a marker alone on its line: the next statement, arm or field
    let mut covered: Vec<(usize, usize)> = Vec::new();
    for (l, alone) in &marked {
        if !*alone {
            continue;
        }
        if let Some(start) = toks.iter().position(|(_, tl)| tl > l) {
            covered.push((start, statement_end(&toks, start)));
        }
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        if matches(&toks, i, &cfg_test) {
            i = skip_item(&toks, i + cfg_test.len());
            continue;
        }
        if let Tok::Ident(w) = &toks[i].0 {
            if (w == "log" || w == "tracing") && matches(&toks, i + 1, &[Tok::Punct(':'), Tok::Punct(':')]) {
                if let (Some(Tok::Ident(_)), Some(Tok::Punct('!'))) = (toks.get(i + 3).map(|t| &t.0), toks.get(i + 4).map(|t| &t.0)) {
                    i = skip_macro(&toks, i + 4);
                    continue;
                }
            }
        }
        if let (Tok::Str(s), line) = &toks[i] {
            let exempt = marked.iter().any(|(l, alone)| !alone && l == line) || covered.iter().any(|(a, b)| (*a..=*b).contains(&i));
            if !exempt && person_like(s) {
                out.push((*line, s.clone()));
            }
        }
        i += 1;
    }
    out
}

#[test]
fn no_hardcoded_person_facing_text() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut reports = Vec::new();
    for f in FILES {
        let path = dir.join(format!("{f}.rs"));
        let src = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        for (line, s) in scan(&src) {
            reports.push(format!("src/{f}.rs:{line}: {s:?}"));
        }
    }
    assert!(
        reports.is_empty(),
        "{} hardcoded string(s); move them to locales/en.json or mark agent-facing ones with `// {MARKER}: <reason>`:\n{}",
        reports.len(),
        reports.join("\n")
    );
}

#[test]
fn scanner_rules() {
    let src = r##"
const A: &str = "Something went wrong";
const B: &str = "lowercase words here";
const C: &str = "Short x";
// i18n-ignore: agent-facing
const D: &str =
    "Told to the agent";
const E: &str = "Also exempt here"; // i18n-ignore: id
fn f() { log::warn!("Logged for the developer {}", 1); let c = '"'; let r = r#"Raw "string" here"#; }
#[cfg(test)]
mod tests { const T: &str = "Inside a test module"; fn g() { let x = "{"; } }
const Z: &str = "After the tests block";
fn get(k: &str) -> Result<String, E> {
    match k {
        // i18n-ignore: reaches the agent
        "a" => Err(format!("Told to the agent: {k}")),
        _ => Ok(String::new()),
    }
}
fn set(k: &str) -> Result<(), E> {
    run(k).map_err(|e| format!("Could not save it: {e}"))
}
fn f2(name: &str) -> String { format!("{name} is running now") }
fn f3(id: &str) -> String { format!("{id}-b1 {}", 2) }
"##;
    let got: Vec<String> = scan(src).into_iter().map(|(_, s)| s).collect();
    assert_eq!(
        got,
        ["Something went wrong", "Raw \"string\" here", "After the tests block", "Could not save it: {e}", "{name} is running now"]
    );
}
