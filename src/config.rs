//! Pinned hosts and optional overrides, read from a small TOML file. The file
//! itself is optional too: without it, hosts come from autodetection alone.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::tailscale::{normalize, tailnet_of};

pub const EXAMPLE: &str = include_str!("../config.example.toml");

/// The port a host takes ssh on unless its pin names another.
pub const SSH_PORT: u16 = 22;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    hosts: Vec<String>,
    autodetect: Option<bool>,
    tailscale: Option<PathBuf>,
    tailscaled: Option<PathBuf>,
    extra_dir: Option<PathBuf>,
}

pub struct Config {
    /// Where the config was (or would have been) read from.
    pub path: PathBuf,
    /// Always offered, ahead of anything autodetected.
    pub hosts: Vec<Host>,
    /// Also offer whatever is online on the Tailscale app's tailnet.
    pub autodetect: bool,
    pub tailscale: Option<PathBuf>,
    pub tailscaled: Option<PathBuf>,
    /// Extra daemons keep their state, socket and log in `<extra_dir>/<tailnet>/`.
    pub extra_dir: PathBuf,
}

impl Config {
    /// Reads the config at `path`, or at the default location. A missing file
    /// is an error only when it was asked for explicitly.
    pub fn load(path: Option<&Path>) -> Result<Config> {
        let home = home_dir()?;
        let explicit = path.is_some();
        let path = path.map_or_else(|| default_path(&home), Path::to_path_buf);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound && !explicit => String::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let mut cfg =
            Config::parse(&text, &home).with_context(|| format!("in {}", path.display()))?;
        cfg.path = path;
        Ok(cfg)
    }

    /// The user the config pins for `fqdn`, if it lists that host with one.
    pub fn user_for(&self, fqdn: &str) -> Option<&str> {
        self.hosts
            .iter()
            .find(|h| h.fqdn == fqdn)
            .and_then(|h| h.user.as_deref())
    }

    pub fn parse(text: &str, home: &Path) -> Result<Config> {
        let file: File = toml::from_str(text)?;
        Ok(Config {
            path: PathBuf::new(),
            hosts: file
                .hosts
                .iter()
                .map(|h| Host::parse(h))
                .collect::<Result<_>>()?,
            autodetect: file.autodetect.unwrap_or(true),
            tailscale: file.tailscale.map(|p| expand_tilde(&p, home)),
            tailscaled: file.tailscaled.map(|p| expand_tilde(&p, home)),
            extra_dir: file
                .extra_dir
                .map_or_else(|| home.join(".tailscale-extra"), |p| expand_tilde(&p, home)),
        })
    }
}

/// Like `find_host`, but a query that only matches once its `user@` prefix
/// is dropped names that user as the one to log in as. Returns the host and
/// that user, if any.
pub fn resolve_host(hosts: &[Host], query: &str) -> Result<(usize, Option<String>)> {
    match find_host(hosts, query) {
        Ok(i) => Ok((i, None)),
        Err(e) => match query.split_once('@') {
            Some((user, rest)) if !user.is_empty() && !rest.is_empty() => find_host(hosts, rest)
                .map(|i| (i, Some(user.to_string())))
                .map_err(|_| e),
            _ => Err(e),
        },
    }
}

/// Resolves a host named on the command line: its menu number, an exact
/// `user@fqdn`, `fqdn`, `user@machine` or `machine`, or else any unambiguous
/// part of `user@fqdn`.
pub fn find_host(hosts: &[Host], query: &str) -> Result<usize> {
    if let Ok(n) = query.parse::<usize>() {
        if (1..=hosts.len()).contains(&n) {
            return Ok(n - 1);
        }
        bail!("there is no host {n}; there are {}", hosts.len());
    }
    let q = query.to_ascii_lowercase();
    let indices_where = |pred: &dyn Fn(&Host) -> bool| -> Vec<usize> {
        (0..hosts.len()).filter(|&i| pred(&hosts[i])).collect()
    };
    let mut found = indices_where(&|h| {
        [
            h.target(),
            h.fqdn.clone(),
            h.label(),
            h.machine().to_string(),
        ]
        .iter()
        .any(|name| name.to_ascii_lowercase() == q)
    });
    if found.is_empty() {
        found = indices_where(&|h| h.target().to_ascii_lowercase().contains(&q));
    }
    let list = |ids: Vec<usize>| -> String {
        ids.into_iter()
            .map(|i| format!("\n  {}. {}", i + 1, hosts[i].target()))
            .collect()
    };
    match found[..] {
        [i] => Ok(i),
        [] => bail!(
            "no host matches {query:?}; the hosts are:{}",
            list((0..hosts.len()).collect())
        ),
        _ => bail!("{query:?} matches more than one host:{}", list(found)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Host {
    pub user: Option<String>,
    /// The MagicDNS name, normalized.
    pub fqdn: String,
    pub tailnet: String,
    /// The ssh port, when the pin names one.
    pub port: Option<u16>,
}

impl Host {
    /// Parses `[user@]machine.<tailnet>.ts.net[:port]`.
    pub fn parse(spec: &str) -> Result<Host> {
        let spec = spec.trim();
        let (user, name) = match spec.split_once('@') {
            Some((user, name)) => (Some(user), name),
            None => (None, spec),
        };
        if user.is_some_and(str::is_empty) {
            bail!("{spec:?}: empty user before '@'");
        }
        let (name, port) = match name.rsplit_once(':') {
            Some((name, port)) => {
                let port = port
                    .parse::<u16>()
                    .ok()
                    .filter(|&p| p != 0)
                    .with_context(|| {
                        format!("{spec:?}: expected a port from 1 to 65535 after ':'")
                    })?;
                (name, Some(port))
            }
            None => (name, None),
        };
        let fqdn = normalize(name);
        let tailnet = tailnet_of(&fqdn)
            .with_context(|| format!("{spec:?}: expected [user@]machine.<tailnet>.ts.net[:port]"))?
            .to_string();
        Ok(Host {
            user: user.map(str::to_string),
            fqdn,
            tailnet,
            port,
        })
    }

    /// The port to check and dial.
    pub fn port(&self) -> u16 {
        self.port.unwrap_or(SSH_PORT)
    }

    /// The host as a config entry pins it: `[user@]fqdn[:port]`.
    pub fn pin(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{port}", self.target()),
            None => self.target(),
        }
    }

    /// What ssh is given: `user@fqdn`, or just `fqdn`.
    pub fn target(&self) -> String {
        match &self.user {
            Some(user) => format!("{user}@{}", self.fqdn),
            None => self.fqdn.clone(),
        }
    }

    /// The first label of the MagicDNS name.
    pub fn machine(&self) -> &str {
        self.fqdn.split_once('.').map_or(&self.fqdn, |(m, _)| m)
    }

    /// `user@machine`, as shown in the menu.
    pub fn label(&self) -> String {
        match &self.user {
            Some(user) => format!("{user}@{}", self.machine()),
            None => self.machine().to_string(),
        }
    }
}

pub fn home_dir() -> Result<PathBuf> {
    env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .context("HOME is not set")
}

fn default_path(home: &Path) -> PathBuf {
    let base = env::var_os("XDG_CONFIG_HOME")
        .filter(|d| !d.is_empty())
        .map_or_else(|| home.join(".config"), PathBuf::from);
    base.join("tailhop").join("config.toml")
}

fn expand_tilde(path: &Path, home: &Path) -> PathBuf {
    path.strip_prefix("~")
        .map_or_else(|_| path.to_path_buf(), |rest| home.join(rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosts(specs: &[&str]) -> Vec<Host> {
        specs.iter().map(|h| Host::parse(h).unwrap()).collect()
    }

    #[test]
    fn example_config_parses() {
        let cfg = Config::parse(EXAMPLE, Path::new("/home/me")).unwrap();
        assert_eq!(cfg.hosts.len(), 3);
        assert!(cfg.autodetect);
        assert_eq!(cfg.extra_dir, Path::new("/home/me/.tailscale-extra"));
        assert_eq!(cfg.tailscale, None);
    }

    #[test]
    fn everything_is_optional() {
        let cfg = Config::parse("", Path::new("/home/me")).unwrap();
        assert!(cfg.hosts.is_empty());
        assert!(cfg.autodetect);
        assert_eq!(cfg.extra_dir, Path::new("/home/me/.tailscale-extra"));

        let cfg = Config::parse("autodetect = false", Path::new("/home/me")).unwrap();
        assert!(!cfg.autodetect);
    }

    #[test]
    fn overrides_expand_tilde() {
        let cfg = Config::parse(
            r#"
            hosts = ["box.tail1234ab.ts.net"]
            tailscaled = "~/go/bin/tailscaled"
            extra_dir = "/var/tmp/ts"
            "#,
            Path::new("/home/me"),
        )
        .unwrap();
        assert_eq!(
            cfg.tailscaled.as_deref(),
            Some(Path::new("/home/me/go/bin/tailscaled"))
        );
        assert_eq!(cfg.extra_dir, Path::new("/var/tmp/ts"));
    }

    #[test]
    fn rejects_bad_configs() {
        let home = Path::new("/home/me");
        assert!(Config::parse(r#"hosts = ["box.example.com"]"#, home).is_err());
        assert!(Config::parse(r#"hosts = ["@box.tail1234ab.ts.net"]"#, home).is_err());
        // Unknown keys are typos, not silently ignored.
        assert!(Config::parse("hosts = [\"box.tail1234ab.ts.net\"]\nport = 22", home).is_err());
    }

    #[test]
    fn parses_hosts() {
        let h = Host::parse("me@Server.tail1234ab.ts.net.").unwrap();
        assert_eq!(h.target(), "me@server.tail1234ab.ts.net");
        assert_eq!(h.label(), "me@server");
        assert_eq!(h.machine(), "server");
        assert_eq!(h.tailnet, "tail1234ab");

        let h = Host::parse("first.last@box.tail1234ab.ts.net").unwrap();
        assert_eq!(h.label(), "first.last@box");

        let h = Host::parse("box.tail1234ab.ts.net").unwrap();
        assert_eq!(h.target(), "box.tail1234ab.ts.net");
        assert_eq!(h.label(), "box");
        assert_eq!(h.port(), 22);
    }

    #[test]
    fn a_pin_can_name_the_ssh_port() {
        let h = Host::parse("me@Phone.tail1234ab.ts.net.:8022").unwrap();
        assert_eq!(h.target(), "me@phone.tail1234ab.ts.net");
        assert_eq!(h.tailnet, "tail1234ab");
        assert_eq!(h.port(), 8022);
        assert_eq!(h.pin(), "me@phone.tail1234ab.ts.net:8022");
        assert_eq!(
            Host::parse("box.tail1234ab.ts.net").unwrap().pin(),
            "box.tail1234ab.ts.net"
        );

        for bad in [
            "box.tail1234ab.ts.net:",
            "box.tail1234ab.ts.net:0",
            "box.tail1234ab.ts.net:ssh",
            "box.tail1234ab.ts.net:65536",
        ] {
            assert!(Host::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn finds_hosts() {
        let hosts = hosts(&[
            "me@server.tail1234ab.ts.net",
            "me@laptop.tail1234ab.ts.net",
            "admin@laptop.tail5678cd.ts.net",
            "me@server-two.tail1234ab.ts.net",
        ]);
        assert_eq!(find_host(&hosts, "2").unwrap(), 1);
        assert!(find_host(&hosts, "0").is_err());
        assert!(find_host(&hosts, "5").is_err());
        // An exact machine name wins over a longer one that contains it.
        assert_eq!(find_host(&hosts, "server").unwrap(), 0);
        assert_eq!(find_host(&hosts, "me@server-two").unwrap(), 3);
        assert_eq!(find_host(&hosts, "admin@laptop").unwrap(), 2);
        assert_eq!(find_host(&hosts, "laptop.tail5678cd.ts.net").unwrap(), 2);
        assert_eq!(find_host(&hosts, "5678cd").unwrap(), 2);
        assert!(find_host(&hosts, "laptop").is_err());
        assert!(find_host(&hosts, "nothing").is_err());
    }

    #[test]
    fn a_user_prefix_picks_the_login_user() {
        let hosts = hosts(&["me@server.tail1234ab.ts.net", "mini.tail1234ab.ts.net"]);
        // A configured user@ is part of the name, not an override.
        assert_eq!(resolve_host(&hosts, "me@server").unwrap(), (0, None));
        assert_eq!(
            resolve_host(&hosts, "root@server").unwrap(),
            (0, Some("root".into()))
        );
        assert_eq!(
            resolve_host(&hosts, "ray@mini").unwrap(),
            (1, Some("ray".into()))
        );
        assert_eq!(resolve_host(&hosts, "mini").unwrap(), (1, None));
        assert!(resolve_host(&hosts, "ray@nothing").is_err());
        assert!(resolve_host(&hosts, "@mini").is_err());
    }
}
