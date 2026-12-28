"""package.py TAG SHA256SUMS: writes taut.json for Scoop and taut.rb for the Homebrew tap."""
import json, sys

tag, sums = sys.argv[1], dict(reversed(line.split()) for line in open(sys.argv[2]))
repo = "https://github.com/yev-yev-yev/taut-audio"
about = "Changes the speed of audio, not its pitch"


def url(name):
    return f"{repo}/releases/download/{tag}/{name}"


windows = "taut-x86_64-pc-windows-msvc.zip"
manifest = {
    "version": tag[1:],
    "description": about,
    "homepage": repo,
    "license": "MIT",
    "architecture": {"64bit": {"url": url(windows), "hash": sums[windows], "extract_dir": windows[:-4]}},
    "bin": "taut.exe",
}
with open("taut.json", "w") as f:
    json.dump(manifest, f, indent=4)


def source(target):
    name = f"taut-{target}.tar.gz"
    return f'      url "{url(name)}"\n      sha256 "{sums[name]}"'


with open("taut.rb", "w") as f:
    f.write(f"""class Taut < Formula
  desc "{about}"
  homepage "{repo}"
  version "{tag[1:]}"
  license "MIT"

  on_macos do
    on_arm do
{source("aarch64-apple-darwin")}
    end
    on_intel do
{source("x86_64-apple-darwin")}
    end
  end

  on_linux do
    on_arm do
{source("aarch64-unknown-linux-gnu")}
    end
    on_intel do
{source("x86_64-unknown-linux-gnu")}
    end
  end

  def install
    bin.install "taut"
    pkgshare.install "SKILL.md"
  end

  test do
    assert_match version.to_s, shell_output("#{{bin}}/taut --version")
  end
end
""")
