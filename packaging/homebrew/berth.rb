cask "berth" do
  version "1.0.0"
  sha256 "7a67a54d73767311dd014714a510b91cb1484e3ba936ad8ba42ad1d2124f4242"

  url "https://github.com/gabriel-rivero/berth2/releases/download/v#{version}/berth-gui-#{version}-macos-aarch64.app.zip"
  name "Berth"
  desc "Terminal workspace for running coding agents side by side"
  homepage "https://github.com/gabriel-rivero/berth2"

  depends_on macos: ">= :sonoma"

  app "BerthGui.app"
end
