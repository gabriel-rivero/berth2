// Session detection tests: the Sessions menu reads four different stores, so a
// change to a path, a key or a column would quietly empty the menu. These use
// fixture directories and a fixture SQLite database instead of the real history.

import XCTest
import SQLite3
@testable import Berth

final class SessionsTests: XCTestCase {
    private var root: URL!

    override func setUpWithError() throws {
        root = FileManager.default.temporaryDirectory
            .appendingPathComponent("berth-sessions-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: root)
    }

    // MARK: - Fixtures

    private func write(_ path: String, _ text: String, modified: Date = Date()) throws -> URL {
        let url = root.appendingPathComponent(path)
        try FileManager.default.createDirectory(
            at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try text.write(to: url, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes(
            [.modificationDate: modified], ofItemAtPath: url.path)
        return url
    }

    private func claudeLine(cwd: String, title: String?) -> String {
        var line = #"{"type":"user","cwd":"\#(cwd)""#
        if let title {
            line = #"{"type":"summary","aiTitle":"\#(title)","cwd":"\#(cwd)""#
        }
        return line + "}\n"
    }

    private func sources(
        claude: URL? = nil,
        copilot: URL? = nil,
        opencode: URL? = nil,
        commandCode: URL? = nil
    ) -> SessionSources {
        SessionSources(
            claudeProjects: claude,
            copilotDatabase: copilot,
            opencodeDatabase: opencode,
            commandCodeProjects: commandCode)
    }

    // MARK: - Pure helpers

    func testFirstJSONStringUnescapesValues() {
        let data = Data(#"{"cwd":"/Users/a/b","aiTitle":"Fix \"quoted\" thing"}"#.utf8)
        XCTAssertEqual(SessionHistory.firstJSONString("cwd", in: data), "/Users/a/b")
        XCTAssertEqual(
            SessionHistory.firstJSONString("aiTitle", in: data), "Fix \"quoted\" thing")
        XCTAssertNil(SessionHistory.firstJSONString("missing", in: data))
    }

    func testParseColumnsReadsFourColumnsAndSkipsJunk() {
        let rows = SessionHistory.parseColumns(
            [
                ["1700000000", "/tmp/a", "some title", "ses_1"],
                ["1700000001", "/tmp/b", "", "ses_2"],
                ["not a row"],
            ],
            harness: .opencode)

        XCTAssertEqual(rows.count, 2)
        XCTAssertEqual(rows[0].id, "ses_1")
        XCTAssertEqual(rows[0].directory, "/tmp/a")
        XCTAssertEqual(rows[0].title, "some title")
        XCTAssertEqual(rows[0].updatedAt, Date(timeIntervalSince1970: 1_700_000_000))
        XCTAssertEqual(rows[1].title, "")
    }

    func testResumeCommandPerHarness() {
        XCTAssertEqual(
            SessionHarness.claude.resumeCommand(id: "abc"), "claude --resume abc")
        XCTAssertEqual(
            SessionHarness.copilot.resumeCommand(id: "abc"), "copilot --resume abc")
        XCTAssertEqual(
            SessionHarness.opencode.resumeCommand(id: "ses_1"), "opencode --session ses_1")
        XCTAssertEqual(
            SessionHarness.commandCode.resumeCommand(id: "abc"), "cmd --resume abc")
    }

    func testMenuTitleShowsAgeHarnessDirectoryAndTitle() {
        let now = Date(timeIntervalSince1970: 1_700_000_000)
        let session = PastSession(
            harness: .claude,
            id: "abc",
            directory: "/Users/me/projects/berth2",
            title: "Sessions menu",
            updatedAt: now.addingTimeInterval(-3 * 3600))
        XCTAssertEqual(
            session.menuTitle(now: now, home: "/Users/me"),
            "3h  ✦ claude  ~/projects/berth2  Sessions menu")
    }

    func testShortDirectoryKeepsOnlyTheLastTwoDeepComponents() {
        XCTAssertEqual(
            PastSession.shortDirectory("/Users/me/a/b/c/d", home: "/Users/me"),
            "…/c/d")
        XCTAssertEqual(PastSession.shortDirectory("/Users/me", home: "/Users/me"), "~")
    }

    // MARK: - Claude and Command Code files

    func testClaudeSessionsComeNewestFirstWithTheirTitles() throws {
        try write(
            "claude/a/old.jsonl",
            claudeLine(cwd: root.path, title: "older"),
            modified: Date(timeIntervalSince1970: 1_000))
        try write(
            "claude/b/new.jsonl",
            claudeLine(cwd: root.path, title: "newer"),
            modified: Date(timeIntervalSince1970: 2_000))

        let rows = SessionHistory.load(
            limit: 5, sources: sources(claude: root.appendingPathComponent("claude")))

        XCTAssertEqual(rows.map(\.id), ["new", "old"])
        XCTAssertEqual(rows.map(\.title), ["newer", "older"])
        XCTAssertEqual(rows.first?.directory, root.path)
    }

    func testClaudeTitlePastTheHeadIsFoundInTheTail() throws {
        var text = claudeLine(cwd: root.path, title: nil)
        text += String(repeating: "x", count: 1_100_000)
        text += claudeLine(cwd: root.path, title: "late title")
        try write("claude/a/long.jsonl", text)

        let rows = SessionHistory.load(
            limit: 5, sources: sources(claude: root.appendingPathComponent("claude")))

        XCTAssertEqual(rows.first?.title, "late title")
    }

    func testSessionsWhoseDirectoryIsGoneAreSkipped() throws {
        try write("claude/a/gone.jsonl", claudeLine(cwd: "/nope/missing", title: "gone"))

        let rows = SessionHistory.load(
            limit: 5, sources: sources(claude: root.appendingPathComponent("claude")))

        XCTAssertTrue(rows.isEmpty)
    }

    func testSessionIdsWithShellMetacharactersAreSkipped() throws {
        try write("claude/a/x;rm -rf ~.jsonl", claudeLine(cwd: root.path, title: "evil"))

        let rows = SessionHistory.load(
            limit: 5, sources: sources(claude: root.appendingPathComponent("claude")))

        XCTAssertTrue(rows.isEmpty)
    }

    func testCommandCodeSessionsReadTheMetaTitle() throws {
        try write(
            "cmd/p1/sess-1.jsonl",
            claudeLine(cwd: root.path, title: nil))
        try write("cmd/p1/sess-1.meta.json", #"{"title": "Command Code work"}"#)
        try write(
            "cmd/p1/sess-1.checkpoints.jsonl",
            claudeLine(cwd: root.path, title: "checkpoint"))

        let rows = SessionHistory.load(
            limit: 5, sources: sources(commandCode: root.appendingPathComponent("cmd")))

        XCTAssertEqual(rows.map(\.id), ["sess-1"])
        XCTAssertEqual(rows.first?.harness, .commandCode)
        XCTAssertEqual(rows.first?.title, "Command Code work")
    }

    func testLoadMergesHarnessesNewestFirstAndCapsTheList() throws {
        try write(
            "claude/a/mid.jsonl", claudeLine(cwd: root.path, title: "mid"),
            modified: Date(timeIntervalSince1970: 2_000))
        try write(
            "cmd/p1/new.jsonl", claudeLine(cwd: root.path, title: "new"),
            modified: Date(timeIntervalSince1970: 3_000))
        try write(
            "cmd/p1/old.jsonl", claudeLine(cwd: root.path, title: "old"),
            modified: Date(timeIntervalSince1970: 1_000))

        let rows = SessionHistory.load(
            limit: 2,
            sources: sources(
                claude: root.appendingPathComponent("claude"),
                commandCode: root.appendingPathComponent("cmd")))

        XCTAssertEqual(rows.map(\.id), ["new", "mid"])
    }

    // MARK: - SQLite stores

    func testCopilotAndOpencodeRowsComeFromTheirDatabases() throws {
        let copilot = root.appendingPathComponent("copilot.db")
        try createDatabase(copilot, """
            create table sessions (id text, cwd text, summary text, updated_at text);
            insert into sessions values
              ('c1', '\(root.path)', 'copilot work', '2024-01-01 00:00:00');
            """)
        let opencode = root.appendingPathComponent("opencode.db")
        try createDatabase(opencode, """
            create table session_v2
              (id text, directory text, title text, parent_id text,
               time_archived integer, time_updated integer);
            insert into session_v2 values
              ('ses_1', '\(root.path)', 'opencode work', null, null, 1700000000000);
            """)

        let rows = SessionHistory.load(
            limit: 5, sources: sources(copilot: copilot, opencode: opencode))

        XCTAssertEqual(rows.count, 2)
        let copilotRow = try XCTUnwrap(rows.first { $0.harness == .copilot })
        XCTAssertEqual(copilotRow.id, "c1")
        XCTAssertEqual(copilotRow.title, "copilot work")
        let opencodeRow = try XCTUnwrap(rows.first { $0.harness == .opencode })
        XCTAssertEqual(opencodeRow.id, "ses_1")
        XCTAssertEqual(opencodeRow.updatedAt, Date(timeIntervalSince1970: 1_700_000_000))
    }

    /// An opencode store from before the v2 table keeps its sessions in
    /// `session`, and the reader has to fall back to it.
    func testOpencodeFallsBackToTheOlderSessionTable() throws {
        let opencode = root.appendingPathComponent("opencode-old.db")
        try createDatabase(opencode, """
            create table session
              (id text, directory text, title text, parent_id text,
               time_archived integer, time_updated integer);
            insert into session values
              ('ses_old', '\(root.path)', 'old layout', null, null, 1700000000000);
            """)

        let rows = SessionHistory.load(limit: 5, sources: sources(opencode: opencode))

        XCTAssertEqual(rows.map(\.id), ["ses_old"])
    }

    private func createDatabase(_ url: URL, _ sql: String) throws {
        var handle: OpaquePointer?
        XCTAssertEqual(sqlite3_open(url.path, &handle), SQLITE_OK)
        defer { sqlite3_close(handle) }
        var error: UnsafeMutablePointer<CChar>?
        let status = sqlite3_exec(handle, sql, nil, nil, &error)
        if status != SQLITE_OK {
            let message = error.map { String(cString: $0) } ?? "unknown error"
            sqlite3_free(error)
            XCTFail("sqlite3 rejected the fixture: \(message)")
        }
    }
}
