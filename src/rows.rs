//! The rows of a data file for a run, read the same way as in the command line and the web app

use serde_json::{Map, Value};

use crate::import::is_name;

/// Each column is a variable
pub type Row = Map<String, Value>;

/// Reads CSV with its columns in the first line, or a JSON list of objects
pub fn read(text: &str, is_json: bool) -> Result<Vec<Row>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let rows: Vec<Row> = if is_json || text.trim_start().starts_with('[') {
        serde_json::from_str(text).map_err(|_| "It has to be a list of objects.")?
    } else {
        let mut lines = read_csv(text)?.into_iter();
        let header = lines.next().unwrap_or_default();
        let columns: Vec<&str> = header.iter().map(|column| column.trim()).collect();
        let row = |(index, line): (usize, Vec<String>)| {
            if line.len() > columns.len() {
                let row = index + 1;
                return Err(format!("Row {row} has more values than there are columns."));
            }
            let mut values = line.into_iter();
            let value = |column: &&str| {
                let value = values.next().unwrap_or_default();
                (column.to_string(), value.into())
            };
            Ok(columns.iter().map(value).collect())
        };
        lines.enumerate().map(row).collect::<Result<_, _>>()?
    };
    if rows.is_empty() {
        return Err("It has no rows.".into());
    }
    match rows.iter().flat_map(Map::keys).find(|name| !is_name(name)) {
        Some(name) => Err(format!(
            "“{name}” can't be the name of a variable. Use letters, numbers, dots, dashes and underscores."
        )),
        None => Ok(rows),
    }
}

/// Splits CSV as in RFC 4180. The first line says which character is between the fields.
fn read_csv(text: &str) -> Result<Vec<Vec<String>>, String> {
    let first = text.lines().next().unwrap_or_default();
    // What is between two quotes doesn't count
    let count = |mark: &char| -> usize {
        let parts = first.split('"').step_by(2);
        parts.map(|part| part.matches(*mark).count()).sum()
    };
    // The first one wins a tie, and `max_by_key` takes the last
    let separator = ['\t', ';', ','].into_iter().max_by_key(count);
    let separator = separator.unwrap_or(',');

    let (mut lines, mut line, mut field) = (Vec::new(), Vec::new(), String::new());
    let mut is_quoted = false;
    let mut letters = text.chars().chain(['\n']).peekable();
    while let Some(letter) = letters.next() {
        if is_quoted {
            if letter != '"' {
                field.push(letter);
            } else if letters.next_if_eq(&'"').is_some() {
                field.push('"');
            } else {
                is_quoted = false;
            }
        } else if letter == '"' && field.is_empty() {
            is_quoted = true;
        } else if letter == separator {
            line.push(std::mem::take(&mut field));
        } else if letter == '\n' {
            line.push(std::mem::take(&mut field));
            // An empty line has no row
            if line.iter().any(|value| !value.is_empty()) {
                lines.push(std::mem::take(&mut line));
            }
            line.clear();
        } else if letter != '\r' {
            field.push(letter);
        }
    }
    if is_quoted {
        return Err("A quoted value has no end.".into());
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_rows() {
        let csv = "\u{feff}id;\"a,b,c\"\r\n1;\"x;\"\"y\"\"\nz\"\r\n\r\n2\r\n";
        assert!(read(csv, false).unwrap_err().contains("a,b,c"));
        let rows = read(&csv.replace("a,b,c", "name"), false).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["name"], "x;\"y\"\nz");
        assert_eq!(
            (&rows[1]["id"], &rows[1]["name"]),
            (&"2".into(), &"".into())
        );
        assert_eq!(read("[{\"id\": 1}]", false).unwrap()[0]["id"], 1);
        for (text, is_json) in [
            ("a\n1,2", false),
            ("a", false),
            ("a\n\"1", false),
            ("{}", true),
        ] {
            assert!(read(text, is_json).is_err(), "{text}");
        }
    }
}
