# Homebrew cask for Fuji. This repo doubles as its tap:
#   brew tap mizzion-work/fuji https://github.com/mizzion-work/fuji
#   brew install --cask fuji
# version and sha256 are rewritten by tools/update-packaging.sh on each release.
cask "fuji" do
  version "1.2.0"
  sha256 "13ca474f9d313f6edbe0f44a0d246d93796b5fb7de3652b72e5049f60a0eb35a"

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
  depends_on macos: ">= :monterey"

  app "Fuji.app"
  # `fuji` opens repositories in the running Fuji (same as the launcher that
  # Settings ▸ Install Command Line Tools writes); `fuji-tui` is the terminal app.
  shimscript = "#{staged_path}/fuji.wrapper.sh"
  binary shimscript, target: "fuji"
  binary "#{appdir}/Fuji.app/Contents/MacOS/fuji-tui"

  preflight do
    File.write shimscript, <<~EOS
      #!/bin/sh
      FUJI_DETACH=1 exec '#{appdir}/Fuji.app/Contents/MacOS/fuji' "$@"
    EOS
  end

  zap trash: [
    "~/Library/Application Support/fuji",
    "~/Library/Caches/com.mizzion-work.fuji",
    "~/Library/Preferences/com.mizzion-work.fuji.plist",
    "~/Library/Saved Application State/com.mizzion-work.fuji.savedState",
  ]
end
