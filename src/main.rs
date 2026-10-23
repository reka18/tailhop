//! tailhop: pick a machine on your tailnets and ssh into it.
//!
//! Hosts on the tailnet the Tailscale app is signed in to are reached
//! directly. Hosts on another tailnet are reached through a second,
//! userspace-networking tailscaled, started on demand (see `daemon`).

mod color;
mod config;
mod connect;
mod daemon;
mod menu;
mod probe;
mod tailscale;

use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Result, bail};
use clap::Parser;

use crate::config::Config;
use crate::probe::Probe;

/// Pick a machine on your tailnets and ssh into it, with preflight checks.
///
/// With no HOST, shows each configured host's status in a menu: Up/Down (or
/// k/j) to move, 1-9 to jump, Enter to connect, q to quit.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Connect to this host without the menu: its number, `machine`,
    /// `user@machine`, the full `user@fqdn`, or any unambiguous part of it.
    host: Option<String>,

    /// Print each host's status and exit.
    #[arg(short, long, conflicts_with = "host")]
    list: bool,

    /// Config file [default: ~/.config/tailhop/config.toml]
    #[arg(short, long, env = "TAILHOP_CONFIG", value_name = "PATH")]
    config: Option<PathBuf>,

    /// Passed to ssh after the host, e.g. `-- -L 8080:localhost:80` or a
    /// remote command.
    #[arg(last = true, value_name = "SSH_ARGS")]
    ssh_args: Vec<String>,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("{} {err:#}", color::red("error:"));
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    let cfg = Config::load(cli.config.as_deref())?;
    let chosen = cli.host.as_deref().map(|q| cfg.find_host(q)).transpose()?;
    let probe = Probe::run(&cfg);

    if cli.list {
        println!("{}", current_tailnet(&probe));
        let width = cfg.hosts.iter().map(|h| h.label().len()).max().unwrap_or(0);
        for (i, (host, reach)) in cfg.hosts.iter().zip(&probe.reach).enumerate() {
            println!("{:>2}. {:<width$}  {}", i + 1, host.label(), reach.tag());
        }
        return Ok(ExitCode::SUCCESS);
    }

    let i = match chosen {
        Some(i) => i,
        None => {
            if !io::stdin().is_terminal() {
                bail!("the menu needs a terminal; name a host to connect to instead (see --help)");
            }
            println!("Select a machine (arrows + Enter, q to quit):");
            println!("{}", current_tailnet(&probe));
            let Some(i) = menu::select(&cfg.hosts, &probe.reach)? else {
                return Ok(ExitCode::SUCCESS);
            };
            println!();
            i
        }
    };
    connect::connect(&cfg, &probe, &cfg.hosts[i], probe.reach[i], &cli.ssh_args)
}

fn current_tailnet(probe: &Probe) -> String {
    match &probe.primary {
        Some(p) if !p.self_name.is_empty() => color::dim(format!(
            "Current tailnet: {} ({})",
            p.tailnet().unwrap_or("?"),
            p.backend_state
        )),
        _ => color::dim("Tailscale not signed in or not running"),
    }
}
