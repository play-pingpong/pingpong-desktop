//! Reads what Postman's test scripts usually contain. Nothing is ever run: anything that isn't recognized is left out.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::checks::quote;
use crate::draft::Entry;

/// shortcut: longer scripts aren't read at all, raise the limit if real ones are longer
const MOST_CHARACTERS: usize = 200_000;
/// Nobody nests a script deeper by hand, and each level needs a part of the stack
const MOST_LEVELS: usize = 100;

#[derive(Default)]
pub struct Script {
    pub checks: Vec<Entry>,
    pub saves: Vec<Entry>,
    /// Whether nothing is left out
    pub is_whole: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Name,
    Text,
    Number,
    Mark,
}

struct Token {
    kind: Kind,
    value: String,
    is_on_new_line: bool,
}

/// Found something that isn't known
struct Unknown;
type Read<T> = Result<T, Unknown>;

const MARKS: [&str; 22] = [
    "===", "!==", "=>", "==", "!=", "<=", ">=", "&&", "||", "??", "?.", "++", "--", "-=", "+=",
    "*=", "%=", "&=", "|=", "^=", "**", "<<",
];
const LITTLE_WORDS: [&str; 9] = ["to", "be", "been", "is", "deep", "have", "has", "at", "not"];
/// Every object has these in a script, but not in a response
const INHERITED: [&str; 12] = [
    "constructor",
    "toString",
    "valueOf",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toLocaleString",
    "__proto__",
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
];

/// Stops at what it can't read for sure, such as a regular expression
fn tokenize(code: &str) -> (Vec<Token>, bool) {
    let (mut tokens, mut is_on_new_line, mut at) = (Vec::new(), false, 0);
    while let Some(letter) = code[at..].chars().next() {
        let rest = &code[at..];
        if letter.is_whitespace() {
            is_on_new_line |= letter == '\n';
            at += letter.len_utf8();
            continue;
        }
        if rest.starts_with("//") {
            at += rest.find('\n').unwrap_or(rest.len());
            continue;
        }
        if let Some(comment) = rest.strip_prefix("/*") {
            let Some(end) = comment.find("*/") else {
                return (tokens, false);
            };
            is_on_new_line |= comment[..end].contains('\n');
            at += end + 4;
            continue;
        }
        let is_name = |letter: char| letter.is_ascii_alphanumeric() || "_$".contains(letter);
        let (kind, value, length) = if is_name(letter) && !letter.is_ascii_digit() {
            let end = rest.find(|letter| !is_name(letter)).unwrap_or(rest.len());
            (Kind::Name, rest[..end].to_string(), end)
        } else if letter.is_ascii_digit() {
            let mut end = rest
                .find(|letter: char| !(is_name(letter) || letter == '.'))
                .unwrap_or(rest.len());
            // 1e-5
            if rest[..end].ends_with(['e', 'E']) && rest[end..].starts_with(['+', '-']) {
                let more = &rest[end + 1..];
                end += 1 + more
                    .find(|letter: char| !letter.is_ascii_digit())
                    .unwrap_or(more.len());
            }
            let number = &rest[..end];
            let is_plain = number
                .chars()
                .all(|letter| letter.is_ascii_digit() || ".eE+-".contains(letter));
            if !is_plain || number.ends_with('.') || number.parse::<f64>().is_err() {
                return (tokens, false);
            }
            (Kind::Number, number.to_string(), end)
        } else if "'\"`".contains(letter) {
            let (mut value, mut letters, mut end) =
                (String::new(), rest.char_indices().skip(1), None);
            while let Some((index, next)) = letters.next() {
                match next {
                    _ if next == letter => {
                        end = Some(index + 1);
                        break;
                    }
                    '\n' if letter != '`' => break,
                    '\\' | '$' if letter == '`' => break,
                    '\\' => match letters.next().map(|(_, next)| next) {
                        Some('n') => value.push('\n'),
                        Some('t') => value.push('\t'),
                        Some('r') => value.push('\r'),
                        Some(next @ ('\\' | '\'' | '"' | '/')) => value.push(next),
                        _ => break,
                    },
                    _ => value.push(next),
                }
            }
            let Some(end) = end else {
                return (tokens, false);
            };
            (Kind::Text, value, end)
        } else if letter == '/' {
            return (tokens, false);
        } else {
            let mark = MARKS.iter().find(|mark| rest.starts_with(**mark));
            let length = mark.map_or(letter.len_utf8(), |mark| mark.len());
            (Kind::Mark, rest[..length].to_string(), length)
        };
        tokens.push(Token {
            kind,
            value,
            is_on_new_line,
        });
        is_on_new_line = false;
        at += length;
    }
    (tokens, true)
}

#[derive(Clone)]
enum Step {
    Name(String),
    Index(u64),
}

/// `['users', 0, 'name']` becomes `res.body.users[0].name`
fn expression_of(steps: &[Step]) -> String {
    let mut expression = "res.body".to_string();
    for step in steps {
        expression += &match step {
            Step::Index(index) => format!("[{index}]"),
            Step::Name(name) => {
                let is_word =
                    |letter: char| letter.is_ascii_alphanumeric() || "_$".contains(letter);
                let is_plain = name.chars().all(is_word)
                    && !name.starts_with(|letter: char| letter.is_ascii_digit());
                match name {
                    _ if is_plain && !name.is_empty() => format!(".{name}"),
                    _ if name.contains('\'') => format!("[\"{name}\"]"),
                    _ => format!("['{name}']"),
                }
            }
        };
    }
    expression
}

/// Whether the format can read a path. It can't have a name with both kinds of quotes.
fn is_path(expression: &str) -> bool {
    let response = json!({ "status": 0, "statusText": "", "responseTime": 0, "headers": {}, "body": {}, "text": "" });
    pingpong_core::read(expression, &response).is_ok()
}

fn number_text(number: f64) -> String {
    format!("{number}")
}

/// What is compared, as the format writes it. Some texts would mean something else there.
fn written(value: &Value) -> Read<String> {
    match value {
        Value::String(text) if text.contains("{{") || text.contains("${") => Err(Unknown),
        Value::String(text) => Ok(quote(text)),
        Value::Number(number) => Ok(number_text(number.as_f64().unwrap_or_default())),
        other => Ok(other.to_string()),
    }
}

enum Subject {
    Body(Vec<Step>),
    Other(&'static str),
}

struct Reader {
    tokens: Vec<Token>,
    /// Where each bracket ends
    ends: HashMap<usize, usize>,
    at: usize,
    checks: Vec<Entry>,
    saves: Vec<Entry>,
    /// Of the statement that is read
    found: Vec<Entry>,
    is_whole: bool,
    is_too_deep: bool,
}

impl Reader {
    fn is(&self, index: usize, value: &str) -> bool {
        let token = self.tokens.get(index);
        token.is_some_and(|token| {
            matches!(token.kind, Kind::Mark | Kind::Name) && token.value == value
        })
    }

    fn after(&self, index: usize) -> usize {
        self.ends.get(&index).copied().unwrap_or(self.tokens.len()) + 1
    }

    /// True when a statement can end before this token
    fn is_boundary(&self, index: usize, last: usize) -> bool {
        if index >= last || self.is(index, ";") {
            return true;
        }
        let (before, next) = (&self.tokens[index - 1], &self.tokens[index]);
        next.is_on_new_line
            && (before.kind != Kind::Mark || [")", "]", "}", "++", "--"].contains(&&*before.value))
            && (next.kind != Kind::Mark || next.value == "{")
            && !["in", "instanceof"].contains(&&*next.value)
    }

    /// The end of a statement that isn't read, together with all that belongs to it
    fn skip(&mut self, index: usize, last: usize, level: usize) -> usize {
        if index >= last {
            return last;
        }
        if level > MOST_LEVELS {
            self.is_too_deep = true;
            return last;
        }
        if self.is(index, "{") {
            return self.after(index);
        }
        let token = &self.tokens[index];
        let word = if token.kind == Kind::Name {
            token.value.clone()
        } else {
            String::new()
        };
        match word.as_str() {
            "if" | "for" | "while" | "with" | "switch" => {
                let paren = if self.is(index + 1, "await") {
                    index + 2
                } else {
                    index + 1
                };
                let body = self.skip(self.after(paren), last, level + 1);
                if word == "if" && self.is(body, "else") {
                    return self.skip(body + 1, last, level + 1);
                }
                return body;
            }
            "do" => {
                let condition = self.skip(index + 1, last, level + 1);
                return if self.is(condition, "while") {
                    self.after(condition + 1)
                } else {
                    condition
                };
            }
            "try" => {
                let mut next = self.after(index + 1);
                if self.is(next, "catch") {
                    next = if self.is(next + 1, "(") {
                        self.after(next + 1)
                    } else {
                        next + 1
                    };
                    next = self.after(next);
                }
                return if self.is(next, "finally") {
                    self.after(next + 1)
                } else {
                    next
                };
            }
            _ => {}
        }
        if ["function", "class"].contains(&&*word)
            || (word == "async" && self.is(index + 1, "function"))
        {
            let mut next = index + 1;
            while next < last && !self.is(next, "{") {
                next = if self.is(next, "(") {
                    self.after(next)
                } else {
                    next + 1
                };
            }
            return self.after(next);
        }
        let mut next = index;
        loop {
            next = if self.ends.contains_key(&next) {
                self.after(next)
            } else {
                next + 1
            };
            if self.is_boundary(next, last) {
                return next;
            }
        }
    }

    fn accept(&mut self, values: &[&str]) -> bool {
        let mut all = values.iter().enumerate();
        let is_next = all.all(|(index, value)| self.is(self.at + index, value));
        if is_next {
            self.at += values.len();
        }
        is_next
    }

    fn expect(&mut self, values: &[&str]) -> Read<()> {
        self.accept(values).then_some(()).ok_or(Unknown)
    }

    fn is_kind(&self, kind: Kind) -> bool {
        self.tokens
            .get(self.at)
            .is_some_and(|token| token.kind == kind)
    }

    fn take(&mut self, kind: Kind) -> Read<String> {
        if !self.is_kind(kind) {
            return Err(Unknown);
        }
        self.at += 1;
        Ok(self.tokens[self.at - 1].value.clone())
    }

    fn literal(&mut self) -> Read<Value> {
        let is_negative = self.accept(&["-"]);
        if is_negative || self.is_kind(Kind::Number) {
            let number: f64 = self.take(Kind::Number)?.parse().map_err(|_| Unknown)?;
            return Ok(json!(if is_negative { -number } else { number }));
        }
        if self.is_kind(Kind::Text) {
            return Ok(self.take(Kind::Text)?.into());
        }
        for (word, value) in [
            ("true", json!(true)),
            ("false", json!(false)),
            ("null", Value::Null),
        ] {
            if self.accept(&[word]) {
                return Ok(value);
            }
        }
        Err(Unknown)
    }

    fn number(&mut self) -> Read<String> {
        self.literal()?.as_f64().map(number_text).ok_or(Unknown)
    }

    /// A part of the body of the response, as the steps to it
    fn path(&mut self, names: &HashSet<String>) -> Read<Vec<Step>> {
        if !self.accept(&["pm", ".", "response", ".", "json", "(", ")"])
            && !self.accept(&["JSON", ".", "parse", "(", "responseBody", ")"])
            && !names.contains(&self.take(Kind::Name)?)
        {
            return Err(Unknown);
        }
        let mut steps = Vec::new();
        loop {
            let step = if self.accept(&["."]) {
                Step::Name(self.take(Kind::Name)?)
            } else if self.accept(&["["]) {
                let step = if self.is_kind(Kind::Number) {
                    Step::Index(self.take(Kind::Number)?.parse().map_err(|_| Unknown)?)
                } else {
                    Step::Name(self.take(Kind::Text)?)
                };
                self.expect(&["]"])?;
                step
            } else {
                return Ok(steps);
            };
            if matches!(&step, Step::Name(name) if INHERITED.contains(&&**name)) {
                return Err(Unknown);
            }
            steps.push(step);
        }
    }

    fn check(
        &mut self,
        expression: &str,
        operator: &str,
        value: Option<String>,
        test: Option<&str>,
    ) {
        let mut check = Entry::from_iter([
            ("expression".to_string(), expression.into()),
            ("operator".to_string(), operator.into()),
        ]);
        if let Some(value) = value {
            check.insert("value".into(), value.into());
        }
        if let Some(test) = test {
            check.insert("description".into(), test.into());
        }
        self.found.push(check);
    }

    /// `.to.be.above(1)` and the like, after `pm.expect(...)`
    fn chain(&mut self, subject: Subject, test: Option<&str>) -> Read<()> {
        let mut words = Vec::new();
        while self.accept(&["."]) {
            words.push(self.take(Kind::Name)?);
        }
        let is_not = words.iter().any(|word| word == "not");
        let mut main = words
            .iter()
            .filter(|word| !LITTLE_WORDS.contains(&&***word));
        let (Some(word), None) = (main.next(), main.next()) else {
            return Err(Unknown);
        };
        if words[0] != "to" {
            return Err(Unknown);
        }
        let expression = match &subject {
            Subject::Body(steps) => expression_of(steps),
            Subject::Other(expression) => (*expression).to_string(),
        };
        let expression = expression.as_str();
        // Reading the body fails in Postman when it isn't JSON, and here "not equal" would pass
        if is_not && matches!(subject, Subject::Body(_)) {
            self.check("res.body", "isJson", None, test);
        }
        let is_property = !self.is(self.at, "(");
        if is_property != ["exist", "true", "false", "null", "empty"].contains(&&**word) {
            return Err(Unknown);
        }
        if !is_property {
            self.expect(&["("])?;
        }
        let equal = if is_not { "neq" } else { "eq" };
        match (word.as_str(), is_not) {
            ("equal" | "equals" | "eq" | "eql" | "eqls", _) => {
                let value = written(&self.literal()?)?;
                self.check(expression, equal, Some(value), test);
            }
            ("include" | "includes" | "contain" | "contains", _) => {
                // With a number this would also find it inside a text, which Postman doesn't
                let value = self.literal()?;
                if !value.is_string() {
                    return Err(Unknown);
                }
                let operator = if is_not { "notContains" } else { "contains" };
                self.check(expression, operator, Some(written(&value)?), test);
            }
            ("exist", false) => {
                self.check(expression, "isDefined", None, test);
                self.check(expression, "neq", Some("null".into()), test);
            }
            ("true" | "false" | "null", _) => {
                self.check(expression, equal, Some(word.clone()), test)
            }
            ("empty", _) => self.check(
                expression,
                if is_not { "isNotEmpty" } else { "isEmpty" },
                None,
                test,
            ),
            ("a" | "an", false) => {
                // `object` is left out: here it would also allow a list
                let operator = match self.take(Kind::Text)?.as_str() {
                    "string" => "isString",
                    "number" => "isNumber",
                    "array" => "isArray",
                    "boolean" => "isBoolean",
                    _ => return Err(Unknown),
                };
                self.check(expression, operator, None, test);
            }
            ("above" | "below" | "least" | "most", false) => {
                let operator = match word.as_str() {
                    "above" => "gt",
                    "below" => "lt",
                    "least" => "gte",
                    _ => "lte",
                };
                let number = self.number()?;
                self.check(expression, operator, Some(number), test);
            }
            ("length" | "lengthOf", false) => {
                let number = self.number()?;
                self.check(expression, "length", Some(number), test);
            }
            ("oneOf", false) => {
                self.expect(&["["])?;
                let mut values = Vec::new();
                while !self.accept(&["]"]) {
                    let value = self.literal()?;
                    // The list is split at commas, and its brackets are dropped
                    if value
                        .as_str()
                        .is_some_and(|text| text.contains([',', '[', ']']))
                    {
                        return Err(Unknown);
                    }
                    values.push(written(&value)?);
                    if !self.is(self.at, "]") {
                        self.expect(&[","])?;
                    }
                }
                if values.is_empty() {
                    return Err(Unknown);
                }
                self.check(expression, "in", Some(values.join(", ")), test);
            }
            ("property", _) => {
                let Subject::Body(mut steps) = subject else {
                    return Err(Unknown);
                };
                let name = self.take(Kind::Text)?;
                if INHERITED.contains(&&*name) {
                    return Err(Unknown);
                }
                steps.push(Step::Name(name));
                let child = expression_of(&steps);
                if self.accept(&[","]) {
                    if is_not {
                        return Err(Unknown);
                    }
                    let value = written(&self.literal()?)?;
                    self.check(&child, "eq", Some(value), test);
                } else {
                    self.check(
                        &child,
                        if is_not { "isUndefined" } else { "isDefined" },
                        None,
                        test,
                    );
                }
            }
            _ => return Err(Unknown),
        }
        if is_property {
            Ok(())
        } else {
            self.expect(&[")"])
        }
    }

    fn statement(
        &mut self,
        last: usize,
        names: &mut HashSet<String>,
        test: Option<&str>,
        level: usize,
    ) -> Read<()> {
        // A declaration of the body
        if self.accept(&["const"]) || self.accept(&["let"]) || self.accept(&["var"]) {
            let name = self.take(Kind::Name)?;
            self.expect(&["="])?;
            if !self.path(names)?.is_empty() || !self.is_boundary(self.at, last) {
                return Err(Unknown);
            }
            names.insert(name);
            return Ok(());
        }
        if self.accept(&["console", "."]) {
            self.take(Kind::Name)?;
            let start = self.at;
            self.expect(&["("])?;
            self.at = self.after(start);
            let changes = ["=", "++", "--", "-=", "+=", "*=", "%=", "&=", "|=", "^="];
            let inside = &self.tokens[start..self.at.min(self.tokens.len())];
            let is_changing =
                |token: &Token| token.kind == Kind::Mark && changes.contains(&&*token.value);
            return if inside.iter().any(is_changing) {
                Err(Unknown)
            } else {
                Ok(())
            };
        }
        if self.accept(&["tests", "["]) {
            let name = self.take(Kind::Text)?;
            self.expect(&["]", "=", "responseCode", ".", "code"])?;
            if !self.accept(&["==="]) {
                self.expect(&["=="])?;
            }
            let number = self.number()?;
            self.check("res.status", "eq", Some(number), Some(&name));
            return Ok(());
        }
        self.expect(&["pm", "."])?;
        match self.take(Kind::Name)?.as_str() {
            "test" => {
                let start = self.at;
                self.expect(&["("])?;
                let name = self.take(Kind::Text)?;
                self.expect(&[","])?;
                self.accept(&["function"]);
                self.expect(&["(", ")"])?;
                let is_arrow = self.accept(&["=>"]);
                let close = *self.ends.get(&start).ok_or(Unknown)?;
                if self.is(self.at, "{") {
                    let stop = *self.ends.get(&self.at).ok_or(Unknown)?;
                    if stop + 1 != close {
                        return Err(Unknown);
                    }
                    self.block(self.at + 1, stop, names.clone(), Some(&name), level + 1);
                } else if is_arrow {
                    self.block(self.at, close, names.clone(), Some(&name), level + 1);
                } else {
                    return Err(Unknown);
                }
                self.at = close + 1;
            }
            "expect" => {
                self.expect(&["("])?;
                let subject = if self.accept(&["pm", ".", "response", ".", "code"]) {
                    Subject::Other("res.status")
                } else if self.accept(&["pm", ".", "response", ".", "responseTime"]) {
                    Subject::Other("res.responseTime")
                } else {
                    Subject::Body(self.path(names)?)
                };
                // The second one is a message
                if self.accept(&[","]) {
                    self.take(Kind::Text)?;
                }
                self.expect(&[")"])?;
                self.chain(subject, test)?;
            }
            "response" => {
                self.expect(&[".", "to", "."])?;
                let is_not = self.accept(&["not", "."]);
                if self.accept(&["have", ".", "header", "("]) {
                    let name = self.take(Kind::Text)?;
                    let is_fine = |letter: char| {
                        letter.is_ascii_alphanumeric() || "!#$%&*+.^_`|~-".contains(letter)
                    };
                    if name.is_empty() || !name.chars().all(is_fine) {
                        return Err(Unknown);
                    }
                    let expression = format!("res.headers['{}']", name.to_lowercase());
                    if self.accept(&[","]) {
                        let value = self.literal()?;
                        if is_not || !value.is_string() {
                            return Err(Unknown);
                        }
                        self.check(&expression, "eq", Some(written(&value)?), test);
                    } else {
                        let operator = if is_not { "isUndefined" } else { "isDefined" };
                        self.check(&expression, operator, None, test);
                    }
                    self.expect(&[")"])?;
                } else if is_not {
                    return Err(Unknown);
                } else if self.accept(&["have", ".", "status", "("]) {
                    let number = self.number()?;
                    self.check("res.status", "eq", Some(number), test);
                    self.expect(&[")"])?;
                } else if self.accept(&["be", ".", "ok"]) {
                    self.check("res.status", "eq", Some("200".into()), test);
                } else if self.accept(&["be", ".", "success"]) {
                    self.check("res.status", "between", Some("200, 299".into()), test);
                } else {
                    return Err(Unknown);
                }
            }
            word @ ("environment" | "collectionVariables" | "globals" | "variables") => {
                self.expect(&[".", "set", "("])?;
                let name = self.take(Kind::Text)?;
                self.expect(&[","])?;
                let expression = expression_of(&self.path(names)?);
                self.expect(&[")"])?;
                if !super::is_name(&name)
                    || !self.is_boundary(self.at, last)
                    || !is_path(&expression)
                {
                    return Err(Unknown);
                }
                let scope = if word == "environment" {
                    "environment"
                } else {
                    "runtime"
                };
                let save = json!({
                    "type": "set-variable", "phase": "after-response",
                    "selector": { "expression": expression, "method": "jsonq" },
                    "variable": { "name": name, "scope": scope }
                });
                self.saves.extend(save.as_object().cloned());
            }
            _ => return Err(Unknown),
        }
        Ok(())
    }

    /// Reads the statements between two tokens. `names` are the variables that hold the body of the response.
    fn block(
        &mut self,
        from: usize,
        last: usize,
        mut names: HashSet<String>,
        test: Option<&str>,
        level: usize,
    ) {
        if level > MOST_LEVELS {
            self.is_too_deep = true;
            return;
        }
        self.at = from;
        while self.at < last && !self.is_too_deep {
            if self.accept(&[";"]) {
                continue;
            }
            let start = self.at;
            self.found.clear();
            let read = self.statement(last, &mut names, test, level);
            let is_read = read.is_ok()
                && self.is_boundary(self.at, last)
                && self
                    .found
                    .iter()
                    .all(|check| is_path(crate::draft::text(check, "expression")));
            if is_read {
                let found = std::mem::take(&mut self.found);
                self.checks.extend(found);
                continue;
            }
            self.is_whole = false;
            // What comes after these may never run
            if self.is(start, "return") || self.is(start, "throw") {
                return;
            }
            self.at = self.skip(start, last, level);
            let skipped = &self.tokens[start..self.at.min(self.tokens.len())];
            let is_apart =
                ["function", "class", "const", "let", "var", "pm"].contains(&&*skipped[0].value);
            let mut words = skipped.iter().filter(|token| token.kind == Kind::Name);
            if !is_apart && words.any(|token| token.value == "return" || token.value == "throw") {
                return;
            }
            // It may have changed them
            for token in skipped.iter().filter(|token| token.kind == Kind::Name) {
                names.remove(&token.value);
            }
        }
    }
}

pub fn read(code: &str) -> Script {
    if code.len() > MOST_CHARACTERS {
        return Script::default();
    }
    let (tokens, mut is_whole) = tokenize(code);
    let (mut ends, mut open) = (HashMap::new(), Vec::<usize>::new());
    for (index, token) in tokens
        .iter()
        .enumerate()
        .filter(|(_, token)| token.kind == Kind::Mark)
    {
        match token.value.as_str() {
            "(" | "[" | "{" => open.push(index),
            ")" | "]" | "}" => {
                let start = open.pop();
                let is_pair = |start: &usize| {
                    [("(", ")"), ("[", "]"), ("{", "}")]
                        .contains(&(&*tokens[*start].value, &*token.value))
                };
                match start.filter(is_pair) {
                    Some(start) => drop(ends.insert(start, index)),
                    None => is_whole = false,
                }
            }
            _ => {}
        }
    }
    // What is inside something that isn't closed could be inside an `if`, so it all stays out
    let end = open.first().copied().unwrap_or(tokens.len());
    let mut reader = Reader {
        tokens,
        ends,
        at: 0,
        checks: Vec::new(),
        saves: Vec::new(),
        found: Vec::new(),
        is_whole: is_whole && open.is_empty(),
        is_too_deep: false,
    };
    reader.block(0, end, HashSet::new(), None, 0);
    if reader.is_too_deep {
        return Script::default();
    }
    Script {
        checks: reader.checks,
        saves: reader.saves,
        is_whole: reader.is_whole,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draft::text;

    /// `res.status eq 200` is how one check is written here
    fn short(check: &Entry) -> String {
        let parts = ["expression", "operator", "value"].map(|name| text(check, name));
        parts.join(" ").trim_end().to_string()
    }

    /// The same cases as in the web app
    #[test]
    fn turns_each_script_into_checks_with_the_same_meaning_or_leaves_it_out() {
        let table: &[(&str, &[&str], bool)] = &[
            (
                r#"pm.response.to.have.status(201);"#,
                &[r#"res.status eq 201"#],
                true,
            ),
            (
                r#"pm.expect(pm.response.code).to.equal(200)
pm.expect(pm.response.code).to.be.oneOf([200, 201,])"#,
                &[r#"res.status eq 200"#, r#"res.status in 200, 201"#],
                true,
            ),
            (
                r#"pm.expect(pm.response.code).to.eql("200");"#,
                &[r#"res.status eq "200""#],
                true,
            ),
            (
                r#"pm.expect(pm.response.responseTime).to.be.below(500);"#,
                &[r#"res.responseTime lt 500"#],
                true,
            ),
            (
                r#"pm.response.to.have.header("Content-Type");pm.response.to.have.header("X-A", "1");pm.response.to.not.have.header("X-B")"#,
                &[
                    r#"res.headers['content-type'] isDefined"#,
                    r#"res.headers['x-a'] eq "1""#,
                    r#"res.headers['x-b'] isUndefined"#,
                ],
                true,
            ),
            (
                r#"pm.response.to.be.ok; pm.response.to.be.success"#,
                &[r#"res.status eq 200"#, r#"res.status between 200, 299"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.eql("7");"#,
                &[r#"res.body.a eq "7""#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.equal(7);"#,
                &[r#"res.body.a eq 7"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.equal(-1.5);"#,
                &[r#"res.body.a eq -1.5"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.equal("true");"#,
                &[r#"res.body.a eq "true""#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.equal(null);"#,
                &[r#"res.body.a eq null"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.equal("a, 'b'");"#,
                &[r#"res.body.a eq a, 'b'"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.equal("'q'");"#,
                &[r#"res.body.a eq "'q'""#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.not.equal("x");"#,
                &[r#"res.body isJson"#, r#"res.body.a neq x"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.include("x");"#,
                &[r#"res.body.a contains x"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.not.contain("x");"#,
                &[r#"res.body isJson"#, r#"res.body.a notContains x"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.exist;"#,
                &[r#"res.body.a isDefined"#, r#"res.body.a neq null"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.be.a("string");"#,
                &[r#"res.body.a isString"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.be.an("array");"#,
                &[r#"res.body.a isArray"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.be.above(1);"#,
                &[r#"res.body.a gt 1"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.be.below(1);"#,
                &[r#"res.body.a lt 1"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.be.at.least(1);"#,
                &[r#"res.body.a gte 1"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.be.at.most(1);"#,
                &[r#"res.body.a lte 1"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.be.true;"#,
                &[r#"res.body.a eq true"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.not.be.false;"#,
                &[r#"res.body isJson"#, r#"res.body.a neq false"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.be.null;"#,
                &[r#"res.body.a eq null"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.be.empty;"#,
                &[r#"res.body.a isEmpty"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.not.be.empty;"#,
                &[r#"res.body isJson"#, r#"res.body.a isNotEmpty"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.have.length(2);"#,
                &[r#"res.body.a length 2"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.have.lengthOf(2);"#,
                &[r#"res.body.a length 2"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.have.property("b");"#,
                &[r#"res.body.a.b isDefined"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.not.have.property("b");"#,
                &[r#"res.body isJson"#, r#"res.body.a.b isUndefined"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.have.property("b c", "d");"#,
                &[r#"res.body.a['b c'] eq d"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.be.oneOf(["x", "2"]);"#,
                &[r#"res.body.a in x, "2""#],
                true,
            ),
            (
                r#"var x = JSON.parse(responseBody); pm.expect(x.a.b[0]["c-d"], "why").to.be.equal(1)"#,
                &[r#"res.body.a.b[0]['c-d'] eq 1"#],
                true,
            ),
            (
                r#"pm.expect(pm.response.json().length).to.equal(2)"#,
                &[r#"res.body.length eq 2"#],
                true,
            ),
            (
                r#"tests["is ok"] = responseCode.code === 200;"#,
                &[r#"res.status eq 200"#],
                true,
            ),
            (
                r#"/* a } */ // if (x) {
 pm.response
  .to.have // .status(1)
  .status(200)
"#,
                &[r#"res.status eq 200"#],
                true,
            ),
            (
                r#"console.log("x", pm.response.json());
pm.response.to.have.status(200)"#,
                &[r#"res.status eq 200"#],
                true,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.equal("{{id}}");"#,
                &[],
                false,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.equal("${x}");"#,
                &[],
                false,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.equal(other);"#,
                &[],
                false,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.eql({ b: 1 });"#,
                &[],
                false,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.include(1);"#,
                &[],
                false,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.not.exist;"#,
                &[],
                false,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.be.a("object");"#,
                &[],
                false,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.not.be.above(1);"#,
                &[],
                false,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.equal(1).and.to.equal(2);"#,
                &[],
                false,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.equal(1) || true;"#,
                &[],
                false,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.equal(1)
  .toString();"#,
                &[],
                false,
            ),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.a).to.be.oneOf(["a,b"]);"#,
                &[],
                false,
            ),
            (r#"pm.response.to.not.have.status(200)"#, &[], false),
            (r#"pm.response.to.have.status("OK")"#, &[], false),
            (r#"pm.expect(jsonData.a).to.equal(1)"#, &[], false),
            (
                r#"const jsonData = pm.response.json();
pm.expect(jsonData.constructor).to.exist"#,
                &[],
                false,
            ),
            (
                r#"const jsonData = pm.response.json();
jsonData = jsonData.data;
pm.expect(jsonData.a).to.equal(1)"#,
                &[],
                false,
            ),
            (
                r#"const jsonData = pm.response.json();
jsonData.a.push(1); pm.expect(jsonData.a).to.have.length(1)"#,
                &[],
                false,
            ),
            (r#"if (x) { pm.response.to.have.status(200) }"#, &[], false),
            (
                r#"if (x)
  pm.response.to.have.status(200)
else
  pm.response.to.have.status(201)"#,
                &[],
                false,
            ),
            (
                r#"for (const a of b) pm.response.to.have.status(200);"#,
                &[],
                false,
            ),
            (
                r#"while (x)
{ pm.response.to.have.status(200) }"#,
                &[],
                false,
            ),
            (
                r#"do
 pm.response.to.have.status(200)
while (x)"#,
                &[],
                false,
            ),
            (
                r#"try { pm.response.to.have.status(200) } catch (e) {} finally {}"#,
                &[],
                false,
            ),
            (
                r#"function f() { pm.response.to.have.status(200) }"#,
                &[],
                false,
            ),
            (
                r#"const f = () =>
 pm.response.to.have.status(200)"#,
                &[],
                false,
            ),
            (r#"x && pm.response.to.have.status(200)"#, &[], false),
            (
                r#"x ?
 pm.response.to.have.status(200) : 0"#,
                &[],
                false,
            ),
            (r#"{ pm.response.to.have.status(200) }"#, &[], false),
            (
                r#"if (x) return;
pm.response.to.have.status(200)"#,
                &[],
                false,
            ),
            (
                r#"return
pm.response.to.have.status(200)"#,
                &[],
                false,
            ),
            (
                r#"if (x) {
 pm.response.to.have.status(200)"#,
                &[],
                false,
            ),
            (
                r#"x.match(/}/); pm.response.to.have.status(200)"#,
                &[],
                false,
            ),
            (
                r#"pm.test("async", function (done) { pm.response.to.have.status(200) })"#,
                &[],
                false,
            ),
            (
                r#"pm.test.skip("n", () => { pm.response.to.have.status(200) })"#,
                &[],
                false,
            ),
            (
                r#"if (x) { y() }
pm.response.to.have.status(200)"#,
                &[r#"res.status eq 200"#],
                false,
            ),
            (
                r#"const schema = {
 a: 1
}
pm.response.to.have.status(200)"#,
                &[r#"res.status eq 200"#],
                false,
            ),
            (
                r#"pm.response.to.have.status(200); x = /a/; pm.response.to.have.status(201)"#,
                &[r#"res.status eq 200"#],
                false,
            ),
        ];
        for (script, checks, is_whole) in table {
            let read = read(script);
            let found: Vec<_> = read.checks.iter().map(short).collect();
            assert_eq!(
                (found, read.is_whole),
                (
                    checks.iter().map(|check| check.to_string()).collect(),
                    *is_whole
                ),
                "{script}"
            );
        }
    }

    #[test]
    fn reads_tests_with_their_names_and_saved_values() {
        let script = read(
            r#"pm.test("Status is 200", function () {
  pm.response.to.have.status(200);
});
pm.test('has a token', () => {
  var jsonData = pm.response.json();
  pm.expect(jsonData.token).to.be.a("string");
  pm.environment.set("token", jsonData.token);
});
pm.test("short", () => pm.expect(pm.response.responseTime).to.be.below(900))
pm.collectionVariables.set("id", pm.response.json().items[0].id);
pm.globals.set("all", pm.response.json())"#,
        );
        assert!(script.is_whole);
        let checks: Vec<_> = script
            .checks
            .iter()
            .map(|check| (short(check), text(check, "description")))
            .collect();
        let wanted = [
            ("res.status eq 200", "Status is 200"),
            ("res.body.token isString", "has a token"),
            ("res.responseTime lt 900", "short"),
        ];
        assert_eq!(
            checks,
            wanted.map(|(check, name)| (check.to_string(), name))
        );
        let saves = script.saves.iter().map(|save| {
            let of = |part: &str, name: &str| save[part][name].as_str().unwrap().to_string();
            [
                of("variable", "name"),
                of("variable", "scope"),
                of("selector", "expression"),
            ]
        });
        let wanted = [
            ["token", "environment", "res.body.token"],
            ["id", "runtime", "res.body.items[0].id"],
            ["all", "runtime", "res.body"],
        ];
        assert_eq!(
            saves.collect::<Vec<_>>(),
            wanted.map(|save| save.map(String::from))
        );
        // A variable of one test isn't there in the next
        let script = read(
            "pm.test(\"a\", () => { const d = pm.response.json() });\npm.expect(d.a).to.equal(1)",
        );
        assert!(script.checks.is_empty() && !script.is_whole);
    }

    #[test]
    fn ends_with_hostile_scripts() {
        let nested = "pm.test(\"a\",()=>{".repeat(8000) + &"})".repeat(8000);
        assert!(read(&nested).checks.is_empty());
        for script in [
            "if(1)".repeat(30000) + "x",
            "(".repeat(100_000),
            "x".repeat(300_000),
            "é'".into(),
            "/*".into(),
        ] {
            assert!(!read(&script).is_whole);
        }
    }
}
