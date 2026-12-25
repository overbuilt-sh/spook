import AppKit
let a = CommandLine.arguments
func windows(_ pid: Int) -> [[String: Any]] {
    let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as! [[String: Any]]
    return all.filter { $0["kCGWindowOwnerPID"] as? Int == pid && $0["kCGWindowLayer"] as? Int == 0 }
}
func post(_ e: CGEvent?) { e!.post(tap: .cghidEventTap); usleep(60000) }
switch a[1] {
case "trusted": print(AXIsProcessTrusted(), CGPreflightPostEventAccess())
case "list":
    for w in windows(Int(a[2])!) {
        let b = w["kCGWindowBounds"] as! [String: Any]
        print(w["kCGWindowNumber"]!, b["X"]!, b["Y"]!, b["Width"]!, b["Height"]!)
    }
case "size":
    var all: AnyObject?
    let e = AXUIElementCopyAttributeValue(AXUIElementCreateApplication(pid_t(a[2])!), kAXWindowsAttribute as CFString, &all)
    guard e == .success, let w = (all as? [AXUIElement])?.first else { print("no windows", e.rawValue); exit(1) }
    var size = CGSize(width: Double(a[3])!, height: Double(a[4])!)
    let r = AXUIElementSetAttributeValue(w, kAXSizeAttribute as CFString, AXValueCreate(.cgSize, &size)!)
    print("size", r.rawValue)
case "place":
    var all: AnyObject?
    AXUIElementCopyAttributeValue(AXUIElementCreateApplication(pid_t(a[2])!), kAXWindowsAttribute as CFString, &all)
    guard let w = (all as? [AXUIElement])?.first else { print("no windows"); exit(1) }
    var at = CGPoint(x: Double(a[3])!, y: Double(a[4])!)
    print("place", AXUIElementSetAttributeValue(w, kAXPositionAttribute as CFString, AXValueCreate(.cgPoint, &at)!).rawValue)
case "choose":
    // An entry of the menu bar by its name, as keys only reach the application in front.
    func get(_ e: AXUIElement, _ name: String) -> AnyObject? { var v: AnyObject?; AXUIElementCopyAttributeValue(e, name as CFString, &v); return v }
    guard let bar = get(AXUIElementCreateApplication(pid_t(a[2])!), kAXMenuBarAttribute) else { print("no menu bar"); exit(1) }
    for title in get(bar as! AXUIElement, kAXChildrenAttribute) as! [AXUIElement] {
        for menu in get(title, kAXChildrenAttribute) as? [AXUIElement] ?? [] {
            for entry in get(menu, kAXChildrenAttribute) as? [AXUIElement] ?? [] where get(entry, kAXTitleAttribute) as? String == a[3] {
                print("chosen", AXUIElementPerformAction(entry, kAXPressAction as CFString).rawValue); exit(0)
            }
        }
    }
    print("no such entry"); exit(1)
case "hide", "unhide":
    let app = NSRunningApplication(processIdentifier: pid_t(a[2])!)!
    print(a[1], a[1] == "hide" ? app.hide() : app.unhide()); if a[1] == "unhide" { app.activate() }
case "front": print("front", NSRunningApplication(processIdentifier: pid_t(a[2])!)!.activate())
case "move": post(CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: CGPoint(x: Double(a[2])!, y: Double(a[3])!), mouseButton: .left))
case "right":
    let p = CGPoint(x: Double(a[2])!, y: Double(a[3])!)
    post(CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: p, mouseButton: .left))
    post(CGEvent(mouseEventSource: nil, mouseType: .rightMouseDown, mouseCursorPosition: p, mouseButton: .right))
    post(CGEvent(mouseEventSource: nil, mouseType: .rightMouseUp, mouseCursorPosition: p, mouseButton: .right))
case "key":
    for down in [true, false] {
        let e = CGEvent(keyboardEventSource: nil, virtualKey: CGKeyCode(a[2])!, keyDown: down)!
        e.flags = a.count > 3 ? .maskCommand : []; post(e)
    }
case "modes", "retina", "plain":
    let options = [kCGDisplayShowDuplicateLowResolutionModes: true] as CFDictionary
    let all = CGDisplayCopyAllDisplayModes(CGMainDisplayID(), options) as! [CGDisplayMode]
    if a[1] == "modes" { print(all.map { "\($0.width)x\($0.height)/\($0.pixelWidth)" }.joined(separator: " ")); break }
    let twice = a[1] == "retina"
    let fit = all.filter { ($0.pixelWidth == 2 * $0.width) == twice && $0.width >= 960 }.max { $0.width < $1.width }
    guard let fit else { print("none"); exit(1) }
    var c: CGDisplayConfigRef?; CGBeginDisplayConfiguration(&c); CGConfigureDisplayWithDisplayMode(c, CGMainDisplayID(), fit, nil)
    print(a[1], CGCompleteDisplayConfiguration(c, .permanently).rawValue, fit.width, fit.height, fit.pixelWidth)
default: exit(2)
}
