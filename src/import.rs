//! Collections from other tools. They are read into a tree first, so that people see what comes in before anything is
//! written.

pub mod openapi;
pub mod postman;
mod scripts;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use pingpong_core::change_file;
use serde_json::{Map, Value, json};

use crate::draft::{Body, Draft, Entry, new_entry, text};
use crate::space::slug;

/// A file could fill the memory otherwise
pub const MOST_BYTES: u64 = 50_000_000;

#[derive(Default)]
pub struct Import {
    pub kind: &'static str,
    pub name: String,
    pub description: Option<String>,
    pub auth: Value,
    pub variables: Vec<Entry>,
    pub items: Vec<Item>,
    /// What has no place here
    pub left_out: Vec<String>,
}

pub enum Item {
    Folder(Folder),
    Request(Box<Request>),
}

#[derive(Default)]
pub struct Folder {
    pub name: String,
    pub description: Option<String>,
    pub auth: Value,
    pub items: Vec<Item>,
}

pub struct Request {
    pub name: String,
    pub description: Option<String>,
    pub draft: Draft,
    /// A body that the form can't edit yet
    pub special: Option<Special>,
}

pub enum Special {
    Graphql { query: String, variables: String },
    Parts(Vec<Entry>),
}

/// The files of a collection, by their path in it
pub struct Files {
    pub all: Vec<(String, String)>,
    /// The first request
    pub first: Option<String>,
}

pub fn entry(name: &str, value: &str) -> Entry {
    let mut entry = new_entry();
    entry.insert("name".into(), name.into());
    entry.insert("value".into(), value.into());
    entry
}

pub fn off(name: &str, value: &str) -> Entry {
    let mut entry = entry(name, value);
    entry.insert("disabled".into(), true.into());
    entry
}

pub fn is_name(name: &str) -> bool {
    let is_fine = |letter: char| letter.is_ascii_alphanumeric() || "_.-".contains(letter);
    !name.is_empty() && name.chars().all(is_fine)
}

/// Reads a file of any of the known kinds
pub fn read(text: &str) -> Result<Import, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let data = serde_json::from_str::<Value>(text).or_else(|_| {
        let mut data = Value::Null;
        change_file(text, |file| data = Value::Object(file.clone()))?;
        Ok::<_, String>(data)
    });
    let data = data.map_err(|_| "This file is neither JSON nor YAML that can be read.")?;
    if openapi::is_openapi(&data) {
        return Ok(openapi::read(&data));
    }
    // Postman's own API puts the collection into another object
    let inner = data
        .get("collection")
        .filter(|inner| inner["info"].is_object());
    let data = inner.unwrap_or(&data);
    if data["info"].is_object() && data["item"].is_array() {
        return Ok(postman::read(data));
    }
    if data["info"]["_postman_id"].is_string() || data["requests"].is_array() {
        return Err(
            "This is an old Postman file. Export the collection again as Collection v2.1.".into(),
        );
    }
    Err("This is neither a Postman collection nor an OpenAPI description.".into())
}

/// Writes a new file, as somebody would by hand. JSON is YAML too, for what can't be written in this way.
fn file(all: Map<String, Value>) -> String {
    let all = Value::Object(all);
    let mut text = String::new();
    yaml(&all, 0, &mut text);
    let mut is_right = false;
    let read = change_file(&text, |read| is_right = Some(&*read) == all.as_object());
    match read {
        Ok(_) if is_right => text,
        _ => serde_json::to_string_pretty(&all).unwrap_or_default() + "\n",
    }
}

/// Writes what is inside an object or a list, each part on lines of its own
fn yaml(value: &Value, level: usize, text: &mut String) {
    let space = "  ".repeat(level);
    match value {
        Value::Object(all) => {
            for (key, value) in all {
                *text += &format!("{space}{}:", scalar(key));
                part(value, level + 1, text);
            }
        }
        Value::Array(items) => {
            for item in items {
                if item.as_object().is_none_or(Map::is_empty) {
                    *text += &format!("{space}-");
                    part(item, level + 1, text);
                    continue;
                }
                // The first field stands beside the dash
                let mut inside = String::new();
                yaml(item, level + 1, &mut inside);
                *text += &format!("{space}- {}", &inside[space.len() + 2..]);
            }
        }
        _ => {}
    }
}

fn part(value: &Value, level: usize, text: &mut String) {
    match value {
        Value::String(value) if is_block(value) => {
            *text += " |-\n";
            for line in value.split('\n') {
                if !line.is_empty() {
                    *text += &"  ".repeat(level);
                    *text += line;
                }
                text.push('\n');
            }
        }
        Value::String(value) => *text += &format!(" {}\n", scalar(value)),
        Value::Object(all) if !all.is_empty() => {
            text.push('\n');
            yaml(value, level, text);
        }
        Value::Array(all) if !all.is_empty() => {
            text.push('\n');
            yaml(value, level, text);
        }
        other => *text += &format!(" {other}\n"),
    }
}

/// Whether a text of several lines can stand there as it is
fn is_block(text: &str) -> bool {
    text.contains('\n')
        && !text.starts_with([' ', '\n'])
        && !text.ends_with('\n')
        && text
            .chars()
            .all(|letter| letter == '\n' || !letter.is_control())
}

fn scalar(text: &str) -> String {
    let is_plain = text.starts_with(|letter: char| letter.is_ascii_alphabetic() || letter == '/')
        && text
            .chars()
            .all(|letter| letter.is_ascii_alphanumeric() || " _./-".contains(letter))
        && !text.ends_with(' ')
        && !["true", "false", "null", "yes", "no", "on", "off", "y", "n"]
            .contains(&&*text.to_lowercase());
    if is_plain {
        text.into()
    } else {
        Value::from(text).to_string()
    }
}

struct Writer {
    files: Files,
    taken: BTreeSet<String>,
}

impl Writer {
    /// The first path that isn't taken, on a disk that doesn't tell upper and lower case apart
    fn free(&mut self, folder: &str, name: &str, ending: &str) -> String {
        let name = slug(name);
        let mut paths = (1..).map(|count| match count {
            1 => format!("{folder}{name}{ending}"),
            _ => format!("{folder}{name}-{count}{ending}"),
        });
        let path = paths.find(|path| self.taken.insert(path.to_lowercase()));
        path.unwrap_or_default()
    }

    fn items(&mut self, items: &[Item], folder: &str) {
        for (index, item) in items.iter().enumerate() {
            let mut info = Map::new();
            let (name, description) = match item {
                Item::Folder(folder) => (&folder.name, &folder.description),
                Item::Request(request) => (&request.name, &request.description),
            };
            info.insert("name".into(), name.clone().into());
            if let Some(description) = description {
                info.insert("description".into(), description.clone().into());
            }
            match item {
                Item::Folder(inner) => {
                    let path = self.free(folder, name, "") + "/";
                    info.insert("type".into(), "folder".into());
                    info.insert("seq".into(), (index + 1).into());
                    let mut all = Map::from_iter([("info".to_string(), Value::Object(info))]);
                    if !inner.auth.is_null() {
                        all.insert("request".into(), json!({ "auth": inner.auth }));
                    }
                    let text = file(all);
                    self.files.all.push((format!("{path}folder.yml"), text));
                    self.items(&inner.items, &path);
                }
                Item::Request(request) => {
                    let path = self.free(folder, name, ".yml");
                    let kind = match request.special {
                        Some(Special::Graphql { .. }) => "graphql",
                        _ => "http",
                    };
                    info.insert("type".into(), kind.into());
                    info.insert("seq".into(), (index + 1).into());
                    let mut all = Map::from_iter([
                        ("info".to_string(), Value::Object(info)),
                        (kind.to_string(), json!({ "method": "", "url": "" })),
                    ]);
                    let mut draft = request.draft.clone();
                    draft.part = kind.into();
                    draft.write(&mut all);
                    let body = match &request.special {
                        Some(Special::Graphql { query, variables }) => {
                            Some(json!({ "query": query, "variables": variables }))
                        }
                        Some(Special::Parts(parts)) => {
                            Some(json!({ "type": "multipart-form", "data": parts }))
                        }
                        None => None,
                    };
                    if let (Some(body), Some(details)) = (body, all[kind].as_object_mut()) {
                        details.insert("body".into(), body);
                    }
                    let text = file(all);
                    self.files.first.get_or_insert_with(|| path.clone());
                    self.files.all.push((path, text));
                }
            }
        }
    }
}

/// Everything between `{{` and `}}`
fn names_in(text: &str) -> impl Iterator<Item = &str> {
    let parts = text.split("{{").skip(1);
    parts
        .filter_map(|part| part.split_once("}}").map(|(name, _)| name))
        .filter(|name| is_name(name))
}

impl Import {
    pub fn files(&self) -> Files {
        let mut writer = Writer {
            files: Files {
                all: Vec::new(),
                first: None,
            },
            taken: BTreeSet::new(),
        };
        let mut all = Map::from_iter([
            ("opencollection".to_string(), "1.0.0".into()),
            ("info".to_string(), json!({ "name": self.name })),
        ]);
        let mut request = Map::new();
        if !self.auth.is_null() {
            request.insert("auth".into(), self.auth.clone());
        }
        if !self.variables.is_empty() {
            request.insert("variables".into(), self.variables.clone().into());
        }
        if !request.is_empty() {
            all.insert("request".into(), request.into());
        }
        if let Some(description) = &self.description {
            all.insert("docs".into(), description.clone().into());
        }
        let text = file(all);
        writer.files.all.push(("opencollection.yml".into(), text));
        writer.items(&self.items, "");
        writer.files
    }

    fn each(&self) -> Vec<&Request> {
        fn list<'a>(items: &'a [Item], all: &mut Vec<&'a Request>) {
            for item in items {
                match item {
                    Item::Folder(folder) => list(&folder.items, all),
                    Item::Request(request) => all.push(request),
                }
            }
        }
        let mut all = Vec::new();
        list(&self.items, &mut all);
        all
    }

    /// In a few words
    pub fn contents(&self) -> Vec<String> {
        fn folders(items: &[Item]) -> usize {
            let inside = items.iter().map(|item| match item {
                Item::Folder(folder) => 1 + folders(&folder.items),
                Item::Request(_) => 0,
            });
            inside.sum()
        }
        let count = |count: usize, one: &str| match count {
            1 => format!("1 {one}"),
            _ => format!("{count} {one}s"),
        };
        let mut all = vec![count(self.each().len(), "request")];
        match folders(&self.items) {
            0 => {}
            number => all[0] += &format!(" in {}", count(number, "folder")),
        }
        if !self.variables.is_empty() {
            all.push(count(self.variables.len(), "variable"));
        }
        let checks = self
            .each()
            .iter()
            .map(|request| request.draft.checks.len())
            .sum();
        if checks > 0 {
            all.push(count(checks, "check"));
        }
        all
    }

    /// The secret variables that need a value first
    pub fn needs(&self) -> Vec<String> {
        let secret = self
            .variables
            .iter()
            .filter(|variable| variable.get("secret").is_some());
        secret
            .map(|variable| text(variable, "name").to_string())
            .collect()
    }

    /// The servers that requests go to, and that hand out tokens
    pub fn servers(&self) -> Vec<String> {
        let known: HashMap<_, _> = self
            .variables
            .iter()
            .map(|variable| (text(variable, "name"), text(variable, "value")))
            .collect();
        let auths = self.auths();
        let tokens = auths.iter().flat_map(|auth| {
            ["accessTokenUrl", "authorizationUrl"]
                .map(|name| auth[name].as_str().unwrap_or_default())
        });
        let requests = self.each();
        let addresses = requests
            .iter()
            .map(|request| request.draft.url())
            .chain(tokens);
        let hosts = addresses.map(|address| {
            let mut address = address.to_string();
            // A value can use other variables
            for _ in 0..5 {
                let names: BTreeSet<String> = names_in(&address).map(String::from).collect();
                for name in names {
                    if let Some(value) = known.get(name.as_str()).filter(|value| !value.is_empty())
                    {
                        address = address.replace(&format!("{{{{{name}}}}}"), value);
                    }
                }
            }
            let rest = address
                .split_once("://")
                .map_or(address.as_str(), |(_, rest)| rest);
            let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
            host.rsplit('@').next().unwrap_or_default().to_string()
        });
        BTreeSet::from_iter(hosts.filter(|host| !host.is_empty()))
            .into_iter()
            .collect()
    }

    fn auths(&self) -> Vec<&Value> {
        fn list<'a>(items: &'a [Item], all: &mut Vec<&'a Value>) {
            for item in items {
                match item {
                    Item::Folder(folder) => {
                        all.push(&folder.auth);
                        list(&folder.items, all);
                    }
                    Item::Request(request) => all.push(&request.draft.auth),
                }
            }
        }
        let mut all = vec![&self.auth];
        list(&self.items, &mut all);
        all.retain(|auth| auth.is_object());
        all
    }

    /// Whether a password or token is written in it. The files of the project have it then.
    pub fn has_credentials(&self) -> bool {
        let secret = ["/token", "/password", "/value", "/credentials/clientSecret"];
        self.auths().iter().any(|auth| {
            let values = secret
                .iter()
                .filter_map(|place| auth.pointer(place)?.as_str());
            values
                .into_iter()
                .any(|value| !value.is_empty() && !value.contains("{{"))
        })
    }

    /// The variables of the project that its requests would use. A file from a stranger can name one, and send its value
    /// anywhere.
    pub fn takes(&self, project: &BTreeMap<String, bool>) -> Vec<(String, bool)> {
        let mut own: BTreeSet<&str> = self
            .variables
            .iter()
            .map(|variable| text(variable, "name"))
            .collect();
        for request in self.each() {
            let saves = request.draft.saves.iter();
            own.extend(saves.filter_map(|save| save.get("variable")?["name"].as_str()));
        }
        let files = self.files();
        let used: BTreeSet<&str> = files
            .all
            .iter()
            .flat_map(|(_, text)| names_in(text))
            .collect();
        let taken = used.into_iter().filter(|name| !own.contains(name));
        taken
            .filter_map(|name| Some((name.to_string(), *project.get(name)?)))
            .collect()
    }
}

/// The body for a text of this type, and the header that it needs when PingPong would send another one
fn typed_body(kind: &str, content: String) -> (Body, Option<String>) {
    let name = kind
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    let (part, own) = if name.contains("json") {
        ("json", "application/json")
    } else if name.contains("xml") {
        ("xml", "application/xml")
    } else {
        ("text", "text/plain")
    };
    let header = (!kind.is_empty() && !kind.eq_ignore_ascii_case(own)).then(|| kind.to_string());
    (
        Body::Text {
            kind: part.into(),
            text: content,
        },
        header,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_yaml_that_says_the_same() {
        let all = json!({
            "info": { "name": "a: b", "seq": 1, "empty": {}, "none": [] },
            "list": [{ "name": "x", "value": "{\n  \"a\": 1\n}" }, "no", "", null, true, "1", [["y"]]],
            "odd": ["\n x", "a\n", "tab\there\nand", "é # x", "{{host}}/a"],
        });
        let text = file(all.as_object().unwrap().clone());
        assert!(
            text.starts_with("info:\n  name: \"a: b\"\n") && text.contains("value: |-\n      {\n"),
            "{text}"
        );
        let mut read = Map::new();
        change_file(&text, |file| read = file.clone()).unwrap();
        assert_eq!(Value::Object(read), all);
    }
}
