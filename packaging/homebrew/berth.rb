cask "berth" do
  version "0.33.0"
  sha256 "bc74c1657dc5510b9277c5124b21c7e03cf43ff7ac622d72fafee1e9e53e5662"

  url "https://github.com/gabriel-rivero/berth2/releases/download/v#{version}/berth-gui-#{version}-macos-aarch64.app.zip"
  name "Berth"
  desc "Terminal workspace for running coding agents side by side"
  homepage "https://github.com/gabriel-rivero/berth2"

  depends_on macos: ">= :sonoma"

  app "BerthGui.app"
end
