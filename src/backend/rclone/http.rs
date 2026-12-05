//! A minimal HTTP/1.1 client for talking to `rclone rcd` over a Unix socket or
//! loopback TCP. One request per connection.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::Duration;

use base64::Engine;

use crate::error::{Context, Error, Result};

const IO_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_HEAD: usize = 64 * 1024;
const MAX_ERROR_BODY: u64 = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Endpoint {
    Unix(PathBuf),
    Tcp(String),
}

#[derive(Clone)]
pub struct Credentials {
    pub user: String,
    pub pass: String,
}

/// A request body assembled from parts so large files stream from disk.
pub struct Body<'a> {
    pub length: u64,
    pub parts: Vec<Box<dyn Read + 'a>>,
}

impl Body<'_> {
    pub fn empty() -> Self {
        Body {
            length: 0,
            parts: Vec::new(),
        }
    }
}

pub struct Request<'a> {
    pub method: &'a str,
    /// Percent-encoded path and query.
    pub target: String,
    pub headers: Vec<(&'a str, String)>,
    pub body: Body<'a>,
}

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    /// Filled only for unsuccessful responses; success bodies go to the sink.
    pub error_body: Vec<u8>,
}

impl Response {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

#[derive(Clone)]
pub struct HttpClient {
    pub endpoint: Endpoint,
    pub credentials: Option<Credentials>,
}

impl HttpClient {
    fn connect(&self) -> Result<Box<dyn Stream>> {
        let unavailable = |e: io::Error| {
            Error::Transport(format!("cannot reach rclone at {:?}: {e}", self.endpoint))
        };
        match &self.endpoint {
            #[cfg(unix)]
            Endpoint::Unix(path) => {
                let stream = std::os::unix::net::UnixStream::connect(path).map_err(unavailable)?;
                stream.set_read_timeout(Some(IO_TIMEOUT))?;
                stream.set_write_timeout(Some(IO_TIMEOUT))?;
                Ok(Box::new(stream))
            }
            #[cfg(not(unix))]
            Endpoint::Unix(_) => Err(Error::Usage("unix sockets need a unix system".into())),
            Endpoint::Tcp(address) => {
                let stream = TcpStream::connect(address).map_err(unavailable)?;
                stream.set_read_timeout(Some(IO_TIMEOUT))?;
                stream.set_write_timeout(Some(IO_TIMEOUT))?;
                Ok(Box::new(stream))
            }
        }
    }

    pub fn send(&self, request: Request<'_>, sink: &mut dyn Write) -> Result<Response> {
        let mut stream = self.connect()?;
        self.write_request(&mut stream, request)
            .context("sending a request to rclone")?;
        let mut reader = BufReader::new(stream);
        let head = read_head(&mut reader)?;
        if (200..300).contains(&head.status) {
            read_body(&mut reader, &head, sink)?;
            return Ok(Response {
                status: head.status,
                error_body: Vec::new(),
            });
        }
        let mut error_body = Vec::new();
        let mut capped = (&mut reader).take(MAX_ERROR_BODY);
        capped.read_to_end(&mut error_body).ok();
        Ok(Response {
            status: head.status,
            error_body,
        })
    }

    fn write_request(&self, stream: &mut dyn Write, request: Request<'_>) -> io::Result<()> {
        let mut head = format!(
            "{} {} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Length: {}\r\n",
            request.method, request.target, request.body.length
        );
        if let Some(c) = &self.credentials {
            let token =
                base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", c.user, c.pass));
            head.push_str(&format!("Authorization: Basic {token}\r\n"));
        }
        for (name, value) in &request.headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes())?;
        let mut sent = 0;
        for mut part in request.body.parts {
            sent += io::copy(&mut part, stream)?;
        }
        if sent != request.body.length {
            return Err(io::Error::other(
                "request body changed length while sending",
            ));
        }
        stream.flush()
    }
}

#[derive(Debug)]
struct Head {
    status: u16,
    length: Option<u64>,
    chunked: bool,
}

fn read_head(reader: &mut impl BufRead) -> Result<Head> {
    let mut raw = Vec::new();
    loop {
        let read = (&mut *reader)
            .take((MAX_HEAD - raw.len()) as u64)
            .read_until(b'\n', &mut raw)
            .context("reading the response from rclone")?;
        if read == 0 {
            return Err(Error::Transport(
                "rclone closed the connection early".into(),
            ));
        }
        if raw.ends_with(b"\r\n\r\n") {
            return parse_head(&raw);
        }
    }
}

fn parse_head(raw: &[u8]) -> Result<Head> {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut headers);
    let complete = matches!(response.parse(raw), Ok(httparse::Status::Complete(_)));
    let status = response.code.filter(|_| complete);
    let Some(status) = status else {
        return Err(Error::Transport("rclone sent a malformed response".into()));
    };
    let value = |name: &str| {
        response
            .headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
            .and_then(|h| std::str::from_utf8(h.value).ok())
    };
    Ok(Head {
        status,
        length: value("content-length").and_then(|v| v.trim().parse().ok()),
        chunked: value("transfer-encoding").is_some_and(|v| v.contains("chunked")),
    })
}

fn read_body(reader: &mut impl BufRead, head: &Head, sink: &mut dyn Write) -> Result<()> {
    if head.chunked {
        return read_chunked(reader, sink);
    }
    match head.length {
        Some(length) => copy_exactly(reader, length, sink),
        None => {
            io::copy(reader, sink).context("receiving from rclone")?;
            Ok(())
        }
    }
}

fn copy_exactly(reader: &mut impl BufRead, length: u64, sink: &mut dyn Write) -> Result<()> {
    let copied = io::copy(&mut reader.take(length), sink).context("receiving from rclone")?;
    if copied != length {
        return Err(Error::Transient(format!(
            "response ended after {copied} of {length} bytes"
        )));
    }
    Ok(())
}

fn read_chunked(reader: &mut impl BufRead, sink: &mut dyn Write) -> Result<()> {
    loop {
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .context("receiving from rclone")?;
        let size = line.trim().split(';').next().unwrap_or_default();
        let size = u64::from_str_radix(size, 16)
            .map_err(|_| Error::Transient("truncated chunked response".into()))?;
        if size == 0 {
            return Ok(());
        }
        copy_exactly(reader, size, sink)?;
        let mut end = [0u8; 2];
        reader
            .read_exact(&mut end)
            .context("receiving from rclone")?;
        if &end != b"\r\n" {
            return Err(Error::Transient("malformed chunked response".into()));
        }
    }
}

/// Percent-encodes everything outside the unreserved set, optionally keeping `/`.
pub fn percent_encode(text: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        let plain =
            byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) || (keep_slash && byte == b'/');
        if plain {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub fn percent_decode(text: &str) -> Result<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'%' {
            out.push(bytes[index]);
            index += 1;
            continue;
        }
        let pair = text.get(index + 1..index + 3);
        let value = pair.and_then(|p| u8::from_str_radix(p, 16).ok());
        let Some(value) = value else {
            return Err(Error::Usage(format!("bad percent escape in `{text}`")));
        };
        out.push(value);
        index += 3;
    }
    String::from_utf8(out).map_err(|_| Error::Usage(format!("`{text}` is not UTF-8")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn respond(raw: &[u8]) -> Result<(u16, Vec<u8>)> {
        let mut reader = BufReader::new(raw);
        let head = read_head(&mut reader)?;
        let mut body = Vec::new();
        read_body(&mut reader, &head, &mut body)?;
        Ok((head.status, body))
    }

    #[test]
    fn sized_and_chunked_bodies_are_read() {
        let sized = b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc";
        assert_eq!(respond(sized).unwrap(), (200, b"abc".to_vec()));
        let chunked =
            b"HTTP/1.1 206 P\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n1\r\nc\r\n0\r\n\r\n";
        assert_eq!(respond(chunked).unwrap(), (206, b"abc".to_vec()));
    }

    #[test]
    fn short_reads_are_errors_not_success() {
        let short = b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nabc";
        assert!(matches!(respond(short), Err(Error::Transient(_))));
        let cut = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nab";
        assert!(respond(cut).is_err());
        assert!(respond(b"HTTP/1.1 200 OK\r\n").is_err());
    }

    #[test]
    fn percent_coding_round_trips() {
        let text = "remote:a b/[c]&é";
        let encoded = percent_encode(text, false);
        assert!(!encoded.contains('/') && !encoded.contains(' '));
        assert_eq!(percent_decode(&encoded).unwrap(), text);
        assert!(percent_decode("%zz").is_err());
    }
}
