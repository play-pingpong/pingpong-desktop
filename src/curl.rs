//! Reads a curl command into the form, and writes one that does the same as a request

use serde_json::{Value, json};
use url::form_urlencoded;

use crate::draft::{Body, Draft, Entry, is_on, new_entry, text};

/// They don't change what is sent, and have no value
const UNUSED: [&str; 16] = [
    "--compressed",
    "--location",
    "-L",
    "--silent",
    "-s",
    "--show-error",
    "-S",
    "--insecure",
    "-k",
    "--include",
    "-i",
    "--verbose",
    "-v",
    "--fail",
    "-f",
    "-g",
];
/// The same with a value
const UNUSED_WITH_VALUE: [&str; 8] = [
    "--max-time",
    "-m",
    "--connect-timeout",
    "--retry",
    "--output",
    "-o",
    "--proxy",
    "-x",
];

pub fn is_curl(text: &str) -> bool {
    text.trim_start()
        .strip_prefix("curl")
        .is_some_and(|rest| rest.starts_with(char::is_whitespace))
}

fn entry(name: &str, value: &str) -> Entry {
    let mut entry = new_entry();
    entry.insert("name".into(), name.into());
    entry.insert("value".into(), value.into());
    entry
}

/// Splits a command as a shell does
fn words(command: &str) -> Result<Vec<String>, String> {
    let (mut words, mut word, mut is_word) = (Vec::new(), String::new(), false);
    let mut letters = command.chars().peekable();
    while let Some(letter) = letters.next() {
        match letter {
            // One at the end of a line only continues the command
            '\\' => match letters.next() {
                Some('\n' | '\r') | None => {}
                Some(' ') if !is_word => {}
                Some(next) => {
                    word.push(next);
                    is_word = true;
                }
            },
            '\'' | '"' => {
                is_word = true;
                let is_ansi = letter == '\'' && word.ends_with('$');
                if is_ansi {
                    word.pop();
                }
                loop {
                    match letters
                        .next()
                        .ok_or("A quote in this command isn't closed.")?
                    {
                        end if end == letter => break,
                        '\\' if letter == '"' || is_ansi => {
                            let next = letters.next().unwrap_or('\\');
                            match next {
                                'n' if is_ansi => word.push('\n'),
                                't' if is_ansi => word.push('\t'),
                                'r' if is_ansi => word.push('\r'),
                                '"' | '\\' | '$' | '`' | '\'' => word.push(next),
                                '\n' => {}
                                _ => word.extend(['\\', next]),
                            }
                        }
                        other => word.push(other),
                    }
                }
            }
            _ if letter.is_whitespace() => {
                if std::mem::take(&mut is_word) {
                    words.push(std::mem::take(&mut word));
                }
            }
            _ => {
                word.push(letter);
                is_word = true;
            }
        }
    }
    if is_word {
        words.push(word);
    }
    Ok(words)
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let (mut decoded, mut at) = (Vec::new(), 0);
    while at < bytes.len() {
        let hex = text.get(at + 1..at + 3).filter(|_| bytes[at] == b'%');
        match hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
            Some(byte) => {
                decoded.push(byte);
                at += 2;
            }
            None if bytes[at] == b'+' => decoded.push(b' '),
            None => decoded.push(bytes[at]),
        }
        at += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// The value of `--data-urlencode`, as curl sends it: `name=value`, `=value` or only the value. None for a file.
fn encode(text: &str) -> Option<String> {
    let (name, value) = match text.split_once('=') {
        Some(("", value)) => (String::new(), value),
        Some((name, value)) => (format!("{name}="), value),
        None if text.contains('@') => return None,
        None => (String::new(), text),
    };
    let value: String = form_urlencoded::byte_serialize(value.as_bytes()).collect();
    // A variable stays one
    let value = value.replace('+', "%20");
    let value = value.replace("%7B%7B", "{{").replace("%7D%7D", "}}");
    Some(name + &value)
}

/// Puts a command into a request. Nothing is changed when a part of it can't be kept.
pub fn read(command: &str, draft: &mut Draft) -> Result<(), String> {
    let mut method = None;
    let mut url = None;
    let mut headers: Vec<Entry> = Vec::new();
    let mut data: Vec<String> = Vec::new();
    let (mut auth, mut is_get, mut is_json) = (Value::Null, false, false);
    let mut words = words(command)?.into_iter().skip(1);
    while let Some(word) = words.next() {
        // `--name=value`, and `-XPOST` with the value attached
        let (name, attached) = if word.starts_with("--") {
            match word.split_once('=') {
                Some((name, value)) => (name.to_string(), Some(value.to_string())),
                None => (word, None),
            }
        } else if word.starts_with('-') && word.chars().count() > 2 {
            let letters = word.strip_prefix('-').unwrap_or_default();
            if letters
                .chars()
                .all(|letter| UNUSED.contains(&format!("-{letter}").as_str()))
            {
                continue;
            }
            let end = 1 + letters.chars().next().map_or(0, char::len_utf8);
            (word[..end].to_string(), Some(word[end..].to_string()))
        } else {
            (word, None)
        };
        if UNUSED.contains(&name.as_str()) {
            continue;
        }
        if !name.starts_with('-') {
            url = Some(name);
            continue;
        }
        if name == "-G" || name == "--get" {
            is_get = true;
            continue;
        }
        if name == "-I" || name == "--head" {
            method = Some("HEAD".to_string());
            continue;
        }
        let value = attached.or_else(|| words.next());
        let value = value.ok_or_else(|| format!("{name} needs a value."))?;
        match name.as_str() {
            _ if UNUSED_WITH_VALUE.contains(&name.as_str()) => {}
            "-X" | "--request" => method = Some(value.to_uppercase()),
            "--url" => url = Some(value),
            "-H" | "--header" => {
                let (name, value) = value.split_once(':').unwrap_or((&value, ""));
                let value = value.trim();
                let token = value.strip_prefix("Bearer ").filter(|_| name.eq_ignore_ascii_case("authorization"));
                match token {
                    Some(token) => auth = json!({ "type": "bearer", "token": token.trim() }),
                    None => headers.push(entry(name.trim(), value)),
                }
            }
            "-A" | "--user-agent" => headers.push(entry("user-agent", &value)),
            "-e" | "--referer" => headers.push(entry("referer", &value)),
            "-b" | "--cookie" => headers.push(entry("cookie", &value)),
            "-u" | "--user" => {
                let (name, password) = value.split_once(':').unwrap_or((&value, ""));
                auth = json!({ "type": "basic", "username": name, "password": password });
            }
            "--json" => {
                is_json = true;
                data.push(value);
            }
            "-d" | "--data" | "--data-ascii" | "--data-binary" | "--data-raw" | "--data-urlencode" => {
                let value = match name.as_str() {
                    "--data-raw" => Some(value),
                    "--data-urlencode" => encode(&value),
                    _ => Some(value).filter(|value| !value.starts_with('@')),
                };
                let file = "This command sends a file, which PingPong can't take from it.";
                data.push(value.ok_or(file)?);
            }
            "-F" | "--form" => return Err("This command sends a form with files. Forms with files can only be changed in the file yet.".into()),
            _ => return Err(format!("PingPong doesn't know {name} of this command.")),
        }
    }
    let url = url.ok_or("This command has no address.")?;
    let data = (!data.is_empty()).then(|| data.join("&"));
    let kind = headers
        .iter()
        .find(|header| text(header, "name").eq_ignore_ascii_case("content-type"));
    let kind = kind.map(|header| text(header, "value").to_lowercase());
    let kind = kind.unwrap_or(if is_json {
        "application/json".into()
    } else {
        String::new()
    });
    let mut address = url;
    let mut body = Body::None;
    // What the kind of the body sends by itself doesn't need a header
    let mut own_kind = "";
    match data {
        Some(data) if is_get => {
            let mark = if address.contains('?') { '&' } else { '?' };
            address = format!("{address}{mark}{data}");
        }
        Some(data) if kind.contains("json") => {
            own_kind = "application/json";
            body = Body::Text {
                kind: "json".into(),
                text: data,
            };
        }
        Some(data) if kind.contains("xml") => {
            own_kind = "application/xml";
            body = Body::Text {
                kind: "xml".into(),
                text: data,
            };
        }
        Some(data) if kind.is_empty() || kind.contains("x-www-form-urlencoded") => {
            own_kind = "application/x-www-form-urlencoded";
            let pairs = data.split('&').filter(|pair| !pair.is_empty());
            let fields = pairs.map(|pair| {
                let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
                entry(&decode(name), &decode(value))
            });
            body = Body::Form(fields.collect());
        }
        Some(data) => {
            body = Body::Text {
                kind: "text".into(),
                text: data,
            }
        }
        None => {}
    }
    headers.retain(|header| {
        !(text(header, "name").eq_ignore_ascii_case("content-type")
            && text(header, "value").eq_ignore_ascii_case(own_kind))
    });
    let usual = if body == Body::None { "GET" } else { "POST" };
    draft.method = method.unwrap_or(usual.into());
    if !address.contains("://") && !address.starts_with("{{") {
        address = format!("http://{address}");
    }
    draft.set_url(&address);
    draft.headers = headers;
    draft.auth = auth;
    draft.body = body;
    Ok(())
}

/// A command for a terminal. Variables stay as `{{name}}`, so it never has a secret value of an environment.
pub fn write(draft: &Draft, around: &[Entry], inherited: Option<&Value>) -> String {
    let quote = |text: &str| format!("'{}'", text.replace('\'', "'\\''"));
    let mut url = draft.url().to_string();
    for param in draft
        .params()
        .iter()
        .filter(|param| text(param, "type") == "path")
    {
        url = url.replacen(
            &format!("/:{}", text(param, "name")),
            &format!("/{}", text(param, "value")),
            1,
        );
    }
    let auth = if draft.auth == "inherit" {
        inherited.unwrap_or(&Value::Null)
    } else {
        &draft.auth
    };
    let of = |name: &str| auth[name].as_str().unwrap_or_default();
    let mut lines = Vec::new();
    let own = draft.headers.iter().filter(|header| is_on(header));
    let own: Vec<_> = own.collect();
    let is_own = |name: &str| {
        own.iter()
            .any(|header| text(header, "name").eq_ignore_ascii_case(name))
    };
    let outer = around.iter().filter(|header| !is_own(text(header, "name")));
    for header in outer.chain(own.iter().copied()) {
        lines.push(format!(
            "-H {}",
            quote(&format!(
                "{}: {}",
                text(header, "name"),
                text(header, "value")
            ))
        ));
    }
    match auth["type"].as_str().unwrap_or_default() {
        "bearer" => lines.push(format!(
            "-H {}",
            quote(&format!("Authorization: Bearer {}", of("token")))
        )),
        "basic" => lines.push(format!(
            "-u {}",
            quote(&format!("{}:{}", of("username"), of("password")))
        )),
        "apikey" if of("placement") == "query" => {
            let mark = if url.contains('?') { '&' } else { '?' };
            url = format!("{url}{mark}{}={}", of("key"), of("value"));
        }
        "apikey" => lines.push(format!(
            "-H {}",
            quote(&format!("{}: {}", of("key"), of("value")))
        )),
        _ => {}
    }
    match &draft.body {
        Body::Text { kind, text: body } => {
            let kind = match kind.as_str() {
                "json" => "application/json",
                "xml" => "application/xml",
                _ => "text/plain",
            };
            if !is_own("content-type") {
                lines.push(format!("-H {}", quote(&format!("Content-Type: {kind}"))));
            }
            lines.push(format!("--data-raw {}", quote(body)));
        }
        Body::Form(fields) => {
            for field in fields.iter().filter(|field| is_on(field)) {
                let pair = format!("{}={}", text(field, "name"), text(field, "value"));
                lines.push(format!("--data-urlencode {}", quote(&pair)));
            }
        }
        _ => {}
    }
    let first = format!("curl -X {} {}", draft.method, quote(&url));
    let all = std::iter::once(first).chain(lines);
    all.collect::<Vec<_>>().join(" \\\n  ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_it_writes() {
        let command = "curl -sS -XPUT 'https://a.test/users/1?x=1' \\\n  -H 'Authorization: Bearer {{token}}' -H \"X-A: it's\" \\\n  -H 'content-type: application/json' --data-raw '{\"a\": \"it'\\''s\"}'";
        assert!(is_curl(command) && !is_curl("https://curl.se"));
        let mut draft = Draft::default();
        read(command, &mut draft).unwrap();
        assert_eq!(
            (&*draft.method, draft.url()),
            ("PUT", "https://a.test/users/1?x=1")
        );
        assert_eq!(draft.params().len(), 1);
        assert_eq!(draft.auth["token"], "{{token}}");
        assert_eq!(
            (draft.headers.len(), text(&draft.headers[0], "value")),
            (1, "it's")
        );
        let json = Body::Text {
            kind: "json".into(),
            text: "{\"a\": \"it's\"}".into(),
        };
        assert_eq!(draft.body, json);
        let mut again = Draft::default();
        read(&write(&draft, &[], None), &mut again).unwrap();
        assert_eq!(again, draft);

        // Pasted into one line, the ends of the lines are gone
        read(
            "curl a.test/x \\  -d 'a=1+2&b=%26' \\-H 'accept: x'",
            &mut draft,
        )
        .unwrap();
        assert_eq!((&*draft.method, draft.url()), ("POST", "http://a.test/x"));
        assert_eq!(
            draft.body,
            Body::Form(vec![entry("a", "1 2"), entry("b", "&")])
        );
        // Everything in such a value belongs to it
        let command = "curl a.test --data-urlencode 'mail=ann+shop@a.test' --data-urlencode 'q=50% {{salt}} & =pepper'";
        read(command, &mut draft).unwrap();
        let fields = [
            entry("mail", "ann+shop@a.test"),
            entry("q", "50% {{salt}} & =pepper"),
        ];
        assert_eq!(draft.body, Body::Form(fields.to_vec()));
        let mut again = Draft::default();
        read(&write(&draft, &[], None), &mut again).unwrap();
        assert_eq!(again.body, draft.body);
        read(&format!("{command} -G"), &mut again).unwrap();
        assert_eq!(
            again.url(),
            "http://a.test?mail=ann%2Bshop%40a.test&q=50%25%20{{salt}}%20%26%20%3Dpepper"
        );

        let before = draft.clone();
        for command in [
            "curl --data-urlencode mail@file.txt https://a.test",
            "curl -F a=@b https://a.test",
            "curl 'https://a.test",
            "curl -d @x https://a.test",
            "curl -H",
        ] {
            assert!(read(command, &mut draft).is_err());
        }
        assert_eq!(draft, before);
    }
}
