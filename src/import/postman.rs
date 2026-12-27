//! Collections of Postman, in the versions 2.0 and 2.1

use serde_json::{Value, json};

use super::{Folder, Import, Item, Request, Special, entry, is_name, off, scripts, typed_body};
use crate::draft::{Body, Draft, Entry, text};

/// Text of a plain value
fn word(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// A text, or several that belong together
fn joined(value: &Value, between: &str) -> String {
    match value {
        Value::Array(parts) => parts.iter().map(word).collect::<Vec<_>>().join(between),
        other => word(other),
    }
}

fn description(value: &Value) -> Option<String> {
    let text = value.as_str().or(value["content"].as_str())?;
    (!text.is_empty()).then(|| text.into())
}

fn has_scripts<'a>(events: impl IntoIterator<Item = &'a Value>) -> bool {
    let mut texts = events
        .into_iter()
        .map(|event| joined(&event["script"]["exec"], "\n"));
    texts.any(|text| !text.trim().is_empty())
}

/// None for a type that isn't supported here
fn read_auth(auth: &Value) -> Option<Value> {
    let kind = auth["type"].as_str().unwrap_or("noauth");
    // Newer collections have a list of names and values, older ones an object
    let fields = &auth[kind];
    let of = |name: &str| match fields {
        Value::Array(fields) => {
            let field = fields.iter().find(|field| field["key"] == name);
            field.map(|field| word(&field["value"])).unwrap_or_default()
        }
        _ => word(&fields[name]),
    };
    Some(match kind {
        "noauth" => Value::Null,
        "basic" => {
            json!({ "type": "basic", "username": of("username"), "password": of("password") })
        }
        "bearer" => json!({ "type": "bearer", "token": of("token") }),
        "apikey" => {
            let placement = if of("in") == "query" {
                "query"
            } else {
                "header"
            };
            json!({ "type": "apikey", "key": of("key"), "value": of("value"), "placement": placement })
        }
        "oauth2" => {
            let flow = match of("grant_type").as_str() {
                "authorization_code" | "authorization_code_with_pkce" => "authorization_code",
                "client_credentials" => "client_credentials",
                _ => return None,
            };
            let mut credentials =
                json!({ "clientId": of("clientId"), "clientSecret": of("clientSecret") });
            if of("client_authentication") == "body" {
                credentials["placement"] = "body".into();
            }
            let mut auth = json!({
                "type": "oauth2", "flow": flow, "accessTokenUrl": of("accessTokenUrl"),
                "credentials": credentials, "scope": of("scope"),
                "tokenConfig": { "placement": { "header": "Bearer" } }
            });
            if flow == "authorization_code" {
                auth["authorizationUrl"] = of("authUrl").into();
            }
            auth
        }
        _ => return None,
    })
}

pub fn read(data: &Value) -> Import {
    let mut left_out = Vec::new();
    if has_scripts(list(&data["event"])) {
        left_out.push("The scripts of the collection".into());
    }
    let mut variables = Vec::new();
    for variable in list(&data["variable"]) {
        let name = word(&variable["key"]);
        if name.is_empty() {
            continue;
        }
        if !is_name(&name) {
            left_out.push(format!("The variable \"{name}\", because of its name"));
            continue;
        }
        let mut written = entry(&name, &word(&variable["value"]));
        if variable["type"] == "secret" {
            written.shift_remove("value");
            written.insert("secret".into(), true.into());
        }
        if variable["disabled"] == true {
            written.insert("disabled".into(), true.into());
        }
        variables.push(written);
    }
    let name = word(&data["info"]["name"]);
    let (auth, items) = inside(data, "The collection", false, &mut left_out);
    Import {
        kind: "Postman collection",
        name: if name.is_empty() {
            "Imported collection".into()
        } else {
            name
        },
        description: description(&data["info"]["description"]),
        auth,
        variables,
        items,
        left_out,
    }
}

/// The login of a folder or collection, and its items. Without a login, they get what is around it: `is_around` says if
/// that is something.
fn inside(
    data: &Value,
    owner: &str,
    is_around: bool,
    left_out: &mut Vec<String>,
) -> (Value, Vec<Item>) {
    let given = &data["auth"];
    let own = read_auth(given);
    if own.is_none() {
        left_out.push(format!(
            "{owner}: its authorization, of the type {}",
            word(&given["type"])
        ));
    }
    let auth = own.unwrap_or_default();
    let inherits = !auth.is_null() || (given.is_null() && is_around);
    let mut items = Vec::new();
    for item in list(&data["item"]) {
        let name = word(&item["name"]);
        if item["item"].is_array() {
            if has_scripts(list(&item["event"])) {
                left_out.push(format!("{name}: its scripts"));
            }
            let (auth, inner) = inside(item, &name, inherits, left_out);
            items.push(Item::Folder(Folder {
                name,
                description: description(&item["description"]),
                auth,
                items: inner,
            }));
        } else if !item["request"].is_null() {
            items.push(Item::Request(Box::new(request(
                item, name, inherits, left_out,
            ))));
        }
    }
    (auth, items)
}

/// Headers, parameters and fields. Those that are switched off stay so.
fn entries(value: &Value) -> Vec<Entry> {
    let named = list(value)
        .iter()
        .filter(|item| !word(&item["key"]).is_empty());
    let entries = named.map(|item| {
        let (name, value) = (word(&item["key"]), word(&item["value"]));
        if item["disabled"] == true {
            off(&name, &value)
        } else {
            entry(&name, &value)
        }
    });
    entries.collect()
}

fn address(url: &Value) -> String {
    let mut address = match url {
        Value::String(text) => text.clone(),
        _ if url["raw"].is_string() => word(&url["raw"]),
        Value::Object(_) => {
            let query = entries(&url["query"]);
            let query = query.iter().filter(|param| param.get("disabled").is_none());
            let query: Vec<_> = query
                .map(|param| format!("{}={}", text(param, "name"), text(param, "value")))
                .collect();
            let mark = if query.is_empty() { "" } else { "?" };
            let protocol = url["protocol"].as_str().unwrap_or("https");
            let (host, path) = (joined(&url["host"], "."), joined(&url["path"], "/"));
            format!("{protocol}://{host}/{path}{mark}{}", query.join("&"))
        }
        _ => String::new(),
    };
    // Values of parts like /:id are written in the address here
    for part in entries(&url["variable"]) {
        let (name, value) = (text(&part, "name"), text(&part, "value"));
        if value.is_empty() || part.contains_key("disabled") {
            continue;
        }
        let (path, rest) = address.split_at(address.find(['?', '#']).unwrap_or(address.len()));
        let steps = path.split('/').map(|step| {
            if step.strip_prefix(':') == Some(name) {
                value
            } else {
                step
            }
        });
        address = steps.collect::<Vec<_>>().join("/") + rest;
    }
    address
}

fn request(item: &Value, name: String, inherits: bool, left_out: &mut Vec<String>) -> Request {
    let short = json!({ "url": item["request"] });
    let request = if item["request"].is_string() {
        &short
    } else {
        &item["request"]
    };
    let mut tell = |what: String| left_out.push(format!("{name}: {what}"));

    let mut headers = entries(&request["header"]);
    let kind = headers.iter().find(|header| {
        header.get("disabled").is_none()
            && text(header, "name").eq_ignore_ascii_case("content-type")
    });
    let written_kind = kind.map(|header| text(header, "value").to_string());
    let body = &request["body"];
    let mode = body["mode"].as_str().unwrap_or_default();
    let mut special = None;
    let mut content = Body::None;
    match mode {
        "urlencoded" => content = Body::Form(entries(&body["urlencoded"])),
        "graphql" => {
            let query = word(&body["graphql"]["query"]);
            let operation = word(&body["graphql"]["operationName"]);
            let starts = query.lines().filter(|line| {
                ["query", "mutation", "subscription"]
                    .iter()
                    .any(|word| line.trim_start().starts_with(word))
            });
            if !operation.is_empty() && starts.count() > 1 {
                tell(format!(
                    "that it runs {operation}. Keep only that operation in its query"
                ));
            }
            let variables = match &body["graphql"]["variables"] {
                Value::Object(all) => serde_json::to_string_pretty(all).unwrap_or_default(),
                other => word(other),
            };
            special = Some(Special::Graphql { query, variables });
        }
        "formdata" => {
            let parts = list(&body["formdata"])
                .iter()
                .filter(|part| !word(&part["key"]).is_empty());
            let parts = parts.map(|part| {
                let mut written =
                    Entry::from_iter([("name".to_string(), word(&part["key"]).into())]);
                if part["type"] == "file" {
                    let files = match &part["src"] {
                        Value::Array(files) => files.iter().map(word).collect(),
                        Value::Null => Vec::new(),
                        one => vec![word(one)],
                    };
                    let files = files
                        .iter()
                        .map(|file| file.rsplit(['/', '\\']).next().unwrap_or_default().into());
                    written.insert("type".into(), "file".into());
                    written.insert("value".into(), Value::Array(files.collect()));
                } else {
                    written.insert("type".into(), "text".into());
                    written.insert("value".into(), word(&part["value"]).into());
                }
                if part["disabled"] == true {
                    written.insert("disabled".into(), true.into());
                }
                written
            });
            special = Some(Special::Parts(parts.collect()));
        }
        _ => {
            let raw = body.as_str().or(body["raw"].as_str()).unwrap_or_default();
            if !raw.is_empty() {
                let usual = match body["options"]["raw"]["language"].as_str() {
                    Some("json") => "application/json",
                    Some("xml") => "application/xml",
                    Some("html") => "text/html",
                    Some("javascript") => "application/javascript",
                    _ => "",
                };
                let (typed, header) =
                    typed_body(written_kind.as_deref().unwrap_or(usual), raw.into());
                content = typed;
                // Its own header stays as it is written
                if let (Some(header), None) = (header, &written_kind) {
                    headers.push(entry("Content-Type", &header));
                }
            } else if !mode.is_empty() && mode != "raw" && !body[mode].is_null() {
                tell("the file in its body".into());
            }
        }
    }

    // Its tests become checks where they mean the same here. Nothing of a script is ever run.
    let events = list(&item["event"]);
    let (tests, others): (Vec<_>, Vec<_>) =
        events.iter().partition(|event| event["listen"] == "test");
    let read = tests
        .iter()
        .map(|event| scripts::read(&joined(&event["script"]["exec"], "\n")));
    let read: Vec<_> = read.collect();
    if has_scripts(others) {
        tell("the script that runs before it".into());
    }
    let is_whole = read.iter().all(|script| script.is_whole);
    let (mut checks, mut saves) = (Vec::new(), Vec::new());
    for script in read {
        checks.extend(script.checks);
        saves.extend(script.saves);
    }
    if !is_whole {
        let is_part = !checks.is_empty() || !saves.is_empty();
        tell(
            if is_part {
                "parts of its test script"
            } else {
                "its test script"
            }
            .into(),
        );
    }
    let whole = request.to_string();
    if let Some((_, rest)) = whole.split_once("{{$") {
        let made = rest.split("}}").next().unwrap_or_default();
        if !made.is_empty()
            && made
                .chars()
                .all(|letter| letter.is_ascii_alphanumeric() || letter == '_')
        {
            tell(format!(
                "the value of {{{{${made}}}}}, which only Postman fills in"
            ));
        }
    }
    let auth = if request["auth"].is_null() && inherits {
        "inherit".into()
    } else {
        read_auth(&request["auth"]).unwrap_or_else(|| {
            tell(format!(
                "its authorization, of the type {}",
                word(&request["auth"]["type"])
            ));
            Value::Null
        })
    };

    let method = word(&request["method"]);
    let mut draft = Draft::default();
    draft.method = match method.as_str() {
        "" => "GET".into(),
        method => method.to_uppercase(),
    };
    draft.headers = headers;
    draft.auth = auth;
    draft.body = content;
    draft.checks = checks;
    draft.saves = saves;
    draft.set_url(&address(&request["url"]));
    let query = entries(&request["url"]["query"]);
    let unused: Vec<_> = query
        .into_iter()
        .filter(|param| param.contains_key("disabled"))
        .collect();
    if !unused.is_empty() {
        draft.change_params(|params| params.extend(unused));
    }
    let about = description(&item["description"]).or(description(&request["description"]));
    Request {
        name: if name.is_empty() {
            "Request".into()
        } else {
            name
        },
        description: about,
        draft,
        special,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_collection() {
        let data = json!({
            "info": { "name": "Shop", "description": { "content": "About" } },
            "auth": { "type": "bearer", "bearer": [{ "key": "token", "value": "{{token}}" }] },
            "variable": [{ "key": "host", "value": "https://a.test" }, { "key": "pin", "value": "1234", "type": "secret" }, { "key": "a b" }],
            "event": [{ "listen": "prerequest", "script": { "exec": ["x()"] } }],
            "item": [
                { "name": "Users", "item": [{
                    "name": "Get / user",
                    "request": {
                        "method": "POST",
                        "header": [{ "key": "X-A", "value": "1" }, { "key": "X-B", "value": "2", "disabled": true }],
                        "url": { "raw": "{{host}}/users/:id?a=1", "variable": [{ "key": "id", "value": "7" }], "query": [{ "key": "a", "value": "1" }, { "key": "b", "value": "2", "disabled": true }] },
                        "body": { "mode": "raw", "raw": "{\"a\":1}", "options": { "raw": { "language": "json" } } }
                    },
                    "event": [{ "listen": "test", "script": { "exec": ["pm.response.to.have.status(201);", "other();"] } }]
                }] },
                { "name": "Get user", "request": "https://b.test/{{$guid}}" },
                { "name": "Files", "request": { "url": "https://b.test", "auth": { "type": "ntlm" }, "body": { "mode": "formdata", "formdata": [{ "key": "f", "type": "file", "src": "/x/a.jpg" }] } } },
                { "name": "Graph", "request": { "url": "https://b.test", "auth": { "type": "noauth" }, "method": "POST", "body": { "mode": "graphql", "graphql": { "query": "{ a }", "variables": "" } } } }
            ]
        });
        let import = super::super::read(&data.to_string()).unwrap();
        assert_eq!(
            import.contents(),
            ["4 requests in 1 folder", "2 variables", "1 check"]
        );
        assert_eq!(import.servers(), ["a.test", "b.test"]);
        assert_eq!(import.needs(), ["pin"]);
        assert_eq!(
            import.left_out,
            [
                "The scripts of the collection",
                "The variable \"a b\", because of its name",
                "Get / user: parts of its test script",
                "Get user: the value of {{$guid}}, which only Postman fills in",
                "Files: its authorization, of the type ntlm",
            ]
        );
        let project = std::collections::BTreeMap::from([
            ("token".to_string(), true),
            ("host".to_string(), false),
        ]);
        assert_eq!(import.takes(&project), [("token".to_string(), true)]);

        // The engine reads what is written
        let files = import.files();
        assert!(!files.all.iter().any(|(_, text)| text.contains("1234")));
        assert_eq!(files.first.as_deref(), Some("users/get-user.yml"));
        let all = files.all.into_iter().collect();
        let project = pingpong_core::read_project(&all).unwrap();
        assert!(project.problems.is_empty(), "{:?}", project.problems);
        assert_eq!(
            pingpong_core::request_paths(&project),
            [
                "get-user.yml",
                "files.yml",
                "graph.yml",
                "users/get-user.yml"
            ]
        );
        let request = &project.requests["users/get-user.yml"];
        let http = request.http.as_ref().unwrap();
        assert_eq!(http.url, "{{host}}/users/7?a=1");
        assert_eq!(
            (
                http.params.as_ref().unwrap().len(),
                http.headers.as_ref().unwrap().len()
            ),
            (2, 2)
        );
        assert_eq!(http.auth, Some("inherit".into()));
        assert_eq!(
            request.runtime.assertions.as_ref().unwrap()[0].operator,
            "eq"
        );
    }
}
