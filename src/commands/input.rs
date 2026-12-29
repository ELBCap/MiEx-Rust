//! Reads commands, which are JSON or text such as `loadWorld -world "C:/a world"`.

use crate::util::json::{self, Object, Value};

pub fn parse(text: &str) -> Result<Value, String> {
    let text = text.trim();
    if text.starts_with(['{', '[']) {
        return json::parse(text).map_err(|e| format!("Could not read the command: {e}"));
    }
    let (name, mut rest) = split_word(text);
    let mut res = Object::new();
    res.insert("command".into(), name.trim_matches('"').into());
    while !rest.is_empty() {
        let (word, after) = split_word(rest);
        let name = word.strip_prefix('-').filter(|n| !n.is_empty());
        let name = name.ok_or_else(|| format!("Expected the name of an argument instead of {word}"))?;
        let (value, after) = parse_value(after)?;
        res.insert(name.to_owned(), value);
        rest = after;
    }
    Ok(Value::Object(res))
}

fn split_word(text: &str) -> (&str, &str) {
    text.split_once(char::is_whitespace).map_or((text, ""), |(word, rest)| (word, rest.trim_start()))
}

/// Reads the value at the start of the text. Returns it with the text after it.
fn parse_value(text: &str) -> Result<(Value, &str), String> {
    match text.as_bytes().first() {
        Some(b'"') => parse_quoted(text),
        Some(b'{' | b'[') => {
            let end = json_end(text).ok_or("A bracket is not closed")?;
            let value = json::parse(&text[..end]).map_err(|e| format!("Could not read an argument: {e}"))?;
            Ok((value, text[end..].trim_start()))
        }
        _ => {
            let (word, rest) = split_word(text);
            let is_name = word.starts_with('-') && word.parse::<f64>().is_err();
            if word.is_empty() || is_name {
                return Ok((Value::Bool(true), text));
            }
            Ok((serde_json::from_str(word).unwrap_or_else(|_| word.into()), rest))
        }
    }
}

/// Backslashes only escape quotes and themselves, since most of them are in the paths of files.
fn parse_quoted(text: &str) -> Result<(Value, &str), String> {
    let mut value = String::new();
    let mut chars = text.char_indices().skip(1).peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Ok((value.into(), text[i + 1..].trim_start())),
            '\\' => value.push(chars.next_if(|(_, next)| matches!(next, '"' | '\\')).map_or(c, |(_, next)| next)),
            _ => value.push(c),
        }
    }
    Err("A quote is not closed".to_owned())
}

/// The length of the JSON object or array at the start of the text.
fn json_end(text: &str) -> Option<usize> {
    let (mut depth, mut in_quotes, mut escaped) = (0, false, false);
    for (i, b) in text.bytes().enumerate() {
        match b {
            _ if escaped => escaped = false,
            b'\\' => escaped = in_quotes,
            b'"' => in_quotes = !in_quotes,
            b'{' | b'[' if !in_quotes => depth += 1,
            b'}' | b']' if !in_quotes => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::json::json;

    #[test]
    fn reads_json_and_names() {
        assert_eq!(parse("getWorld").unwrap(), json!({ "command": "getWorld" }));
        assert_eq!(parse(r#" {"command": "quit"} "#).unwrap(), json!({ "command": "quit" }));
        assert!(parse("{\"command\"").is_err());
    }

    #[test]
    fn reads_arguments() {
        let text = r#"a -path "C:\my \"new\" world" -file C:\x -n -5 -on -list [1, "] -b"] -last true"#;
        let expected = json!({
            "command": "a", "path": "C:\\my \"new\" world", "file": "C:\\x", "n": -5, "on": true,
            "list": [1, "] -b"], "last": true,
        });
        assert_eq!(parse(text).unwrap(), expected);
        assert!(parse("a b").is_err() && parse("a -b \"c").is_err() && parse("a -b [1").is_err());
    }
}
