# Homebrew formula for tailhop, installing the prebuilt release binaries.
#
# This is a template: scripts/update-homebrew.sh fills in the version and the
# sha256 of each tarball from a release's SHA256SUMS. Copy the result to
# Formula/tailhop.rb in a tap repository (see RELEASING.md).
class Tailhop < Formula
  desc "Pick a machine on your tailnets and ssh into it, with preflight checks"
  homepage "https://github.com/reka18/tailhop"
  version "@VERSION@"
  license any_of: ["MIT", "Apache-2.0"]

  on_macos do
    on_arm do
      url "https://github.com/reka18/tailhop/releases/download/v#{version}/tailhop-#{version}-aarch64-apple-darwin.tar.gz"
      sha256 "@SHA256_AARCH64_APPLE_DARWIN@"
    end
    on_intel do
      url "https://github.com/reka18/tailhop/releases/download/v#{version}/tailhop-#{version}-x86_64-apple-darwin.tar.gz"
      sha256 "@SHA256_X86_64_APPLE_DARWIN@"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/reka18/tailhop/releases/download/v#{version}/tailhop-#{version}-aarch64-unknown-linux-musl.tar.gz"
      sha256 "@SHA256_AARCH64_UNKNOWN_LINUX_MUSL@"
    end
    on_intel do
      url "https://github.com/reka18/tailhop/releases/download/v#{version}/tailhop-#{version}-x86_64-unknown-linux-musl.tar.gz"
      sha256 "@SHA256_X86_64_UNKNOWN_LINUX_MUSL@"
    end
  end

  def install
    bin.install "tailhop"
  end

  def caveats
    <<~EOS
      Reaching tailnets other than the one the Tailscale app is signed in
      to needs a standalone tailscaled:
        brew install tailscale
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/tailhop --version")
  end
end
