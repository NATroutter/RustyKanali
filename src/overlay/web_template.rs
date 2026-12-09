//! Templates of Web data elements: text with `{path}` placeholders that read
//! values out of a JSON response.
//!
//! A path is dot separated: `list.0.main.temp`. Digits index arrays. Keys
//! with dots, spaces or brackets are quoted: `["current weather"].temp`.
//! `{{` and `}}` write literal braces.

use serde_json::Value;

use super::model::MAX_STATIC_CHARS;

/// One step of a path into a JSON value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Segment {
    Key(String),
    Index(usize),
}

/// Parses a path without its braces. The empty path is the whole value.
pub fn parse_path(path: &str) -> Option<Vec<Segment>> {
    let mut segments = Vec::new();
    let mut chars = path.chars().peekable();
    if chars.peek().is_none() {
        return Some(segments);
    }
    loop {
        if chars.peek() == Some(&'[') {
            chars.next();
            segments.push(Segment::Key(quoted(&mut chars)?));
        } else {
            let mut key = String::new();
            while let Some(&c) = chars.peek() {
                if c == '.' || c == '[' {
                    break;
                }
                if plain_forbidden(c) {
                    return None;
                }
                key.push(c);
                chars.next();
            }
            if key.is_empty() {
                return None;
            }
            segments.push(if key.bytes().all(|byte| byte.is_ascii_digit()) {
                Segment::Index(key.parse().ok()?)
            } else {
                Segment::Key(key)
            });
        }
        match chars.peek() {
            None => return Some(segments),
            Some('.') => {
                chars.next();
                chars.peek()?;
            }
            Some('[') => {}
            Some(_) => return None,
        }
    }
}

/// Reads `"key"]` after an opening bracket.
fn quoted(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<String> {
    if chars.next()? != '"' {
        return None;
    }
    let mut key = String::new();
    loop {
        match chars.next()? {
            '\\' => match chars.next()? {
                c @ ('"' | '\\') => key.push(c),
                _ => return None,
            },
            '"' => break,
            c => key.push(c),
        }
    }
    (chars.next()? == ']').then_some(key)
}

fn plain_forbidden(c: char) -> bool {
    matches!(c, '{' | '}' | '[' | ']' | '"') || c.is_whitespace()
}

/// The placeholder that reads `path`, braces included.
pub fn placeholder(path: &[Segment]) -> String {
    let mut text = String::from("{");
    for (index, segment) in path.iter().enumerate() {
        match segment {
            Segment::Index(position) => {
                if index > 0 {
                    text.push('.');
                }
                text.push_str(&position.to_string());
            }
            Segment::Key(key) if needs_quotes(key) => {
                text.push_str("[\"");
                for c in key.chars() {
                    if c == '"' || c == '\\' {
                        text.push('\\');
                    }
                    text.push(c);
                }
                text.push_str("\"]");
            }
            Segment::Key(key) => {
                if index > 0 {
                    text.push('.');
                }
                text.push_str(key);
            }
        }
    }
    text.push('}');
    text
}

fn needs_quotes(key: &str) -> bool {
    key.is_empty()
        || key.bytes().all(|byte| byte.is_ascii_digit())
        || key.chars().any(|c| c == '.' || plain_forbidden(c))
}

/// The value at `path`. A digit segment also reads an object key of the same
/// digits.
pub fn lookup<'a>(value: &'a Value, path: &[Segment]) -> Option<&'a Value> {
    path.iter().try_fold(value, |value, segment| match segment {
        Segment::Key(key) => value.as_object()?.get(key),
        Segment::Index(position) => match value {
            Value::Array(items) => items.get(*position),
            Value::Object(map) => map.get(&position.to_string()),
            _ => None,
        },
    })
}

/// Fills the placeholders of `template` from `body`. Anything that cannot be
/// shown becomes `fallback`. The result holds at most [`MAX_STATIC_CHARS`].
pub fn render(
    template: &str,
    body: Option<&Value>,
    decimals: Option<u8>,
    fallback: &str,
) -> String {
    let mut text = String::new();
    let mut rest = template;
    while let Some(c) = rest.chars().next() {
        if rest.starts_with("{{") {
            text.push('{');
            rest = &rest[2..];
        } else if rest.starts_with("}}") {
            text.push('}');
            rest = &rest[2..];
        } else if c == '{' {
            match placeholder_end(rest) {
                Some(end) => {
                    let shown = parse_path(&rest[1..end])
                        .and_then(|path| lookup(body?, &path))
                        .and_then(|value| show(value, decimals));
                    text.push_str(shown.as_deref().unwrap_or(fallback));
                    rest = &rest[end + 1..];
                }
                None => {
                    text.push('{');
                    rest = &rest[1..];
                }
            }
        } else {
            text.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    cut(text)
}

/// The byte index of the `}` that closes the placeholder at the start of
/// `text`. `None` when another `{` comes first or nothing closes it. Braces
/// inside quoted keys do not count.
fn placeholder_end(text: &str) -> Option<usize> {
    let mut in_quotes = false;
    let mut escaped = false;
    for (index, c) in text.char_indices().skip(1) {
        if in_quotes {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_quotes = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_quotes = true,
            '{' => return None,
            '}' => return Some(index),
            _ => {}
        }
    }
    None
}

fn show(value: &Value, decimals: Option<u8>) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(match decimals {
            Some(decimals) => format!("{:.*}", decimals as usize, number.as_f64()?),
            None => number.to_string(),
        }),
        Value::Bool(on) => Some(on.to_string()),
        Value::Null => Some("null".into()),
        Value::Array(_) | Value::Object(_) => None,
    }
}

fn cut(text: String) -> String {
    if text.chars().count() <= MAX_STATIC_CHARS {
        return text;
    }
    let mut short: String = text.chars().take(MAX_STATIC_CHARS - 1).collect();
    short.push('…');
    short
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn segments(path: &str) -> Vec<Segment> {
        parse_path(path).unwrap()
    }

    #[test]
    fn paths_parse_keys_indexes_and_quoted_keys() {
        assert_eq!(
            segments("list.0.main.temp"),
            [
                Segment::Key("list".into()),
                Segment::Index(0),
                Segment::Key("main".into()),
                Segment::Key("temp".into()),
            ]
        );
        assert_eq!(
            segments("[\"current weather\"].temp"),
            [
                Segment::Key("current weather".into()),
                Segment::Key("temp".into()),
            ]
        );
        assert_eq!(parse_path("a..b"), None);
        assert_eq!(parse_path(""), Some(Vec::new()));
    }

    #[test]
    fn placeholder_round_trips() {
        for path in ["a.b", "list.3", "[\"a.b\"].c", "[\"12\"]"] {
            let parsed = segments(path);
            let shown = placeholder(&parsed);
            let inner = &shown[1..shown.len() - 1];
            assert_eq!(parse_path(inner), Some(parsed), "{path} became {shown}");
        }
        assert_eq!(placeholder(&segments("list.3")), "{list.3}");
    }

    #[test]
    fn renders_values_by_type() {
        let body = json!({"t": 21.456, "n": "Helsinki", "ok": true, "x": null, "c": 3});
        let template = "{t} °C in {n} {ok} {x} {c}";
        assert_eq!(
            render(template, Some(&body), Some(1), "–"),
            "21.5 °C in Helsinki true null 3.0"
        );
        assert_eq!(
            render(template, Some(&body), None, "–"),
            "21.456 °C in Helsinki true null 3"
        );
    }

    #[test]
    fn missing_and_container_values_use_the_fallback() {
        let body = json!({"list": [1]});
        assert_eq!(render("{nope} {list}", Some(&body), None, "–"), "– –");
        assert_eq!(render("{a}", None, None, "-"), "-");
    }

    #[test]
    fn unbalanced_braces_stay_literal() {
        let body = json!({"main": {"temp": 1}, "x": 2});
        assert_eq!(render("{main.temp", Some(&body), None, "–"), "{main.temp");
        assert_eq!(render("a } b", Some(&body), None, "–"), "a } b");
        assert_eq!(render("{{x}}", Some(&body), None, "–"), "{x}");
    }

    #[test]
    fn output_is_cut_on_a_char_boundary() {
        let body = json!({"s": "ä".repeat(70)});
        let shown = render("{s}", Some(&body), None, "–");
        assert_eq!(shown.chars().count(), 64);
        assert!(shown.ends_with('…'));
    }
}
