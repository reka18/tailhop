//! The host list and optional overrides, read from a small TOML file.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::tailscale::{normalize, tailnet_of};

pub const EXAMPLE: &str = include_str!("../config.example.toml");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    hosts: Vec<String>,
    tailscale: Option<PathBuf>,
    tailscaled: Option<PathBuf>,
    extra_dir: Option<PathBuf>,
}

pub struct Config {
    pub hosts: Vec<Host>,
    pub tailscale: Option<PathBuf>,
    pub tailscaled: Option<PathBuf>,
    /// Extra daemons keep their state, socket and log in `<extra_dir>/<tailnet>/`.
    pub extra_dir: PathBuf,
}

impl Config {
    pub fn load(path: Option<&Path>) -> Result<Config> {
        let home = home_dir()?;
        let path = match path {
            Some(path) => path.to_path_buf(),
            None => default_path(&home),
        };
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                bail!(
                    "no config at {}\nCreate it, for example:\n\n{EXAMPLE}",
                    path.display()
                )
            }
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        Config::parse(&text, &home).with_context(|| format!("in {}", path.display()))
    }

    pub fn parse(text: &str, home: &Path) -> Result<Config> {
        let file: File = toml::from_str(text)?;
        if file.hosts.is_empty() {
            bail!("`hosts` is empty");
        }
        Ok(Config {
            hosts: file
                .hosts
                .iter()
                .map(|h| Host::parse(h))
                .collect::<Result<_>>()?,
            tailscale: file.tailscale.map(|p| expand_tilde(&p, home)),
            tailscaled: file.tailscaled.map(|p| expand_tilde(&p, home)),
            extra_dir: file
                .extra_dir
                .map_or_else(|| home.join(".tailscale-extra"), |p| expand_tilde(&p, home)),
        })
    }

    /// Resolves a host named on the command line: its menu number, an exact
    /// `user@fqdn`, `fqdn`, `user@machine` or `machine`, or else any
    /// unambiguous part of `user@fqdn`.
    pub fn find_host(&self, query: &str) -> Result<usize> {
        if let Ok(n) = query.parse::<usize>() {
            if (1..=self.hosts.len()).contains(&n) {
                return Ok(n - 1);
            }
            bail!("there is no host {n}; there are {}", self.hosts.len());
        }
        let q = query.to_ascii_lowercase();
        let mut found = self.indices_where(|h| {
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
            found = self.indices_where(|h| h.target().to_ascii_lowercase().contains(&q));
        }
        let list = |ids: Vec<usize>| -> String {
            ids.into_iter()
                .map(|i| format!("\n  {}. {}", i + 1, self.hosts[i].target()))
                .collect()
        };
        match found[..] {
            [i] => Ok(i),
            [] => bail!(
                "no host matches {query:?}; configured hosts:{}",
                list(self.indices_where(|_| true))
            ),
            _ => bail!("{query:?} matches more than one host:{}", list(found)),
        }
    }

    fn indices_where(&self, pred: impl Fn(&Host) -> bool) -> Vec<usize> {
        (0..self.hosts.len())
            .filter(|&i| pred(&self.hosts[i]))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Host {
    pub user: Option<String>,
    /// The MagicDNS name, normalized.
    pub fqdn: String,
    pub tailnet: String,
}

impl Host {
    /// Parses `[user@]machine.<tailnet>.ts.net`.
    pub fn parse(spec: &str) -> Result<Host> {
        let spec = spec.trim();
        let (user, name) = match spec.split_once('@') {
            Some((user, name)) => (Some(user), name),
            None => (None, spec),
        };
        if user.is_some_and(str::is_empty) {
            bail!("{spec:?}: empty user before '@'");
        }
        let fqdn = normalize(name);
        let tailnet = tailnet_of(&fqdn)
            .with_context(|| format!("{spec:?}: expected [user@]machine.<tailnet>.ts.net"))?
            .to_string();
        Ok(Host {
            user: user.map(str::to_string),
            fqdn,
            tailnet,
        })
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

    fn config(hosts: &[&str]) -> Config {
        let list: Vec<String> = hosts.iter().map(|h| format!("{h:?}")).collect();
        Config::parse(
            &format!("hosts = [{}]", list.join(", ")),
            Path::new("/home/me"),
        )
        .unwrap()
    }

    #[test]
    fn example_config_parses() {
        let cfg = Config::parse(EXAMPLE, Path::new("/home/me")).unwrap();
        assert_eq!(cfg.hosts.len(), 3);
        assert_eq!(cfg.extra_dir, Path::new("/home/me/.tailscale-extra"));
        assert_eq!(cfg.tailscale, None);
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
        assert!(Config::parse("hosts = []", home).is_err());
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
    }

    #[test]
    fn finds_hosts() {
        let cfg = config(&[
            "me@server.tail1234ab.ts.net",
            "me@laptop.tail1234ab.ts.net",
            "admin@laptop.tail5678cd.ts.net",
            "me@server-two.tail1234ab.ts.net",
        ]);
        assert_eq!(cfg.find_host("2").unwrap(), 1);
        assert!(cfg.find_host("0").is_err());
        assert!(cfg.find_host("5").is_err());
        // An exact machine name wins over a longer one that contains it.
        assert_eq!(cfg.find_host("server").unwrap(), 0);
        assert_eq!(cfg.find_host("me@server-two").unwrap(), 3);
        assert_eq!(cfg.find_host("admin@laptop").unwrap(), 2);
        assert_eq!(cfg.find_host("laptop.tail5678cd.ts.net").unwrap(), 2);
        assert_eq!(cfg.find_host("5678cd").unwrap(), 2);
        assert!(cfg.find_host("laptop").is_err());
        assert!(cfg.find_host("nothing").is_err());
    }
}
