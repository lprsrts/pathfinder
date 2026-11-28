import AppKit
import PathfinderCore
import SwiftUI

/// Pure Apple semantic colors — no hardcoded hex overrides so Liquid Glass,
/// vibrancy, and Light/Dark/High-Contrast appearances work automatically.
enum Theme {
    static func cardSurface(scheme: ColorScheme) -> Color {
        Color(nsColor: .controlBackgroundColor)
    }

    static func accentColor(for state: VisualState) -> Color {
        switch state {
        case .solid: Color.green
        case .shown: Color.teal
        case .prior: Color.indigo
        case .shaky: Color.orange
        case .misconception: Color.red
        case .claimed: Color.secondary
        case .delegated: Color.purple
        case .unknown: Color(nsColor: .tertiaryLabelColor)
        }
    }

    static func fillColor(for state: VisualState, scheme: ColorScheme) -> Color {
        if state == .unknown {
            return Color(nsColor: .controlBackgroundColor)
        }
        return accentColor(for: state).opacity(scheme == .dark ? 0.16 : 0.10)
    }

    static func canvasBackground(scheme: ColorScheme) -> Color {
        Color(nsColor: .underPageBackgroundColor)
    }

    static func gridDotColor(scheme: ColorScheme) -> Color {
        Color(nsColor: .quaternaryLabelColor)
    }
}
