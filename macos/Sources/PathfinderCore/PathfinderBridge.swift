import Foundation

public enum BridgeStreamEvent: Sendable {
    case delta(String)
    case thought(String)
    case toolStart(id: String, title: String, kind: String)
    case toolUpdate(id: String, summary: String)
    case toolEnd(id: String, ok: Bool)
    case finished(reply: String)
    case failed(String)
}

/// Manages a persistent `pathfinder serve` subprocess over stdio NDJSON.
public actor PathfinderBridge {
    private var process: Process?
    private var stdinHandle: FileHandle?
    private var stdoutTask: Task<Void, Never>?
    private var nextReqId: Int = 1

    private var pendingSessions: [String: CheckedContinuation<String, Error>] = [:]
    private var pendingVoid: [String: CheckedContinuation<Void, Error>] = [:]
    private var pendingTurnCallbacks: [String: @Sendable (BridgeStreamEvent) -> Void] = [:]

    public init() {}

    public static func locateBinary() -> URL? {
        let fm = FileManager.default
        let env = ProcessInfo.processInfo.environment
        if let explicit = env["PATHFINDER_BIN"], fm.isExecutableFile(atPath: explicit) {
            return URL(fileURLWithPath: explicit)
        }

        // Check repo debug/release build relative to current directory or bundle
        let cwd = URL(fileURLWithPath: fm.currentDirectoryPath)
        let candidates: [URL] = [
            cwd.appendingPathComponent("app/target/release/pathfinder"),
            cwd.appendingPathComponent("app/target/debug/pathfinder"),
            cwd.appendingPathComponent("../app/target/release/pathfinder"),
            cwd.appendingPathComponent("../app/target/debug/pathfinder"),
            URL(fileURLWithPath: "/usr/local/bin/pathfinder"),
            URL(fileURLWithPath: "/opt/homebrew/bin/pathfinder"),
            fm.homeDirectoryForCurrentUser.appendingPathComponent(".cargo/bin/pathfinder"),
        ]
        for url in candidates {
            let std = url.standardizedFileURL
            if fm.isExecutableFile(atPath: std.path) {
                return std
            }
        }
        return nil
    }

    private func ensureRunning() throws {
        if let proc = process, proc.isRunning {
            return
        }
        guard let bin = Self.locateBinary() else {
            throw NSError(
                domain: "PathfinderBridge",
                code: 1,
                userInfo: [
                    NSLocalizedDescriptionKey:
                        "Could not find the `pathfinder` binary. Run `cargo build --manifest-path app/Cargo.toml` or set PATHFINDER_BIN."
                ]
            )
        }

        let proc = Process()
        proc.executableURL = bin
        proc.arguments = ["serve"]
        let inPipe = Pipe()
        let outPipe = Pipe()
        let errPipe = Pipe()
        proc.standardInput = inPipe
        proc.standardOutput = outPipe
        proc.standardError = errPipe

        try proc.run()
        self.process = proc
        self.stdinHandle = inPipe.fileHandleForWriting

        let handle = outPipe.fileHandleForReading
        stdoutTask?.cancel()
        stdoutTask = Task.detached { [weak self] in
            var buffer = Data()
            while true {
                let chunk = handle.availableData
                if chunk.isEmpty { break }
                buffer.append(chunk)
                while let nl = buffer.firstIndex(of: 0x0A) {
                    let lineData = buffer[..<nl]
                    buffer.removeSubrange(...nl)
                    if let line = String(data: lineData, encoding: .utf8), !line.isEmpty {
                        await self?.handleLine(line)
                    }
                }
            }
        }
    }

    public func createSession(cwd: String) async throws -> String {
        try ensureRunning()
        let id = allocateId()
        let payload: [String: Any] = ["op": "new_session", "id": id, "cwd": cwd]
        return try await withCheckedThrowingContinuation { cont in
            pendingSessions[id] = cont
            do {
                try sendJSON(payload)
            } catch {
                pendingSessions.removeValue(forKey: id)
                cont.resume(throwing: error)
            }
        }
    }

    public func deleteSession(sessionId: String) async throws {
        try ensureRunning()
        let id = allocateId()
        let payload: [String: Any] = ["op": "delete_session", "id": id, "session_id": sessionId]
        try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
            pendingVoid[id] = cont
            do {
                try sendJSON(payload)
            } catch {
                pendingVoid.removeValue(forKey: id)
                cont.resume(throwing: error)
            }
        }
    }

    public func renameSession(sessionId: String, title: String) async throws {
        try ensureRunning()
        let id = allocateId()
        let payload: [String: Any] = [
            "op": "rename_session",
            "id": id,
            "session_id": sessionId,
            "title": title,
        ]
        try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
            pendingVoid[id] = cont
            do {
                try sendJSON(payload)
            } catch {
                pendingVoid.removeValue(forKey: id)
                cont.resume(throwing: error)
            }
        }
    }

    public func sendTurn(
        sessionId: String,
        text: String,
        files: [String] = [],
        onEvent: @escaping @Sendable (BridgeStreamEvent) -> Void
    ) async throws {
        try ensureRunning()
        let id = allocateId()
        pendingTurnCallbacks[id] = onEvent
        let payload: [String: Any] = [
            "op": "turn",
            "id": id,
            "session_id": sessionId,
            "text": text,
            "files": files,
        ]
        try sendJSON(payload)
    }

    public func stop() {
        process?.terminate()
        process = nil
        stdinHandle = nil
        stdoutTask?.cancel()
        stdoutTask = nil
    }

    private func allocateId() -> String {
        defer { nextReqId += 1 }
        return "r\(nextReqId)"
    }

    private func sendJSON(_ obj: [String: Any]) throws {
        guard let stdinHandle else {
            throw NSError(domain: "PathfinderBridge", code: 2, userInfo: [NSLocalizedDescriptionKey: "Bridge not connected"])
        }
        var data = try JSONSerialization.data(withJSONObject: obj)
        data.append(0x0A)
        try stdinHandle.write(contentsOf: data)
    }

    private func handleLine(_ line: String) {
        guard let data = line.data(using: .utf8),
              let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return }

        if let event = json["event"] as? String {
            guard let reqId = json["id"] as? String,
                  let cb = pendingTurnCallbacks[reqId]
            else { return }

            switch event {
            case "delta":
                cb(.delta(json["text"] as? String ?? ""))
            case "thought":
                cb(.thought(json["text"] as? String ?? ""))
            case "tool_start":
                cb(.toolStart(
                    id: json["tool_id"] as? String ?? UUID().uuidString,
                    title: json["title"] as? String ?? "",
                    kind: json["kind"] as? String ?? "other"
                ))
            case "tool_update":
                cb(.toolUpdate(
                    id: json["tool_id"] as? String ?? "",
                    summary: json["summary"] as? String ?? ""
                ))
            case "tool_end":
                cb(.toolEnd(
                    id: json["tool_id"] as? String ?? "",
                    ok: json["ok"] as? Bool ?? true
                ))
            default:
                break
            }
            return
        }

        // Terminal response for a request id
        guard let reqId = json["id"] as? String else { return }
        let ok = json["ok"] as? Bool ?? false

        if let cont = pendingSessions.removeValue(forKey: reqId) {
            if ok, let sid = json["session_id"] as? String {
                cont.resume(returning: sid)
            } else {
                let err = json["error"] as? String ?? "Failed to create session"
                cont.resume(throwing: NSError(domain: "PathfinderBridge", code: 3, userInfo: [NSLocalizedDescriptionKey: err]))
            }
            return
        }

        if let cont = pendingVoid.removeValue(forKey: reqId) {
            if ok {
                cont.resume()
            } else {
                let err = json["error"] as? String ?? "Request failed"
                cont.resume(throwing: NSError(domain: "PathfinderBridge", code: 4, userInfo: [NSLocalizedDescriptionKey: err]))
            }
            return
        }

        if let cb = pendingTurnCallbacks.removeValue(forKey: reqId) {
            if ok {
                cb(.finished(reply: json["reply"] as? String ?? ""))
            } else {
                cb(.failed(json["error"] as? String ?? "Turn failed"))
            }
        }
    }
}
