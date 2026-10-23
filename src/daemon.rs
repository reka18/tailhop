//! The extra tailscaled that reaches a second tailnet.
//!
//! Tailscale.app is signed in to one tailnet at a time. Hosts on any other
//! tailnet are reached through a separate tailscaled per tailnet, with its
//! state, socket and log in `<extra_dir>/<tailnet>/`. It runs with
//! `--tun=userspace-networking`, so it needs no root and leaves the app's
//! routes alone; ssh reaches hosts through it with `tailscale nc` as a
//! ProxyCommand.

use std::env;
use std::fs::{self, File, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};

use crate::color;
use crate::config::{Config, home_dir};
use crate::tailscale::{Status, Tailscale, socket_flag};

const NO_TAILSCALED: &str = "\
No standalone tailscaled found, needed to join a second tailnet.
Tailscale.app only ships the GUI client. Install the daemon, e.g.:
  brew install tailscale     (or: go install tailscale.com/cmd/tailscaled@latest)
then rerun, or point TAILSCALED (or `tailscaled` in the config) at it.";

pub fn socket_path(extra_dir: &Path, tailnet: &str) -> PathBuf {
    extra_dir.join(tailnet).join("tailscaled.sock")
}

/// Starts the extra daemon for `tailnet` if it isn't running, signs it in if
/// needed, and returns its status once it's on the right tailnet.
pub fn ensure(ts: &Tailscale, cfg: &Config, tailnet: &str) -> Result<Status> {
    let dir = cfg.extra_dir.join(tailnet);
    let sock = socket_path(&cfg.extra_dir, tailnet);
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    for d in [&cfg.extra_dir, &dir] {
        fs::set_permissions(d, Permissions::from_mode(0o700))
            .with_context(|| format!("restricting {}", d.display()))?;
    }

    let mut status = match ts.status(Some(&sock)) {
        Some(status) => status,
        None => start(ts, cfg, &dir, &sock, tailnet)?,
    };

    if !status.running() {
        println!(
            "{} (open the URL below):",
            color::yellow(format!(
                "Sign in to the account that owns tailnet {tailnet}"
            ))
        );
        ts.up(&sock)?;
        status = ts.status(Some(&sock)).unwrap_or_default();
    }

    if !status.running() {
        let state = match status.backend_state.as_str() {
            "" => "unknown",
            s => s,
        };
        bail!("Extra daemon is not running (state: {state}).");
    }
    let joined = status.tailnet().unwrap_or("an unknown tailnet");
    if joined != tailnet {
        bail!(
            "Extra daemon joined {joined}, but this host needs {tailnet}.\n\
             Log it out and retry: {} {} logout",
            ts.bin().display(),
            socket_flag(&sock)
        );
    }
    Ok(status)
}

/// Launches tailscaled in the background and waits for it to answer.
fn start(ts: &Tailscale, cfg: &Config, dir: &Path, sock: &Path, tailnet: &str) -> Result<Status> {
    let tsd = find_tailscaled(cfg.tailscaled.as_deref()).ok_or_else(|| anyhow!(NO_TAILSCALED))?;
    println!("Starting extra tailscaled for {tailnet}...");

    let log_path = dir.join("tailscaled.log");
    let log =
        File::create(&log_path).with_context(|| format!("creating {}", log_path.display()))?;
    let mut child = Command::new(&tsd)
        .arg("--tun=userspace-networking")
        .arg(socket_flag(sock))
        .arg(format!(
            "--state={}",
            dir.join("tailscaled.state").display()
        ))
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        // Its own process group keeps the terminal's Ctrl-C and hangup away
        // from it, so it outlives this process the way `nohup ... &` did.
        .process_group(0)
        .spawn()
        .with_context(|| format!("starting {}", tsd.display()))?;

    // Wait for it to answer on the socket rather than for the socket file to
    // appear: a stale socket from an earlier daemon would satisfy the latter.
    for _ in 0..100 {
        if let Some(status) = ts.status(Some(sock)) {
            return Ok(status);
        }
        if let Some(exit) = child.try_wait()? {
            bail!("tailscaled exited ({exit}); see {}", log_path.display());
        }
        thread::sleep(Duration::from_millis(100));
    }
    bail!("tailscaled did not come up; see {}", log_path.display())
}

fn find_tailscaled(configured: Option<&Path>) -> Option<PathBuf> {
    let from_env = env::var_os("TAILSCALED")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let go_bin = home_dir().ok().map(|h| h.join("go/bin/tailscaled"));
    from_env
        .into_iter()
        .chain(configured.map(Path::to_path_buf))
        .chain(
            [
                "tailscaled",
                "/opt/homebrew/opt/tailscale/bin/tailscaled",
                "/usr/local/opt/tailscale/bin/tailscaled",
            ]
            .map(PathBuf::from),
        )
        .chain(go_bin)
        .find_map(|c| which(&c))
}

/// Like `command -v`: looks a bare name up on PATH, or checks a path as is.
fn which(name: &Path) -> Option<PathBuf> {
    let executable = |p: &Path| {
        p.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if name.components().count() > 1 {
        return executable(name).then(|| name.to_path_buf());
    }
    env::split_paths(&env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|p| executable(p))
}
