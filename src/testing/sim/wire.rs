//! One request per connection: a JSON line, then a body of the stated length.

use std::io::{BufRead, Read, Write};

use serde_json::{Value, json};

use crate::backend::RemoteEntry;
use crate::digest::HashType;
use crate::error::{Context, Error, Result};

pub(super) fn send(stream: &mut dyn Write, mut header: Value, body: &[u8]) -> Result<()> {
    header["length"] = json!(body.len());
    let mut line = header.to_string().into_bytes();
    line.push(b'\n');
    stream.write_all(&line).context("sim socket")?;
    stream.write_all(body).context("sim socket")?;
    stream.flush().context("sim socket")
}

pub(super) fn receive(stream: &mut dyn BufRead) -> Result<(Value, Vec<u8>)> {
    let mut line = String::new();
    stream.read_line(&mut line).context("sim socket")?;
    let header: Value = serde_json::from_str(&line)
        .map_err(|e| Error::Transport(format!("bad simulator message: {e}")))?;
    let length = header["length"].as_u64().unwrap_or(0);
    let mut body = Vec::new();
    stream
        .take(length)
        .read_to_end(&mut body)
        .context("sim socket")?;
    if body.len() as u64 != length {
        return Err(Error::Transport("simulator message was cut short".into()));
    }
    Ok((header, body))
}

pub(super) fn entry_to_json(entry: &RemoteEntry) -> Value {
    json!({
        "path": entry.path,
        "size": entry.size,
        "id": entry.id,
        "md5": entry.hashes.get(&HashType::Md5),
        "btime": entry.btime,
    })
}

pub(super) fn entry_from_json(value: &Value) -> RemoteEntry {
    let text = |key: &str| value[key].as_str().map(str::to_string);
    RemoteEntry {
        path: text("path").unwrap_or_default(),
        size: value["size"].as_u64().unwrap_or(0),
        id: text("id"),
        hashes: text("md5")
            .map(|md5| (HashType::Md5, md5))
            .into_iter()
            .collect(),
        btime: value["btime"].as_u64(),
    }
}

pub(super) fn error_to_json(error: &Error) -> Value {
    json!({ "error": error.to_string(), "code": error.exit_code() })
}

pub(super) fn check(header: &Value) -> Result<()> {
    let Some(message) = header["error"].as_str() else {
        return Ok(());
    };
    let message = message.to_string();
    Err(match header["code"].as_u64() {
        Some(3) => Error::Integrity(message),
        _ => Error::Io(message),
    })
}
