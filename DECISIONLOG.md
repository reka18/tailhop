# Decision log

Why tailhop is the way it is: each decision, when it was made, and why. It
sits beside the history of changes. A contributor, a user, or an AI pointed
at this repository should find the reason for a choice here before having to
guess it from the code.

Newest first. Add an entry whenever a choice is made that a reader might
later ask about, in the same pull request that makes it. Each entry says
what was decided, why, and what it costs or rules out.

## 2026-11-29: tailhop is published on crates.io, by hand, from the tag

- **Decision:** `Cargo.toml` drops `publish = false` and gains the
  metadata crates.io shows (readme, keywords, categories) and an `include`
  list, so the package holds only what the build needs and the README and
  licenses. After each GitHub release, the maintainer runs `cargo publish`
  from the tag (RELEASING.md, step 6). The README lists
  `cargo install tailhop` after Homebrew and apt. tailbus does the same.
- **Why:**
  - `cargo install tailhop` is what Rust users try first, and before this it
    needed `--git` and built whatever `main` was, not a release.
  - Publishing from the tag, after the release is out, keeps crates.io on
    the same code as the signed binaries. A crates.io version can only be
    yanked, never replaced, so it goes last.
  - By hand, because the token belongs to the maintainer and no CI system
    holds a secret here.
- **Cost:** crates.io builds from source. Users get an unsigned binary of
  their own build, not the signed, notarized release binaries, and need a
  Rust toolchain. The release scripts, tests and packaging files aren't in
  the crate, so the crate's own `cargo test` runs only the unit tests.
  Each release has one more manual step.

## 2026-11-29: CI on GitHub's runners, and on pull requests

- **Decision:** the CI workflow runs on GitHub-hosted runners, on
  `ubuntu-latest` and `macos-latest`, for every pull request, every push
  to `main`, and by hand. It supersedes 2026-10-28, "CI on a self-hosted
  runner", and the CI half of 2026-11-26.
- **Why:**
  - The maintainer's rule: public repositories get GitHub's managed
    runners, and only private ones get self-hosted runners.
  - A fork's pull request now runs on GitHub's machines, never on the
    maintainer's, so pull requests can be tested before they're merged.
  - tailhop ships macOS and Linux binaries, so both are checked.
- **Cost:** runs depend on GitHub's runner queue and minutes. Releases are
  still built and signed locally (2026-11-28), so no secret is given to
  CI.

## 2026-11-29: apt packages are uploaded, not committed, and checked first

- **Decision:** the apt repository keeps its packages as assets of a
  GitHub release instead of in git (its own decision log says why), so
  `scripts/ship-release.sh` no longer commits to it. It clones it in the
  pre-flight and runs its `publish.sh --check`, which signs a test
  message. `scripts/update-apt.sh` sets `SOURCE_DATE_EPOCH` to the tag's
  commit time. The same change as tailbus's, so the scripts stay copies.
- **Why:**
  - A wrong apt passphrase used to show up only at the last step, after
    the release was public. Now it stops the release before step 2.
  - cargo-deb dates the package's files with the build time, so building
    the same release again on another day made different bytes, and the
    apt repository refuses a published version whose bytes changed. With
    the tag's time, a re-run builds the identical package.
- **Cost:** the passphrase is asked for at the start. gpg-agent remembers
  it for ten minutes by default, so after a long notarization it's asked
  for again at the end.
- Users' apt setup line changes to the release's URL (README, "Install").
  Nothing had been published at the old one.

## 2026-11-29: Debian and Ubuntu install with apt, from reka18's repository

- **Decision:** each release's two static Linux binaries are also packaged
  as `.deb` files (amd64 and arm64) and added to
  [reka18/apt](https://github.com/reka18/apt), a signed apt repository on
  GitHub Pages, by `scripts/ship-release.sh` after the Homebrew tap.
- **Why:** Homebrew is rarely used on Ubuntu, and apt is how Debian and
  Ubuntu users expect to install and upgrade. The repository's own
  decision log says why it's on GitHub Pages with its own OpenPGP key.
- **Only the released binaries.** `scripts/update-apt.sh` packages the
  published release's Linux tarballs, after checking `SHA256SUMS`'s
  minisign signature and each tarball's checksum, and checks that each
  package holds exactly the released binary. A package is never a second
  build, and it can be made on any Mac, not only the one that built the
  release.
- **Nothing else installed.** The package installs `/usr/bin/tailhop` and
  its docs only, with no dependencies. It suggests `tailscale`, which tailhop
  needs but which comes from Tailscale's own apt repository.
- **Cost:** releasing needs `cargo-deb`, `gpg` and the apt key's
  passphrase, and 0.1.0 predates the package metadata, so it was
  packaged by hand the same way.

## 2026-11-28: Releases are prebuilt, signed, and installed with Homebrew

- **Decision:** a release is four prebuilt binaries: macOS on Apple Silicon
  and on Intel, and static musl Linux builds for arm64 and x86_64. They are
  built and signed on the maintainer's own Macs with `scripts/release.sh`
  and `scripts/ship-release.sh`, and installed with
  `brew install reka18/tap/tailhop`. `cargo install --git` still works. The
  whole process is in [RELEASING.md](RELEASING.md).
- **Why:**
  - Installing from source needs a Rust toolchain and a compile on every
    machine, and a glibc build from one Linux distribution can fail on an
    older one. Static musl binaries run on any Linux.
  - Homebrew covers macOS and Linux with one formula and one upgrade
    command.
- **The pattern is tailbus's and CodeSmith's, on purpose.** The scripts,
  formula template and tests are copied from tailbus, which copied them
  from CodeSmith, so all three release the same way: the macOS binaries
  are signed with the Developer ID and notarized, `SHA256SUMS` is signed
  with minisign, drafts stay drafts until both signatures are on them, and
  the tap's formula is updated by a signed commit. tailhop has no
  self-upgrade command and no `install.sh`, so Homebrew checks the sha256
  values copied from the signed `SHA256SUMS`, and anyone can check the
  signature by hand (RELEASING.md, "Checking a download").
- **Its own minisign key** (`~/.minisign/tailhop.key`), so each project's
  key can be rotated or revoked without touching the others. The public
  key is in `packaging/release_key.pub`.
- **Built locally, not in CI.** The signing keys never leave the
  maintainer's Macs, and no CI system is given a secret.
- **The formula doesn't depend on `tailscale`.** On macOS the Tailscale app
  covers its own tailnet, and only extra tailnets need the standalone
  `tailscaled`, so the formula says so in its caveats instead of
  installing it for everyone.

## 2026-11-28: The repository was recreated with a rewritten history

- **Decision:** before going public, `reka18/tailhop` was deleted and
  recreated, and `main` was pushed with a rewritten history in which every
  commit has the maintainer's public author email.
- **Why:** one early commit's author email was a machine's private tailnet
  hostname. Rewriting `main` wasn't enough: GitHub keeps every pull
  request's commits under a ref that nobody can delete, so the old commit
  would have stayed readable through pull request #1.
- **Cost:** pull request #1's page and discussion are gone. The code and the
  commits are unchanged apart from the author email, so the history is
  otherwise the same as before.

## 2026-11-27: Squash-merge only

- **Decision:** pull requests merge only by squash, as on the maintainer's
  other repositories.
- **Why:** one commit per pull request on `main`, so the history reads as a
  list of changes. That makes it easy to bisect and easy to revert.

## 2026-11-26: MIT OR Apache-2.0, and CI only on pushes to main

- **Superseded** for CI by 2026-11-29, "CI on GitHub's runners, and on pull
  requests". The license still stands.
- **Decision:**
  - dual-licensed MIT OR Apache-2.0, with `LICENSE-MIT` and
    `LICENSE-APACHE`, the same as tailbus;
  - CI runs on pushes to `main` and by hand, never on pull requests.
- **Why:**
  - The dual license is the Rust convention. It lets users pick, and stays
    compatible with GPLv2 projects (through MIT) and with patent-conscious
    ones (through Apache-2.0).
  - CI runs on a self-hosted runner (see 2026-10-28), and the repository is
    public. A pull request from a fork must never run code on that machine.
- **Cost:** a pull request isn't tested until it's merged. Run
  `cargo test`, `cargo clippy` and `cargo fmt --check` before opening one
  (README, "Develop").

## 2026-11-26: tailhop lives at reka18/tailhop

- **Decision:** the repository moved to `reka18/tailhop`, beside tailbus and
  CodeSmith. The README's install line uses https instead of ssh.
- **Why:** the three are developed together. An https URL works for anyone,
  without a GitHub key.

## 2026-10-30: A signed-in machine with its tunnel down is not "online"

- **Decision:** a peer that Tailscale reports online but that has no home
  relay is listed as "signed in, but not connected", and connecting to it
  says what to check.
- **Why:** that's a phone with its VPN switched off. Calling it online sent
  the user looking for an ssh problem that wasn't there.

## 2026-10-28: A pin can name its ssh port; Android phones are found on 8022

- **Decision:** a pinned host can end in `:port`, which tailhop checks
  before dialing and passes to ssh as `-p`. Autodetect also offers Android
  phones on the app's tailnet that answer on port 8022, checked in parallel
  with a short timeout (2026-10-30).
- **Why:** Android apps can't listen on port 22, so Termux's sshd uses 8022.
  Autodetect skips phones otherwise, because most don't run sshd.

## 2026-10-28: An offline pin that has moved tailnets says so

- **Decision:** a pinned host that's offline, while a machine of the same
  name is online on another tailnet, is marked "moved?", and connecting to
  it names the pin to change.
- **Why:** otherwise the user sees an offline host on the right tailnet and
  has no reason to look at the pin.

## 2026-10-28: CI on a self-hosted runner

- **Superseded** by 2026-11-29, "CI on GitHub's runners, and on pull
  requests".
- **Decision:** the CI workflow runs on `runs-on: self-hosted`, never on
  GitHub-hosted runners.
- **Why:** the maintainer runs all CI on their own machines.
- **Cost:** with no runner registered for the repository, a run waits in
  the queue until one is.

## 2026-10-23: Hosts are found automatically, and the config is optional

- **Decision:** with no config at all, tailhop offers every machine online
  on the tailnet the Tailscale app is connected to. It leaves out phones,
  tablets, the machine itself and Mullvad exit nodes. Configured hosts stay
  pinned at the top, and `autodetect = false` turns discovery off.
- **Why:** the first run should be useful without writing a file, and the
  tailnet already knows its machines.

## 2026-10-23: One userspace tailscaled per extra tailnet

- **Decision:** hosts on the tailnet the Tailscale app is signed in to are
  dialed directly. Each other tailnet gets its own userspace-networking
  `tailscaled`, started and signed in on demand (`tailhop join`,
  `tailhop up`, `tailhop leave`), and ssh reaches its hosts through a
  `tailscale nc` ProxyCommand.
- **Why:** the Tailscale app connects to one tailnet at a time. Userspace
  daemons need no root and no second network interface, and several can
  run beside the app.
- **Cost:** a standalone `tailscaled` is needed, which Tailscale.app doesn't
  ship (README, "How it works").
- **Detail:** tailhop waits for a new daemon to answer instead of for its
  socket file, so a stale socket can't fool it. Stopping a daemon leaves
  open sessions' `tailscale nc` proxies alone.

## 2026-10-23: The login user is asked once and remembered

- **Decision:** the first connection to a host with no known user asks for
  one, offering the local user, and remembers it in
  `~/.local/state/tailhop/users.toml`. A user set in `~/.ssh/config` wins,
  and `tailhop user@machine` logs in as that user and updates the memory.
- **Why:** the user often differs from machine to machine, and asking every
  time is tedious. `~/.ssh/config` is where ssh users already keep it.

## 2026-10-23: A Rust program, not a shell script

- **Decision:** tailhop began as a port of a personal shell script to Rust,
  with hosts read from `~/.config/tailhop/config.toml` instead of
  hardcoded.
- **Why:** the reachability checks run in parallel, the menu and the
  errors explain more, and the logic is tested (`cargo test`).

## Standing rules for contributions

- **No customer or client names, and no private hostnames or tailnet
  names,** in code, docs, commits or pull requests. The repository is
  public, and examples use made-up names.
- **Through pull requests,** with signed commits.
