//! Preflight checks for the picked host, explained when they fail, then ssh.

use std::io::{self, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::Duration;

use anyhow::{Context, Result};

use crate::color;
use crate::config::{Config, Host};
use crate::daemon;
use crate::probe::{Probe, Reach};
use crate::tailscale::{Tailscale, socket_flag};

const PORT_TIMEOUT: Duration = Duration::from_secs(5);

pub fn connect(
    cfg: &Config,
    probe: &Probe,
    host: &Host,
    reach: Reach,
    ssh_extra: &[String],
) -> Result<ExitCode> {
    let fqdn = &host.fqdn;
    // Set when ssh has to tunnel through the extra daemon.
    let mut proxy_via: Option<&Tailscale> = None;

    match reach {
        Reach::Online => {
            let port = host.port();
            println!("Checking SSH port {port} on {fqdn}...");
            if let Err(why) = tcp_reachable(fqdn, port, PORT_TIMEOUT) {
                eprintln!(
                    "{}",
                    color::red(format!("Port {port} on {fqdn} is not reachable ({why})."))
                );
                eprintln!("SSH may be disabled on the target, or a firewall is blocking it.");
                if !confirm("Try ssh anyway?")? {
                    return Ok(ExitCode::FAILURE);
                }
            }
        }
        Reach::ExtraReady | Reach::ExtraStart => {
            let ts = probe.ts.as_ref().context("tailscale CLI not working")?;
            let status = daemon::ensure(ts, cfg, &host.tailnet)?;
            // Recheck the peer through the extra daemon before dialing.
            if !status.is_online(fqdn) {
                eprintln!(
                    "{}",
                    color::red(format!("{fqdn} is not online on tailnet {}.", host.tailnet))
                );
                if !confirm("Try anyway?")? {
                    return Ok(ExitCode::FAILURE);
                }
            }
            proxy_via = Some(ts);
        }
        Reach::Offline { via_extra } => {
            eprintln!(
                "{}",
                color::red(format!("Cannot connect to {fqdn}: offline"))
            );
            match probe.online_elsewhere(host) {
                Some(j) => {
                    let moved = &probe.hosts[j];
                    let pin = Host {
                        fqdn: moved.fqdn.clone(),
                        tailnet: moved.tailnet.clone(),
                        ..host.clone()
                    }
                    .pin();
                    eprintln!(
                        "{} is online on tailnet {} instead, so it may have moved there. \
                         `tailhop {}` connects to that one. If it's the same machine, \
                         pin it as {pin} in {}.",
                        host.machine(),
                        moved.tailnet,
                        j + 1,
                        cfg.path.display()
                    );
                }
                None => eprintln!(
                    "It is on the right tailnet but not currently online. \
                     Check that the machine is powered on and tailscaled is running."
                ),
            }
            if !confirm("Try anyway?")? {
                return Ok(ExitCode::FAILURE);
            }
            if via_extra {
                proxy_via = probe.ts.as_ref();
            }
        }
        Reach::NoRoute { via_extra } => {
            eprintln!(
                "{}",
                color::red(format!("Cannot connect to {fqdn}: not connected"))
            );
            eprintln!(
                "It's signed in to Tailscale, but its tunnel hasn't come up, so nothing can \
                 reach it yet. On a phone, open the Tailscale app and check that it says \
                 Connected, and that no other VPN app is on."
            );
            if !confirm("Try anyway?")? {
                return Ok(ExitCode::FAILURE);
            }
            if via_extra {
                proxy_via = probe.ts.as_ref();
            }
        }
        Reach::NoCli => {
            eprintln!(
                "{}",
                color::red(format!(
                    "Cannot connect to {fqdn}: tailscale CLI not working"
                ))
            );
            eprintln!("Check that the Tailscale app is installed and running.");
            if !confirm("Try anyway?")? {
                return Ok(ExitCode::FAILURE);
            }
        }
    }

    let mut ssh = Command::new("ssh");
    if let Some(ts) = proxy_via {
        let sock = daemon::socket_path(&cfg.extra_dir, &host.tailnet);
        ssh.arg("-o").arg(proxy_command(ts.bin(), &sock));
    }
    if let Some(port) = host.port {
        ssh.arg("-p").arg(port.to_string());
    }
    let status = ssh
        .arg(host.target())
        .args(ssh_extra)
        .status()
        .context("running ssh")?;
    if status.success() {
        return Ok(ExitCode::SUCCESS);
    }

    // Report it the way a shell would: 128+N for death by signal N.
    let code = status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0));
    eprintln!(
        "\n{}",
        color::yellow(format!("ssh exited with status {code}"))
    );
    if code == 255 {
        eprintln!(
            "Status 255 means the connection or authentication itself failed (not the remote command)."
        );
        if cfg.user_for(&host.fqdn).is_none() {
            eprintln!(
                "If that was the wrong login user, `tailhop <user>@{}` logs in as <user> and remembers it.",
                host.machine()
            );
        }
    }
    Ok(ExitCode::from(u8::try_from(code).unwrap_or(1)))
}

/// Like `nc -z -G 5 host port`: can a TCP connection be opened in time?
pub fn tcp_reachable(host: &str, port: u16, timeout: Duration) -> Result<(), String> {
    let addrs = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("cannot resolve: {e}"))?;
    let mut why = String::from("no addresses");
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(_) => return Ok(()),
            Err(e) => why = e.to_string(),
        }
    }
    Err(why)
}

/// Asks a yes/no question that defaults to no, including at EOF.
fn confirm(question: &str) -> io::Result<bool> {
    print!("{question} [y/N] ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(answer.trim_start().starts_with(['y', 'Y']))
}

/// The `-o` option that tunnels ssh through the extra daemon at `socket`.
/// ssh expands `%` tokens and then hands the command to a shell, so each
/// path is shell-quoted and has any literal `%` doubled.
fn proxy_command(ts_bin: &Path, socket: &Path) -> String {
    let word = |s: &str| shell_quote(s).replace('%', "%%");
    format!(
        "ProxyCommand={} {} nc %h %p",
        word(&ts_bin.display().to_string()),
        word(&socket_flag(socket))
    )
}

fn shell_quote(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-=:,+@%".contains(c));
    if plain {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_for_the_shell_only_when_needed() {
        assert_eq!(shell_quote("/usr/bin/tailscale"), "/usr/bin/tailscale");
        assert_eq!(shell_quote("/My Apps/x"), "'/My Apps/x'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn builds_proxy_command() {
        let cmd = proxy_command(
            Path::new("/Applications/Tailscale.app/Contents/MacOS/Tailscale"),
            Path::new("/Users/me/.tailscale-extra/tail5678cd/tailscaled.sock"),
        );
        assert_eq!(
            cmd,
            "ProxyCommand=/Applications/Tailscale.app/Contents/MacOS/Tailscale \
             --socket=/Users/me/.tailscale-extra/tail5678cd/tailscaled.sock nc %h %p"
        );

        let cmd = proxy_command(Path::new("/opt/ts 100%/tailscale"), Path::new("/s.sock"));
        assert_eq!(
            cmd,
            "ProxyCommand='/opt/ts 100%%/tailscale' --socket=/s.sock nc %h %p"
        );
    }

    #[test]
    fn unresolvable_host_is_unreachable() {
        assert!(tcp_reachable("no-such-host.invalid", 22, Duration::from_millis(200)).is_err());
    }
}
