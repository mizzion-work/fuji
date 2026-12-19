# Homebrew cask for Fuji. This repo doubles as its tap:
#   brew tap mizzion-work/fuji https://github.com/mizzion-work/fuji
#   brew install --cask mizzion-work/fuji/fuji   # the full name trusts this cask (Homebrew 6)
# version and sha256 are rewritten by tools/update-packaging.sh on each release.
cask "fuji" do
  version "2.1.1"
  sha256 "31c7cf07007fd19c24c6a96b5a404dc76b55f189d9e5ed2752765cbda70f0237"

  url "https://github.com/mizzion-work/fuji/releases/download/v#{version}/Fuji-#{version}-macos-arm64.zip"
  name "Fuji"
  desc "Git client for reviewing and landing the worktrees your agents work in"
  homepage "https://github.com/mizzion-work/fuji"

  livecheck do
    url :url
    strategy :github_latest
  end

  auto_updates true
  depends_on arch: :arm64
  depends_on macos: :monterey

  app "Fuji.app"
  # `fuji` opens repositories in the running Fuji (same as the launcher that
  # Settings ▸ Install Command Line Tools writes); `yama` is the terminal app.
  binary "#{appdir}/Fuji.app/Contents/MacOS/yama"
  command_wrapper "fuji",
                  executable: "#{appdir}/Fuji.app/Contents/MacOS/fuji",
                  env:        { "FUJI_DETACH" => "1" }

  zap trash: [
    "~/Library/Application Support/fuji",
    "~/Library/Caches/com.mizzion-work.fuji",
    "~/Library/Preferences/com.mizzion-work.fuji.plist",
    "~/Library/Saved Application State/com.mizzion-work.fuji.savedState",
  ]
end
