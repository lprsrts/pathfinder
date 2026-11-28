import Foundation

/// Lightweight, zero-dependency LaTeX math parser producing a structured AST for
/// native SwiftUI display equations and inline serif-italic `AttributedString` runs.
public indirect enum MathNode: Equatable, Sendable {
    case variable(String)
    case number(String)
    case text(String)
    case operatorSymbol(String)
    case fraction(num: [MathNode], den: [MathNode])
    case script(base: MathNode, sub: [MathNode]?, sup: [MathNode]?)
    case sqrt(body: [MathNode])
    case largeOp(symbol: String, sub: [MathNode]?, sup: [MathNode]?)
    case accent(mark: String, body: [MathNode])
    case group([MathNode])
}

/// Flattened styled span for rendering inline LaTeX math inside SwiftUI `Text(AttributedString)`.
public struct InlineMathRun: Equatable, Sendable {
    public enum Role: Equatable, Sendable {
        case variable
        case roman
        case sub
        case sup
    }

    public let text: String
    public let role: Role

    public init(text: String, role: Role) {
        self.text = text
        self.role = role
    }
}

public enum LatexMath {
    private static let symbols: [String: String] = [
        // Lowercase Greek
        "alpha": "α", "beta": "β", "gamma": "γ", "delta": "δ", "epsilon": "ϵ",
        "varepsilon": "ε", "zeta": "ζ", "eta": "η", "theta": "θ", "vartheta": "ϑ",
        "iota": "ι", "kappa": "κ", "lambda": "λ", "mu": "μ", "nu": "ν",
        "xi": "ξ", "pi": "π", "varpi": "ϖ", "rho": "ρ", "varrho": "ϱ",
        "sigma": "σ", "varsigma": "ς", "tau": "τ", "upsilon": "υ", "phi": "ϕ",
        "varphi": "φ", "chi": "χ", "psi": "ψ", "omega": "ω",
        // Uppercase Greek
        "Gamma": "Γ", "Delta": "Δ", "Theta": "Θ", "Lambda": "Λ", "Xi": "Ξ",
        "Pi": "Π", "Sigma": "Σ", "Upsilon": "Υ", "Phi": "Φ", "Psi": "Ψ", "Omega": "Ω",
        // Physics & math symbols
        "hbar": "ℏ", "ell": "ℓ", "partial": "∂", "nabla": "∇", "infty": "∞",
        "aleph": "ℵ", "Re": "ℜ", "Im": "ℑ", "wp": "℘",
        "cdot": "·", "cdots": "⋯", "ldots": "…", "dots": "…", "times": "×",
        "div": "÷", "pm": "±", "mp": "∓", "ast": "∗", "star": "⋆",
        "circ": "∘", "bullet": "•", "oplus": "⊕", "otimes": "⊗", "dagger": "†",
        "leq": "≤", "le": "≤", "geq": "≥", "ge": "≥", "neq": "≠", "ne": "≠",
        "approx": "≈", "equiv": "≡", "sim": "∼", "simeq": "≃", "cong": "≅",
        "propto": "∝", "ll": "≪", "gg": "≫", "perp": "⊥", "parallel": "∥",
        "to": "→", "rightarrow": "→", "leftarrow": "←", "leftrightarrow": "↔",
        "Rightarrow": "⇒", "Leftarrow": "⇐", "Leftrightarrow": "⇔", "iff": "⇔",
        "mapsto": "↦", "implies": "⇒",
        "in": "∈", "notin": "∉", "ni": "∋", "subset": "⊂", "subseteq": "⊆",
        "supset": "⊃", "supseteq": "⊇", "cup": "∪", "cap": "∩", "emptyset": "∅",
        "varnothing": "∅", "forall": "∀", "exists": "∃", "neg": "¬", "land": "∧",
        "lor": "∨", "angle": "∠", "triangle": "△", "degree": "°",
        "langle": "⟨", "rangle": "⟩", "lfloor": "⌊", "rfloor": "⌋", "lceil": "⌈", "rceil": "⌉",
        "quad": "  ", "qquad": "    ", ",": " ", ";": " ", ":": " ", "!": "",
        " ": " ", "{": "{", "}": "}", "%": "%", "&": "&", "#": "#", "_": "_", "$": "$",
    ]

    private static let largeOperators: [String: String] = [
        "sum": "∑",
        "prod": "∏",
        "int": "∫",
        "iint": "∬",
        "iiint": "∭",
        "oint": "∮",
        "bigcup": "⋃",
        "bigcap": "⋂",
        "lim": "lim",
    ]

    private static let romanFunctions: Set<String> = [
        "sin", "cos", "tan", "cot", "sec", "csc", "arcsin", "arccos", "arctan",
        "sinh", "cosh", "tanh", "exp", "ln", "log", "det", "dim", "ker", "deg",
        "max", "min", "sup", "inf", "arg", "gcd", "Pr", "Tr",
    ]

    private static let accents: [String: String] = [
        "vec": "→",
        "hat": "^",
        "bar": "¯",
        "overline": "¯",
        "tilde": "~",
        "dot": "˙",
        "ddot": "¨",
    ]

    /// Parses a LaTeX expression into structured `MathNode`s.
    public static func parseNodes(_ latex: String) -> [MathNode] {
        var parser = Parser(latex)
        return parser.parseSequence(until: nil)
    }

    /// Flattens a LaTeX expression into inline styled runs (variables, roman ops, subscripts, superscripts).
    public static func inlineRuns(_ latex: String) -> [InlineMathRun] {
        let nodes = parseNodes(latex)
        var out: [InlineMathRun] = []
        flatten(nodes, roleOverride: nil, into: &out)
        return out
    }

    private static func flatten(_ nodes: [MathNode], roleOverride: InlineMathRun.Role?, into out: inout [InlineMathRun]) {
        for node in nodes {
            switch node {
            case .variable(let s):
                append(s, role: roleOverride ?? .variable, to: &out)
            case .number(let s):
                append(s, role: roleOverride ?? .roman, to: &out)
            case .text(let s):
                append(s, role: roleOverride ?? .roman, to: &out)
            case .operatorSymbol(let s):
                let spaced = needsSpaces(s) && roleOverride == nil ? " \(s) " : s
                append(spaced, role: roleOverride ?? .roman, to: &out)
            case .group(let inner):
                flatten(inner, roleOverride: roleOverride, into: &out)
            case .fraction(let num, let den):
                let wrapNum = num.count > 1
                let wrapDen = den.count > 1
                if wrapNum { append("(", role: roleOverride ?? .roman, to: &out) }
                flatten(num, roleOverride: roleOverride, into: &out)
                if wrapNum { append(")", role: roleOverride ?? .roman, to: &out) }
                append("/", role: roleOverride ?? .roman, to: &out)
                if wrapDen { append("(", role: roleOverride ?? .roman, to: &out) }
                flatten(den, roleOverride: roleOverride, into: &out)
                if wrapDen { append(")", role: roleOverride ?? .roman, to: &out) }
            case .script(let base, let sub, let sup):
                flatten([base], roleOverride: roleOverride, into: &out)
                if let sub { flatten(sub, roleOverride: .sub, into: &out) }
                if let sup { flatten(sup, roleOverride: .sup, into: &out) }
            case .sqrt(let body):
                append("√(", role: roleOverride ?? .roman, to: &out)
                flatten(body, roleOverride: roleOverride, into: &out)
                append(")", role: roleOverride ?? .roman, to: &out)
            case .largeOp(let sym, let sub, let sup):
                append(sym, role: roleOverride ?? .roman, to: &out)
                if let sub { flatten(sub, roleOverride: .sub, into: &out) }
                if let sup { flatten(sup, roleOverride: .sup, into: &out) }
                append(" ", role: roleOverride ?? .roman, to: &out)
            case .accent(let mark, let body):
                flatten(body, roleOverride: roleOverride, into: &out)
                if mark == "→" {
                    append("\u{20D7}", role: roleOverride ?? .variable, to: &out)
                } else if mark == "^" {
                    append("\u{0302}", role: roleOverride ?? .variable, to: &out)
                } else if mark == "¯" {
                    append("\u{0304}", role: roleOverride ?? .variable, to: &out)
                } else if mark == "~" {
                    append("\u{0303}", role: roleOverride ?? .variable, to: &out)
                } else if mark == "˙" {
                    append("\u{0307}", role: roleOverride ?? .variable, to: &out)
                } else if mark == "¨" {
                    append("\u{0308}", role: roleOverride ?? .variable, to: &out)
                }
            }
        }
    }

    private static func append(_ text: String, role: InlineMathRun.Role, to out: inout [InlineMathRun]) {
        guard !text.isEmpty else { return }
        if let last = out.last, last.role == role {
            out[out.count - 1] = InlineMathRun(text: last.text + text, role: role)
        } else {
            out.append(InlineMathRun(text: text, role: role))
        }
    }

    private static func needsSpaces(_ op: String) -> Bool {
        ["=", "+", "−", "±", "∓", "≤", "≥", "≠", "≈", "≡", "∝", "→", "←", "↔", "⇒", "⇔", "∈", "∉", "⊂", "⊆", "×"].contains(op)
    }

    // MARK: - Recursive Descent Parser

    private struct Parser {
        private let chars: [Character]
        private var idx: Int = 0

        init(_ input: String) {
            self.chars = Array(input)
        }

        mutating func parseSequence(until stop: Character?) -> [MathNode] {
            var nodes: [MathNode] = []
            while idx < chars.count {
                skipWhitespace()
                guard idx < chars.count else { break }
                let c = chars[idx]
                if let stop, c == stop {
                    idx += 1
                    break
                }
                if let atom = parseAtom() {
                    let attached = attachScripts(to: atom)
                    nodes.append(attached)
                }
            }
            return nodes
        }

        private mutating func skipWhitespace() {
            while idx < chars.count, chars[idx].isWhitespace {
                idx += 1
            }
        }

        private mutating func parseAtom() -> MathNode? {
            skipWhitespace()
            guard idx < chars.count else { return nil }
            let c = chars[idx]

            if c == "{" {
                idx += 1
                let inner = parseSequence(until: "}")
                return .group(inner)
            }

            if c == "\\" {
                return parseCommand()
            }

            if c.isNumber || c == "." {
                var num = ""
                while idx < chars.count, chars[idx].isNumber || chars[idx] == "." {
                    num.append(chars[idx])
                    idx += 1
                }
                return .number(num)
            }

            if c.isLetter {
                idx += 1
                return .variable(String(c))
            }

            idx += 1
            if c == "-" {
                return .operatorSymbol("−")
            }
            if "=+,;()[]|/<>:!".contains(c) {
                return .operatorSymbol(String(c))
            }
            return .text(String(c))
        }

        private mutating func parseCommand() -> MathNode? {
            idx += 1 // consume '\'
            guard idx < chars.count else { return nil }

            // Single-character command like \, \; \{ \} \\
            if !chars[idx].isLetter {
                let sym = String(chars[idx])
                idx += 1
                if sym == "\\" { return .text(" ") }
                if let mapped = LatexMath.symbols[sym] {
                    return mapped.isEmpty ? nil : .text(mapped)
                }
                return .text(sym)
            }

            var name = ""
            while idx < chars.count, chars[idx].isLetter {
                name.append(chars[idx])
                idx += 1
            }

            // Sizing modifiers \left, \right, \big, etc. — ignore prefix, keep delimiter
            if ["left", "right", "big", "Big", "bigg", "Bigg", "displaystyle", "textstyle"].contains(name) {
                skipWhitespace()
                if name == "left" || name == "right", idx < chars.count, chars[idx] == "." {
                    idx += 1 // invisible delimiter `\left.` / `\right.`
                }
                return nil
            }

            if name == "frac" || name == "dfrac" || name == "tfrac" {
                let num = parseArgNodes()
                let den = parseArgNodes()
                return .fraction(num: num, den: den)
            }

            if name == "sqrt" {
                skipWhitespace()
                // Skip optional [n] root index
                if idx < chars.count, chars[idx] == "[" {
                    while idx < chars.count, chars[idx] != "]" { idx += 1 }
                    if idx < chars.count { idx += 1 }
                }
                let body = parseArgNodes()
                return .sqrt(body: body)
            }

            if ["text", "mathrm", "textrm", "operatorname", "mathbf", "boldsymbol", "mathcal", "mathbb"].contains(name) {
                let raw = parseRawGroup()
                return .text(raw)
            }

            if let mark = LatexMath.accents[name] {
                let body = parseArgNodes()
                return .accent(mark: mark, body: body)
            }

            if let opSym = LatexMath.largeOperators[name] {
                var sub: [MathNode]?
                var sup: [MathNode]?
                parseScripts(sub: &sub, sup: &sup)
                return .largeOp(symbol: opSym, sub: sub, sup: sup)
            }

            if LatexMath.romanFunctions.contains(name) {
                return .text(name)
            }

            if let sym = LatexMath.symbols[name] {
                return .operatorSymbol(sym)
            }

            return .text(name)
        }

        private mutating func attachScripts(to base: MathNode) -> MathNode {
            var sub: [MathNode]?
            var sup: [MathNode]?
            parseScripts(sub: &sub, sup: &sup)
            if sub != nil || sup != nil {
                return .script(base: base, sub: sub, sup: sup)
            }
            return base
        }

        private mutating func parseScripts(sub: inout [MathNode]?, sup: inout [MathNode]?) {
            while true {
                skipWhitespace()
                guard idx < chars.count else { break }
                if chars[idx] == "_" {
                    idx += 1
                    sub = parseArgNodes()
                } else if chars[idx] == "^" {
                    idx += 1
                    sup = parseArgNodes()
                } else {
                    break
                }
            }
        }

        private mutating func parseArgNodes() -> [MathNode] {
            skipWhitespace()
            guard idx < chars.count else { return [] }
            if chars[idx] == "{" {
                idx += 1
                return parseSequence(until: "}")
            }
            if let atom = parseAtom() {
                return [atom]
            }
            return []
        }

        private mutating func parseRawGroup() -> String {
            skipWhitespace()
            guard idx < chars.count else { return "" }
            if chars[idx] == "{" {
                idx += 1
                var depth = 1
                var out = ""
                while idx < chars.count, depth > 0 {
                    let c = chars[idx]
                    idx += 1
                    if c == "{" {
                        depth += 1
                        out.append(c)
                    } else if c == "}" {
                        depth -= 1
                        if depth > 0 { out.append(c) }
                    } else {
                        out.append(c)
                    }
                }
                return out
            }
            let c = chars[idx]
            idx += 1
            return String(c)
        }
    }
}
