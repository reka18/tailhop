//! Working out how each host can be reached, before anything is dialed.

use std::collections::HashMap;

use crate::color;
use crate::config::{Config, Host};
use crate::daemon::socket_path;
use crate::tailscale::{Status, Tailscale};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// On the tailnet the Tailscale app is signed in to, and online.
    Online,
    /// On another tailnet whose extra daemon is up and sees the host online.
    ExtraReady,
    /// On another tailnet whose extra daemon isn't running or signed in yet.
    ExtraStart,
    /// On a tailnet we're connected to, but not online. `via_extra` says
    /// whether that tailnet is the extra daemon's rather than the app's.
    Offline { via_extra: bool },
    /// No working tailscale CLI, so nothing could be checked.
    NoCli,
}

impl Reach {
    pub fn tag(self) -> String {
        match self {
            Reach::Online => color::green("online"),
            Reach::ExtraReady => color::green("online (via extra daemon)"),
            Reach::ExtraStart => color::yellow("other tailnet (extra daemon will start)"),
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

pub struct Probe {
    pub ts: Option<Tailscale>,
    /// The Tailscale app's status.
    pub primary: Option<Status>,
    /// One entry per configured host, in order.
    pub reach: Vec<Reach>,
}

impl Probe {
    pub fn run(cfg: &Config) -> Probe {
        let Some(ts) = Tailscale::find(cfg.tailscale.as_deref()) else {
            return Probe {
                ts: None,
                primary: None,
                reach: vec![Reach::NoCli; cfg.hosts.len()],
            };
        };
        let primary = ts.status(None);
        let app_serves = |tailnet: &str| {
            primary
                .as_ref()
                .is_some_and(|p| p.running() && p.tailnet() == Some(tailnet))
        };

        // Ask each extra daemon once, however many hosts share its tailnet,
        // and not at all for tailnets the app already covers.
        let mut extras: HashMap<&str, Option<Status>> = HashMap::new();
        let reach = cfg
            .hosts
            .iter()
            .map(|host| {
                let extra = if app_serves(&host.tailnet) {
                    None
                } else {
                    extras
                        .entry(host.tailnet.as_str())
                        .or_insert_with(|| {
                            ts.status(Some(&socket_path(&cfg.extra_dir, &host.tailnet)))
                        })
                        .as_ref()
                };
                classify(host, primary.as_ref(), extra)
            })
            .collect();

        Probe {
            ts: Some(ts),
            primary,
            reach,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: &str, me: &str, online: &[&str]) -> Status {
        Status {
            backend_state: state.into(),
            self_name: me.into(),
            online: online.iter().map(|s| s.to_string()).collect(),
        }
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
    fn stopped_app_falls_back_to_the_extra_daemon() {
        let host = Host::parse("me@server.tail1234ab.ts.net").unwrap();
        let app = status("Stopped", "mac.tail1234ab.ts.net", &[]);
        assert_eq!(classify(&host, Some(&app), None), Reach::ExtraStart);
        assert_eq!(classify(&host, None, None), Reach::ExtraStart);
    }
}
