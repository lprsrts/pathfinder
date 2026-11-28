import Foundation

/// Extracts clickable source citations (`FUB_Folien1.pdf p.19 l.1-13`, `src/runtime.rs:42-60`, etc.)
/// from Pathfinder messages and resolves them against the thread's workspace `cwd`.
public enum CitationParser {
    // Matches:
    // 1. `path/to/file.pdf p.19` or `file.pdf p.19 l.1-13` or `file.pdf:19`
    // 2. `path/to/file.ext:42` or `file.ext:42-60` or `file.ext l.10-20`
    private static let pattern = #"(?<!\w)([A-Za-z0-9_.\-\/]+\.(?:pdf|rs|swift|py|ts|tsx|js|jsx|md|txt|json|toml|yaml|yml|c|h|cpp|hpp|go|java|tex|typ|sh|sql))(?:\s+p\.(\d+)(?:\s+l\.(\d+)(?:-(\d+))?)?|:(\d+)(?:-(\d+))?|\s+l\.(\d+)(?:-(\d+))?)?"#

    public static func extract(from text: String, cwd: String) -> [SourceRef] {
        var seen = Set<String>()
        var out: [SourceRef] = []
        for item in matchRanges(in: text, cwd: cwd) {
            if seen.insert(item.ref.id).inserted {
                out.append(item.ref)
            }
        }
        return out
    }

    /// Returns every citation match with its exact `NSRange` in `text` so renderers can
    /// turn citations directly into clickable inline links.
    public static func matchRanges(in text: String, cwd: String) -> [(range: NSRange, ref: SourceRef)] {
        guard let regex = try? NSRegularExpression(pattern: pattern, options: []) else {
            return []
        }
        let nsText = text as NSString
        let matches = regex.matches(in: text, range: NSRange(location: 0, length: nsText.length))
        var out: [(range: NSRange, ref: SourceRef)] = []

        for m in matches {
            let fullRange = m.range(at: 0)
            let rawDisplay = nsText.substring(with: fullRange)
            let rawPath = nsText.substring(with: m.range(at: 1))

            let pStr = group(nsText, m, 2)
            let pLineStart = group(nsText, m, 3)
            let pLineEnd = group(nsText, m, 4)
            let colonStart = group(nsText, m, 5)
            let colonEnd = group(nsText, m, 6)
            let lineStart = group(nsText, m, 7)
            let lineEnd = group(nsText, m, 8)

            let isPDF = rawPath.lowercased().hasSuffix(".pdf")
            let page: Int?
            let sLine: Int?
            let eLine: Int?

            if let p = pStr.flatMap(Int.init) {
                page = p
                sLine = pLineStart.flatMap(Int.init)
                eLine = pLineEnd.flatMap(Int.init) ?? sLine
            } else if isPDF, let c = colonStart.flatMap(Int.init) {
                page = c
                sLine = nil
                eLine = nil
            } else {
                page = nil
                sLine = (colonStart ?? lineStart).flatMap(Int.init)
                eLine = (colonEnd ?? lineEnd).flatMap(Int.init) ?? sLine
            }

            // Skip bare filenames without page/line unless they actually exist on disk
            let resolved = resolveFile(rawPath: rawPath, cwd: cwd)
            if page == nil && sLine == nil && resolved == nil {
                continue
            }

            let key = "\(rawPath)#p\(page ?? 0)#l\(sLine ?? 0)-\(eLine ?? 0)"
            let ref = SourceRef(
                id: key,
                display: rawDisplay,
                rawPath: rawPath,
                fileURL: resolved,
                page: page,
                startLine: sLine,
                endLine: eLine
            )
            out.append((range: fullRange, ref: ref))
        }
        return out
    }

    public static let sourceScheme = "pathfinder-source"

    public static func linkURL(for ref: SourceRef) -> URL? {
        var comps = URLComponents()
        comps.scheme = sourceScheme
        comps.host = "open"
        var items: [URLQueryItem] = [
            URLQueryItem(name: "path", value: ref.fileURL?.path ?? ref.rawPath),
            URLQueryItem(name: "display", value: ref.display),
        ]
        if let p = ref.page { items.append(URLQueryItem(name: "page", value: String(p))) }
        if let s = ref.startLine { items.append(URLQueryItem(name: "start", value: String(s))) }
        if let e = ref.endLine { items.append(URLQueryItem(name: "end", value: String(e))) }
        comps.queryItems = items
        return comps.url
    }

    public static func sourceRef(from url: URL, cwd: String) -> SourceRef? {
        guard url.scheme == sourceScheme,
              let comps = URLComponents(url: url, resolvingAgainstBaseURL: false),
              let rawPath = comps.queryItems?.first(where: { $0.name == "path" })?.value,
              !rawPath.isEmpty
        else { return nil }
        let display = comps.queryItems?.first(where: { $0.name == "display" })?.value
            ?? URL(fileURLWithPath: rawPath).lastPathComponent
        let page = comps.queryItems?.first(where: { $0.name == "page" })?.value.flatMap(Int.init)
        let sLine = comps.queryItems?.first(where: { $0.name == "start" })?.value.flatMap(Int.init)
        let eLine = comps.queryItems?.first(where: { $0.name == "end" })?.value.flatMap(Int.init)
        let resolved: URL? = if FileManager.default.fileExists(atPath: rawPath) {
            URL(fileURLWithPath: rawPath)
        } else {
            resolveFile(rawPath: rawPath, cwd: cwd)
        }
        return SourceRef(
            id: "\(rawPath)#p\(page ?? 0)#l\(sLine ?? 0)-\(eLine ?? 0)",
            display: display,
            rawPath: rawPath,
            fileURL: resolved,
            page: page,
            startLine: sLine,
            endLine: eLine
        )
    }

    public static func resolveFile(rawPath: String, cwd: String) -> URL? {
        let fm = FileManager.default
        if rawPath.hasPrefix("/") {
            let u = URL(fileURLWithPath: rawPath)
            return fm.fileExists(atPath: u.path) ? u : nil
        }
        let base = URL(fileURLWithPath: cwd)
        let direct = base.appendingPathComponent(rawPath)
        if fm.fileExists(atPath: direct.path) {
            return direct
        }
        // Shallow search inside cwd (e.g. `FUB_Folien1.pdf` in a subfolder)
        let targetName = URL(fileURLWithPath: rawPath).lastPathComponent
        if let enumerator = fm.enumerator(
            at: base,
            includingPropertiesForKeys: [.isRegularFileKey],
            options: [.skipsHiddenFiles, .skipsPackageDescendants]
        ) {
            var checked = 0
            for case let fileURL as URL in enumerator {
                checked += 1
                if checked > 400 { break }
                if fileURL.lastPathComponent == targetName {
                    return fileURL
                }
            }
        }
        return nil
    }

    private static func group(_ s: NSString, _ match: NSTextCheckingResult, _ idx: Int) -> String? {
        let r = match.range(at: idx)
        guard r.location != NSNotFound else { return nil }
        return s.substring(with: r)
    }
}
