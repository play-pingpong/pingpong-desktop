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

#[cfg(test)]
mod tests {
    use super::format;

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
    fn stops_when_there_is_enough() {
        let text = format!("[{}1]", "1,".repeat(10_000));
        assert!(format(&text, 100).unwrap().len() < 110);
    }
}
