class Adbx < Formula
  desc "Enhanced cross-platform ADB with session locking, broadcast, TUI logcat & MCP"
  homepage "https://github.com/qytech/adbx-rs"
  version "0.0.5"
  license "MIT"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/qytech/adbx-rs/releases/download/v0.0.5/adbx-v0.0.5-aarch64-apple-darwin.tar.gz"
      sha256 "7da2e522713013f9da8cd7b804eca311cc8665d4b54f5425e891a003b699bdd9"
    else
      url "https://github.com/qytech/adbx-rs/releases/download/v0.0.5/adbx-v0.0.5-x86_64-apple-darwin.tar.gz"
      sha256 "b5bdc3ca5768abcbdf59be8919093fcb227cd566aeefbd103c39d4e553331213"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/qytech/adbx-rs/releases/download/v0.0.5/adbx-v0.0.5-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "e48050adc941993d2ab216c9a7007017ba054c508ad2e3fbee0216e0baa51c93"
    else
      url "https://github.com/qytech/adbx-rs/releases/download/v0.0.5/adbx-v0.0.5-x86_64-unknown-linux-musl.tar.gz"
      sha256 "4bad3118b236de487ab5456da3865bc37bbc10f710321ef11bc4357931557945"
    end
  end

  def install
    bin.install "adbx"
  end

  def caveats
    <<~EOS
      If `adb` is not already installed:
        brew install --cask android-platform-tools
      Or let adbx download official platform-tools automatically:
        adbx setup-adb

      Enable dynamic shell completion (including remote device paths):
        Zsh:  source <(COMPLETE=zsh adbx)
        Bash: source <(COMPLETE=bash adbx)
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/adbx --version")
  end
end
