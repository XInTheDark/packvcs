//! The subset of the `rclone` remote-control API that packvcs uses.

use std::io::{Cursor, Read, Write};

use serde_json::{Value, json};

use super::http::{Body, HttpClient, Request, Response, percent_encode};
use crate::error::{Error, Result};

const MAX_REPLY: usize = 512 << 20;

/// A failed call, separating "no such thing" from real failures.
#[derive(Debug)]
pub enum RcError {
    NotFound(String),
    Failed(Error),
}

impl From<RcError> for Error {
    fn from(error: RcError) -> Self {
        match error {
            RcError::NotFound(message) => Error::Io(message),
            RcError::Failed(error) => error,
        }
    }
}

impl From<Error> for RcError {
    fn from(error: Error) -> Self {
        RcError::Failed(error)
    }
}

struct Reply(Vec<u8>);

impl Write for Reply {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.0.len() + buf.len() > MAX_REPLY {
            return Err(std::io::Error::other("rclone reply is implausibly large"));
        }
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[derive(Clone)]
pub struct RcClient {
    pub http: HttpClient,
}

impl RcClient {
    pub fn call(&self, method: &str, params: Value) -> Result<Value, RcError> {
        let payload = params.to_string().into_bytes();
        let request = Request {
            method: "POST",
            target: format!("/{method}"),
            headers: vec![("Content-Type", "application/json".to_string())],
            body: Body {
                length: payload.len() as u64,
                parts: vec![Box::new(Cursor::new(payload))],
            },
        };
        let mut reply = Reply(Vec::new());
        let response = self.http.send(request, &mut reply)?;
        check(method, &response)?;
        if reply.0.is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_slice(&reply.0)
            .map_err(|e| Error::Transport(format!("{method}: unreadable reply: {e}")).into())
    }

    /// Reads an object through `--rc-serve`.
    pub fn serve(
        &self,
        fs: &str,
        path: &str,
        range: Option<(u64, u64)>,
        sink: &mut dyn Write,
    ) -> Result<(), RcError> {
        let target = format!(
            "/{}/{}",
            percent_encode(&format!("[{fs}]"), false),
            percent_encode(path, true)
        );
        let mut headers = Vec::new();
        if let Some((offset, length)) = range {
            let last = offset + length.saturating_sub(1);
            headers.push(("Range", format!("bytes={offset}-{last}")));
        }
        let request = Request {
            method: "GET",
            target,
            headers,
            body: Body::empty(),
        };
        let mut counted = Counted { sink, count: 0 };
        let response = self.http.send(request, &mut counted)?;
        check(path, &response)?;
        match range {
            Some((_, length)) if response.status != 206 || counted.count != length => {
                Err(Error::Integrity(format!(
                    "{path}: the remote ignored or truncated a range read"
                ))
                .into())
            }
            _ => Ok(()),
        }
    }

    /// `operations/uploadfile`: streams one multipart file into `dir`.
    pub fn upload(
        &self,
        fs: &str,
        dir: &str,
        name: &str,
        length: u64,
        content: Box<dyn Read + '_>,
    ) -> Result<(), RcError> {
        let boundary = format!("packvcs-{}", uuid::Uuid::new_v4().simple());
        let head = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file0\"; filename=\"{name}\"\r\n\
             Content-Type: application/octet-stream\r\n\r\n"
        )
        .into_bytes();
        let tail = format!("\r\n--{boundary}--\r\n").into_bytes();
        let request = Request {
            method: "POST",
            target: format!(
                "/operations/uploadfile?fs={}&remote={}",
                percent_encode(fs, false),
                percent_encode(dir, false)
            ),
            headers: vec![(
                "Content-Type",
                format!("multipart/form-data; boundary={boundary}"),
            )],
            body: Body {
                length: head.len() as u64 + length + tail.len() as u64,
                parts: vec![
                    Box::new(Cursor::new(head)),
                    content,
                    Box::new(Cursor::new(tail)),
                ],
            },
        };
        let response = self.http.send(request, &mut std::io::sink())?;
        check("operations/uploadfile", &response)
    }
}

struct Counted<'a> {
    sink: &'a mut dyn Write,
    count: u64,
}

impl Write for Counted<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let written = self.sink.write(buf)?;
        self.count += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.sink.flush()
    }
}

fn check(what: &str, response: &Response) -> Result<(), RcError> {
    if response.is_success() {
        return Ok(());
    }
    let text = serde_json::from_slice::<Value>(&response.error_body)
        .ok()
        .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| {
            String::from_utf8_lossy(&response.error_body)
                .trim()
                .to_string()
        });
    let message = format!("{what}: rclone: {text} (HTTP {})", response.status);
    let auth = text.contains("couldn't fetch token")
        || text.contains("invalid_grant")
        || text.contains("didn't find section in config file");
    Err(match response.status {
        404 => RcError::NotFound(message),
        401 | 403 => RcError::Failed(Error::Transport(message)),
        _ if auth => RcError::Failed(Error::Transport(message)),
        _ => RcError::Failed(Error::Io(message)),
    })
}
