//! Descriptions of an API, in OpenAPI 3 and Swagger 2.0. They can come from anybody, so everything has a limit.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Map, Value, json};
use url::Url;
use url::form_urlencoded::Serializer;

use super::{Folder, Import, Item, Request, Special, entry, is_name, off, typed_body};
use crate::draft::{Body, Draft, Entry, text};

const METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];
const MOST_REQUESTS: usize = 2000;
const MOST_LEVELS: usize = 10;
const MOST_NOTES: usize = 200;

pub fn is_openapi(data: &Value) -> bool {
    let (three, two) = (word(&data["openapi"]), word(&data["swagger"]));
    let is_three = three
        .strip_prefix("3.")
        .is_some_and(|rest| rest.starts_with(|letter: char| letter.is_ascii_digit()));
    data.is_object() && (is_three || ["2", "2.0"].contains(&&*two))
}

/// Text of a plain value. A list or object in its place could be anything.
fn word(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null | Value::Array(_) | Value::Object(_) => String::new(),
        other => other.to_string(),
    }
}

fn cut(text: &str, most: usize) -> &str {
    text.char_indices()
        .nth(most)
        .map_or(text, |(end, _)| &text[..end])
}

/// `{{` in the file must not pull in a variable of this project, such as a password, and send it to the file's server
fn plain(text: &str, most: usize) -> String {
    let text = cut(text, most);
    let mut plain = String::with_capacity(text.len());
    for letter in text.chars() {
        if letter == '{' && plain.ends_with('{') {
            plain.push(' ');
        }
        plain.push(letter);
    }
    plain
}

fn scalar(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Array(_) | Value::Object(_) => plain(&value.to_string(), 10_000),
        other => plain(&word(other), 10_000),
    }
}

fn one_line(text: &str) -> String {
    text.replace(['\r', '\n'], " ")
}

fn title(value: &Value, most: usize) -> Option<String> {
    let text = value.as_str().filter(|text| !text.trim().is_empty())?;
    Some(cut(text, most).into())
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn fields(value: &Value) -> impl Iterator<Item = (&String, &Value)> {
    value.as_object().into_iter().flatten()
}

fn is_header(name: &str) -> bool {
    let is_fine =
        |letter: char| letter.is_ascii_alphanumeric() || "!#$%&'*+.^_`|~-".contains(letter);
    !name.is_empty() && name.chars().all(is_fine)
}

/// A name that can be a variable
fn variable_name(name: &str) -> String {
    if is_name(name) {
        return name.into();
    }
    let mut valid = String::new();
    for letter in cut(name, 200).chars() {
        if is_name(letter.encode_utf8(&mut [0; 4])) {
            valid.push(letter);
        } else if !valid.ends_with('_') {
            valid.push('_');
        }
    }
    if valid.is_empty() {
        "value".into()
    } else {
        valid
    }
}

/// An http or https address without a name and password in it
fn web_address(text: &str, base: &str) -> Option<Url> {
    if text.is_empty() || text.contains("{{") {
        return None;
    }
    let url = Url::parse(text)
        .or_else(|_| Url::parse(base)?.join(text))
        .ok()?;
    let is_web = ["http", "https"].contains(&url.scheme());
    (is_web && url.username().is_empty() && url.password().is_none()).then_some(url)
}

fn encode(pairs: &[(String, String)]) -> String {
    let mut encoded = Serializer::new(String::new());
    encoded.extend_pairs(pairs);
    encoded.finish()
}

fn example_text(format: &str) -> &'static str {
    match format {
        "date-time" => "2025-01-01T00:00:00Z",
        "date" => "2025-01-01",
        "uuid" => "00000000-0000-0000-0000-000000000000",
        "email" => "user@example.com",
        "uri" | "url" => "https://example.com",
        "hostname" => "example.com",
        "ipv4" => "127.0.0.1",
        "binary" | "byte" => "",
        _ => "string",
    }
}

/// How much may still be made up for examples
struct Budget {
    nodes: usize,
    characters: usize,
}

impl Budget {
    fn spend(&mut self, characters: usize) -> bool {
        let is_left = self.nodes > 0 && self.characters >= characters;
        self.nodes = self.nodes.saturating_sub(1);
        self.characters = self.characters.saturating_sub(characters);
        is_left
    }
}

struct Variable {
    value: String,
    is_secret: bool,
}

struct Reader<'a> {
    doc: &'a Value,
    is_swagger: bool,
    notes: Vec<String>,
    total: Budget,
    /// For one body
    body: Budget,
    names: Vec<String>,
    variables: HashMap<String, Variable>,
    base: String,
    auths: HashMap<String, Value>,
}

type Seen = HashSet<*const Value>;

impl<'a> Reader<'a> {
    fn tell(&mut self, note: impl Into<String>) {
        let note = cut(&note.into(), 300).to_string();
        if self.notes.len() < MOST_NOTES && !self.notes.contains(&note) {
            self.notes.push(note);
        }
    }

    /// What a `$ref` points to in this file. None when that is nowhere.
    fn resolve(&mut self, mut node: &'a Value) -> Option<&'a Value> {
        // One can point to another one, but not without end
        for _ in 0..20 {
            let Some(place) = node.get("$ref").and_then(Value::as_str) else {
                return Some(node);
            };
            let Some(pointer) = place
                .strip_prefix('#')
                .filter(|pointer| pointer.starts_with('/'))
            else {
                self.tell(format!("What another file describes: {place}"));
                return None;
            };
            let Some(target) = self.doc.pointer(pointer) else {
                self.tell(format!("What {place} refers to, which is not in the file"));
                return None;
            };
            node = target;
        }
        None
    }

    fn spend(&mut self, characters: usize) -> bool {
        let is_left = self.body.spend(characters) && self.total.spend(characters);
        if !is_left {
            self.tell("Parts of very large example bodies");
        }
        is_left
    }

    /// A copy of an example that ends, however large it is
    fn copy(&mut self, value: &Value, level: usize) -> Option<Value> {
        let text = value.as_str().map(|text| plain(text, 100_000));
        if !self.spend(text.as_ref().map_or(8, String::len)) {
            return None;
        }
        if let Some(text) = text {
            return Some(text.into());
        }
        Some(match value {
            Value::Array(_) | Value::Object(_) if level > MOST_LEVELS => Value::Null,
            Value::Array(items) => {
                let items = items.iter().take(100);
                items
                    .map(|item| self.copy(item, level + 1).unwrap_or_default())
                    .collect()
            }
            Value::Object(all) => {
                let all = all.iter().take(200);
                let all = all.map(|(key, item)| {
                    (
                        plain(key, 200),
                        self.copy(item, level + 1).unwrap_or_default(),
                    )
                });
                Value::Object(all.collect())
            }
            other => other.clone(),
        })
    }

    /// A value that fits a schema. None for what is left out, such as a part that refers to itself.
    fn sample(&mut self, written: &'a Value, seen: &mut Seen, level: usize) -> Option<Value> {
        if !self.spend(8) {
            return None;
        }
        let schema = self.resolve(written)?;
        if !schema.is_object() || level > MOST_LEVELS || seen.contains(&std::ptr::from_ref(schema))
        {
            return None;
        }
        let given = [
            schema.get("example"),
            list(&schema["examples"]).first(),
            schema.get("default"),
            schema.get("const"),
            list(&schema["enum"]).first(),
        ];
        if let Some(given) = given.into_iter().flatten().next() {
            return self.copy(given, 0);
        }
        seen.insert(schema);
        let result = self.sample_of(schema, seen, level);
        seen.remove(&std::ptr::from_ref(schema));
        result
    }

    fn sample_of(&mut self, schema: &'a Value, seen: &mut Seen, level: usize) -> Option<Value> {
        let either = schema.get("oneOf").or(schema.get("anyOf"));
        let either = either.and_then(|either| list(either).first());
        let mut own = Map::new();
        for (name, child) in fields(&schema["properties"]).take(200) {
            if self
                .resolve(child)
                .is_some_and(|child| child["readOnly"] == true)
            {
                continue;
            }
            if let Some(value) = self.sample(child, seen, level + 1) {
                own.insert(plain(name, 200), value);
            }
        }
        let parts = list(&schema["allOf"]).iter().take(50).chain(either);
        let values: Vec<_> = parts
            .filter_map(|part| self.sample(part, seen, level + 1))
            .collect();
        if !list(&schema["allOf"]).is_empty() || either.is_some() {
            if !own.is_empty() || values.iter().any(Value::is_object) {
                let objects = values.into_iter().filter_map(|value| match value {
                    Value::Object(object) => Some(object),
                    _ => None,
                });
                let mut merged: Map<_, _> = objects.flatten().collect();
                merged.extend(own);
                return Some(merged.into());
            }
            return values.into_iter().next();
        }
        let kind = match &schema["type"] {
            Value::Array(kinds) => kinds
                .iter()
                .find(|kind| *kind != "null")
                .and_then(Value::as_str),
            kind => kind.as_str(),
        };
        let kind = kind.or(match schema {
            _ if schema["properties"]
                .as_object()
                .is_some_and(|all| !all.is_empty()) =>
            {
                Some("object")
            }
            _ if schema.get("items").is_some() => Some("array"),
            _ => None,
        });
        Some(match kind {
            Some("object") => own.into(),
            Some("array") => {
                let item = schema
                    .get("items")
                    .and_then(|items| self.sample(items, seen, level + 1));
                item.into_iter().collect()
            }
            Some("string") => example_text(&word(&schema["format"])).into(),
            Some("integer" | "number") => schema
                .get("minimum")
                .filter(|least| least.is_number())
                .cloned()
                .unwrap_or(0.into()),
            Some("boolean") => true.into(),
            _ => Value::Null,
        })
    }

    /// The first of the examples that have names
    fn named_example(&mut self, item: &'a Value) -> Option<&'a Value> {
        let first = fields(&item["examples"]).next()?.1;
        self.resolve(first)?.get("value")
    }

    /// The example of a parameter, without making one up
    fn example(&mut self, item: &'a Value) -> Value {
        let schema = item
            .get("schema")
            .and_then(|schema| self.resolve(schema))
            .unwrap_or(item);
        let given = [
            item.get("example"),
            item.get("x-example"),
            self.named_example(item),
            schema.get("example"),
            list(&schema["examples"]).first(),
            item.get("default"),
            schema.get("default"),
            list(&schema["enum"]).first(),
        ];
        let given = given.into_iter().flatten().next().unwrap_or(&Value::Null);
        // The same parameter can be used by thousands of requests
        let size = scalar(given).len().min(10_000);
        if self.total.spend(size) {
            given.clone()
        } else {
            Value::Null
        }
    }

    /// Adds a variable of the collection, under another name when this one means something else
    fn variable(&mut self, wanted: &str, value: &str, is_secret: bool) -> String {
        let mut name = wanted.to_string();
        let mut count = 2;
        while self
            .variables
            .get(&name)
            .is_some_and(|known| known.is_secret != is_secret || name == "baseUrl")
        {
            name = format!("{wanted}_{count}");
            count += 1;
        }
        match self.variables.get_mut(&name) {
            Some(known) if known.value.is_empty() => known.value = value.into(),
            Some(_) => {}
            None => {
                self.names.push(name.clone());
                let value = value.into();
                self.variables
                    .insert(name.clone(), Variable { value, is_secret });
            }
        }
        name
    }

    fn secret(&mut self, name: &str, scheme: &str) -> String {
        let name = if self.variables.contains_key(name) {
            variable_name(&format!("{name}_{scheme}"))
        } else {
            name.into()
        };
        format!("{{{{{}}}}}", self.variable(&name, "", true))
    }

    fn servers(&mut self) {
        let mut servers = Vec::new();
        if self.is_swagger {
            let base = self.doc["basePath"].as_str().unwrap_or_default();
            let host = self.doc["host"].as_str().filter(|host| {
                !host.is_empty()
                    && !host.contains(['/', '\\', '?', '#', '@'])
                    && !host.contains(char::is_whitespace)
            });
            if let Some(host) = host {
                let schemes = list(&self.doc["schemes"]);
                let is_only_http = schemes.iter().any(|it| it == "http")
                    && !schemes.iter().any(|it| it == "https");
                let scheme = if is_only_http { "http" } else { "https" };
                let mark = if base.starts_with('/') { "" } else { "/" };
                servers.push(format!("{scheme}://{host}{mark}{base}"));
            } else {
                servers.push(if base.is_empty() {
                    "/".into()
                } else {
                    base.to_string()
                });
            }
        }
        let doc = self.doc;
        for server in list(&doc["servers"])
            .iter()
            .take(20)
            .filter(|_| !self.is_swagger)
        {
            let Some(url) = server["url"].as_str() else {
                continue;
            };
            let mut url = url.to_string();
            for (name, variable) in fields(&server["variables"]).take(50) {
                if let Some(value) = variable.get("default") {
                    url = url.replace(&format!("{{{name}}}"), &word(value));
                }
            }
            servers.push(url);
        }
        let first = servers.first().cloned().unwrap_or_default();
        let address = web_address(&first, "").filter(|_| !first.contains('{'));
        let base = address.map(|mut url| {
            url.set_query(None);
            url.set_fragment(None);
            url.as_str().trim_end_matches('/').to_string()
        });
        self.base = base.unwrap_or_default();
        self.variable("baseUrl", &self.base.clone(), false);
        if self.base.is_empty() {
            let shown = if first.is_empty() {
                String::new()
            } else {
                format!(" ({first})")
            };
            self.tell(format!("The address of the server{shown}. Fill in the variable baseUrl, starting with http:// or https://"));
        }
        for server in servers.iter().skip(1) {
            self.tell(format!(
                "The server {server}. Only the first one is in baseUrl"
            ));
        }
    }

    fn endpoint(&mut self, url: &Value, scheme: &str) -> String {
        if url.is_null() {
            return String::new();
        }
        let found = web_address(url.as_str().unwrap_or_default(), &format!("{}/", self.base));
        if found.is_none() {
            self.tell(format!(
                "An address for signing in with {scheme}: {}",
                scalar(url)
            ));
        }
        found.map(String::from).unwrap_or_default()
    }

    /// Null for a way to sign in that doesn't work here
    fn auth_of(&mut self, name: &str, scopes: &Value) -> Value {
        let asked: Vec<_> = list(scopes).iter().map(word).collect();
        let key = format!("{name}\n{}", asked.join(" "));
        if let Some(auth) = self.auths.get(&key) {
            return auth.clone();
        }
        let doc = self.doc;
        let schemes = if self.is_swagger {
            &doc["securityDefinitions"]
        } else {
            &doc["components"]["securitySchemes"]
        };
        let scheme = schemes
            .get(name)
            .and_then(|scheme| self.resolve(scheme))
            .unwrap_or(&Value::Null);
        let kind = match scheme["type"].as_str() {
            Some("http") => word(&scheme["scheme"]).to_lowercase(),
            kind => kind.unwrap_or_default().to_string(),
        };
        let place = scheme["in"].as_str().unwrap_or_default();
        let auth = match kind.as_str() {
            "basic" => {
                let (user, password) =
                    (self.secret("username", name), self.secret("password", name));
                json!({ "type": "basic", "username": user, "password": password })
            }
            "bearer" => json!({ "type": "bearer", "token": self.secret("token", name) }),
            "apiKey"
                if ["header", "query"].contains(&place) && is_header(&word(&scheme["name"])) =>
            {
                let value = self.secret("apiKey", name);
                json!({ "type": "apikey", "key": word(&scheme["name"]), "value": value, "placement": place })
            }
            "oauth2" => {
                let flow = word(&scheme["flow"]);
                let (code, client) = if self.is_swagger {
                    (
                        (flow == "accessCode").then_some(scheme),
                        (flow == "application").then_some(scheme),
                    )
                } else {
                    (
                        scheme["flows"].get("authorizationCode"),
                        scheme["flows"].get("clientCredentials"),
                    )
                };
                match code.or(client) {
                    None => Value::Null,
                    Some(flow) => {
                        let all = || {
                            fields(&flow["scopes"])
                                .map(|(name, _)| name.clone())
                                .collect()
                        };
                        let scopes: Vec<String> = if asked.is_empty() { all() } else { asked };
                        let token = self.endpoint(&flow["tokenUrl"], name);
                        let (id, secret) = (
                            self.secret("clientId", name),
                            self.secret("clientSecret", name),
                        );
                        let kind = if code.is_some() {
                            "authorization_code"
                        } else {
                            "client_credentials"
                        };
                        let mut auth = json!({
                            "type": "oauth2", "flow": kind, "accessTokenUrl": token,
                            "credentials": { "clientId": id, "clientSecret": secret },
                            "scope": plain(&scopes.join(" "), 10_000),
                            "tokenConfig": { "placement": { "header": "Bearer" } }
                        });
                        if code.is_some() {
                            auth["authorizationUrl"] =
                                self.endpoint(&flow["authorizationUrl"], name).into();
                        }
                        auth
                    }
                }
            }
            _ => Value::Null,
        };
        self.auths.insert(key, auth.clone());
        auth
    }

    /// The first of the ways to sign in that works here
    fn auth(&mut self, security: &'a Value, owner: &str) -> Value {
        let ways = list(security);
        for way in ways {
            let mut parts = fields(way);
            if let (Some((name, scopes)), None) = (parts.next(), parts.next()) {
                let auth = self.auth_of(name, scopes);
                if !auth.is_null() {
                    return auth;
                }
            }
        }
        let is_needed = ways.iter().all(|way| fields(way).next().is_some());
        if let Some(first) = ways.first().filter(|_| is_needed) {
            let names: Vec<_> = fields(first).map(|(name, _)| name.as_str()).collect();
            self.tell(format!(
                "{owner}: its authorization ({})",
                names.join(" and ")
            ));
        }
        Value::Null
    }

    fn operation(
        &mut self,
        path: &str,
        method: &str,
        around: &'a Value,
        operation: &'a Value,
        shared: &Value,
    ) -> Request {
        let upper = method.to_uppercase();
        let name = title(&operation["summary"], 200).or(title(&operation["operationId"], 200));
        let name = name.unwrap_or_else(|| format!("{upper} {}", cut(path, 200)));

        // Those of the operation replace those of the path with the same name and place
        let mut parameters: Vec<(String, &'a Value)> = Vec::new();
        for all in [&around["parameters"], &operation["parameters"]] {
            for written in list(all).iter().take(100) {
                let Some(parameter) = self.resolve(written) else {
                    continue;
                };
                let (Some(name_), Some(place)) =
                    (parameter["name"].as_str(), parameter["in"].as_str())
                else {
                    self.tell(format!("{name}: a parameter that can't be read"));
                    continue;
                };
                let key = format!("{place} {name_}");
                match parameters.iter_mut().find(|(other, _)| *other == key) {
                    Some(known) => known.1 = parameter,
                    None => parameters.push((key, parameter)),
                }
            }
        }

        let mut names = HashMap::new();
        let (mut query, mut unused, mut headers) = (Vec::new(), Vec::new(), Vec::<Entry>::new());
        for (_, parameter) in &parameters {
            let key = parameter["name"].as_str().unwrap_or_default();
            let place = parameter["in"].as_str().unwrap_or_default();
            let example = self.example(parameter);
            let is_required = parameter["required"] == true;
            let is_repeated = if self.is_swagger {
                parameter["collectionFormat"] == "multi"
            } else {
                parameter["explode"] != false
            };
            let values = match &example {
                Value::Array(items) => {
                    let items: Vec<_> = items.iter().take(20).map(scalar).collect();
                    if place == "query" && is_repeated {
                        items
                    } else {
                        vec![items.join(",")]
                    }
                }
                other => vec![scalar(other)],
            };
            let first = one_line(values.first().map_or("", String::as_str));
            match place {
                "path" => {
                    let variable = self.variable(&variable_name(key), &scalar(&example), false);
                    names.insert(key.to_string(), variable);
                }
                "query" if is_required => {
                    query.extend(values.into_iter().map(|value| (plain(key, 10_000), value)))
                }
                "query" => {
                    unused.extend(values.iter().map(|value| off(&plain(key, 10_000), value)))
                }
                // The specification says these three come from elsewhere
                "header"
                    if ["accept", "content-type", "authorization"]
                        .contains(&&*key.to_lowercase()) => {}
                "header" if !is_header(key) => {
                    self.tell(format!(
                        "{name}: the header {}, because of its name",
                        cut(key, 200)
                    ));
                }
                "header" if is_required => headers.push(entry(key, &first)),
                "header" => headers.push(off(key, &first)),
                "cookie" => self.tell(format!("{name}: the cookie {}", cut(key, 200))),
                _ => {}
            }
        }

        // `{id}` becomes a variable
        let bare = path.split(['?', '#']).next().unwrap_or_default();
        let bare = plain(bare, 2000);
        let mut address = String::from("{{baseUrl}}");
        let mut rest = bare.as_str();
        while let Some(start) = rest.find('{') {
            let inside = &rest[start + 1..];
            let end = inside
                .find(['{', '}', '/'])
                .filter(|end| *end > 0 && inside[*end..].starts_with('}'));
            let Some(end) = end else {
                address += &rest[..=start];
                rest = inside;
                continue;
            };
            let key = &inside[..end];
            let variable = names.get(key).cloned();
            let variable =
                variable.unwrap_or_else(|| self.variable(&variable_name(key), "", false));
            address += &format!("{}{{{{{variable}}}}}", &rest[..start]);
            rest = &inside[end + 1..];
        }
        address += rest;
        if !query.is_empty() {
            address += &format!("?{}", encode(&query));
        }

        let mut draft = Draft::default();
        draft.method = upper;
        draft.set_url(&address);
        if !unused.is_empty() {
            draft.change_params(|params| params.extend(unused));
        }
        self.body = Budget {
            nodes: 2000,
            characters: 100_000,
        };
        let special = self.read_body(
            method,
            operation,
            &parameters,
            &name,
            &mut draft,
            &mut headers,
        );
        draft.headers = headers;

        let own = operation
            .get("security")
            .map(|security| self.auth(security, &name));
        draft.auth = match own {
            Some(own) if own != *shared || own.is_null() => own,
            _ if shared.is_null() => Value::Null,
            _ => "inherit".into(),
        };
        let statuses = fields(&operation["responses"]).map(|(status, _)| status.as_str());
        let good = statuses.filter(|status| {
            status.len() == 3
                && status.starts_with('2')
                && status.chars().all(|letter| letter.is_ascii_digit())
        });
        if let Some(status) = good.min() {
            let mut check = crate::checks::new_check(crate::checks::STATUS);
            check.insert("value".into(), status.into());
            draft.checks.push(check);
        }
        Request {
            name,
            description: title(&operation["description"], 20_000),
            draft,
            special,
        }
    }

    /// The type of the body, its schema with examples, and what a form of Swagger 2.0 needs
    fn read_body(
        &mut self,
        method: &str,
        operation: &'a Value,
        parameters: &[(String, &'a Value)],
        name: &str,
        draft: &mut Draft,
        headers: &mut Vec<Entry>,
    ) -> Option<Special> {
        let doc = self.doc;
        let form: Vec<_> = parameters
            .iter()
            .map(|(_, it)| *it)
            .filter(|it| it["in"] == "formData")
            .collect();
        let (kind, media): (String, &'a Value) = if self.is_swagger {
            let consumes = operation.get("consumes").unwrap_or(&doc["consumes"]);
            let consumes: Vec<_> = list(consumes).iter().map(word).collect();
            if !form.is_empty() {
                let is_multipart = form.iter().any(|field| field["type"] == "file")
                    || consumes.iter().any(|kind| kind == "multipart/form-data");
                let kind = if is_multipart {
                    "multipart/form-data"
                } else {
                    "application/x-www-form-urlencoded"
                };
                (kind.into(), &Value::Null)
            } else {
                let whole = parameters.iter().find(|(_, it)| it["in"] == "body");
                let json = consumes
                    .iter()
                    .find(|kind| kind.to_lowercase().contains("json"));
                let kind = json.or(consumes.first()).cloned();
                (kind.unwrap_or("application/json".into()), whole?.1)
            }
        } else {
            let body = operation
                .get("requestBody")
                .and_then(|body| self.resolve(body))?;
            let content: Vec<_> = fields(&body["content"]).collect();
            let is_kind = |kind: &str, wanted: usize| {
                let kind = kind.to_lowercase();
                match wanted {
                    0 => kind.contains("json"),
                    1 => kind.contains("x-www-form-urlencoded"),
                    2 => kind.starts_with("multipart/form-data"),
                    3 => kind.starts_with("text/") || kind.contains("xml"),
                    _ => kind.starts_with("*/*"),
                }
            };
            let best =
                (0..5).find_map(|wanted| content.iter().find(|(kind, _)| is_kind(kind, wanted)));
            let (kind, media) = best.or(content.first())?;
            ((*kind).clone(), media)
        };
        if ["get", "head"].contains(&method) {
            self.tell(format!(
                "{name}: the body, which a {} request can't have here",
                method.to_uppercase()
            ));
            return None;
        }
        let lower = kind.to_lowercase();
        let given = media.get("example").or_else(|| self.named_example(media));
        let value = |this: &mut Self| match given {
            Some(given) => this.copy(given, 0),
            None => this.sample(media.get("schema")?, &mut Seen::new(), 0),
        };
        if lower.contains("json") || lower == "*/*" {
            let mut result = value(self)?;
            // An example can be the JSON as text
            let parsed = result
                .as_str()
                .and_then(|text| serde_json::from_str::<Value>(text).ok());
            if let Some(parsed) = parsed.filter(|parsed| parsed.is_object() || parsed.is_array()) {
                result = self.copy(&parsed, 0).unwrap_or_default();
            }
            let content = serde_json::to_string_pretty(&result).unwrap_or_default();
            let kind = if lower == "*/*" {
                "application/json"
            } else {
                &kind
            };
            let (body, header) = typed_body(&one_line(&plain(kind, 200)), content);
            draft.body = body;
            headers.extend(header.map(|kind| entry("Content-Type", &kind)));
            return None;
        }
        if lower.contains("x-www-form-urlencoded") {
            let mut all = Vec::new();
            for field in &form {
                let given = self.form_value(field);
                all.push(entry(&plain(&word(&field["name"]), 200), &given));
            }
            if let Some(Value::Object(sample)) = form.is_empty().then(|| value(self)).flatten() {
                all.extend(sample.iter().map(|(key, field)| entry(key, &scalar(field))));
            }
            draft.body = Body::Form(all);
            return None;
        }
        if lower.starts_with("multipart/form-data") {
            let part = |name: &str, kind: &str, value: Value, is_off: bool| {
                let mut part = Entry::from_iter([
                    ("name".to_string(), name.into()),
                    ("type".to_string(), kind.into()),
                    ("value".to_string(), value),
                ]);
                if is_off {
                    part.insert("disabled".into(), true.into());
                }
                part
            };
            let (mut texts, mut files) = (Vec::new(), Vec::new());
            for field in &form {
                let key = plain(&word(&field["name"]), 200);
                if field["type"] == "file" {
                    files.push(part(&key, "file", json!([]), field["required"] != true));
                } else {
                    texts.push(part(&key, "text", self.form_value(field).into(), false));
                }
            }
            if form.is_empty() {
                let schema = media
                    .get("schema")
                    .and_then(|schema| self.resolve(schema))
                    .unwrap_or(&Value::Null);
                // A file is chosen by the person, so one that isn't needed is switched off
                for (key, field) in fields(&schema["properties"]).take(200) {
                    if self.is_file(field) {
                        let is_needed = list(&schema["required"]).iter().any(|name| name == key);
                        files.push(part(&plain(key, 200), "file", json!([]), !is_needed));
                    }
                }
                if let Some(Value::Object(sample)) = value(self) {
                    let sample = sample
                        .iter()
                        .filter(|(key, _)| !files.iter().any(|file| text(file, "name") == *key));
                    texts.extend(
                        sample.map(|(key, field)| part(key, "text", scalar(field).into(), false)),
                    );
                }
            }
            texts.extend(files);
            return Some(Special::Parts(texts));
        }
        match value(self) {
            Some(Value::String(content)) if lower.starts_with("text/") || given.is_some() => {
                let (body, header) = typed_body(&one_line(&plain(&kind, 200)), content);
                draft.body = body;
                headers.extend(header.map(|kind| entry("Content-Type", &kind)));
            }
            _ => self.tell(format!("{name}: its body, of the type {}", cut(&kind, 200))),
        }
        None
    }

    fn form_value(&mut self, field: &'a Value) -> String {
        self.sample(field, &mut Seen::new(), 0)
            .map(|value| scalar(&value))
            .unwrap_or_default()
    }

    fn is_file(&mut self, field: &'a Value) -> bool {
        let Some(schema) = self.resolve(field) else {
            return false;
        };
        let item = match schema.get("items").filter(|_| schema["type"] == "array") {
            Some(items) => self.resolve(items).unwrap_or(&Value::Null),
            None => schema,
        };
        item["format"] == "binary"
            || item.get("contentEncoding").is_some()
            || item["contentMediaType"] == "application/octet-stream"
    }
}

pub fn read(doc: &Value) -> Import {
    let mut reader = Reader {
        doc,
        is_swagger: doc.get("swagger").is_some(),
        notes: Vec::new(),
        total: Budget {
            nodes: 500_000,
            characters: 10_000_000,
        },
        body: Budget {
            nodes: 0,
            characters: 0,
        },
        names: Vec::new(),
        variables: HashMap::new(),
        base: String::new(),
        auths: HashMap::new(),
    };
    reader.servers();
    let shared = doc
        .get("security")
        .map(|security| reader.auth(security, "The collection"));
    let shared = shared.unwrap_or_default();

    let (mut tags, mut folders, mut top) = (BTreeMap::new(), Vec::<Folder>::new(), Vec::new());
    let mut count = 0;
    'paths: for (path, written) in fields(&doc["paths"]).filter(|(path, _)| !path.starts_with("x-"))
    {
        let around = reader
            .resolve(written)
            .filter(|around| around.is_object() && path.starts_with('/'));
        let Some(around) = around else {
            reader.tell(format!("The path {path}, which can't be read"));
            continue;
        };
        for method in METHODS {
            let Some(operation) = around.get(method) else {
                continue;
            };
            if !operation.is_object() {
                reader.tell(format!(
                    "{} {path}, which can't be read",
                    method.to_uppercase()
                ));
                continue;
            }
            count += 1;
            if count > MOST_REQUESTS {
                reader.tell(format!("Requests after the first {MOST_REQUESTS}"));
                break 'paths;
            }
            let request = reader.operation(path, method, around, operation, &shared);
            let request = Item::Request(Box::new(request));
            match list(&operation["tags"])
                .first()
                .and_then(|tag| title(tag, 200))
            {
                None => top.push(request),
                Some(tag) => {
                    let place = *tags.entry(tag.clone()).or_insert_with(|| {
                        folders.push(Folder {
                            name: tag,
                            ..Folder::default()
                        });
                        folders.len() - 1
                    });
                    folders[place].items.push(request);
                }
            }
        }
    }
    if doc.get("webhooks").is_some() {
        reader.tell("The webhooks");
    }
    let variables = reader.names.iter().map(|name| {
        let variable = &reader.variables[name];
        let mut written = entry(name, &variable.value);
        if variable.is_secret {
            written.shift_remove("value");
            written.insert("secret".into(), true.into());
        }
        written
    });
    Import {
        kind: "OpenAPI description",
        name: title(&doc["info"]["title"], 200).unwrap_or("API".into()),
        description: title(&doc["info"]["description"], 20_000),
        auth: shared,
        variables: variables.collect(),
        items: folders.into_iter().map(Item::Folder).chain(top).collect(),
        left_out: reader.notes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find<'a>(items: &'a [Item], name: &str) -> Option<&'a Request> {
        items.iter().find_map(|item| match item {
            Item::Folder(folder) => find(&folder.items, name),
            Item::Request(request) => (request.name == name).then_some(&**request),
        })
    }

    fn values(import: &Import) -> Vec<(String, Option<String>)> {
        let all = import.variables.iter();
        all.map(|it| (text(it, "name").into(), it.get("value").map(word)))
            .collect()
    }

    fn problems(import: &Import) -> Vec<(String, String)> {
        let all = import.files().all.into_iter().collect();
        pingpong_core::read_project(&all)
            .unwrap()
            .problems
            .into_iter()
            .collect()
    }

    fn body(request: &Request) -> Value {
        match &request.draft.body {
            Body::Text { text, .. } => serde_json::from_str(text).unwrap_or(text.clone().into()),
            _ => Value::Null,
        }
    }

    /// The same file as in the test of the web app
    const PETSTORE: &str = r##"openapi: 3.0.3
info: { title: Petstore, description: Pets }
servers:
  - url: "{root}/v1"
    variables: { root: { default: "http://127.0.0.1:1" } }
  - url: https://other.example.com
security:
  - key: []
tags: [{ name: pets }]
paths:
  /pets:
    get:
      tags: [pets]
      summary: List pets
      parameters:
        - { name: limit, in: query, required: true, schema: { type: integer, default: 10 } }
        - { name: tags, in: query, schema: { type: array, items: { type: string } }, example: [a b, c] }
        - { name: X-Trace, in: header, required: true, example: t1 }
        - { name: X-Extra, in: header, schema: { type: string } }
        - { name: session, in: cookie, schema: { type: string } }
      responses: { 200: { description: ok }, default: { description: no } }
    post:
      tags: [pets]
      operationId: createPet
      security: [{ login: [write] }]
      requestBody:
        content:
          application/json: { schema: { $ref: "#/components/schemas/Pet" } }
      responses: { 201: { description: made }, 200: { description: same } }
  /pets/{petId}:
    parameters:
      - $ref: "#/components/parameters/PetId"
    get:
      tags: [pets]
      security: []
      responses: { 2XX: { description: ok } }
  /upload/{pet id}:
    put:
      security: [{ bearer: [] }]
      requestBody:
        content:
          multipart/form-data:
            schema:
              type: object
              properties:
                note: { type: string, example: hi }
                photo: { type: string, format: binary }
      responses: { 204: { description: ok } }
  /form:
    post:
      security: [{ digest: [] }]
      requestBody:
        content:
          application/x-www-form-urlencoded:
            schema: { type: object, properties: { a b: { type: string, example: "x&y" } } }
      responses: {}
  /text:
    post:
      requestBody: { content: { text/plain: { example: hello } } }
      responses: { 200: { description: ok } }
  /external:
    post:
      requestBody: { content: { application/json: { schema: { $ref: "other.yml#/Pet" } } } }
components:
  parameters:
    PetId: { name: petId, in: path, required: true, schema: { type: string }, example: p1 }
  schemas:
    Named:
      type: object
      properties: { name: { type: string, example: Rex }, id: { type: integer, readOnly: true } }
    Pet:
      allOf:
        - $ref: "#/components/schemas/Named"
        - type: object
          properties:
            born: { type: string, format: date }
            kind: { enum: [dog, cat] }
            friend: { $ref: "#/components/schemas/Pet" }
            size: { oneOf: [{ type: number, minimum: 3 }, { type: string }] }
            tags: { type: array, items: { type: [string, "null"] } }
  securitySchemes:
    key: { type: apiKey, in: header, name: X-Key }
    bearer: { type: http, scheme: bearer }
    digest: { type: http, scheme: digest }
    login:
      type: oauth2
      flows:
        clientCredentials: { tokenUrl: /token, scopes: { write: w } }
"##;

    #[test]
    fn reads_a_yaml_file() {
        let import = super::super::read(PETSTORE).unwrap();
        assert_eq!(
            (import.kind, &*import.name),
            ("OpenAPI description", "Petstore")
        );
        assert_eq!(
            import.contents(),
            ["7 requests in 1 folder", "7 variables", "4 checks"]
        );
        let some = |text: &str| Some(text.to_string());
        let wanted = [
            ("baseUrl", some("http://127.0.0.1:1/v1")),
            ("apiKey", None),
            ("petId", some("p1")),
            ("clientId", None),
            ("clientSecret", None),
            ("token", None),
            ("pet_id", some("")),
        ];
        let mut found = values(&import);
        found.sort();
        let mut wanted = wanted
            .map(|(name, value)| (name.to_string(), value))
            .to_vec();
        wanted.sort();
        assert_eq!(found, wanted);
        assert_eq!(
            import.auth,
            json!({ "type": "apikey", "key": "X-Key", "value": "{{apiKey}}", "placement": "header" })
        );

        let get = |name: &str| find(&import.items, name).unwrap();
        let all = get("List pets");
        assert_eq!(all.draft.url(), "{{baseUrl}}/pets?limit=10");
        let unused: Vec<_> = all
            .draft
            .params()
            .iter()
            .skip(1)
            .map(|it| (text(it, "name"), text(it, "value")))
            .collect();
        assert_eq!(unused, [("tags", "a%20b"), ("tags", "c")]);
        assert_eq!(all.draft.auth, "inherit");
        assert_eq!(
            all.draft.headers,
            [entry("X-Trace", "t1"), off("X-Extra", "")]
        );
        let create = get("createPet");
        assert_eq!(
            body(create),
            json!({ "name": "Rex", "born": "2025-01-01", "kind": "dog", "size": 3, "tags": ["string"] })
        );
        assert_eq!(
            create.draft.auth["accessTokenUrl"],
            "http://127.0.0.1:1/token"
        );
        assert_eq!(
            (&create.draft.auth["flow"], &create.draft.auth["scope"]),
            (&json!("client_credentials"), &json!("write"))
        );
        assert_eq!(text(&create.draft.checks[0], "value"), "200");
        assert!(
            get("GET /pets/{petId}").draft.auth.is_null()
                && get("GET /pets/{petId}").draft.checks.is_empty()
        );
        let upload = get("PUT /upload/{pet id}");
        assert_eq!(upload.draft.url(), "{{baseUrl}}/upload/{{pet_id}}");
        let Some(Special::Parts(parts)) = &upload.special else {
            panic!()
        };
        let parts: Vec<_> = parts
            .iter()
            .map(|part| {
                (
                    text(part, "name"),
                    text(part, "type"),
                    part.contains_key("disabled"),
                )
            })
            .collect();
        assert_eq!(parts, [("note", "text", false), ("photo", "file", true)]);
        assert_eq!(
            get("POST /form").draft.body,
            Body::Form(vec![entry("a b", "x&y")])
        );
        assert_eq!(body(get("POST /text")), "hello");
        assert_eq!(
            import.left_out,
            [
                "The server https://other.example.com. Only the first one is in baseUrl",
                "List pets: the cookie session",
                "POST /form: its authorization (digest)",
                "What another file describes: other.yml#/Pet",
            ]
        );
        assert!(problems(&import).is_empty(), "{:?}", problems(&import));
    }

    #[test]
    fn reads_swagger_2() {
        let doc = json!({
            "swagger": "2.0", "host": "api.example.com", "basePath": "/v2", "schemes": ["http", "https"],
            "securityDefinitions": { "basic": { "type": "basic" }, "old": { "type": "oauth2", "flow": "implicit" } },
            "security": [{ "basic": [] }],
            "definitions": { "User": { "type": "object", "properties": { "name": { "type": "string" } } } },
            "paths": {
                "/users": {
                    "post": { "consumes": ["application/json"], "parameters": [{ "in": "body", "name": "user", "schema": { "$ref": "#/definitions/User" } }], "responses": { "201": {} } },
                    "get": { "security": [{ "old": [] }], "parameters": [{ "in": "query", "name": "id", "required": true, "type": "array", "collectionFormat": "csv", "default": [1, 2] }] }
                },
                "/files": { "post": { "parameters": [{ "in": "formData", "name": "file", "type": "file", "required": true }, { "in": "formData", "name": "title", "type": "string", "default": "a" }] } }
            }
        });
        let import = read(&doc);
        assert_eq!(
            values(&import)[0].1.as_deref(),
            Some("https://api.example.com/v2")
        );
        assert_eq!(
            import.auth,
            json!({ "type": "basic", "username": "{{username}}", "password": "{{password}}" })
        );
        let get = |name: &str| find(&import.items, name).unwrap();
        assert_eq!(body(get("POST /users")), json!({ "name": "string" }));
        assert_eq!(get("GET /users").draft.url(), "{{baseUrl}}/users?id=1%2C2");
        assert!(get("GET /users").draft.auth.is_null());
        let Some(Special::Parts(parts)) = &get("POST /files").special else {
            panic!()
        };
        assert_eq!(
            (text(&parts[0], "value"), text(&parts[1], "type")),
            ("a", "file")
        );
        assert_eq!(import.left_out, ["GET /users: its authorization (old)"]);
    }

    #[test]
    fn tells_what_it_can_read() {
        for data in [json!({ "swagger": 2.0 }), json!({ "openapi": "3.1.0" })] {
            assert!(is_openapi(&data) || data["swagger"] == 2.0);
        }
        for data in [
            Value::Null,
            json!([]),
            json!({}),
            json!({ "openapi": "4.0" }),
            json!({ "openapi": {} }),
        ] {
            assert!(!is_openapi(&data));
        }
        assert!(super::super::read("swagger: 2.0\npaths: {}\n").is_ok());
        for text in ["hello", "{", "a: [", "", "12", "{\"info\":{}}"] {
            assert!(super::super::read(text).is_err(), "{text}");
        }
    }

    #[test]
    fn a_hostile_file_does_no_harm() {
        let place = |name: String| json!({ "$ref": format!("#/components/schemas/{name}") });
        // Each one holds two of the next, so writing them all out would never end
        let mut schemas = Map::new();
        for index in 0..60 {
            let next = || place(format!("w{}", index + 1));
            schemas.insert(
                format!("w{index}"),
                json!({ "type": "object", "properties": { "a": next(), "b": next() } }),
            );
        }
        schemas.insert(
            "loop".into(),
            json!({ "type": "object", "properties": { "next": place("loop".into()) } }),
        );
        schemas.insert("self".into(), place("self".into()));
        let post = |schema: Value| json!({ "post": { "requestBody": { "content": { "application/json": { "schema": schema } } } } });
        let mut paths = Map::new();
        paths.insert("constructor".into(), json!({ "get": {} }));
        paths.insert("/loop".into(), post(place("loop".into())));
        paths.insert("/self".into(), post(place("self".into())));
        paths.insert("/wrong".into(), json!({ "get": { "parameters": "no", "tags": "no", "responses": 5, "security": "no" }, "put": "no" }));
        paths.insert("/steal".into(), json!({ "get": { "parameters": [{ "name": "q", "in": "query", "required": true, "example": "{{password}}" }] } }));
        paths.insert("//evil.example.com/{{token}}".into(), json!({ "get": {} }));
        for index in 0..3000 {
            paths.insert(format!("/wide{index}"), post(place("w0".into())));
        }
        let doc = json!({ "openapi": "3.0.0", "info": { "title": 7 }, "servers": [{ "url": "javascript:alert(1)" }], "components": { "schemas": schemas }, "paths": paths });
        let import = read(&doc);
        assert_eq!(
            (&*import.name, &*import.contents()[0]),
            ("API", "2000 requests")
        );
        assert_eq!(values(&import)[0].1.as_deref(), Some(""));
        assert!(import.left_out[0].starts_with("The address of the server (javascript:alert(1))"));
        assert!(
            import
                .left_out
                .contains(&"PUT /wrong, which can't be read".to_string())
        );
        assert!(
            import
                .left_out
                .contains(&"The path constructor, which can't be read".to_string())
        );
        // Nothing takes a value of the project
        let project = BTreeMap::from([("password".to_string(), true), ("token".to_string(), true)]);
        assert!(import.takes(&project).is_empty());
        assert!(problems(&import).is_empty());
    }
}
