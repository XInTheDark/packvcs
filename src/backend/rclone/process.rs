//! Running the `rclone` executable: the session daemon and one-shot commands.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;

use super::http::{Credentials, Endpoint, HttpClient};
use super::rc::RcClient;
use crate::error::{Context, Error, Result};

const START_TIMEOUT: Duration = Duration::from_secs(30);
/// `sun_path` holds about 104 bytes on macOS and 108 on Linux.
const MAX_SOCKET_PATH: usize = 100;

/// A command for the user's `rclone`, with server-side metadata forced off so
/// the provider assigns creation times itself (SPEC §0, `btime` invariant).
pub fn rclone_command() -> Command {
    let binary = std::env::var_os("PACKVCS_RCLONE").unwrap_or_else(|| "rclone".into());
    let mut command = Command::new(binary);
    command.env_remove("RCLONE_METADATA");
    command
}

/// Runs a one-shot command and returns its standard output.
pub fn run(args: &[&str]) -> Result<Vec<u8>> {
    let output = rclone_command()
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| Error::Transport(format!("cannot run rclone: {e}")))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        return Err(Error::Io(format!(
            "rclone {} failed ({}): {}",
            args.first().unwrap_or(&""),
            output.status,
            detail.trim()
        )));
    }
    Ok(output.stdout)
}

/// A private `rclone rcd`, terminated when dropped.
pub struct Daemon {
    child: Child,
    // Owns the 0700 directory holding the socket and the daemon's log.
    _dir: tempfile::TempDir,
}

impl Daemon {
    pub fn start() -> Result<(Daemon, RcClient)> {
        let dir = private_dir()?;
        let socket = dir.path().join(format!(
            "rc-{}-{}.sock",
            std::process::id(),
            random_token(6)
        ));
        let credentials = Credentials {
            user: random_token(16),
            pass: random_token(32),
        };
        let (endpoint, address) = endpoint_for(&socket)?;
        let log = std::fs::File::create(dir.path().join("rcd.log"))?;
        let child = rclone_command()
            .args([
                "rcd",
                "--rc-addr",
                &address,
                "--rc-serve",
                "--rc-serve-no-modtime",
            ])
            .env("RCLONE_RC_USER", &credentials.user)
            .env("RCLONE_RC_PASS", &credentials.pass)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .map_err(|e| Error::Transport(format!("cannot start rclone: {e}")))?;
        let client = RcClient {
            http: HttpClient {
                endpoint,
                credentials: Some(credentials),
            },
        };
        let mut daemon = Daemon { child, _dir: dir };
        daemon.wait_until_ready(&client)?;
        Ok((daemon, client))
    }

    fn wait_until_ready(&mut self, client: &RcClient) -> Result<()> {
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            if client.call("rc/noop", json!({})).is_ok() {
                return Ok(());
            }
            let exited = self.child.try_wait().context("waiting for rclone")?;
            if exited.is_some() || Instant::now() >= deadline {
                let log =
                    std::fs::read_to_string(self._dir.path().join("rcd.log")).unwrap_or_default();
                return Err(Error::Transport(format!(
                    "rclone rcd did not become ready: {}",
                    log.trim()
                )));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        // Both fail only if the process is already gone.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn private_dir() -> Result<tempfile::TempDir> {
    let make = |base: &Path| {
        let mut builder = tempfile::Builder::new();
        builder.prefix("pvk-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        builder.tempdir_in(base)
    };
    let preferred: PathBuf = std::env::temp_dir();
    // Leave room for the directory name and the socket file name.
    if cfg!(unix) && preferred.as_os_str().len() + 45 > MAX_SOCKET_PATH {
        return make(Path::new("/tmp")).context("creating a socket directory");
    }
    make(&preferred).context("creating a socket directory")
}

#[cfg(unix)]
fn endpoint_for(socket: &Path) -> Result<(Endpoint, String)> {
    let text = socket
        .to_str()
        .ok_or_else(|| Error::Transport("temporary directory is not UTF-8".into()))?;
    Ok((
        Endpoint::Unix(socket.to_path_buf()),
        format!("unix://{text}"),
    ))
}

#[cfg(not(unix))]
fn endpoint_for(_socket: &Path) -> Result<(Endpoint, String)> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?.to_string();
    Ok((Endpoint::Tcp(address.clone()), address))
}

fn random_token(length: usize) -> String {
    let random = uuid::Uuid::new_v4().simple().to_string();
    random[..length.min(random.len())].to_string()
}
