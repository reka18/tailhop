//! Working out which hosts to offer and how each can be reached, before
//! anything is dialed.

use crate::color;
use crate::config::{Config, Host};
use crate::daemon;
use crate::tailscale::{Status, Tailscale};

/// Peers on these platforms don't run an ssh server, so autodetect skips them.
const NO_SSH_OS: &[&str] = &["iOS", "android", "tvOS"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// On the tailnet the Tailscale app is signed in to, and online.
    Online,
    /// On another tailnet whose daemon is up and sees the host online.
    ExtraReady,
    /// On another tailnet whose daemon isn't running or signed in yet.
    ExtraStart,
    /// On a tailnet we're connected to, but not online. `via_extra` says
    /// whether that tailnet is the extra daemon's rather than the app's.
    Offline { via_extra: bool },
    /// No working tailscale CLI, so nothing could be checked.
    NoCli,
}

impl Reach {
    /// How a host on `tailnet` is shown in the menu and `--list`.
    pub fn tag(self, tailnet: &str) -> String {
        match self {
            Reach::Online => color::green("online"),
            Reach::ExtraReady => color::green(format!("online (via {tailnet})")),
            Reach::ExtraStart => color::yellow(format!("{tailnet} not connected (tailhop up)")),
            Reach::Offline { .. } => color::red("offline"),
            Reach::NoCli => color::red("tailscale CLI not working"),
        }
    }
}

/// Classifies `host` from the app's status and the status of the extra
/// daemon for the host's tailnet, when either could be read.
pub fn classify(host: &Host, primary: Option<&Status>, extra: Option<&Status>) -> Reach {
    let on_tailnet = |s: &&Status| s.running() && s.tailnet() == Some(host.tailnet.as_str());
    if let Some(primary) = primary.filter(on_tailnet) {
        return if primary.is_online(&host.fqdn) {
            Reach::Online
        } else {
            Reach::Offline { via_extra: false }
        };
    }
    // A different tailnet, or the app is stopped: go through the extra daemon.
    match extra.filter(on_tailnet) {
        Some(extra) if extra.is_online(&host.fqdn) => Reach::ExtraReady,
        Some(_) => Reach::Offline { via_extra: true },
        None => Reach::ExtraStart,
    }
}

/// The peers online on `status`'s tailnet that could take an ssh connection,
/// sorted by name.
pub fn discover(status: &Status) -> Vec<Host> {
    let Some(tailnet) = status.running_tailnet() else {
        return Vec::new();
    };
    let mut found: Vec<Host> = status
        .online
        .iter()
        .filter(|p| !NO_SSH_OS.iter().any(|os| p.os.eq_ignore_ascii_case(os)))
        // Skips anything that isn't a plain machine on this tailnet, such as
        // Mullvad exit nodes (`*.mullvad.ts.net`).
        .filter_map(|p| Host::parse(&p.name).ok())
        .filter(|h| h.tailnet == tailnet)
        .collect();
    found.sort_by(|a, b| a.fqdn.cmp(&b.fqdn));
    found
}

/// Everything discovered on the app's tailnet, then on each extra tailnet in
/// turn, leaving out the nodes that are this machine: the app's, the extra
/// daemons', and any in `also_me`.
pub fn discover_all(
    primary: Option<&Status>,
    extras: &[(String, Option<Status>)],
    also_me: &[String],
) -> Vec<Host> {
    let connected_extras = extras.iter().filter_map(|(tailnet, s)| {
        s.as_ref()
            .filter(|s| s.running_tailnet() == Some(tailnet.as_str()))
    });
    let statuses: Vec<&Status> = primary.into_iter().chain(connected_extras).collect();
    let mut found: Vec<Host> = statuses.iter().flat_map(|s| discover(s)).collect();
    found.retain(|h| !statuses.iter().any(|s| s.self_name == h.fqdn) && !also_me.contains(&h.fqdn));
    found
}

/// Configured hosts first, in config order, then whatever was discovered that
/// isn't configured already (the configured entry wins, since it names the
/// user to log in as).
pub fn merge(configured: &[Host], discovered: Vec<Host>) -> Vec<Host> {
    let mut hosts = configured.to_vec();
    hosts.extend(
        discovered
            .into_iter()
            .filter(|d| !configured.iter().any(|c| c.fqdn == d.fqdn)),
    );
    hosts
}

pub struct Probe {
    pub ts: Option<Tailscale>,
    /// The Tailscale app's status.
    pub primary: Option<Status>,
    /// Every other tailnet tailhop knows of, with its daemon's status.
    pub extras: Vec<(String, Option<Status>)>,
    /// The hosts to offer: configured ones, then autodetected ones.
    pub hosts: Vec<Host>,
    /// One entry per host in `hosts`.
    pub reach: Vec<Reach>,
}

impl Probe {
    pub fn run(cfg: &Config) -> Probe {
        let Some(ts) = Tailscale::find(cfg.tailscale.as_deref()) else {
            return Probe {
                ts: None,
                primary: None,
                extras: Vec::new(),
                hosts: cfg.hosts.clone(),
                reach: vec![Reach::NoCli; cfg.hosts.len()],
            };
        };
        let primary = ts.status(None);
        let app_tailnet = primary.as_ref().and_then(Status::running_tailnet);

        // Asked once each, however many hosts share them. Saved tailnets whose
        // daemon stopped (after a reboot, say) are started again here.
        let extras: Vec<(String, Option<Status>)> = daemon::extra_tailnets(cfg, app_tailnet)
            .into_iter()
            .map(|tailnet| {
                let status = daemon::revive(&ts, cfg, &tailnet);
                (tailnet, status)
            })
            .collect();

        let discovered = if cfg.autodetect {
            // A daemon left running on the app's own tailnet (started while the
            // app was down) shows up there as a peer; it's this machine too.
            let stale_daemon = app_tailnet
                .and_then(|t| ts.status(Some(&daemon::socket_path(&cfg.extra_dir, t))))
                .map(|s| s.self_name);
            discover_all(primary.as_ref(), &extras, stale_daemon.as_slice())
        } else {
            Vec::new()
        };
        let hosts = merge(&cfg.hosts, discovered);
        let reach = hosts
            .iter()
            .map(|host| {
                let extra = extras
                    .iter()
                    .find(|(tailnet, _)| *tailnet == host.tailnet)
                    .and_then(|(_, status)| status.as_ref());
                classify(host, primary.as_ref(), extra)
            })
            .collect();

        Probe {
            ts: Some(ts),
            primary,
            extras,
            hosts,
            reach,
        }
    }

    /// Another host with `host`'s machine name that's online on a different
    /// tailnet, as when a pinned machine has since moved tailnets. Only
    /// pinned hosts can be offline, since autodetect finds online ones.
    pub fn online_elsewhere(&self, host: &Host) -> Option<usize> {
        self.hosts.iter().zip(&self.reach).position(|(h, reach)| {
            h.machine() == host.machine()
                && h.tailnet != host.tailnet
                && matches!(reach, Reach::Online | Reach::ExtraReady)
        })
    }

    /// How host `i` is shown in the menu and `--list`.
    pub fn tag(&self, i: usize) -> String {
        let (host, reach) = (&self.hosts[i], self.reach[i]);
        let tag = reach.tag(&host.tailnet);
        match self.online_elsewhere(host) {
            Some(j) if matches!(reach, Reach::Offline { .. }) => format!(
                "{tag} {}",
                color::yellow(format!(
                    "(moved? {} is online on {} as {})",
                    host.machine(),
                    self.hosts[j].tailnet,
                    j + 1
                ))
            ),
            _ => tag,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tailscale::Peer;

    fn status(state: &str, me: &str, online: &[&str]) -> Status {
        let peers: Vec<(&str, &str)> = online.iter().map(|name| (*name, "linux")).collect();
        status_with_os(state, me, &peers)
    }

    fn status_with_os(state: &str, me: &str, online: &[(&str, &str)]) -> Status {
        Status {
            backend_state: state.into(),
            self_name: me.into(),
            online: online
                .iter()
                .map(|(name, os)| Peer {
                    name: name.to_string(),
                    os: os.to_string(),
                })
                .collect(),
        }
    }

    fn targets(hosts: &[Host]) -> Vec<String> {
        hosts.iter().map(Host::target).collect()
    }

    #[test]
    fn discovers_ssh_capable_peers_on_the_apps_tailnet() {
        let app = status_with_os(
            "Running",
            "mac.tail1234ab.ts.net",
            &[
                ("server.tail1234ab.ts.net", "linux"),
                ("desk.tail1234ab.ts.net", "windows"),
                ("phone.tail1234ab.ts.net", "iOS"),
                ("tablet.tail1234ab.ts.net", "android"),
                ("us-nyc-wg-001.mullvad.ts.net", "linux"),
                ("mini.tail1234ab.ts.net", "macOS"),
            ],
        );
        assert_eq!(
            targets(&discover(&app)),
            [
                "desk.tail1234ab.ts.net",
                "mini.tail1234ab.ts.net",
                "server.tail1234ab.ts.net",
            ]
        );
    }

    #[test]
    fn discovers_nothing_unless_the_app_is_running() {
        let app = status(
            "Stopped",
            "mac.tail1234ab.ts.net",
            &["server.tail1234ab.ts.net"],
        );
        assert!(discover(&app).is_empty());
        let app = status("NeedsLogin", "", &[]);
        assert!(discover(&app).is_empty());
    }

    #[test]
    fn discovers_across_every_connected_tailnet_but_not_itself() {
        // The app on tailapp; tailhop's own daemons on tailb (connected),
        // tailc (needs sign-in) and taild (signed in to the wrong tailnet).
        let app = status(
            "Running",
            "mac.tailapp.ts.net",
            &["server.tailapp.ts.net", "mac-1.tailapp.ts.net"],
        );
        let extras = vec![
            (
                "tailb".to_string(),
                Some(status(
                    "Running",
                    "mac-1.tailb.ts.net",
                    &["box.tailb.ts.net", "mac.tailb.ts.net"],
                )),
            ),
            ("tailc".to_string(), Some(status("NeedsLogin", "", &[]))),
            (
                "taild".to_string(),
                Some(status("Running", "mac-2.taile.ts.net", &["x.taile.ts.net"])),
            ),
            ("tailf".to_string(), None),
        ];
        assert_eq!(
            targets(&discover_all(Some(&app), &extras, &[])),
            [
                "mac-1.tailapp.ts.net",
                "server.tailapp.ts.net",
                "box.tailb.ts.net",
                "mac.tailb.ts.net",
            ]
        );

        // mac-1.tailapp is a leftover tailhop daemon on the app's tailnet.
        assert_eq!(
            targets(&discover_all(
                Some(&app),
                &extras,
                &["mac-1.tailapp.ts.net".to_string()]
            )),
            [
                "server.tailapp.ts.net",
                "box.tailb.ts.net",
                "mac.tailb.ts.net"
            ]
        );
    }

    #[test]
    fn configured_hosts_come_first_and_win() {
        let configured = vec![
            Host::parse("me@server.tail1234ab.ts.net").unwrap(),
            Host::parse("admin@box.tail5678cd.ts.net").unwrap(),
        ];
        let discovered = vec![
            Host::parse("mini.tail1234ab.ts.net").unwrap(),
            Host::parse("server.tail1234ab.ts.net").unwrap(),
        ];
        assert_eq!(
            targets(&merge(&configured, discovered)),
            [
                "me@server.tail1234ab.ts.net",
                "admin@box.tail5678cd.ts.net",
                "mini.tail1234ab.ts.net",
            ]
        );
    }

    #[test]
    fn same_tailnet_uses_the_app() {
        let host = Host::parse("me@server.tail1234ab.ts.net").unwrap();
        let app = status(
            "Running",
            "mac.tail1234ab.ts.net",
            &["server.tail1234ab.ts.net"],
        );
        assert_eq!(classify(&host, Some(&app), None), Reach::Online);

        let app = status("Running", "mac.tail1234ab.ts.net", &[]);
        assert_eq!(
            classify(&host, Some(&app), None),
            Reach::Offline { via_extra: false }
        );
    }

    #[test]
    fn other_tailnet_uses_the_extra_daemon() {
        let host = Host::parse("me@box.tail5678cd.ts.net").unwrap();
        let app = status(
            "Running",
            "mac.tail1234ab.ts.net",
            &["box.tail5678cd.ts.net"],
        );
        assert_eq!(classify(&host, Some(&app), None), Reach::ExtraStart);

        let extra = status(
            "Running",
            "mac-1.tail5678cd.ts.net",
            &["box.tail5678cd.ts.net"],
        );
        assert_eq!(classify(&host, Some(&app), Some(&extra)), Reach::ExtraReady);

        let extra = status("Running", "mac-1.tail5678cd.ts.net", &[]);
        assert_eq!(
            classify(&host, Some(&app), Some(&extra)),
            Reach::Offline { via_extra: true }
        );

        let extra = status("NeedsLogin", "", &[]);
        assert_eq!(classify(&host, Some(&app), Some(&extra)), Reach::ExtraStart);

        // Signed in, but to the wrong tailnet: it has to be redone.
        let extra = status(
            "Running",
            "mac-1.tail9999zz.ts.net",
            &["box.tail5678cd.ts.net"],
        );
        assert_eq!(classify(&host, Some(&app), Some(&extra)), Reach::ExtraStart);
    }

    #[test]
    fn an_offline_pin_points_to_its_machine_on_another_tailnet() {
        let hosts = vec![
            Host::parse("me@desk.tailold.ts.net").unwrap(),
            Host::parse("me@server.tailold.ts.net").unwrap(),
            Host::parse("desk.tailnew.ts.net").unwrap(),
        ];
        let probe = Probe {
            ts: None,
            primary: None,
            extras: Vec::new(),
            hosts,
            reach: vec![
                Reach::Offline { via_extra: true },
                Reach::Offline { via_extra: true },
                Reach::Online,
            ],
        };
        assert_eq!(probe.online_elsewhere(&probe.hosts[0]), Some(2));
        assert!(
            probe
                .tag(0)
                .contains("moved? desk is online on tailnew as 3")
        );
        // Nothing else has its name, and an online host isn't flagged.
        assert_eq!(probe.online_elsewhere(&probe.hosts[1]), None);
        assert!(!probe.tag(1).contains("moved?"));
        assert!(!probe.tag(2).contains("moved?"));

        // Offline on both tailnets: nothing to point to.
        let probe = Probe {
            reach: vec![Reach::Offline { via_extra: true }; 3],
            ..probe
        };
        assert_eq!(probe.online_elsewhere(&probe.hosts[0]), None);
    }

    #[test]
    fn stopped_app_falls_back_to_the_extra_daemon() {
        let host = Host::parse("me@server.tail1234ab.ts.net").unwrap();
        let app = status("Stopped", "mac.tail1234ab.ts.net", &[]);
        assert_eq!(classify(&host, Some(&app), None), Reach::ExtraStart);
        assert_eq!(classify(&host, None, None), Reach::ExtraStart);
    }
}
