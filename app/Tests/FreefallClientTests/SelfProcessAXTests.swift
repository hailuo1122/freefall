import AppKit
import Foundation
import Testing
@testable import FreefallClient

/// #2488: acting on Freefall's own settings in Background mode crashed the
/// app. AXPress on our menu-bar item dispatched `togglePopover` on the
/// `freefall.exec` queue, where `popover.performClose` tripped
/// `BSServiceMainRunLoopQueue assertBarrierOnQueue`; an AX value write hit a
/// dispatch queue assertion. The executor must not drive our own pid from the
/// background queue — the key/pixel path (whose AppDelegate entry points hop
/// to the main thread) takes over instead.
@Suite struct SelfProcessAXTests {
    private var executor: Executor { Executor(mode: .background, poster: RecordingPoster()) }
    private var ownApp: AXNode { AXNode.application(pid: ProcessInfo.processInfo.processIdentifier) }

    @Test func ownMenuBarItemIsNotAXPressed() {
        let out = executor.axClick(ownApp, planned: [], cursor: .zero)
        #expect(out == nil)
    }

    @Test func ownFocusedFieldIsNotAXWritten() {
        let out = executor.axType("change a setting", app: ownApp, planned: [])
        #expect(out == nil)
    }
}
