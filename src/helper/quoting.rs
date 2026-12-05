//! Git's C-style quoting, used for option values with unusual bytes.

use crate::error::{Error, Result};

fn invalid(text: &str) -> Error {
    Error::Usage(format!("malformed quoted value from git: {text}"))
}

fn escape(byte: u8) -> Option<u8> {
    Some(match byte {
        b'a' => 0x07,
        b'b' => 0x08,
        b'f' => 0x0c,
        b'n' => b'\n',
        b'r' => b'\r',
        b't' => b'\t',
        b'v' => 0x0b,
        b'\\' => b'\\',
        b'"' => b'"',
        _ => return None,
    })
}

/// Returns `text` itself unless it is surrounded by quotes.
pub(super) fn unquote(text: &str) -> Result<String> {
    let Some(inner) = text.strip_prefix('"') else {
        return Ok(text.to_string());
    };
    let inner = inner.strip_suffix('"').ok_or_else(|| invalid(text))?;
    let mut out = Vec::with_capacity(inner.len());
    let mut bytes = inner.bytes();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        let next = bytes.next().ok_or_else(|| invalid(text))?;
        if let Some(plain) = escape(next) {
            out.push(plain);
            continue;
        }
        let mut value = 0u32;
        for digit in [Some(next), bytes.next(), bytes.next()] {
            let digit = digit.filter(|d| (b'0'..=b'7').contains(d));
            value = value * 8 + u32::from(digit.ok_or_else(|| invalid(text))? - b'0');
        }
        out.push(u8::try_from(value).map_err(|_| invalid(text))?);
    }
    String::from_utf8(out).map_err(|_| invalid(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn octal_and_letter_escapes_are_undone() {
        assert_eq!(
            unquote(r#""refs/heads/caf\303\251""#).unwrap(),
            "refs/heads/café"
        );
        assert_eq!(unquote(r#""a\"b\\c\n""#).unwrap(), "a\"b\\c\n");
        assert_eq!(unquote("plain:value").unwrap(), "plain:value");
    }

    #[test]
    fn broken_quoting_is_an_error() {
        for bad in [r#""open"#, r#""\q""#, r#""\30""#, r#""\777""#] {
            assert!(unquote(bad).is_err(), "{bad}");
        }
    }
}
