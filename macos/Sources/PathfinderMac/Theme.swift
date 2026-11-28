import PathfinderCore
import SwiftUI

enum Theme {
    static func accentColor(for state: VisualState) -> Color {
        switch state {
        case .solid: Color(red: 0.13, green: 0.68, blue: 0.43)
        case .shown: Color(red: 0.11, green: 0.58, blue: 0.68)
        case .prior: Color(red: 0.36, green: 0.42, blue: 0.88)
        case .shaky: Color(red: 0.86, green: 0.56, blue: 0.12)
        case .misconception: Color(red: 0.85, green: 0.24, blue: 0.28)
        case .claimed: Color(red: 0.45, green: 0.52, blue: 0.62)
        case .delegated: Color(red: 0.55, green: 0.44, blue: 0.72)
        case .unknown: Color.secondary.opacity(0.65)
        }
    }

    static func fillColor(for state: VisualState, scheme: ColorScheme) -> Color {
        let base = accentColor(for: state)
        if state == .unknown {
            return scheme == .dark
                ? Color(white: 0.16)
                : Color(white: 0.97)
        }
        return scheme == .dark
            ? base.opacity(0.18)
            : base.opacity(0.10)
    }

    static func cardSurface(scheme: ColorScheme) -> Color {
        scheme == .dark
            ? Color(white: 0.14)
            : Color(white: 1.0)
    }

    static func canvasBackground(scheme: ColorScheme) -> Color {
        scheme == .dark
            ? Color(red: 0.08, green: 0.09, blue: 0.11)
            : Color(red: 0.96, green: 0.965, blue: 0.975)
    }

    static func gridDotColor(scheme: ColorScheme) -> Color {
        scheme == .dark
            ? Color.white.opacity(0.08)
            : Color.black.opacity(0.08)
    }
}
