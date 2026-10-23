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
mod users;

use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

use crate::config::{Config, EXAMPLE, home_dir, resolve_host};
use crate::probe::Probe;
use crate::tailscale::{Status, Tailscale};
use crate::users::Users;

/// Pick a machine on your tailnets and ssh into it, with preflight checks.
///
/// Offers the hosts pinned in the config, then whatever else is online on the
/// tailnet the Tailscale app is connected to and on every other tailnet
/// tailhop has joined. With no HOST, shows them with their status in a menu:
/// Up/Down (or k/j) to move, 1-9 to jump, Enter to connect, q to quit.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// Connect to this host without the menu: its number, `machine`,
    /// `user@machine`, the full `user@fqdn`, or any unambiguous part of it.
    /// A `user@` in front of a host that isn't configured with that user
    /// logs in as that user (and remembers it for hosts the config doesn't
    /// pin a user for).
    host: Option<String>,

    /// Print each host's status and exit.
    #[arg(short, long, conflicts_with = "host")]
    list: bool,

    /// Config file [default: ~/.config/tailhop/config.toml]
    #[arg(
        short,
        long,
        global = true,
        env = "TAILHOP_CONFIG",
        value_name = "PATH"
    )]
    config: Option<PathBuf>,

    /// Passed to ssh after the host, e.g. `-- -L 8080:localhost:80` or a
    /// remote command.
    #[arg(last = true, value_name = "SSH_ARGS")]
    ssh_args: Vec<String>,
}

#[derive(Subcommand)]
enum Command {
    /// Connect every tailnet tailhop knows of, signing in to any that need it.
    ///
    /// Those are the tailnets joined with `tailhop join`, plus any a
    /// configured host is on. Once signed in they reconnect by themselves
    /// whenever tailhop runs, so this is only needed again when one shows as
    /// not connected (after its key expires, say).
    Up,
    /// Sign in to another tailnet and keep it connected.
    Join,
    /// Sign out of a tailnet tailhop joined, and forget it.
    Leave {
        /// The tailnet, as `tailhop --list` names it (e.g. tail1234ab).
        tailnet: String,
    },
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
    if let Some(command) = cli.command {
        if cli.host.is_some() || cli.list || !cli.ssh_args.is_empty() {
            bail!("`up`, `join` and `leave` don't take a host, --list or ssh arguments");
        }
        return manage(&cfg, command);
    }
    let mut probe = Probe::run(&cfg);
    if probe.hosts.is_empty() {
        bail!("{}", no_hosts(&cfg, &probe));
    }
    let mut users = Users::load(&home_dir()?);
    for host in probe.hosts.iter_mut().filter(|h| h.user.is_none()) {
        host.user = users.get(&host.fqdn).map(str::to_string);
    }
    let chosen = cli
        .host
        .as_deref()
        .map(|q| resolve_host(&probe.hosts, q))
        .transpose()?;

    if cli.list {
        println!("{}", tailnets_line(&probe));
        let width = probe
            .hosts
            .iter()
            .map(|h| h.label().len())
            .max()
            .unwrap_or(0);
        for (i, (host, reach)) in probe.hosts.iter().zip(&probe.reach).enumerate() {
            println!(
                "{:>2}. {:<width$}  {}",
                i + 1,
                host.label(),
                reach.tag(&host.tailnet)
            );
        }
        return Ok(ExitCode::SUCCESS);
    }

    let (i, user_override) = match chosen {
        Some(chosen) => chosen,
        None => {
            if !io::stdin().is_terminal() {
                bail!("the menu needs a terminal; name a host to connect to instead (see --help)");
            }
            println!("Select a machine (arrows + Enter, q to quit):");
            println!("{}", tailnets_line(&probe));
            let Some(i) = menu::select(&probe.hosts, &probe.reach)? else {
                return Ok(ExitCode::SUCCESS);
            };
            println!();
            (i, None)
        }
    };

    let mut host = probe.hosts[i].clone();
    let pinned = cfg.user_for(&host.fqdn).is_some();
    match user_override {
        Some(user) => {
            if !pinned {
                users.remember(&host.fqdn, &user)?;
            }
            host.user = Some(user);
        }
        None if host.user.is_none() => host.user = users::ask(&host, &mut users)?,
        None => {}
    }
    connect::connect(&cfg, &probe, &host, probe.reach[i], &cli.ssh_args)
}

/// The tailnet subcommands, which work on tailhop's daemons rather than on
/// hosts.
fn manage(cfg: &Config, command: Command) -> Result<ExitCode> {
    let ts = Tailscale::find(cfg.tailscale.as_deref())
        .context("the tailscale CLI isn't working; check that the Tailscale app is installed")?;
    let primary = ts.status(None);
    let app_tailnet = primary.as_ref().and_then(Status::running_tailnet);
    match command {
        Command::Up => Ok(if daemon::up(&ts, cfg, app_tailnet) {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }),
        Command::Join => daemon::join(&ts, cfg, app_tailnet).map(|()| ExitCode::SUCCESS),
        Command::Leave { tailnet } => daemon::leave(&ts, cfg, &tailnet).map(|()| ExitCode::SUCCESS),
    }
}

/// Explains why there is nothing to offer, and how to fix it.
fn no_hosts(cfg: &Config, probe: &Probe) -> String {
    let why = match &probe.primary {
        _ if !cfg.autodetect => "autodetect is off".to_string(),
        _ if probe.ts.is_none() => {
            "the tailscale CLI isn't working, so nothing could be autodetected".to_string()
        }
        Some(p) if p.running() => format!(
            "nothing that takes ssh is online on tailnet {}",
            p.tailnet().unwrap_or("?")
        ),
        _ => "Tailscale isn't running or signed in, so nothing could be autodetected".to_string(),
    };
    format!(
        "no hosts to offer: {why}, and none are configured.\n\
         Join another tailnet with `tailhop join`, or add hosts to {}, for example:\n\n{EXAMPLE}",
        cfg.path.display()
    )
}

/// One dim line naming every tailnet and whether it's connected.
fn tailnets_line(probe: &Probe) -> String {
    let app = match &probe.primary {
        Some(p) if !p.self_name.is_empty() => format!(
            "{} (Tailscale app, {})",
            p.tailnet().unwrap_or("?"),
            p.backend_state
        ),
        _ => "Tailscale app not signed in or not running".to_string(),
    };
    let extras = probe.extras.iter().map(|(tailnet, status)| {
        let connected = status.as_ref().and_then(Status::running_tailnet) == Some(tailnet.as_str());
        let state = if connected {
            "connected"
        } else {
            "not connected"
        };
        format!("{tailnet} ({state})")
    });
    let all: Vec<String> = std::iter::once(app).chain(extras).collect();
    color::dim(format!("Tailnets: {}", all.join(", ")))
}
