//! Talking to the Tailscale CLI: finding a binary that works and reading
//! `status --json` from the app's daemon or an extra one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Result, bail};
use serde::Deserialize;

/// Tailscale.app's own binary doubles as the CLI. The /usr/local/bin and
/// /opt/homebrew/bin symlinks into the app crash with a bundle identifier
/// error, so try the real path first.
const CLI_CANDIDATES: &[&str] = &[
    "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
    "tailscale",
];

pub struct Tailscale {
    bin: PathBuf,
}

impl Tailscale {
    /// Returns the first candidate that actually runs `version`. A configured
    /// path is the only candidate when given.
    pub fn find(configured: Option<&Path>) -> Option<Tailscale> {
        let candidates: Vec<PathBuf> = match configured {
            Some(path) => vec![path.to_path_buf()],
            None => CLI_CANDIDATES.iter().map(PathBuf::from).collect(),
        };
        candidates
            .into_iter()
            .find(|bin| {
                Command::new(bin)
                    .arg("version")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
            })
            .map(|bin| Tailscale { bin })
    }

    pub fn bin(&self) -> &Path {
        &self.bin
    }

    fn command(&self, socket: Option<&Path>) -> Command {
        let mut cmd = Command::new(&self.bin);
        if let Some(socket) = socket {
            cmd.arg(socket_flag(socket));
        }
        cmd
    }

    /// Reads the status of the app's daemon, or of the daemon at `socket`.
    /// `None` means it couldn't be reached or didn't answer with status JSON.
    pub fn status(&self, socket: Option<&Path>) -> Option<Status> {
        // No point spawning the CLI just to watch it fail on a missing socket.
        if socket.is_some_and(|s| !s.exists()) {
            return None;
        }
        let out = self
            .command(socket)
            .args(["status", "--json"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        Status::parse(&out.stdout).ok()
    }

    /// Runs `up` against the daemon at `socket`, attached to the terminal so
    /// the user can open the login URL it prints.
    pub fn up(&self, socket: &Path) -> Result<()> {
        let status = self.command(Some(socket)).arg("up").status()?;
        if !status.success() {
            bail!("tailscale up failed ({status})");
        }
        Ok(())
    }

    /// Signs the daemon at `socket` out, removing its node from the tailnet.
    pub fn logout(&self, socket: &Path) -> Result<()> {
        let status = self
            .command(Some(socket))
            .arg("logout")
            .stdin(Stdio::null())
            .status()?;
        if !status.success() {
            bail!("tailscale logout failed ({status})");
        }
        Ok(())
    }
}

pub fn socket_flag(socket: &Path) -> String {
    format!("--socket={}", socket.display())
}

/// The parts of `tailscale status --json` that matter here.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Status {
    pub backend_state: String,
    /// This node's MagicDNS name, e.g. `mac.tail1234ab.ts.net`.
    pub self_name: String,
    /// The peers that are online right now.
    pub online: Vec<Peer>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Peer {
    /// MagicDNS name, normalized.
    pub name: String,
    /// As Tailscale reports it: `linux`, `macOS`, `windows`, `iOS`, ...
    pub os: String,
    /// It has a home relay, so it can be reached. A node that's signed in
    /// but whose tunnel never came up, as on a phone with its VPN off, has
    /// none.
    pub routed: bool,
}

impl Status {
    pub fn parse(json: &[u8]) -> serde_json::Result<Status> {
        #[derive(Deserialize)]
        struct Raw {
            #[serde(rename = "BackendState", default)]
            backend_state: String,
            #[serde(rename = "Self")]
            self_node: Option<Node>,
            #[serde(rename = "Peer")]
            peers: Option<HashMap<String, Node>>,
        }
        #[derive(Deserialize)]
        struct Node {
            #[serde(rename = "DNSName", default)]
            dns_name: String,
            #[serde(rename = "Online", default)]
            online: bool,
            #[serde(rename = "OS", default)]
            os: String,
            #[serde(rename = "Relay", default)]
            relay: String,
        }

        let raw: Raw = serde_json::from_slice(json)?;
        Ok(Status {
            backend_state: raw.backend_state,
            self_name: raw
                .self_node
                .map(|n| normalize(&n.dns_name))
                .unwrap_or_default(),
            online: raw
                .peers
                .unwrap_or_default()
                .into_values()
                .filter(|p| p.online)
                .map(|p| Peer {
                    name: normalize(&p.dns_name),
                    os: p.os,
                    routed: !p.relay.is_empty(),
                })
                .collect(),
        })
    }

    pub fn running(&self) -> bool {
        self.backend_state == "Running"
    }

    pub fn tailnet(&self) -> Option<&str> {
        tailnet_of(&self.self_name)
    }

    /// The tailnet, but only while the daemon is connected to it.
    pub fn running_tailnet(&self) -> Option<&str> {
        self.tailnet().filter(|_| self.running())
    }

    /// Whether `fqdn` (already normalized) is this node or an online peer.
    pub fn is_online(&self, fqdn: &str) -> bool {
        self.self_name == fqdn || self.online.iter().any(|p| p.name == fqdn)
    }

    /// Whether `fqdn` is an online peer that can't be reached yet: signed
    /// in, with no relay.
    pub fn is_unrouted(&self, fqdn: &str) -> bool {
        self.online.iter().any(|p| p.name == fqdn && !p.routed)
    }
}

/// DNS names come back with a trailing dot, and compare case-insensitively.
pub fn normalize(name: &str) -> String {
    name.trim_end_matches('.').to_ascii_lowercase()
}

/// `machine.<tailnet>.ts.net` -> `<tailnet>`.
pub fn tailnet_of(fqdn: &str) -> Option<&str> {
    let (machine, tailnet) = fqdn.strip_suffix(".ts.net")?.split_once('.')?;
    (!machine.is_empty() && !tailnet.is_empty()).then_some(tailnet)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tailnet_is_the_label_before_ts_net() {
        assert_eq!(tailnet_of("box.tail1234ab.ts.net"), Some("tail1234ab"));
        assert_eq!(tailnet_of("box.tail1234ab.ts.net.extra"), None);
        assert_eq!(tailnet_of("tail1234ab.ts.net"), None);
        assert_eq!(tailnet_of(".tail1234ab.ts.net"), None);
        assert_eq!(tailnet_of("box.example.com"), None);
        assert_eq!(tailnet_of(""), None);
    }

    #[test]
    fn parses_status_json() {
        let json = br#"{
            "BackendState": "Running",
            "Self": {"DNSName": "Mac.tail1234ab.ts.net.", "Online": true},
            "Peer": {
                "nodekey:a": {"DNSName": "server.tail1234ab.ts.net.", "Online": true, "OS": "linux", "Relay": "den"},
                "nodekey:b": {"DNSName": "laptop.tail1234ab.ts.net.", "Online": false, "OS": "linux", "Relay": "den"},
                "nodekey:c": {"DNSName": "phone.tail1234ab.ts.net.", "Online": true, "OS": "android", "Relay": ""}
            }
        }"#;
        let status = Status::parse(json).unwrap();
        assert!(status.running());
        assert_eq!(status.self_name, "mac.tail1234ab.ts.net");
        assert_eq!(status.tailnet(), Some("tail1234ab"));
        let mut online = status.online.clone();
        online.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(
            online,
            [
                Peer {
                    name: "phone.tail1234ab.ts.net".into(),
                    os: "android".into(),
                    routed: false,
                },
                Peer {
                    name: "server.tail1234ab.ts.net".into(),
                    os: "linux".into(),
                    routed: true,
                }
            ]
        );
        assert!(status.is_online("server.tail1234ab.ts.net"));
        assert!(status.is_unrouted("phone.tail1234ab.ts.net"));
        assert!(!status.is_unrouted("server.tail1234ab.ts.net"));
        assert!(status.is_online("mac.tail1234ab.ts.net"));
        assert!(!status.is_online("laptop.tail1234ab.ts.net"));
    }

    #[test]
    fn parses_logged_out_status() {
        let status =
            Status::parse(br#"{"BackendState": "NeedsLogin", "Self": null, "Peer": null}"#)
                .unwrap();
        assert!(!status.running());
        assert_eq!(status.tailnet(), None);
        assert!(status.online.is_empty());
    }

    #[test]
    fn rejects_non_json() {
        assert!(Status::parse(b"failed to connect to local tailscaled").is_err());
        assert!(Status::parse(b"").is_err());
    }
}
