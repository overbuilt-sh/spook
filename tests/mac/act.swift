// Real keys, clicks and turns of the wheel, and what windows a process has.
import CoreGraphics
import Foundation

let args = CommandLine.arguments
let source = CGEventSource(stateID: .hidSystemState)
func rest(_ ms: UInt32) { usleep(ms * 1000) }
func flags(_ text: String) -> CGEventFlags {
    var all: CGEventFlags = []
    if text.contains("c") { all.insert(.maskCommand) }
    if text.contains("s") { all.insert(.maskShift) }
    if text.contains("o") { all.insert(.maskAlternate) }
    if text.contains("t") { all.insert(.maskControl) }
    return all
}
func key(_ code: UInt16, _ held: CGEventFlags) {
    for down in [true, false] {
        let event = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down)!
        event.flags = held
        event.post(tap: .cghidEventTap)
        rest(25)
    }
}
switch args[1] {
case "key":
    key(UInt16(args[2])!, flags(args.count > 3 ? args[3] : ""))
case "click", "move", "wheel":
    let point = CGPoint(x: Double(args[2])!, y: Double(args[3])!)
    CGEvent(mouseEventSource: source, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: .left)!
        .post(tap: .cghidEventTap)
    rest(150)
    if args[1] == "click" {
        for type in [CGEventType.leftMouseDown, .leftMouseUp] {
            let event = CGEvent(
                mouseEventSource: source, mouseType: type, mouseCursorPosition: point, mouseButton: .left)!
            event.setIntegerValueField(.mouseEventClickState, value: 1)
            event.post(tap: .cghidEventTap)
            rest(60)
        }
    } else if args[1] == "wheel" {
        for _ in 0..<(args.count > 4 ? Int(args[4])! : 10) {
            CGEvent(
                scrollWheelEvent2Source: source, units: .pixel, wheelCount: 1, wheel1: -40, wheel2: 0, wheel3: 0)!
                .post(tap: .cghidEventTap)
            rest(16)
        }
    }
case "windows":
    let pid = Int(args[2])!
    let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as! [[String: Any]]
    for window in all where window[kCGWindowOwnerPID as String] as? Int == pid {
        let bounds = window[kCGWindowBounds as String] as! [String: Double]
        let layer = window[kCGWindowLayer as String] as? Int ?? 0
        let title = window[kCGWindowName as String] as? String ?? ""
        let id = window[kCGWindowNumber as String] as? Int ?? 0
        print([String(id), String(layer), String(bounds["X"]!), String(bounds["Y"]!), String(bounds["Width"]!),
            String(bounds["Height"]!), title].joined(separator: "\t"))
    }
default: exit(2)
}
