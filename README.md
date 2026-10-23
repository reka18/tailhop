# tailhop

Pick a machine on your tailnets and ssh into it. Before dialing, tailhop checks
whether each host can be reached and explains why when it can't.

```
$ tailhop
Select a machine (arrows + Enter, q to quit):
Current tailnet: tail1234ab (Running)
> 1. ssh me@server          online
  2. ssh me@laptop          offline
  3. ssh admin@build-box    other tailnet (extra daemon will start)
```

The Tailscale app is signed in to one tailnet at a time. Hosts on that tailnet
are reached directly. Hosts on any other tailnet go through a second tailscaled
in userspace-networking mode. tailhop starts it on demand, and it needs no
root.

## Install

```sh
cargo install --git ssh://git@github.com/Skeptic-Dog-Software/tailhop
```

Or, from a clone, `cargo install --path .`.

## Configure

List your hosts in `~/.config/tailhop/config.toml` (`$XDG_CONFIG_HOME` is
honored; `--config` or `$TAILHOP_CONFIG` point it elsewhere):

```toml
hosts = [
  "me@server.tail1234ab.ts.net",
  "admin@build-box.tail5678cd.ts.net",
]
```

Each entry is `[user@]machine.<tailnet>.ts.net`, the host's full MagicDNS
name. The tailnet is read from the label just before `.ts.net`. See
[`config.example.toml`](config.example.toml) for optional overrides of the
tailscale and tailscaled binaries and the extra daemon's state directory.

## Use

| Command | What it does |
| --- | --- |
| `tailhop` | Menu. Up/Down or k/j to move, 1-9 to jump, Enter to connect, q to quit. |
| `tailhop server` | Connect without the menu. Takes a number, `machine`, `user@machine`, `user@fqdn`, or any unambiguous part of one. |
| `tailhop server -- -L 8080:localhost:80` | Pass extra arguments, or a remote command, to ssh. |
| `tailhop --list` | Print each host's status and exit. |

tailhop exits with ssh's exit status.

## How it works

- **Finding the CLI.** The `/usr/local/bin` and `/opt/homebrew/bin` symlinks
  into Tailscale.app crash with a bundle identifier error, so tailhop runs
  `/Applications/Tailscale.app/Contents/MacOS/Tailscale` directly. If that
  doesn't work, it uses `tailscale` from `PATH`. Either way, it confirms the
  binary works by running `version` first.
- **Checking hosts.** It reads `tailscale status --json` once for the app, and
  once for each extra daemon whose tailnet the app doesn't cover. Then it
  checks whether each host is in that tailnet's list of online peers.
- **Same tailnet.** It confirms that port 22 accepts a TCP connection within 5
  seconds, then runs `ssh user@host`.
- **Other tailnet.** It starts
  `tailscaled --tun=userspace-networking --socket=… --state=…`, with its state,
  socket and log in `~/.tailscale-extra/<tailnet>/`. The daemon runs in its own
  process group and keeps running after tailhop exits. If the daemon isn't
  signed in yet, tailhop runs `tailscale up` against it so you can open the
  login URL. It checks again that the host is online, then runs ssh with
  `-o ProxyCommand=<tailscale> --socket=<sock> nc %h %p`.
- **When a check fails**, it says why: the host is offline, the port is
  closed, the daemon is signed in to the wrong tailnet, or the CLI is
  missing. Then it asks whether to try anyway. If ssh exits with status 255,
  tailhop notes that the connection or authentication failed, not the remote
  command.

The extra daemon needs a standalone `tailscaled`, which Tailscale.app doesn't
ship. Install it with `brew install tailscale` or
`go install tailscale.com/cmd/tailscaled@latest`, or set `TAILSCALED` to its
path. tailhop also looks on `PATH`, in Homebrew's opt directories and in
`~/go/bin`.

If an extra daemon signs in to the wrong account, log it out and run tailhop
again:

```sh
/Applications/Tailscale.app/Contents/MacOS/Tailscale --socket=$HOME/.tailscale-extra/<tailnet>/tailscaled.sock logout
```

## Develop

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```
