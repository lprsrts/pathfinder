import AppKit
import PathfinderCore
import SwiftUI

/// Native macOS semantic colors — no hardcoded hex overrides so Liquid Glass,
/// vibrancy, and Light/Dark/High-Contrast appearances work automatically.
enum Theme {
    static let hairline = Color(nsColor: .separatorColor)

    static func mainBackground(scheme: ColorScheme) -> Color {
        Color(nsColor: .textBackgroundColor)
    }

    static func paneBackground(scheme: ColorScheme) -> Color {
        Color(nsColor: .windowBackgroundColor)
    }

    static func cardSurface(scheme: ColorScheme) -> Color {
        Color(nsColor: .controlBackgroundColor)
    }

    static func elevatedSurface(scheme: ColorScheme) -> Color {
        Color(nsColor: .controlBackgroundColor)
    }

    static func nsMainBackground(scheme: ColorScheme) -> NSColor {
        NSColor.textBackgroundColor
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
        case .unknown: Color.secondary.opacity(0.6)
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
        Color.primary.opacity(scheme == .dark ? 0.08 : 0.07)
    }
}
