import AppKit
import PathfinderCore
import SwiftUI

enum Theme {
    static let topBarHeight: CGFloat = 38

    static let hairline = Color.primary.opacity(0.08)

    static func mainBackground(scheme: ColorScheme) -> Color {
        scheme == .dark
            ? Color(red: 0x14 / 255.0, green: 0x14 / 255.0, blue: 0x14 / 255.0)
            : Color(white: 1.0)
    }

    static func paneBackground(scheme: ColorScheme) -> Color {
        scheme == .dark
            ? Color(red: 0x18 / 255.0, green: 0x18 / 255.0, blue: 0x18 / 255.0)
            : Color(red: 0xF7 / 255.0, green: 0xF7 / 255.0, blue: 0xF8 / 255.0)
    }

    static func cardSurface(scheme: ColorScheme) -> Color {
        scheme == .dark
            ? Color(red: 0x1F / 255.0, green: 0x1F / 255.0, blue: 0x1F / 255.0)
            : Color(white: 1.0)
    }

    static func elevatedSurface(scheme: ColorScheme) -> Color {
        scheme == .dark
            ? Color(red: 0x26 / 255.0, green: 0x26 / 255.0, blue: 0x26 / 255.0)
            : Color(red: 0xF1 / 255.0, green: 0xF1 / 255.0, blue: 0xF3 / 255.0)
    }

    static func activeRowBackground(scheme: ColorScheme) -> Color {
        scheme == .dark
            ? Color.white.opacity(0.09)
            : Color.black.opacity(0.07)
    }

    static func hoverRowBackground(scheme: ColorScheme) -> Color {
        scheme == .dark
            ? Color.white.opacity(0.05)
            : Color.black.opacity(0.04)
    }

    static func nsMainBackground(scheme: ColorScheme) -> NSColor {
        scheme == .dark
            ? NSColor(srgbRed: 0x14 / 255.0, green: 0x14 / 255.0, blue: 0x14 / 255.0, alpha: 1.0)
            : NSColor(srgbRed: 1.0, green: 1.0, blue: 1.0, alpha: 1.0)
    }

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
                ? Color(red: 0x1F / 255.0, green: 0x1F / 255.0, blue: 0x1F / 255.0)
                : Color(white: 0.97)
        }
        return scheme == .dark
            ? base.opacity(0.18)
            : base.opacity(0.10)
    }

    static func canvasBackground(scheme: ColorScheme) -> Color {
        scheme == .dark
            ? Color(red: 0x14 / 255.0, green: 0x14 / 255.0, blue: 0x14 / 255.0)
            : Color(red: 0xF7 / 255.0, green: 0xF7 / 255.0, blue: 0xF8 / 255.0)
    }

    static func gridDotColor(scheme: ColorScheme) -> Color {
        scheme == .dark
            ? Color.white.opacity(0.07)
            : Color.black.opacity(0.07)
    }
}
