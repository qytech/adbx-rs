class Adbx < Formula
  desc "Enhanced cross-platform ADB with session locking, broadcast, TUI logcat & MCP"
  homepage "https://github.com/qytech/adbx-rs"
  version "0.0.6"
  license "MIT"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/qytech/adbx-rs/releases/download/v0.0.6/adbx-v0.0.6-aarch64-apple-darwin.tar.gz"
      sha256 "756e16665e0a041e6864715e76237a4fea4bfe010d04fb2cc97e9ffc189bd4db"
    else
      url "https://github.com/qytech/adbx-rs/releases/download/v0.0.6/adbx-v0.0.6-x86_64-apple-darwin.tar.gz"
      sha256 "d709d2046da410fb1c64e5340d2d72eb6eb69764b54da46dc5600ca909a2c597"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/qytech/adbx-rs/releases/download/v0.0.6/adbx-v0.0.6-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "331c5c082c04f3cd96568b149a1924eeecae5fad33c458dc2483554caa00b88c"
    else
      url "https://github.com/qytech/adbx-rs/releases/download/v0.0.6/adbx-v0.0.6-x86_64-unknown-linux-musl.tar.gz"
      sha256 "a75640a1dd6fa4878968a401f2c6ffb17c52540e886dd32c340f9c3023cf289d"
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
