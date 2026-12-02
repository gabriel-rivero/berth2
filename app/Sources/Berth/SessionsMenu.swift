// The Sessions menu: one row per resumable agent session found on disk, each
// able to reopen it in a new tab. The list is read when the menu opens, so a
// session that finished seconds ago is already there.

import AppKit

@MainActor
final class SessionsMenu: NSObject, NSMenuDelegate {
    static let shared = SessionsMenu()

    func menuNeedsUpdate(_ menu: NSMenu) {
        menu.removeAllItems()
        let sessions = SessionHistory.load()
        guard !sessions.isEmpty else {
            let empty = menu.addItem(
                withTitle: "No sessions found", action: nil, keyEquivalent: "")
            empty.isEnabled = false
            return
        }
        for session in sessions {
            let item = menu.addItem(
                withTitle: session.menuTitle(),
                action: #selector(AppDelegate.openSession(_:)),
                keyEquivalent: "")
            item.target = NSApp.delegate
            item.representedObject = session
        }
    }
}
