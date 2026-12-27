//! What the form says about checks and saved values, and what the file has for it

use crate::draft::{Entry, text};

pub const STATUS: &str = "Status code";
pub const HEADER: &str = "Header";
pub const BODY: &str = "Body";
pub const TIME: &str = "Time in ms";

/// What can be checked, and what a new check of it starts with
pub const KINDS: [(&str, &str); 4] = [
    (STATUS, "res.status"),
    (HEADER, "res.headers['']"),
    (BODY, "res.text"),
    (TIME, "res.responseTime"),
];

const OPERATORS: [(&str, &str); 28] = [
    ("eq", "equals"),
    ("neq", "does not equal"),
    ("gt", "greater than"),
    ("gte", "greater than or equal"),
    ("lt", "less than"),
    ("lte", "less than or equal"),
    ("contains", "contains"),
    ("notContains", "does not contain"),
    ("matches", "matches regex"),
    ("notMatches", "does not match regex"),
    ("isDefined", "exists"),
    ("isUndefined", "does not exist"),
    ("between", "is between"),
    ("in", "is one of"),
    ("notIn", "is none of"),
    ("startsWith", "starts with"),
    ("endsWith", "ends with"),
    ("length", "has the length"),
    ("isEmpty", "is empty"),
    ("isNotEmpty", "is not empty"),
    ("isNull", "is null"),
    ("isTruthy", "is true"),
    ("isFalsy", "is false"),
    ("isNumber", "is a number"),
    ("isString", "is text"),
    ("isBoolean", "is true or false"),
    ("isArray", "is a list"),
    ("isJson", "is a list or an object"),
];

/// None for something that the form has no words for
pub fn kind_of(expression: &str) -> Option<&'static str> {
    if expression.starts_with("res.headers") {
        Some(HEADER)
    } else if expression == "res.text" || expression.starts_with("res.body") {
        Some(BODY)
    } else {
        let kind = KINDS.iter().find(|(_, start)| *start == expression);
        kind.map(|(kind, _)| *kind)
    }
}

/// The usual conditions for it. The one in the file is always among them.
pub fn conditions(kind: Option<&str>, current: &str) -> Vec<(String, String)> {
    let usual: &[&str] = match kind {
        Some(STATUS) => &["eq", "gt", "lt", "gte", "lte"],
        Some(HEADER) => &["isDefined", "isUndefined", "eq", "contains", "notContains"],
        Some(BODY) => &[
            "contains",
            "notContains",
            "eq",
            "neq",
            "matches",
            "isDefined",
        ],
        Some(TIME) => &["lt", "gt", "eq"],
        _ => &[],
    };
    let other = (!usual.contains(&current)).then_some(current);
    let all = usual.iter().copied().chain(other);
    all.map(|operator| (operator.into(), words(operator)))
        .collect()
}

pub fn words(operator: &str) -> String {
    let known = OPERATORS.iter().find(|(name, _)| *name == operator);
    known.map_or(operator, |(_, words)| words).into()
}

pub fn needs_value(operator: &str) -> bool {
    !operator.starts_with("is")
}

/// `res.headers['etag']` is `etag`, and `res.body.items[0]` is `$.items[0]`
pub fn place(expression: &str) -> String {
    if let Some(rest) = expression.strip_prefix("res.headers") {
        return rest
            .trim_start_matches(['.', '['])
            .trim_end_matches(']')
            .trim_matches(['\'', '"'])
            .into();
    }
    let rest = expression
        .strip_prefix("res.body")
        .or(expression.strip_prefix("res.text"))
        .unwrap_or(expression);
    if rest.is_empty() {
        String::new()
    } else {
        format!("${rest}")
    }
}

/// The other way around. `whole` is what stands for the whole body.
pub fn expression(kind: Option<&str>, place: &str, whole: &str) -> String {
    let place = place.trim();
    if kind == Some(HEADER) {
        let name = place.to_lowercase().replace(['\'', '\\'], "");
        return format!("res.headers['{name}']");
    }
    let steps = place.strip_prefix('$').unwrap_or(place);
    match steps.chars().next() {
        None => whole.into(),
        Some('.' | '[') => format!("res.body{steps}"),
        Some(_) => format!("res.body.{steps}"),
    }
}

/// Headers and the whole body are always text, and the file reads an unquoted `200` as a number
fn is_text(expression: &str, operator: &str) -> bool {
    (expression == "res.text" || expression.starts_with("res.headers"))
        && !["matches", "notMatches"].contains(&operator)
}

fn unquote(value: &str) -> &str {
    ['"', '\'']
        .iter()
        .find_map(|mark| value.strip_prefix(*mark)?.strip_suffix(*mark))
        .unwrap_or(value)
}

pub fn quote(value: &str) -> String {
    let is_other = ["true", "false", "null", "undefined"].contains(&value)
        || value
            .trim_start_matches('-')
            .starts_with(|letter: char| letter.is_ascii_digit())
        || unquote(value) != value
        || value.trim() != value
        || value.contains("{{");
    if is_other {
        format!("\"{value}\"")
    } else {
        value.into()
    }
}

/// What the check expects, as somebody would write it
pub fn expected(check: &Entry) -> &str {
    let value = text(check, "value");
    if is_text(text(check, "expression"), text(check, "operator")) {
        unquote(value)
    } else {
        value
    }
}

/// Changes a part of a check, and writes what it expects in the way that this part needs
pub fn change(check: &mut Entry, field: &str, new: &str) {
    let value = if field == "value" {
        new
    } else {
        expected(check)
    }
    .to_string();
    if field != "value" {
        check.insert(field.into(), new.into());
    }
    let (expression, operator) = (text(check, "expression"), text(check, "operator"));
    if !needs_value(operator) {
        check.shift_remove("value");
        return;
    }
    let value = if is_text(expression, operator) {
        quote(&value)
    } else {
        value
    };
    check.insert("value".into(), value.into());
}

pub fn new_check(kind: &str) -> Entry {
    let (_, expression) = KINDS
        .iter()
        .find(|(name, _)| *name == kind)
        .unwrap_or(&KINDS[0]);
    let (operator, value) = match kind {
        HEADER => ("isDefined", None),
        BODY => ("contains", Some("")),
        TIME => ("lt", Some("")),
        _ => ("eq", Some("200")),
    };
    let mut check = Entry::from_iter([
        ("expression".into(), (*expression).into()),
        ("operator".into(), operator.into()),
    ]);
    if let Some(value) = value {
        check.insert("value".into(), value.into());
    }
    check
}

/// Saves a value from the response for the requests after it
pub fn new_save() -> Entry {
    let save = serde_json::json!({
        "type": "set-variable",
        "phase": "after-response",
        "selector": { "expression": "res.body", "method": "jsonq" },
        "variable": { "name": "", "scope": "runtime" }
    });
    save.as_object().cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_what_the_format_reads() {
        for (kind, place_, expression_) in [
            (Some(HEADER), "Content-Type", "res.headers['content-type']"),
            (Some(BODY), "$.items[0].id", "res.body.items[0].id"),
            (Some(BODY), "id", "res.body.id"),
            (Some(BODY), "$", "res.text"),
        ] {
            assert_eq!(expression(kind, place_, "res.text"), expression_);
            assert_eq!(kind_of(expression_), kind);
        }
        assert_eq!(place("res.headers.etag"), "etag");
        assert_eq!(place("res.body.items[0].id"), "$.items[0].id");

        // A header is text, so a number has to say so, and the form doesn't show that
        let mut check = new_check(HEADER);
        change(&mut check, "operator", "eq");
        change(&mut check, "value", "200");
        assert_eq!(
            (text(&check, "value"), expected(&check)),
            ("\"200\"", "200")
        );
        change(&mut check, "expression", "res.status");
        assert_eq!(text(&check, "value"), "200");
        change(&mut check, "operator", "isDefined");
        assert!(!check.contains_key("value"));
        assert!(
            conditions(None, "between")
                .iter()
                .any(|(name, _)| name == "between")
        );
    }
}
