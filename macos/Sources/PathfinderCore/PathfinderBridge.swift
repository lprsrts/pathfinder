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

public struct ModelChoice: Identifiable, Hashable, Sendable {
    public let id: String
    public let label: String

    public init(id: String, label: String) {
        self.id = id
        self.label = label
    }
}

public struct ModelListResponse: Sendable {
    public var models: [ModelChoice]
    public var system2: String?
    public var system1: String?
    public var effort: String
    public var fastEffort: String
    public var decisionsOn: Bool
    public var decisionModel: String?
    public var decisionAvailable: [String]

    public init(
        models: [ModelChoice] = [],
        system2: String? = nil,
        system1: String? = nil,
        effort: String = "default",
        fastEffort: String = "default",
        decisionsOn: Bool = false,
        decisionModel: String? = nil,
        decisionAvailable: [String] = []
    ) {
        self.models = models
        self.system2 = system2
        self.system1 = system1
        self.effort = effort
        self.fastEffort = fastEffort
        self.decisionsOn = decisionsOn
        self.decisionModel = decisionModel
        self.decisionAvailable = decisionAvailable
    }
}

/// Manages a persistent `pathfinder serve` subprocess over stdio NDJSON.
public actor PathfinderBridge {
    private var process: Process?
    private var stdinHandle: FileHandle?
    private var stdoutTask: Task<Void, Never>?
    private var stderrTask: Task<Void, Never>?
    private var recentStderr: String = ""
    private var nextReqId: Int = 1

    private var pendingSessions: [String: CheckedContinuation<String, Error>] = [:]
    private var pendingVoid: [String: CheckedContinuation<Void, Error>] = [:]
    private var pendingModels: [String: CheckedContinuation<ModelListResponse, Error>] = [:]
    private var pendingTurnCallbacks: [String: @Sendable (BridgeStreamEvent) -> Void] = [:]

    public init() {}

    public static func locateBinary() -> URL? {
        let fm = FileManager.default
        let env = ProcessInfo.processInfo.environment
        if let explicit = env["PATHFINDER_BIN"], fm.isExecutableFile(atPath: explicit) {
            return URL(fileURLWithPath: explicit)
        }

        // Check repo debug/release builds relative to current directory and pick the newest one
        // so a stale release build never shadows a freshly compiled debug build.
        let cwd = URL(fileURLWithPath: fm.currentDirectoryPath)
        let localCandidates: [URL] = [
            cwd.appendingPathComponent("app/target/release/pathfinder"),
            cwd.appendingPathComponent("app/target/debug/pathfinder"),
            cwd.appendingPathComponent("../app/target/release/pathfinder"),
            cwd.appendingPathComponent("../app/target/debug/pathfinder"),
        ]
        let validLocal = localCandidates
            .map(\.standardizedFileURL)
            .filter { fm.isExecutableFile(atPath: $0.path) }
            .sorted { a, b in
                let da = (try? fm.attributesOfItem(atPath: a.path)[.modificationDate] as? Date) ?? .distantPast
                let db = (try? fm.attributesOfItem(atPath: b.path)[.modificationDate] as? Date) ?? .distantPast
                return da > db
            }
        if let newestLocal = validLocal.first {
            return newestLocal
        }

        let systemCandidates: [URL] = [
            URL(fileURLWithPath: "/usr/local/bin/pathfinder"),
            URL(fileURLWithPath: "/opt/homebrew/bin/pathfinder"),
            fm.homeDirectoryForCurrentUser.appendingPathComponent(".cargo/bin/pathfinder"),
        ]
        for url in systemCandidates {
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
        self.recentStderr = ""

        let errHandle = errPipe.fileHandleForReading
        stderrTask?.cancel()
        stderrTask = Task.detached { [weak self] in
            while true {
                let chunk = errHandle.availableData
                if chunk.isEmpty { break }
                if let text = String(data: chunk, encoding: .utf8), !text.isEmpty {
                    await self?.appendStderr(text)
                }
            }
        }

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
            await self?.handleProcessExit(proc)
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

    public func listModels(sessionId: String?) async throws -> ModelListResponse {
        try ensureRunning()
        let id = allocateId()
        var payload: [String: Any] = ["op": "list_models", "id": id]
        if let sessionId {
            payload["session_id"] = sessionId
        }
        return try await withCheckedThrowingContinuation { cont in
            pendingModels[id] = cont
            do {
                try sendJSON(payload)
            } catch {
                pendingModels.removeValue(forKey: id)
                cont.resume(throwing: error)
            }
        }
    }

    public func setOption(sessionId: String, option: String, value: String) async throws {
        try ensureRunning()
        let id = allocateId()
        let payload: [String: Any] = [
            "op": "set_option",
            "id": id,
            "session_id": sessionId,
            "option": option,
            "value": value,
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

    public func setBoolOption(sessionId: String, option: String, flag: Bool) async throws {
        try ensureRunning()
        let id = allocateId()
        let payload: [String: Any] = [
            "op": "set_option",
            "id": id,
            "session_id": sessionId,
            "option": option,
            "flag": flag,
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
        let oldProc = process
        process = nil
        stdinHandle = nil
        stdoutTask?.cancel()
        stdoutTask = nil
        stderrTask?.cancel()
        stderrTask = nil
        oldProc?.terminate()
        failAllPending(message: "Cancelled")
    }

    private func appendStderr(_ text: String) {
        recentStderr.append(text)
        if recentStderr.count > 2000 {
            recentStderr = String(recentStderr.suffix(2000))
        }
    }

    private func handleProcessExit(_ exitedProc: Process) {
        guard process === exitedProc else { return }
        process = nil
        stdinHandle = nil
        let detail = recentStderr.trimmingCharacters(in: .whitespacesAndNewlines)
        let msg = detail.isEmpty
            ? "pathfinder serve exited unexpectedly (status \(exitedProc.terminationStatus))."
            : detail
        failAllPending(message: msg)
    }

    private func failAllPending(message: String) {
        let err = NSError(domain: "PathfinderBridge", code: 5, userInfo: [NSLocalizedDescriptionKey: message])
        for (_, cont) in pendingSessions {
            cont.resume(throwing: err)
        }
        pendingSessions.removeAll()
        for (_, cont) in pendingVoid {
            cont.resume(throwing: err)
        }
        pendingVoid.removeAll()
        for (_, cont) in pendingModels {
            cont.resume(throwing: err)
        }
        pendingModels.removeAll()
        for (_, cb) in pendingTurnCallbacks {
            cb(.failed(message))
        }
        pendingTurnCallbacks.removeAll()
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

        if let cont = pendingModels.removeValue(forKey: reqId) {
            if ok {
                let rawList = json["models"] as? [[String: Any]] ?? []
                let models = rawList.compactMap { item -> ModelChoice? in
                    guard let mid = item["id"] as? String else { return nil }
                    let label = (item["label"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? mid
                    return ModelChoice(id: mid, label: label)
                }
                cont.resume(returning: ModelListResponse(
                    models: models,
                    system2: json["system2"] as? String,
                    system1: json["system1"] as? String,
                    effort: json["effort"] as? String ?? "default",
                    fastEffort: json["fast_effort"] as? String ?? "default",
                    decisionsOn: json["decisions_on"] as? Bool ?? false,
                    decisionModel: json["decision_model"] as? String,
                    decisionAvailable: json["decision_available"] as? [String] ?? []
                ))
            } else {
                let err = json["error"] as? String ?? "Failed to list models"
                cont.resume(throwing: NSError(domain: "PathfinderBridge", code: 6, userInfo: [NSLocalizedDescriptionKey: err]))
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
