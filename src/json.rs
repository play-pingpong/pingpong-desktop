use std::ops::Range;

use serde::de::IgnoredAny;

/// Puts each value of a JSON text on its own line, until there are about `most` bytes. Only the space between the
/// values changes, so long numbers stay exactly as they are. None when the text isn't JSON.
pub fn format(text: &str, most: usize) -> Option<String> {
    serde_json::from_str::<IgnoredAny>(text).ok()?;
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len().min(most));
    let mut depth = 0;
    let mut at = 0;
    while at < bytes.len() && out.len() < most {
        match bytes[at] {
            b' ' | b'\n' | b'\r' | b'\t' => {}
            b'"' => {
                let end = string_end(bytes, at);
                out.push_str(&text[at..end]);
                at = end;
                continue;
            }
            open @ (b'{' | b'[') => {
                out.push(open.into());
                let next = at
                    + 1
                    + bytes[at + 1..]
                        .iter()
                        .take_while(|byte| byte.is_ascii_whitespace())
                        .count();
                if let close @ (b'}' | b']') = bytes[next] {
                    out.push(close.into());
                    at = next;
                } else {
                    depth += 1;
                    new_line(&mut out, depth);
                }
            }
            close @ (b'}' | b']') => {
                depth -= 1;
                new_line(&mut out, depth);
                out.push(close.into());
            }
            b',' => {
                out.push(',');
                new_line(&mut out, depth);
            }
            b':' => out.push_str(": "),
            // Outside of texts, JSON only has plain characters
            other => out.push(other.into()),
        }
        at += 1;
    }
    Some(out)
}

fn new_line(out: &mut String, depth: usize) {
    out.push('\n');
    out.extend(std::iter::repeat_n("  ", depth));
}

/// The place after the closing quote of the text that starts at `start`
fn string_end(bytes: &[u8], start: usize) -> usize {
    let mut at = start + 1;
    while bytes[at] != b'"' {
        at += if bytes[at] == b'\\' { 2 } else { 1 };
    }
    at + 1
}

/// A step on the way to a value
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Key(String),
    Index(usize),
}

// These work on the text and not on parsed values, so long numbers stay exactly as they are. The text has to be JSON.

fn skip_space(bytes: &[u8], at: usize) -> usize {
    let space = bytes[at..].iter().take_while(|it| it.is_ascii_whitespace());
    at + space.count()
}

/// The place after the value that starts at `start`
fn value_end(bytes: &[u8], start: usize) -> usize {
    let (mut at, mut depth) = (start, 0);
    while at < bytes.len() {
        match bytes[at] {
            b'"' => {
                at = string_end(bytes, at);
                if depth == 0 {
                    return at;
                }
                continue;
            }
            b'{' | b'[' => depth += 1,
            b'}' | b']' if depth == 0 => return at,
            b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    return at + 1;
                }
            }
            b',' if depth == 0 => return at,
            other if depth == 0 && other.is_ascii_whitespace() => return at,
            _ => {}
        }
        at += 1;
    }
    at
}

/// What is in the list or object that starts at `start`, and nothing for any other value
fn inside(text: &str, start: usize) -> Vec<(Step, Range<usize>)> {
    let bytes = text.as_bytes();
    let is_object = match bytes[start] {
        b'{' => true,
        b'[' => false,
        _ => return Vec::new(),
    };
    let mut found = Vec::new();
    let mut at = skip_space(bytes, start + 1);
    while !matches!(bytes[at], b'}' | b']') {
        let step = if is_object {
            let end = string_end(bytes, at);
            let key = serde_json::from_str(&text[at..end]).unwrap_or_default();
            // After the colon
            at = skip_space(bytes, skip_space(bytes, end) + 1);
            Step::Key(key)
        } else {
            Step::Index(found.len())
        };
        let end = value_end(bytes, at);
        found.push((step, at..end));
        at = skip_space(bytes, end);
        if bytes[at] == b',' {
            at = skip_space(bytes, at + 1);
        }
    }
    found
}

/// The text, number, true, false or null at a place, and the way to it
pub fn value_at(text: &str, place: usize) -> Option<(Vec<Step>, Range<usize>)> {
    let bytes = text.as_bytes();
    let start = skip_space(bytes, 0);
    let (mut steps, mut range) = (Vec::new(), start..value_end(bytes, start));
    let is_here = |range: &Range<usize>| range.start <= place && place <= range.end;
    while matches!(bytes.get(range.start)?, b'{' | b'[') {
        let next = inside(text, range.start).into_iter();
        let (step, next) = next.into_iter().find(|(_, range)| is_here(range))?;
        steps.push(step);
        range = next;
    }
    is_here(&range).then_some((steps, range))
}

enum Part {
    Key(String),
    /// From the end when it is negative
    Index(i64),
    All,
}

/// `$.items[0].sku`, `items[*].id`, `$['a b'][-1]`
fn parts(path: &str) -> Vec<Part> {
    let path = path.trim();
    let mut rest = path.strip_prefix('$').unwrap_or(path);
    let mut parts = Vec::new();
    while !rest.is_empty() {
        if let Some(inner) = rest.strip_prefix('[') {
            let (part, after) = inner.split_once(']').unwrap_or((inner, ""));
            rest = after;
            parts.push(match part.trim().parse() {
                Ok(index) => Part::Index(index),
                _ if part.trim() == "*" => Part::All,
                _ => Part::Key(part.trim().trim_matches(['"', '\'']).into()),
            });
            continue;
        }
        let start = rest.strip_prefix('.').unwrap_or(rest);
        let end = start.find(['.', '[']).unwrap_or(start.len());
        match &start[..end] {
            "" => {}
            "*" => parts.push(Part::All),
            key => parts.push(Part::Key(key.into())),
        }
        rest = &start[end..];
    }
    parts
}

/// The part of a JSON text at a path, made nice to read. None when there is nothing.
pub fn filter(text: &str, path: &str, most: usize) -> Option<String> {
    let parts = parts(path);
    let bytes = text.as_bytes();
    let start = skip_space(bytes, 0);
    let whole = start..value_end(bytes, start);
    let mut found = vec![whole];
    for part in &parts {
        found = found
            .into_iter()
            .flat_map(|range| {
                let is_list = bytes[range.start] == b'[';
                let mut inside = inside(text, range.start);
                let place = match part {
                    Part::All => return inside.into_iter().map(|(_, range)| range).collect(),
                    Part::Index(index) if is_list => {
                        let count = inside.len() as i64;
                        let index = if *index < 0 { index + count } else { *index };
                        usize::try_from(index).ok().filter(|at| *at < inside.len())
                    }
                    // The last one counts when a key is there twice
                    Part::Index(index) => {
                        let key = Step::Key(index.to_string());
                        inside.iter().rposition(|(step, _)| *step == key)
                    }
                    Part::Key(key) => {
                        let is_it = |step: &Step| matches!(step, Step::Key(it) if it == key);
                        inside.iter().rposition(|(step, _)| is_it(step))
                    }
                };
                let range = place.map(|place| inside.swap_remove(place).1);
                range.into_iter().collect::<Vec<_>>()
            })
            .collect();
    }
    if parts.iter().any(|part| matches!(part, Part::All)) {
        let all: Vec<_> = found.into_iter().map(|range| &text[range]).collect();
        return format(&format!("[{}]", all.join(",")), most);
    }
    format(&text[found.into_iter().next()?], most)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_only_the_space() {
        let text =
            r#" {"id":12345678901234567890.10,"a\"}[,":"ü: {","none":{ },"list":[1, true,[]]} "#;
        let expected = "{\n  \"id\": 12345678901234567890.10,\n  \"a\\\"}[,\": \"ü: {\",\n  \"none\": {},\n  \"list\": [\n    1,\n    true,\n    []\n  ]\n}";
        assert_eq!(format(text, 1000).as_deref(), Some(expected));
        assert_eq!(format("{\"a\": }", 1000), None);
        assert_eq!(format("hello", 1000), None);
        assert_eq!(format("\"\\\\\"", 1000).as_deref(), Some("\"\\\\\""));
    }

    #[test]
    fn finds_values_and_parts() {
        let text =
            r#"{"a b":[{"id":12345678901234567890,"n":"x,]\""},{"id":2}], "e":{}, "z" : null}"#;
        let nice = format(text, 1000).unwrap();
        for text in [text, &nice] {
            let at = |what: &str| value_at(text, text.find(what).unwrap() + 1);
            let key = |key: &str| Step::Key(key.into());
            let (steps, range) = at("1234").unwrap();
            assert_eq!(steps, [key("a b"), Step::Index(0), key("id")]);
            assert_eq!(&text[range], "12345678901234567890");
            assert_eq!(at("null").unwrap().0, [key("z")]);
            // A name isn't a value, and neither are the marks around them
            assert!(at("\"id\"").is_none() && value_at(text, 0).is_none());

            let part =
                |path: &str| filter(text, path, 1000).map(|text| text.replace([' ', '\n'], ""));
            for (path, expected) in [
                ("$['a b'][0].id", Some("12345678901234567890")),
                ("a b[-1]", Some(r#"{"id":2}"#)),
                ("$['a b'][*].id", Some("[12345678901234567890,2]")),
                (
                    "$.*.*",
                    Some(r#"[{"id":12345678901234567890,"n":"x,]\""},{"id":2}]"#),
                ),
                ("$.e", Some("{}")),
                ("$.nope[*]", Some("[]")),
                ("$.e.nope", None),
                ("$['a b'][7]", None),
            ] {
                assert_eq!(part(path).as_deref(), expected, "{path}");
            }
            assert_eq!(filter(text, "$", 1000), Some(nice.clone()));
        }
        assert_eq!(value_at(" 7", 1), Some((vec![], 1..2)));
    }

    #[test]
    fn stops_when_there_is_enough() {
        let text = format!("[{}1]", "1,".repeat(10_000));
        assert!(format(&text, 100).unwrap().len() < 110);
    }
}
