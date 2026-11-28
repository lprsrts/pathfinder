import Foundation

/// Resolves Pathfinder's SQLite database path on macOS using the same
/// precedence as `app/src/paths.rs`.
public enum PathfinderPaths {
    public static let dbFilename = "harness.sqlite"
    public static let macBundleDir = "com.lprsrts.pathfinder"

    public static func resolveDatabasePath(
        env: [String: String] = ProcessInfo.processInfo.environment,
        fileManager: FileManager = .default
    ) -> URL? {
        // 1. PATHFINDER_HOME
        if let home = env["PATHFINDER_HOME"], home.hasPrefix("/") {
            let url = URL(fileURLWithPath: home).appendingPathComponent(dbFilename)
            if fileManager.fileExists(atPath: url.path) {
                return url
            }
        }

        // 2. XDG_DATA_HOME
        if let xdg = env["XDG_DATA_HOME"], xdg.hasPrefix("/") {
            for name in ["pathfinder", "harness"] {
                let url = URL(fileURLWithPath: xdg)
                    .appendingPathComponent(name)
                    .appendingPathComponent(dbFilename)
                if fileManager.fileExists(atPath: url.path) {
                    return url
                }
            }
        }

        let homeURL = fileManager.homeDirectoryForCurrentUser

        // 3. macOS native Application Support, then XDG defaults
        let candidates: [URL] = [
            homeURL
                .appendingPathComponent("Library/Application Support")
                .appendingPathComponent(macBundleDir)
                .appendingPathComponent(dbFilename),
            homeURL
                .appendingPathComponent(".local/share/pathfinder")
                .appendingPathComponent(dbFilename),
            homeURL
                .appendingPathComponent(".local/share/harness")
                .appendingPathComponent(dbFilename),
        ]

        for candidate in candidates where fileManager.fileExists(atPath: candidate.path) {
            return candidate
        }

        return candidates.first
    }
}
