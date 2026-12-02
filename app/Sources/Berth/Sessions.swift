// Past agent sessions as they sit on disk, newest first, for the Sessions menu.
//
// This is the app's half of the `sessions` shell function: each CLI keeps its
// own history (JSONL files or a SQLite database), and every row here is
// resumable because that CLI can resume it, not because Berth ran it. Reading
// is bounded: only the newest few files are opened, and only their head and
// tail, so a large history does not stall the menu.

import Foundation
import SQLite3

enum SessionHarness: String, CaseIterable {
    case claude
    case copilot
    case opencode
    case commandCode = "cmd"

    var display: String {
        switch self {
        case .claude: return "claude"
        case .copilot: return "copilot"
        case .opencode: return "opencode"
        case .commandCode: return "cmd"
        }
    }

    /// Matches `SidebarAgent.glyph`, so a harness looks the same in both lists.
    var glyph: String {
        switch self {
        case .claude: return "✦"
        case .copilot: return "•"
        case .opencode: return "◇"
        case .commandCode: return "⌘"
        }
    }

    /// The command that resumes `id`. The menu types it into a normal shell, so
    /// PATH and the user's aliases apply, the same as the `sessions` function.
    func resumeCommand(id: String) -> String {
        switch self {
        case .claude: return "claude --resume \(id)"
        case .copilot: return "copilot --resume \(id)"
        case .opencode: return "opencode --session \(id)"
        case .commandCode: return "cmd --resume \(id)"
        }
    }
}

struct PastSession {
    let harness: SessionHarness
    let id: String
    let directory: String
    let title: String
    let updatedAt: Date

    /// A resume id is typed into a shell, so an id outside the characters the
    /// CLIs use is refused instead of quoted, the same rule as `sessions.sh`.
    var isSafeID: Bool {
        !id.isEmpty
            && id.allSatisfy {
                $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "-" || $0 == "_")
            }
    }

    var resumeCommand: String { harness.resumeCommand(id: id) }

    /// The tab keeps the harness name first so a row of tabs stays readable.
    var tabLabel: String {
        let name = title.isEmpty ? harness.display : "\(harness.display) \(title)"
        return name.count > 40 ? String(name.prefix(39)) + "…" : name
    }

    /// One menu row. The menu has no columns, so the fields run together in the
    /// order that reads best: how long ago, which CLI, where, what it was about.
    func menuTitle(now: Date = Date(), home: String = NSHomeDirectory()) -> String {
        let age = Self.age(from: updatedAt, to: now)
        let directory = Self.shortDirectory(self.directory, home: home)
        let label = title.isEmpty ? "(untitled)" : title
        let short = label.count > 60 ? String(label.prefix(59)) + "…" : label
        return "\(age)  \(harness.glyph) \(harness.display)  \(directory)  \(short)"
    }

    static func age(from date: Date, to now: Date) -> String {
        let seconds = max(0, now.timeIntervalSince(date))
        if seconds < 60 { return "now" }
        if seconds < 3600 { return "\(Int(seconds / 60))m" }
        if seconds < 86_400 { return "\(Int(seconds / 3600))h" }
        if seconds < 86_400 * 30 { return "\(Int(seconds / 86_400))d" }
        return "\(Int(seconds / (86_400 * 30)))mo"
    }

    /// Home becomes `~`; a path four or more components deep keeps only its last
    /// two, so the title still has room on the same row.
    static func shortDirectory(_ path: String, home: String) -> String {
        var value = path
        if value == home {
            value = "~"
        } else if value.hasPrefix(home + "/") {
            value = "~" + value.dropFirst(home.count)
        }
        let parts = value.split(separator: "/")
        if parts.count > 3 {
            return "…/" + parts.suffix(2).joined(separator: "/")
        }
        return value
    }
}

/// Where each CLI keeps its history. Overridable so tests can point at
/// fixtures; the environment overrides are the ones the CLIs themselves honour.
struct SessionSources {
    var claudeProjects: URL?
    var copilotDatabase: URL?
    var opencodeDatabase: URL?
    var commandCodeProjects: URL?

    static func standard(
        environment: [String: String] = ProcessInfo.processInfo.environment,
        home: URL = FileManager.default.homeDirectoryForCurrentUser
    ) -> SessionSources {
        func setting(_ key: String) -> URL? {
            guard let value = environment[key], !value.isEmpty else { return nil }
            return URL(fileURLWithPath: (value as NSString).expandingTildeInPath)
        }
        let dataHome = setting("XDG_DATA_HOME") ?? home.appendingPathComponent(".local/share")
        let claudeHome = setting("CLAUDE_CONFIG_DIR") ?? home.appendingPathComponent(".claude")
        let commandCodeHome = setting("COMMANDCODE_HOME")
            ?? home.appendingPathComponent(".commandcode")
        return SessionSources(
            claudeProjects: claudeHome.appendingPathComponent("projects"),
            copilotDatabase: setting("COPILOT_DB")
                ?? home.appendingPathComponent(".copilot/session-store.db"),
            opencodeDatabase: setting("OPENCODE_DB")
                ?? dataHome.appendingPathComponent("opencode/opencode.db"),
            commandCodeProjects: commandCodeHome.appendingPathComponent("projects"))
    }
}

enum SessionHistory {
    static let defaultLimit = 15
    /// Enough for `cwd` (first records) and `aiTitle` (seen around 300 KB in).
    private static let headBytes = 1 << 20
    private static let tailBytes = 1 << 18

    /// The newest `limit` sessions whose directory still exists, newest first.
    static func load(
        limit: Int = defaultLimit,
        sources: SessionSources = .standard(),
        fileManager: FileManager = .default
    ) -> [PastSession] {
        var rows = claudeSessions(sources.claudeProjects, limit: limit)
        rows += copilotSessions(sources.copilotDatabase, limit: limit)
        rows += opencodeSessions(sources.opencodeDatabase, limit: limit)
        rows += commandCodeSessions(sources.commandCodeProjects, limit: limit)
        let alive = rows.filter { $0.isSafeID && fileManager.fileExists(atPath: $0.directory) }
        return Array(alive.sorted { $0.updatedAt > $1.updatedAt }.prefix(limit))
    }

    // MARK: - Readers

    private static func claudeSessions(_ root: URL?, limit: Int) -> [PastSession] {
        newestFiles(in: root, limit: limit) { $0.pathExtension == "jsonl" }
            .compactMap { file, date in
                guard let (directory, title) = claudeMetadata(file) else { return nil }
                return PastSession(
                    harness: .claude,
                    id: file.deletingPathExtension().lastPathComponent,
                    directory: directory,
                    title: title,
                    updatedAt: date)
            }
    }

    private static func commandCodeSessions(_ root: URL?, limit: Int) -> [PastSession] {
        newestFiles(in: root, limit: limit) { file in
            file.pathExtension == "jsonl" && !file.lastPathComponent.hasSuffix(".checkpoints.jsonl")
        }
        .compactMap { file, date in
            guard let (directory, title) = commandCodeMetadata(file) else { return nil }
            return PastSession(
                harness: .commandCode,
                id: file.deletingPathExtension().lastPathComponent,
                directory: directory,
                title: title,
                updatedAt: date)
        }
    }

    private static func copilotSessions(_ database: URL?, limit: Int) -> [PastSession] {
        guard let database else { return [] }
        let sql = """
            select cast(strftime('%s', updated_at) as integer), coalesce(cwd, ''),
                   \(clean("coalesce(summary, '')")), id
            from sessions order by updated_at desc limit \(limit)
            """
        return parseColumns(query(database, sql), harness: .copilot)
    }

    private static func opencodeSessions(_ database: URL?, limit: Int) -> [PastSession] {
        guard let database else { return [] }
        let hasV2 = query(
            database, "select count(*) from sqlite_master where name = 'session_v2'"
        ).first?.first == "1"
        let table = hasV2 ? "session_v2" : "session"
        let sql = """
            select time_updated / 1000, directory, \(clean("coalesce(title, '')")), id
            from \(table) where parent_id is null and time_archived is null
            order by time_updated desc limit \(limit)
            """
        return parseColumns(query(database, sql), harness: .opencode)
    }

    /// A menu item is one line, so a newline or tab inside a stored title would
    /// break the row. Trim it here rather than at every display site.
    private static func clean(_ column: String) -> String {
        let squashed = "replace(replace(replace(\(column), char(10), ' '), char(13), ' '), char(9), ' ')"
        return "substr(\(squashed), 1, 140)"
    }

    /// A JSONL session file is named for its id; `cwd` is in the first records
    /// and `aiTitle` can be far in, so the head covers both in the common case
    /// and the tail catches files whose title lands past the head.
    private static func claudeMetadata(_ file: URL) -> (String, String)? {
        guard let head = read(file, offset: 0, length: headBytes),
              let directory = firstJSONString("cwd", in: head), !directory.isEmpty
        else { return nil }
        var title = firstJSONString("aiTitle", in: head) ?? ""
        if title.isEmpty, let size = fileSize(file), size > UInt64(headBytes),
           let tail = read(file, offset: size - UInt64(tailBytes), length: tailBytes) {
            title = firstJSONString("aiTitle", in: tail) ?? ""
        }
        return (directory, title)
    }

    private static func commandCodeMetadata(_ file: URL) -> (String, String)? {
        guard let head = read(file, offset: 0, length: 64 << 10),
              let directory = firstJSONString("cwd", in: head), !directory.isEmpty
        else { return nil }
        let meta = file.deletingPathExtension().appendingPathExtension("meta.json")
        var title = ""
        if let data = try? Data(contentsOf: meta),
           let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
           let value = object["title"] as? String {
            title = value
        }
        return (directory, title)
    }

    // MARK: - Shared helpers

    /// Files directly under each project directory, newest first. Both the
    /// Claude and Command Code layouts are `projects/<project>/<id>.jsonl`, and
    /// nested subagent transcripts are ignored because they are not sessions.
    private static func newestFiles(
        in root: URL?,
        limit: Int,
        include: (URL) -> Bool
    ) -> [(URL, Date)] {
        guard let root else { return [] }
        let manager = FileManager.default
        guard let projects = try? manager.contentsOfDirectory(
            at: root, includingPropertiesForKeys: [.isDirectoryKey],
            options: [.skipsHiddenFiles])
        else { return [] }

        var found: [(URL, Date)] = []
        for project in projects {
            guard let entries = try? manager.contentsOfDirectory(
                at: project, includingPropertiesForKeys: [.contentModificationDateKey],
                options: [.skipsHiddenFiles])
            else { continue }
            for entry in entries where include(entry) {
                let date = (try? entry.resourceValues(forKeys: [.contentModificationDateKey])
                    .contentModificationDate) ?? .distantPast
                found.append((entry, date))
            }
        }
        return Array(found.sorted { $0.1 > $1.1 }.prefix(limit))
    }

    /// `epoch, directory, title, id` per row.
    static func parseColumns(_ rows: [[String]], harness: SessionHarness) -> [PastSession] {
        rows.compactMap { fields in
            guard fields.count == 4, let epoch = Double(fields[0]) else { return nil }
            return PastSession(
                harness: harness,
                id: fields[3],
                directory: fields[1],
                title: fields[2],
                updatedAt: Date(timeIntervalSince1970: epoch))
        }
    }

    /// Read the first string value of `key` from compact JSON. Returning the
    /// value means undoing the escapes, so the quoted slice goes back through
    /// the JSON decoder rather than being copied out raw.
    static func firstJSONString(_ key: String, in data: Data) -> String? {
        let needle = Data("\"\(key)\":\"".utf8)
        guard let range = data.range(of: needle) else { return nil }
        var cursor = range.upperBound
        var quoted = Data([0x22])
        var escaped = false
        while cursor < data.endIndex {
            let byte = data[cursor]
            cursor += 1
            quoted.append(byte)
            if escaped {
                escaped = false
            } else if byte == 0x5C {
                escaped = true
            } else if byte == 0x22 {
                break
            }
        }
        guard quoted.count > 2, quoted.last == 0x22,
              let value = try? JSONDecoder().decode(String.self, from: quoted)
        else { return nil }
        return value
    }

    private static func read(_ file: URL, offset: UInt64, length: Int) -> Data? {
        guard let handle = try? FileHandle(forReadingFrom: file) else { return nil }
        defer { try? handle.close() }
        if offset > 0 {
            guard (try? handle.seek(toOffset: offset)) != nil else { return nil }
        }
        return try? handle.read(upToCount: length)
    }

    private static func fileSize(_ file: URL) -> UInt64? {
        guard let size = try? file.resourceValues(forKeys: [.fileSizeKey]).fileSize else {
            return nil
        }
        return UInt64(size)
    }

    /// Read-only rows from a SQLite store. A writer can hold the file in a mode
    /// that refuses a shared reader (the Copilot store does), so a failed open
    /// retries as `immutable=1`: the last committed pages, which is what a
    /// history list wants.
    static func query(_ database: URL, _ sql: String) -> [[String]] {
        let flags = SQLITE_OPEN_READONLY | SQLITE_OPEN_URI
        if let handle = open(database.path, flags) {
            defer { sqlite3_close(handle) }
            return select(handle, sql)
        }
        guard let handle = open("file:\(database.path)?immutable=1", flags) else { return [] }
        defer { sqlite3_close(handle) }
        return select(handle, sql)
    }

    private static func open(_ path: String, _ flags: Int32) -> OpaquePointer? {
        var handle: OpaquePointer?
        guard sqlite3_open_v2(path, &handle, flags, nil) == SQLITE_OK, let handle else {
            sqlite3_close(handle)
            return nil
        }
        return handle
    }

    private static func select(_ handle: OpaquePointer, _ sql: String) -> [[String]] {
        var statement: OpaquePointer?
        guard sqlite3_prepare_v2(handle, sql, -1, &statement, nil) == SQLITE_OK,
              let statement
        else { return [] }
        defer { sqlite3_finalize(statement) }

        var rows: [[String]] = []
        while sqlite3_step(statement) == SQLITE_ROW {
            var fields: [String] = []
            for column in 0..<sqlite3_column_count(statement) {
                if let text = sqlite3_column_text(statement, column) {
                    fields.append(String(cString: text))
                } else {
                    fields.append("")
                }
            }
            rows.append(fields)
        }
        return rows
    }
}
