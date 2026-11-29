# tailhop

Pick a machine on your tailnets and ssh into it. Before dialing, tailhop checks
whether each host can be reached and explains why when it can't.

**tailhop needs [Tailscale](https://tailscale.com).** It's a front end for
ssh over your tailnets: every machine it lists comes from Tailscale, and
every connection goes over Tailscale. Without Tailscale installed and signed
in, it has nothing to list and nothing to connect through.

```
$ tailhop
Select a machine (arrows + Enter, q to quit):
Tailnets: tail1234ab (Tailscale app, Running), tail5678cd (connected)
> 1. ssh me@server          online
  2. ssh me@laptop          offline
  3. ssh admin@build-box    online (via tail5678cd)
```

The Tailscale app is signed in to one tailnet at a time. tailhop keeps any
number of other tailnets connected alongside it, each through its own
tailscaled in userspace-networking mode, which needs no root. Hosts on the
app's tailnet are reached directly, and hosts on the others go through their
tailnet's daemon. Either way you just pick the machine.

## Install

First install [Tailscale](https://tailscale.com/download) and sign in to a
tailnet. Then, with [Homebrew](https://brew.sh), on macOS or Linux:

```sh
brew install reka18/tap/tailhop
```

Upgrade with `brew upgrade tailhop`. The macOS binaries are signed with a
Developer ID and notarized, the Linux ones are static, and every release's
checksums are signed ([RELEASING.md](RELEASING.md), "Checking a download").

On Debian or Ubuntu, tailhop is also in reka18's
[apt repository](https://github.com/reka18/apt). Set it up once, then
install, and upgrade with `sudo apt upgrade`:

```sh
sudo install -d -m 755 /etc/apt/keyrings
sudo curl -fsSL https://raw.githubusercontent.com/reka18/apt/main/reka18-apt.asc -o /etc/apt/keyrings/reka18-apt.asc
echo "deb [signed-by=/etc/apt/keyrings/reka18-apt.asc] https://github.com/reka18/apt/releases/download/stable ./" \
  | sudo tee /etc/apt/sources.list.d/reka18.list
sudo apt update && sudo apt install tailhop
```

To reach tailnets other than the one the Tailscale app is signed in to,
tailhop also needs a standalone `tailscaled` (see [How it works](#how-it-works)):
`brew install tailscale`. On Linux, Tailscale's own package already
includes `tailscaled`.

Or, with Rust 1.85 or later, build it from source from
[crates.io](https://crates.io/crates/tailhop). This compiles the released
source on your machine, so you get an unsigned binary of your own build, not
the signed release binaries. Upgrade by running it again:

```sh
cargo install --locked tailhop
```

To build `main` instead of the latest release:

```sh
cargo install --locked --git https://github.com/reka18/tailhop
```

From a clone, `cargo install --path .`.

## Configure

You don't need a config to get started. tailhop lists every machine that's
online on the tailnet the Tailscale app is connected to, and on every tailnet
you've joined (see [Multiple tailnets](#multiple-tailnets)). It skips phones,
tablets and the machine you're on, except Android phones on the Tailscale
app's tailnet that answer on port 8022, where Termux's `sshd` listens.

A machine that's signed in to Tailscale but can't be reached shows as
`signed in, but not connected`. That's usually a phone whose Tailscale
app is signed in but whose VPN isn't on.

**Login users.** The first time you connect to a machine with no known
username, tailhop asks which one to log in as. Your local username is the
default. tailhop remembers the answer in `~/.local/state/tailhop/users.toml`
(`$XDG_STATE_HOME` is honored) and shows it in the menu from then on. To
change it, connect once with `tailhop <user>@<machine>`. If `~/.ssh/config`
already sets a username for the machine, tailhop uses it and doesn't ask.

A config file pins hosts to the top of the list. Put it at
`~/.config/tailhop/config.toml` (`$XDG_CONFIG_HOME` is honored; `--config` or
`$TAILHOP_CONFIG` point it elsewhere):

```toml
hosts = [
  "me@server.tail1234ab.ts.net",
  "admin@build-box.tail5678cd.ts.net",
]
```

Each entry is `[user@]machine.<tailnet>.ts.net[:port]`, the host's full
MagicDNS name, with its ssh port if that isn't 22. tailhop reads the tailnet from the label just before `.ts.net`. Pinned
hosts are always listed, even when they're offline. A pinned host that's
offline while a machine of the same name is online on another tailnet, as
after the machine moves tailnets, is marked `moved?` with that machine's
number, and connecting to it says which pin to change. List a host to:

- set the user to log in as
- keep it in a fixed position
- reach it on another tailnet
- list a phone even while its `sshd` isn't running. On Android, Termux's
  listens on port 8022, so pin it as `phone.<tailnet>.ts.net:8022`.

Add `autodetect = false` to list only the pinned hosts. See
[`config.example.toml`](config.example.toml) for the other overrides: the
tailscale and tailscaled binaries, and the extra daemon's state directory.

## Use

| Command | What it does |
| --- | --- |
| `tailhop` | Menu. Up/Down or k/j to move, 1-9 to jump, Enter to connect, q to quit. |
| `tailhop server` | Connect without the menu. Takes a number, `machine`, `user@machine`, `user@fqdn`, or any unambiguous part of one. |
| `tailhop ray@mini` | Log in as `ray`. For a machine the config doesn't pin a username for, tailhop also remembers `ray`. |
| `tailhop server -- -L 8080:localhost:80` | Pass extra arguments, or a remote command, to ssh. |
| `tailhop --list` | Print each host's status and exit. |
| `tailhop up` | Connect every tailnet tailhop knows of, signing in where needed. |
| `tailhop join` | Sign in to another tailnet and keep it connected. |
| `tailhop leave tail5678cd` | Sign out of a joined tailnet and forget it. |

When it connects you to a host, tailhop exits with ssh's exit status.

## Multiple tailnets

1. Run `tailhop join` once for each tailnet the Tailscale app isn't connected
   to. It prints a login URL. Sign in to the account that owns the tailnet,
   and tailhop saves that tailnet under its name. You don't need to know the
   name beforehand.
2. Run `tailhop up` to sign in to every tailnet a configured host is on.
3. After that it's hands-off. Whenever tailhop runs, it restarts any saved
   tailnet whose daemon stopped (after a reboot, say) without asking you to
   sign in again. The menu lists devices from all of them.
4. A tailnet that needs signing in again, after its key expires for example,
   shows as `not connected (tailhop up)`. Run `tailhop up` to fix it.

Joining a tailnet adds this machine to it as a node of its own, usually named
after the machine with a `-1` suffix. `tailhop leave` signs that node out and
deletes its saved state.

## How it works

- **Finding the CLI.** The `/usr/local/bin` and `/opt/homebrew/bin` symlinks
  into Tailscale.app crash with a bundle identifier error, so tailhop runs
  `/Applications/Tailscale.app/Contents/MacOS/Tailscale` directly. If that
  doesn't work, it uses `tailscale` from `PATH`. Either way, it confirms the
  binary works by running `version` first.
- **Checking hosts.** It reads `tailscale status --json` once for the app, and
  once for each other tailnet's daemon, restarting saved daemons that have
  stopped. Then it checks whether each host is in that tailnet's list of
  online peers. The same lists supply the autodetected hosts. Peers that
  report iOS, Android or tvOS are dropped, and so is anything outside the
  tailnet, such as Mullvad exit nodes. So are this machine's own nodes.
- **Same tailnet.** It confirms that the host's ssh port (22 unless its pin
  names one) accepts a TCP connection within 5 seconds, then runs
  `ssh user@host`, with `-p <port>` for a pinned port.
- **Other tailnets.** Each runs
  `tailscaled --tun=userspace-networking --socket=… --state=…`, with its state,
  socket and log in `~/.tailscale-extra/<tailnet>/`. The daemon runs in its own
  process group and keeps running after tailhop exits. If it isn't signed in,
  tailhop runs `tailscale up` against it so you can open the login URL.
  `join` signs in from a temporary directory, then moves the daemon to the
  directory named after the tailnet it joined. tailhop checks that the host
  is online, then runs ssh with
  `-o ProxyCommand=<tailscale> --socket=<sock> nc %h %p`.
- **Stopping a daemon.** `leave` sends TERM only to the process whose command
  line has the daemon's own flags. The `tailscale nc` proxies of open ssh
  sessions on that socket are left alone.
- **When a check fails**, it says why: the host is offline, the port is
  closed, the daemon is signed in to the wrong tailnet, or the CLI is
  missing. Then it asks whether to try anyway. If ssh exits with status 255,
  tailhop notes that the connection or authentication failed, not the remote
  command.

The extra daemons need a standalone `tailscaled`, which Tailscale.app doesn't
ship. Install it with `brew install tailscale` or
`go install tailscale.com/cmd/tailscaled@latest`, or set `TAILSCALED` to its
path. tailhop also looks on `PATH`, in Homebrew's opt directories and in
`~/go/bin`.

If `tailhop up` signs a configured host's tailnet in to the wrong account, run
`tailhop leave <tailnet>`, then `tailhop up` again.

## Develop

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

CI runs these on pushes to `main` only, never on pull requests, so run them
before opening one. Why tailhop is built the way it is, decision by decision,
is in [DECISIONLOG.md](DECISIONLOG.md), and how a release is built and signed
is in [RELEASING.md](RELEASING.md).

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or
  <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in the work by you, as defined in the Apache-2.0
license, shall be dual licensed as above, without any additional terms or
conditions.
