//! Login users for hosts the config doesn't name one for, so a machine found
//! on a tailnet isn't dialed as the wrong user (and met with a password
//! prompt) every time.
//!
//! Remembered users live in their own state file, not the config, so the
//! config stays hand-written.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::color;
use crate::config::Host;

#[derive(Default, Serialize, Deserialize)]
struct File {
    /// MagicDNS name -> login user.
    #[serde(default)]
    users: BTreeMap<String, String>,
}

pub struct Users {
    path: PathBuf,
    file: File,
}

impl Users {
    /// Reads `$XDG_STATE_HOME/tailhop/users.toml` (`~/.local/state/...` by
    /// default). A missing file just means nothing is remembered yet.
    pub fn load(home: &Path) -> Users {
        let base = env::var_os("XDG_STATE_HOME")
            .filter(|d| !d.is_empty())
            .map_or_else(|| home.join(".local/state"), PathBuf::from);
        Users::load_from(base.join("tailhop").join("users.toml"))
    }

    fn load_from(path: PathBuf) -> Users {
        let file = match fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
                eprintln!(
                    "{}",
                    color::yellow(format!("Ignoring unreadable {}: {e}", path.display()))
                );
                File::default()
            }),
            Err(_) => File::default(),
        };
        Users { path, file }
    }

    pub fn get(&self, fqdn: &str) -> Option<&str> {
        self.file.users.get(fqdn).map(String::as_str)
    }

    pub fn remember(&mut self, fqdn: &str, user: &str) -> Result<()> {
        if self.get(fqdn) == Some(user) {
            return Ok(());
        }
        self.file.users.insert(fqdn.to_string(), user.to_string());
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        fs::write(&self.path, toml::to_string(&self.file)?)
            .with_context(|| format!("saving {}", self.path.display()))
    }
}

/// The user to log in to `host` as when nothing else names one. Leaves it to
/// ssh when its own config sets a user for the host; otherwise asks once
/// (offering the local user) and remembers the answer.
pub fn ask(host: &Host, users: &mut Users) -> Result<Option<String>> {
    let local = local_user();
    let from_ssh = ssh_config_user(&host.fqdn);
    if from_ssh.is_some() && from_ssh != local {
        return Ok(None);
    }
    if !io::stdin().is_terminal() {
        return Ok(None);
    }
    let default = local.unwrap_or_default();
    print!("Log in to {} as [{default}]: ", host.machine());
    io::stdout().flush()?;
    let mut answer = String::new();
    if io::stdin().read_line(&mut answer)? == 0 {
        // Ctrl-D: the user backed out rather than accepting the default.
        println!();
        bail!("cancelled; no login user chosen");
    }
    let user = match answer.trim() {
        "" => default,
        typed => typed.to_string(),
    };
    if user.is_empty() {
        return Ok(None);
    }
    if user.contains(|c: char| c.is_whitespace() || c == '@') {
        bail!("{user:?} isn't a user name");
    }
    users.remember(&host.fqdn, &user)?;
    Ok(Some(user))
}

fn local_user() -> Option<String> {
    env::var("USER").ok().filter(|u| !u.is_empty()).or_else(|| {
        let out = Command::new("id").arg("-un").output().ok()?;
        let user = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!user.is_empty()).then_some(user)
    })
}

/// The user ssh would log in as, per `ssh -G` (which applies ~/.ssh/config).
fn ssh_config_user(fqdn: &str) -> Option<String> {
    let out = Command::new("ssh")
        .arg("-G")
        .arg(fqdn)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    parse_ssh_g_user(&String::from_utf8_lossy(&out.stdout))
}

fn parse_ssh_g_user(ssh_g: &str) -> Option<String> {
    ssh_g
        .lines()
        .find_map(|line| line.strip_prefix("user "))
        .map(|user| user.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_user_from_ssh_g() {
        let out = "host box.tail1234ab.ts.net\nuser ray\nhostname box.tail1234ab.ts.net\nport 22\n";
        assert_eq!(parse_ssh_g_user(out).as_deref(), Some("ray"));
        assert_eq!(parse_ssh_g_user("port 22\n"), None);
    }

    #[test]
    fn remembers_users_across_loads() {
        let dir = env::temp_dir().join(format!("tailhop-users-test-{}", std::process::id()));
        let path = dir.join("users.toml");
        let mut users = Users::load_from(path.clone());
        assert_eq!(users.get("box.tail1234ab.ts.net"), None);
        users.remember("box.tail1234ab.ts.net", "ray").unwrap();
        assert_eq!(
            Users::load_from(path.clone()).get("box.tail1234ab.ts.net"),
            Some("ray")
        );
        users.remember("box.tail1234ab.ts.net", "admin").unwrap();
        assert_eq!(
            Users::load_from(path).get("box.tail1234ab.ts.net"),
            Some("admin")
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
