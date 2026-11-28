import AppKit
import SwiftUI

/// Native AppKit `NSSplitViewController` hosting a leading and optional trailing SwiftUI view.
/// Equal holding priorities let AppKit maintain the 50/50 ratio automatically on window resize
/// and sidebar toggle, while `splitViewDidResizeSubviews` persists per-thread custom ratios.
struct NativeTwoPaneSplit<Leading: View, Trailing: View>: NSViewControllerRepresentable {
    let isTrailingVisible: Bool
    @Binding var trailingRatio: Double
    let leading: Leading
    let trailing: Trailing

    init(
        isTrailingVisible: Bool,
        trailingRatio: Binding<Double>,
        @ViewBuilder leading: () -> Leading,
        @ViewBuilder trailing: () -> Trailing
    ) {
        self.isTrailingVisible = isTrailingVisible
        self._trailingRatio = trailingRatio
        self.leading = leading()
        self.trailing = trailing()
    }

    func makeNSViewController(context: Context) -> Controller {
        let controller = Controller(
            leading: leading,
            trailing: trailing,
            onRatioChange: { newRatio in
                if abs(trailingRatio - newRatio) > 0.005 {
                    trailingRatio = newRatio
                }
            }
        )
        controller.apply(isTrailingVisible: isTrailingVisible, ratio: trailingRatio)
        return controller
    }

    func updateNSViewController(_ controller: Controller, context: Context) {
        controller.update(
            leading: leading,
            trailing: trailing,
            isTrailingVisible: isTrailingVisible,
            ratio: trailingRatio
        )
    }

    @MainActor
    final class Controller: NSSplitViewController {
        private let leadingHost: NSHostingController<Leading>
        private let trailingHost: NSHostingController<Trailing>
        private let leadingItem: NSSplitViewItem
        private let trailingItem: NSSplitViewItem
        private let onRatioChange: (Double) -> Void

        private var targetRatio: Double = 0.5
        private var isApplyingProgrammaticResize = false
        private var lastTotalWidth: CGFloat = 0

        init(
            leading: Leading,
            trailing: Trailing,
            onRatioChange: @escaping (Double) -> Void
        ) {
            self.leadingHost = NSHostingController(rootView: leading)
            self.trailingHost = NSHostingController(rootView: trailing)
            self.leadingItem = NSSplitViewItem(viewController: leadingHost)
            self.trailingItem = NSSplitViewItem(viewController: trailingHost)
            self.onRatioChange = onRatioChange
            super.init(nibName: nil, bundle: nil)

            splitView.isVertical = true
            splitView.dividerStyle = .thin

            leadingItem.minimumThickness = 360
            trailingItem.minimumThickness = 300
            // Equal holding priorities: AppKit scales both panes proportionally when
            // the window resizes or the NavigationSplitView sidebar toggles.
            leadingItem.holdingPriority = .defaultLow
            trailingItem.holdingPriority = .defaultLow
            trailingItem.canCollapse = true

            addSplitViewItem(leadingItem)
            addSplitViewItem(trailingItem)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) {
            fatalError("init(coder:) has not been implemented")
        }

        func apply(isTrailingVisible: Bool, ratio: Double) {
            targetRatio = min(0.75, max(0.25, ratio))
            trailingItem.isCollapsed = !isTrailingVisible
            if isTrailingVisible {
                DispatchQueue.main.async { [weak self] in
                    self?.applyTargetRatio()
                }
            }
        }

        func update(
            leading: Leading,
            trailing: Trailing,
            isTrailingVisible: Bool,
            ratio: Double
        ) {
            leadingHost.rootView = leading
            trailingHost.rootView = trailing

            let visibilityChanged = trailingItem.isCollapsed == isTrailingVisible
            let ratioChanged = abs(targetRatio - ratio) > 0.01
            targetRatio = min(0.75, max(0.25, ratio))

            if visibilityChanged {
                isApplyingProgrammaticResize = true
                trailingItem.isCollapsed = !isTrailingVisible
                isApplyingProgrammaticResize = false
                if isTrailingVisible {
                    DispatchQueue.main.async { [weak self] in
                        self?.applyTargetRatio()
                    }
                }
            } else if ratioChanged && isTrailingVisible {
                DispatchQueue.main.async { [weak self] in
                    self?.applyTargetRatio()
                }
            }
        }

        private func applyTargetRatio() {
            guard !trailingItem.isCollapsed else { return }
            let total = splitView.bounds.width
            guard total > 660 else { return }
            let dividerPos = total * CGFloat(1.0 - targetRatio)
            isApplyingProgrammaticResize = true
            splitView.setPosition(dividerPos, ofDividerAt: 0)
            lastTotalWidth = total
            isApplyingProgrammaticResize = false
        }

        override func splitViewDidResizeSubviews(_ notification: Notification) {
            super.splitViewDidResizeSubviews(notification)
            guard !isApplyingProgrammaticResize, !trailingItem.isCollapsed else { return }
            let total = splitView.bounds.width
            guard total > 660 else { return }

            // If the outer width changed (sidebar toggled or window resized),
            // re-apply the saved ratio (default 50/50) of the new remaining width!
            if abs(total - lastTotalWidth) > 2 {
                lastTotalWidth = total
                applyTargetRatio()
                return
            }

            // Otherwise, the user dragged the native AppKit divider: persist the new ratio.
            let rightW = trailingHost.view.frame.width
            let measured = Double(rightW / total)
            if measured >= 0.20 && measured <= 0.80 {
                targetRatio = measured
                onRatioChange(measured)
            }
        }
    }
}
