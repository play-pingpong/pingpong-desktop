//! What the form of a request shows, and how it gets back into the file

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// An entry of a list as the file has it, together with the fields that the form doesn't show
pub type Entry = Map<String, Value>;

/// The parts of a request that can be edited. The rest of the file isn't touched.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    /// `http` or `graphql`, or `request` for what a collection or folder gives to its requests
    pub part: String,
    pub method: String,
    /// The query in it is what gets sent. `params` repeats it, as the format wants.
    url: String,
    /// Query and path parameters
    params: Vec<Entry>,
    pub headers: Vec<Entry>,
    /// The login: nothing, `inherit`, or an object with its type
    pub auth: Value,
    pub body: Body,
    pub checks: Vec<Entry>,
    /// What is saved from the response
    pub saves: Vec<Entry>,
    /// Of a collection or folder
    pub variables: Vec<Entry>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Body {
    #[default]
    None,
    /// Text of the type `json`, `text` or `xml`
    Text {
        kind: String,
        text: String,
    },
    Form(Vec<Entry>),
    /// What the form can't edit, such as files and GraphQL. It stays as it is.
    Other,
}

pub fn text<'a>(entry: &'a Entry, name: &str) -> &'a str {
    entry.get(name).and_then(Value::as_str).unwrap_or_default()
}

pub fn is_on(entry: &Entry) -> bool {
    entry.get("disabled") != Some(&Value::Bool(true))
}

pub fn switch(entry: &mut Entry, is_on: bool) {
    if is_on {
        entry.shift_remove("disabled");
    } else {
        entry.insert("disabled".into(), true.into());
    }
}

pub fn new_entry() -> Entry {
    Entry::from_iter([("name".into(), "".into()), ("value".into(), "".into())])
}

fn is_path(entry: &Entry) -> bool {
    text(entry, "type") == "path"
}

impl Draft {
    pub fn read(file: &Map<String, Value>) -> Self {
        let is_graphql = file
            .get("info")
            .is_some_and(|info| info["type"] == "graphql");
        let part = if is_graphql { "graphql" } else { "http" };
        Self::read_part(file, part)
    }

    pub fn read_part(file: &Map<String, Value>, part: &str) -> Self {
        let details = file.get(part).unwrap_or(&Value::Null);
        let of = |name: &str| details[name].as_str().unwrap_or_default().to_string();
        let runtime = file.get("runtime").unwrap_or(&Value::Null);
        let body = &details["body"];
        let kind = body["type"].as_str().unwrap_or_default();
        Draft {
            part: part.into(),
            method: of("method"),
            url: of("url"),
            params: entries(&details["params"]),
            headers: entries(&details["headers"]),
            auth: details["auth"].clone(),
            checks: entries(&runtime["assertions"]),
            saves: entries(&runtime["actions"]),
            variables: entries(&details["variables"]),
            body: match kind {
                "json" | "text" | "xml" => Body::Text {
                    kind: kind.into(),
                    text: body["data"].as_str().unwrap_or_default().into(),
                },
                "form-urlencoded" => Body::Form(entries(&body["data"])),
                _ if body.is_null() => Body::None,
                _ => Body::Other,
            },
        }
    }

    /// Without the entries that have no name yet, which a file can't have
    pub fn without_unnamed(&self) -> Self {
        let mut draft = self.clone();
        let is_named = |entry: &Entry| !text(entry, "name").trim().is_empty();
        draft.params.retain(is_named);
        draft.headers.retain(is_named);
        draft.variables.retain(is_named);
        draft.saves.retain(|save| {
            let name = save.get("variable").and_then(|it| it["name"].as_str());
            name.is_some_and(|name| !name.is_empty())
        });
        if let Body::Form(fields) = &mut draft.body {
            fields.retain(is_named);
        }
        draft
    }

    /// Puts it into the file. What is the same as before stays exactly as it is written there.
    pub fn write(&self, file: &mut Map<String, Value>) {
        let new = self.without_unnamed();
        let old = Draft::read_part(file, &new.part);
        if new == old {
            return;
        }
        for (name, new, old) in [
            ("assertions", new.checks, old.checks),
            ("actions", new.saves, old.saves),
        ] {
            if new == old {
                continue;
            }
            let runtime = file.entry("runtime").or_insert_with(|| json!({}));
            if runtime.is_null() {
                *runtime = json!({});
            }
            let Some(runtime) = runtime.as_object_mut() else {
                continue;
            };
            if new.is_empty() {
                runtime.shift_remove(name);
            } else {
                runtime.insert(name.into(), new.into());
            }
            if runtime.is_empty() {
                file.shift_remove("runtime");
            }
        }
        let details = file.entry(new.part).or_insert_with(|| json!({}));
        if details.is_null() {
            *details = json!({});
        }
        let Some(details) = details.as_object_mut() else {
            return;
        };
        if new.method != old.method {
            details.insert("method".into(), new.method.into());
        }
        if new.url != old.url {
            details.insert("url".into(), new.url.into());
        }
        for (name, new, old) in [
            ("params", new.params, old.params),
            ("headers", new.headers, old.headers),
            ("variables", new.variables, old.variables),
        ] {
            if new.is_empty() && !old.is_empty() {
                details.shift_remove(name);
            } else if new != old {
                details.insert(name.into(), new.into());
            }
        }
        if new.auth.is_null() && !old.auth.is_null() {
            details.shift_remove("auth");
        } else if new.auth != old.auth {
            details.insert("auth".into(), new.auth);
        }
        if new.body == old.body {
            return;
        }
        let (kind, data) = match new.body {
            Body::None => return drop(details.shift_remove("body")),
            Body::Other => return,
            Body::Text { kind, text } => (kind, text.into()),
            Body::Form(fields) => ("form-urlencoded".into(), fields.into()),
        };
        // Fields of the body that the form doesn't show stay with it
        let mut body = details
            .get("body")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        body.insert("type".into(), kind.into());
        body.insert("data".into(), data);
        details.insert("body".into(), body.into());
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn params(&self) -> &[Entry] {
        &self.params
    }

    /// Takes a new address, and lists the parameters that are in it
    pub fn set_url(&mut self, url: &str) {
        if url == self.url {
            return;
        }
        self.url = url.into();
        let mut pairs = pairs(url).into_iter();
        let mut names = path_names(url);
        self.params.retain_mut(|entry| {
            if is_path(entry) {
                let place = names.iter().position(|name| name == text(entry, "name"));
                return place.map(|place| names.remove(place)).is_some();
            }
            if !is_on(entry) {
                return true;
            }
            let Some((name, value)) = pairs.next() else {
                return false;
            };
            entry.insert("name".into(), name.into());
            entry.insert("value".into(), value.into());
            true
        });
        let entry = |name: String, value: String, kind: &str| {
            Entry::from_iter([
                ("name".into(), name.into()),
                ("value".into(), value.into()),
                ("type".into(), kind.into()),
            ])
        };
        self.params
            .extend(pairs.map(|(name, value)| entry(name, value, "query")));
        self.params.extend(
            names
                .into_iter()
                .map(|name| entry(name, String::new(), "path")),
        );
    }

    /// Changes the parameters, and the query in the address along with them
    pub fn change_params(&mut self, change: impl FnOnce(&mut Vec<Entry>)) {
        change(&mut self.params);
        for entry in self.params.iter_mut().filter(|entry| !is_path(entry)) {
            entry.entry("type").or_insert("query".into());
            for (field, more) in [("name", "="), ("value", "")] {
                let safe = encode(text(entry, field), more);
                entry.insert(field.into(), safe.into());
            }
        }
        let (rest, fragment) = match self.url.split_once('#') {
            Some((rest, fragment)) => (rest, format!("#{fragment}")),
            None => (self.url.as_str(), String::new()),
        };
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        let written: Vec<&str> = query.split('&').collect();
        let sent = self
            .params
            .iter()
            .filter(|entry| !is_path(entry) && is_on(entry) && !text(entry, "name").is_empty());
        let query: Vec<String> = sent
            .map(|entry| {
                let pair = (
                    text(entry, "name").to_string(),
                    text(entry, "value").to_string(),
                );
                // `?flag` isn't the same as `?flag=` for every server, so it stays as it was
                let same = written.iter().find(|written| split(written) == pair);
                same.map_or_else(
                    || format!("{}={}", pair.0, pair.1),
                    |written| written.to_string(),
                )
            })
            .collect();
        let mark = if query.is_empty() { "" } else { "?" };
        self.url = format!("{path}{mark}{}{fragment}", query.join("&"));
    }
}

fn entries(list: &Value) -> Vec<Entry> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.as_object().cloned())
        .collect()
}

fn split(pair: &str) -> (String, String) {
    let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
    (name.into(), value.into())
}

/// Name and value of each query parameter, exactly as they are written
fn pairs(url: &str) -> Vec<(String, String)> {
    let url = url.split('#').next().unwrap_or_default();
    let query = url.split_once('?').map_or("", |(_, query)| query);
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(split)
        .collect()
}

/// The `id` in `/users/:id`
fn path_names(url: &str) -> Vec<String> {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let mut names = Vec::new();
    // The part before the first slash can be `https:` or `{{baseUrl}}`
    for name in path
        .split('/')
        .skip(1)
        .filter_map(|part| part.strip_prefix(':'))
    {
        if !name.is_empty() && !names.iter().any(|other| other == name) {
            names.push(name.to_string());
        }
    }
    names
}

/// What would end the parameter, or the whole query, can't be in it as it is
fn encode(text: &str, more: &str) -> String {
    let encode = |letter: char| match letter {
        '&' => "%26".into(),
        '#' => "%23".into(),
        ' ' => "%20".into(),
        _ if more.contains(letter) => format!("%{:02X}", letter as u32),
        _ => letter.to_string(),
    };
    text.chars().map(encode).collect()
}

/// What carries a login. What is typed there is saved in the file, where others can read it.
pub fn is_secret(entry: &Entry) -> bool {
    let name = text(entry, "name").to_lowercase();
    let is_login = [
        "authorization",
        "cookie",
        "token",
        "secret",
        "password",
        "api-key",
        "apikey",
    ];
    let value = text(entry, "value").trim();
    !value.is_empty() && !value.contains("{{") && is_login.iter().any(|word| name.contains(word))
}

#[cfg(test)]
mod tests {
    use pingpong_core::change_file;

    use super::*;

    const FILE: &str = r#"info:
  type: http
http:
  method: GET
  url: "{{baseUrl}}/users/:id?verbose=true&flag#top"
  params:
    - name: id
      value: "{{userId}}"
      type: path
      description: Who
    - name: old
      value: "1"
      type: query
      disabled: true
    - name: verbose
      value: "true"
      type: query
    - name: flag
      value: ""
      type: query
  headers:
    - name: accept # always
      value: text/plain
"#;

    fn draft(file: &str) -> Draft {
        let mut draft = Draft::default();
        change_file(file, |file| draft = Draft::read(file)).unwrap();
        draft
    }

    fn shown(draft: &Draft) -> Vec<(&str, &str, bool)> {
        draft
            .params
            .iter()
            .map(|entry| (text(entry, "name"), text(entry, "value"), is_on(entry)))
            .collect()
    }

    #[test]
    fn an_untouched_request_stays_the_same() {
        let same = draft(FILE);
        assert_eq!(change_file(FILE, |file| same.write(file)).unwrap(), FILE);
        // An entry without a name isn't written, but doesn't get lost while somebody types
        let mut added = same.clone();
        added.headers.push(new_entry());
        assert_eq!(change_file(FILE, |file| added.write(file)).unwrap(), FILE);
        assert_eq!(added.without_unnamed(), same);
    }

    #[test]
    fn parameters_follow_the_address() {
        let mut request = draft(FILE);
        request.set_url("{{baseUrl}}/users/:id/posts/:post?verbose=false&page=2");
        let expected = [
            ("id", "{{userId}}", true),
            ("old", "1", false),
            ("verbose", "false", true),
            ("page", "2", true),
            ("post", "", true),
        ];
        assert_eq!(shown(&request), expected);
        assert_eq!(text(&request.params[0], "description"), "Who");
        request.set_url("https://a.test:8080/x");
        assert_eq!(shown(&request), [("old", "1", false)]);
    }

    #[test]
    fn the_address_follows_the_parameters() {
        let mut request = draft(FILE);
        request.change_params(|params| switch(&mut params[1], true));
        assert_eq!(
            request.url,
            "{{baseUrl}}/users/:id?old=1&verbose=true&flag#top"
        );
        request.change_params(|params| drop(params[2].insert("value".into(), "a&b #{{c}}".into())));
        assert_eq!(
            request.url,
            "{{baseUrl}}/users/:id?old=1&verbose=a%26b%20%23{{c}}&flag#top"
        );
        // Not in the address before it has a name
        request.change_params(|params| params.push(new_entry()));
        assert!(request.url.ends_with("&flag#top"));
        request.change_params(|params| params.retain(is_path));
        assert_eq!(request.url, "{{baseUrl}}/users/:id#top");
        assert!(pingpong_core::clean_url("https://a.test/?q=a%26b%20%23c").is_ok());
    }

    #[test]
    fn changes_the_body() {
        let mut request = draft(FILE);
        request.body = Body::Text {
            kind: "json".into(),
            text: "{\n  \"a\": 1\n}".into(),
        };
        let text = change_file(FILE, |file| request.write(file)).unwrap();
        assert!(
            text.starts_with(FILE)
                && text.contains("  body:\n    type: json\n    data: |-\n      {\n"),
            "{text}"
        );
        request.body = Body::None;
        assert_eq!(
            change_file(&text, |file| request.write(file)).unwrap(),
            FILE
        );

        // What the form can't show stays
        let files = "info:\n  type: http\nhttp:\n  method: POST\n  url: a\n  body:\n    type: multipart-form\n    data: []\n";
        let mut request = draft(files);
        assert_eq!(request.body, Body::Other);
        request.method = "PUT".into();
        assert_eq!(
            change_file(files, |file| request.write(file)).unwrap(),
            files.replace("POST", "PUT")
        );
    }

    #[test]
    fn warns_about_a_typed_login() {
        let header = |name: &str, value: &str| {
            Entry::from_iter([("name".into(), name.into()), ("value".into(), value.into())])
        };
        assert!(is_secret(&header("Authorization", "Bearer abc")));
        assert!(!is_secret(&header("Authorization", "Bearer {{token}}")));
        assert!(
            !is_secret(&header("Accept", "text/plain")) && !is_secret(&header("X-Api-Key", " "))
        );
    }

    #[test]
    fn writes_the_login_and_what_comes_after() {
        let file = "info:\n  type: http\nhttp:\n  method: GET\n  url: https://a.test\nruntime:\n  scripts: [] # theirs\n";
        let mut draft = draft(file);
        draft.auth = json!({ "type": "bearer", "token": "{{token}}" });
        draft
            .checks
            .push(crate::checks::new_check(crate::checks::STATUS));
        // One without a name yet stays in the form
        draft.saves.push(crate::checks::new_save());
        let text = change_file(file, |file| draft.write(file)).unwrap();
        assert!(
            text.contains("scripts: [] # theirs") && !text.contains("actions"),
            "{text}"
        );
        assert!(
            text.contains("token: \"{{token}}\"") && text.contains("expression: res.status"),
            "{text}"
        );
        let mut again = self::draft(&text);
        assert_eq!(again, draft.without_unnamed());
        again.auth = Value::Null;
        again.checks.clear();
        assert_eq!(change_file(&text, |file| again.write(file)).unwrap(), file);
    }
}
