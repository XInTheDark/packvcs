//! RFC 8785 canonical JSON for the integer-only subset used by policies.

use serde_json::Value;

use crate::error::{Error, Result};

/// Largest magnitude JCS represents exactly.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

pub fn canonicalize(value: &Value) -> Result<String> {
    let mut out = String::new();
    write(value, &mut out)?;
    Ok(out)
}

fn write(value: &Value, out: &mut String) -> Result<()> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            let magnitude = n.as_u64().or_else(|| n.as_i64().map(i64::unsigned_abs));
            match magnitude {
                Some(m) if m <= MAX_SAFE_INTEGER => out.push_str(&n.to_string()),
                _ => return Err(unsupported("canonical JSON allows only safe integers")),
            }
        }
        Value::String(s) => write_string(s, out)?,
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write(item, out)?;
            }
            out.push(']');
        }
        Value::Object(map) => write_object(map, out)?,
    }
    Ok(())
}

fn write_object(map: &serde_json::Map<String, Value>, out: &mut String) -> Result<()> {
    let mut keys: Vec<&String> = map.keys().collect();
    // JCS orders keys by their UTF-16 code units.
    keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    out.push('{');
    for (index, key) in keys.into_iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        write_string(key, out)?;
        out.push(':');
        write(&map[key], out)?;
    }
    out.push('}');
    Ok(())
}

fn write_string(text: &str, out: &mut String) -> Result<()> {
    let quoted = serde_json::to_string(text).map_err(|e| unsupported(&e.to_string()))?;
    out.push_str(&quoted);
    Ok(())
}

fn unsupported(message: &str) -> Error {
    Error::Integrity(message.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keys_are_ordered_and_whitespace_removed() {
        let value = json!({"b": [1, -2, true], "a": {"z": "é\n", "A": null}});
        assert_eq!(
            canonicalize(&value).unwrap(),
            r#"{"a":{"A":null,"z":"é\n"},"b":[1,-2,true]}"#
        );
    }

    #[test]
    fn floats_and_unsafe_integers_are_refused() {
        assert!(canonicalize(&json!(1.5)).is_err());
        assert!(canonicalize(&json!(u64::MAX)).is_err());
    }
}
