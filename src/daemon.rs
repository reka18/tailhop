//! The extra tailscaleds that keep other tailnets connected.
//!
//! Tailscale.app is signed in to one tailnet at a time. Every other tailnet
//! gets a tailscaled of its own, with its state, socket and log in
//! `<extra_dir>/<tailnet>/`. They run with `--tun=userspace-networking`, so
//! they need no root and leave the app's routes alone; ssh reaches hosts
//! through them with `tailscale nc` as a ProxyCommand.
//!
//! A tailnet is saved once its directory holds daemon state. Saved tailnets
//! are restarted whenever tailhop runs, without prompting; signing in (or
//! back in) happens only in `tailhop up`, `tailhop join`, or when connecting.

use std::env;
use std::fs::{self, File, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};

use crate::color;
use crate::config::{Config, Host, home_dir};
use crate::tailscale::{Status, Tailscale, socket_flag};

const NO_TAILSCALED: &str = "\
No standalone tailscaled found, needed to join a second tailnet.
Tailscale.app only ships the GUI client. Install the daemon, e.g.:
  brew install tailscale     (or: go install tailscale.com/cmd/tailscaled@latest)
then rerun, or point TAILSCALED (or `tailscaled` in the config) at it.";

const SOCKET: &str = "tailscaled.sock";
const STATE: &str = "tailscaled.state";
const LOG: &str = "tailscaled.log";

/// States a daemon passes through on its way to Running or to needing the user.
const TRANSITIONAL: &[&str] = &["", "NoState", "Starting"];

pub fn socket_path(extra_dir: &Path, tailnet: &str) -> PathBuf {
    extra_dir.join(tailnet).join(SOCKET)
}

/// The tailnets tailhop runs its own daemons for: every saved one, plus any a
/// configured host is on, apart from the one the app is connected to.
pub fn extra_tailnets(cfg: &Config, app_tailnet: Option<&str>) -> Vec<String> {
    combine(saved_tailnets(&cfg.extra_dir), &cfg.hosts, app_tailnet)
}

fn combine(saved: Vec<String>, hosts: &[Host], app_tailnet: Option<&str>) -> Vec<String> {
    let mut all = saved;
    all.extend(hosts.iter().map(|h| h.tailnet.clone()));
    all.sort();
    all.dedup();
    all.retain(|t| Some(t.as_str()) != app_tailnet);
    all
}

/// Subdirectories of `extra_dir` holding daemon state. Hidden ones are
/// in-progress joins.
fn saved_tailnets(extra_dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(extra_dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().join(STATE).is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort();
    names
}

/// The status of the daemon for `tailnet`, starting it first if it has saved
/// state. Never prompts: a tailnet that needs signing in is left for later.
pub fn revive(ts: &Tailscale, cfg: &Config, tailnet: &str) -> Option<Status> {
    let dir = cfg.extra_dir.join(tailnet);
    let sock = dir.join(SOCKET);
    if let Some(status) = ts.status(Some(&sock)) {
        return Some(status);
    }
    if !dir.join(STATE).is_file() {
        return None;
    }
    start(cfg, &dir, &sock, tailnet, ts).ok()?;
    settle(ts, &sock)
}

/// Starts the daemon for `tailnet` if it isn't running, signs it in if
/// needed, and returns its status once it's on the right tailnet.
pub fn ensure(ts: &Tailscale, cfg: &Config, tailnet: &str) -> Result<Status> {
    let dir = cfg.extra_dir.join(tailnet);
    let sock = dir.join(SOCKET);
    make_private_dirs(&cfg.extra_dir, &dir)?;

    if ts.status(Some(&sock)).is_none() {
        start(cfg, &dir, &sock, tailnet, ts)?;
    }
    let mut status = settle(ts, &sock).unwrap_or_default();
    if !status.running() {
        println!(
            "{} (open the URL below):",
            color::yellow(format!(
                "Sign in to the account that owns tailnet {tailnet}"
            ))
        );
        ts.up(&sock)?;
        status = settle(ts, &sock).unwrap_or_default();
    }

    if !status.running() {
        bail!("its daemon is not running (state: {}).", state_of(&status));
    }
    let joined = status.tailnet().unwrap_or("an unknown tailnet");
    if joined != tailnet {
        bail!(
            "its daemon joined {joined} instead.\n\
             Log it out and retry: {} {} logout",
            ts.bin().display(),
            socket_flag(&sock)
        );
    }
    Ok(status)
}

/// `tailhop up`: brings every extra tailnet up, signing in to any that need
/// it, and reports how each one ended up. Returns whether all of them did.
pub fn up(ts: &Tailscale, cfg: &Config, app_tailnet: Option<&str>) -> bool {
    if let Some(app) = app_tailnet {
        println!(
            "{}",
            color::green(format!("{app}: connected through the Tailscale app"))
        );
    }
    let tailnets = extra_tailnets(cfg, app_tailnet);
    if tailnets.is_empty() {
        println!("No other tailnets yet. Add one with `tailhop join`.");
        return true;
    }
    let mut all_up = true;
    for tailnet in &tailnets {
        match ensure(ts, cfg, tailnet) {
            Ok(status) => println!(
                "{}",
                color::green(format!(
                    "{tailnet}: connected, {} other devices online",
                    status.online.len()
                ))
            ),
            Err(e) => {
                all_up = false;
                eprintln!("{}", color::red(format!("{tailnet}: {e:#}")));
            }
        }
    }
    all_up
}

/// `tailhop join`: signs a new daemon in to whichever tailnet the user picks
/// in the browser, then files it under that tailnet's name.
pub fn join(ts: &Tailscale, cfg: &Config, app_tailnet: Option<&str>) -> Result<()> {
    // Which tailnet this is isn't known until sign-in, so start somewhere
    // temporary and move the daemon once it is.
    let tmp = cfg.extra_dir.join(format!(".join-{}", process::id()));
    let sock = tmp.join(SOCKET);
    make_private_dirs(&cfg.extra_dir, &tmp)?;

    let tailnet = match sign_in_fresh(ts, cfg, &tmp, &sock) {
        Ok(tailnet) => tailnet,
        Err(e) => {
            stop(ts, &sock);
            let _ = fs::remove_dir_all(&tmp);
            return Err(e);
        }
    };

    let dest = cfg.extra_dir.join(&tailnet);
    let already = if app_tailnet == Some(tailnet.as_str()) {
        Some("the Tailscale app")
    } else if dest.exists() {
        Some("tailhop already")
    } else {
        None
    };
    if let Some(by) = already {
        // Don't leave a duplicate node behind in that tailnet's admin console.
        let _ = ts.logout(&sock);
        stop(ts, &sock);
        let _ = fs::remove_dir_all(&tmp);
        println!("{tailnet} is connected through {by}; nothing to add.");
        return Ok(());
    }

    stop(ts, &sock);
    fs::rename(&tmp, &dest)
        .with_context(|| format!("moving {} to {}", tmp.display(), dest.display()))?;
    match revive(ts, cfg, &tailnet) {
        Some(status) if status.running() => {
            println!(
                "{}",
                color::green(format!(
                    "Joined {tailnet}; tailhop will keep it connected. {} other devices online.",
                    status.online.len()
                ))
            );
            Ok(())
        }
        _ => bail!(
            "joined {tailnet}, but its daemon didn't come back up; run `tailhop up` (log: {})",
            dest.join(LOG).display()
        ),
    }
}

fn sign_in_fresh(ts: &Tailscale, cfg: &Config, dir: &Path, sock: &Path) -> Result<String> {
    start(cfg, dir, sock, "the new tailnet", ts)?;
    println!(
        "{} (open the URL below):",
        color::yellow("Sign in to the account that owns the tailnet to add")
    );
    ts.up(sock)?;
    let status = settle(ts, sock).unwrap_or_default();
    if !status.running() {
        bail!("sign-in didn't finish (state: {})", state_of(&status));
    }
    status
        .tailnet()
        .map(str::to_string)
        .context("signed in, but couldn't tell which tailnet it was")
}

/// `tailhop leave`: signs out of `tailnet`, stops its daemon and deletes its
/// saved state.
pub fn leave(ts: &Tailscale, cfg: &Config, tailnet: &str) -> Result<()> {
    // Only ever delete a directory that `saved_tailnets` vouches for.
    let saved = saved_tailnets(&cfg.extra_dir);
    if !saved.iter().any(|t| t == tailnet) {
        let known = if saved.is_empty() {
            "none".to_string()
        } else {
            saved.join(", ")
        };
        bail!("tailhop has no saved tailnet {tailnet:?} (saved: {known})");
    }
    let dir = cfg.extra_dir.join(tailnet);
    let sock = dir.join(SOCKET);
    // Signing out needs the daemon, so bring it up first if it's down.
    if revive(ts, cfg, tailnet).is_some_and(|s| s.running()) {
        if let Err(e) = ts.logout(&sock) {
            eprintln!(
                "{}",
                color::yellow(format!(
                    "Couldn't sign out of {tailnet} ({e:#}); removing it anyway."
                ))
            );
        }
    }
    stop(ts, &sock);
    fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))?;
    println!("Left {tailnet}.");
    Ok(())
}

/// Launches tailscaled in the background and waits for it to answer.
fn start(cfg: &Config, dir: &Path, sock: &Path, label: &str, ts: &Tailscale) -> Result<()> {
    let tsd = find_tailscaled(cfg.tailscaled.as_deref()).ok_or_else(|| anyhow!(NO_TAILSCALED))?;
    eprintln!("Starting extra tailscaled for {label}...");

    let log_path = dir.join(LOG);
    let log =
        File::create(&log_path).with_context(|| format!("creating {}", log_path.display()))?;
    let mut child = Command::new(&tsd)
        .arg("--tun=userspace-networking")
        .arg(socket_flag(sock))
        .arg(format!("--state={}", dir.join(STATE).display()))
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
        if ts.status(Some(sock)).is_some() {
            return Ok(());
        }
        if let Some(exit) = child.try_wait()? {
            bail!("tailscaled exited ({exit}); see {}", log_path.display());
        }
        thread::sleep(Duration::from_millis(100));
    }
    bail!("tailscaled did not come up; see {}", log_path.display())
}

/// Polls the daemon at `sock` until it's past starting up, for up to 10s.
fn settle(ts: &Tailscale, sock: &Path) -> Option<Status> {
    let mut status = None;
    for _ in 0..100 {
        status = ts.status(Some(sock));
        if status
            .as_ref()
            .is_some_and(|s| !TRANSITIONAL.contains(&s.backend_state.as_str()))
        {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    status
}

/// Stops the daemon serving `sock` and waits, up to 5s, for it to go quiet.
fn stop(ts: &Tailscale, sock: &Path) {
    for pid in daemon_pids(sock) {
        let _ = Command::new("kill").args(["-TERM", &pid]).status();
    }
    for _ in 0..50 {
        if ts.status(Some(sock)).is_none() {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// PIDs of the tailscaled serving `sock`. `pgrep` also matches the `tailscale
/// nc` ProxyCommands of open ssh sessions, so each candidate's command line
/// is checked for the daemon's own flags.
fn daemon_pids(sock: &Path) -> Vec<String> {
    let flag = socket_flag(sock);
    let Ok(out) = Command::new("pgrep")
        .arg("-f")
        .arg(regex_escape(&sock.display().to_string()))
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|pid| {
            Command::new("ps")
                .args(["-o", "command=", "-p", pid])
                .output()
                .is_ok_and(|o| {
                    let cmd = String::from_utf8_lossy(&o.stdout);
                    cmd.contains("--tun=userspace-networking") && cmd.contains(&flag)
                })
        })
        .map(str::to_string)
        .collect()
}

fn regex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if r"\^$.|?*+()[]{}".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn make_private_dirs(extra_dir: &Path, dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    for d in [extra_dir, dir] {
        fs::set_permissions(d, Permissions::from_mode(0o700))
            .with_context(|| format!("restricting {}", d.display()))?;
    }
    Ok(())
}

fn state_of(status: &Status) -> &str {
    match status.backend_state.as_str() {
        "" => "unknown",
        s => s,
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extra_tailnets_are_saved_plus_configured_minus_the_apps() {
        let hosts: Vec<Host> = [
            "me@a.tailapp.ts.net",
            "me@b.tailcfg.ts.net",
            "me@c.tailsaved.ts.net",
        ]
        .iter()
        .map(|h| Host::parse(h).unwrap())
        .collect();
        let saved = vec!["tailold".to_string(), "tailsaved".to_string()];
        assert_eq!(
            combine(saved.clone(), &hosts, Some("tailapp")),
            ["tailcfg", "tailold", "tailsaved"]
        );
        // With the app down, its tailnet needs a daemon of its own too.
        assert_eq!(
            combine(saved, &hosts, None),
            ["tailapp", "tailcfg", "tailold", "tailsaved"]
        );
    }

    #[test]
    fn escapes_regex_metacharacters() {
        assert_eq!(
            regex_escape("/Users/me/.tailscale-extra/t+1/tailscaled.sock"),
            r"/Users/me/\.tailscale-extra/t\+1/tailscaled\.sock"
        );
    }
}
