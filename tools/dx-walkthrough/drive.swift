// drive: send keys, text and clicks to one app by bundle id, and capture its window, for
// manual DX walkthroughs (tools/dx-walkthrough/README.md). Generalizes
// tools/zed-e2e/zedctl.swift from Zed to any app. AppKit and CoreGraphics only.
//
// Build (from the repository root): swiftc -O tools/dx-walkthrough/drive.swift -o target/dx-drive
//
// Usage:
//   dx-drive [--app <bundle-id>] activate | key <combo> | type <text> | text <text>
//            | click <x> <y> [mods] | drag <x1> <y1> <x2> <y2> [mods] | scroll <x> <y> <lines>
//            | resize <width> <height> | shot <out.png> | wid | running
// The target app is --app, else $DX_APP, else dev.zed.Zed (Zed). VS Code is com.microsoft.VSCode.
// key, type, text, click, drag, scroll and resize activate the app first. wid, shot and
// running send no input. type pastes through the clipboard (a terminal sees a bracketed
// paste); text sends one unicode key event per character (a terminal sees typed keys).
// click, drag and scroll take points relative to the app's frontmost window's top-left
// corner; mods is modifiers joined by '+', e.g. shift. scroll lines > 0 scrolls up.
// resize sets the focused window's size in points (needs Accessibility).
// With $DX_PID set, the app is that process (one of several instances of the bundle id).
// With $DX_WID set (a window id from `wid`), every event first checks that this window is
// still the app's front window and the app is frontmost, and stops otherwise.
// combo: modifiers joined by '+', e.g. cmd+shift+p, f5, shift+f11, escape, enter.
// Exit status: 0 on success, 1 on a runtime failure (app not running, no window), 2 on usage.
import AppKit
import CoreGraphics
import ApplicationServices

let keyCodes: [String: CGKeyCode] = [
  "a":0,"s":1,"d":2,"f":3,"h":4,"g":5,"z":6,"x":7,"c":8,"v":9,"b":11,"q":12,"w":13,"e":14,"r":15,
  "y":16,"t":17,"1":18,"2":19,"3":20,"4":21,"6":22,"5":23,"=":24,"9":25,"7":26,"-":27,"8":28,"0":29,
  "]":30,"o":31,"u":32,"[":33,"i":34,"p":35,"enter":36,"return":36,"l":37,"j":38,"'":39,"k":40,";":41,
  "\\":42,",":43,"/":44,"n":45,"m":46,".":47,"tab":48,"space":49,"`":50,"delete":51,"backspace":51,
  "escape":53,"esc":53,
  "f1":122,"f2":120,"f3":99,"f4":118,"f5":96,"f6":97,"f7":98,"f8":100,"f9":101,"f10":109,"f11":103,"f12":111,
  "left":123,"right":124,"down":125,"up":126,"home":115,"end":119,"pageup":116,"pagedown":121,
]

func fail(_ message: String, code: Int32 = 1) -> Never {
  FileHandle.standardError.write(("dx-drive: " + message + "\n").data(using: .utf8)!)
  exit(code)
}

let usage = "usage: dx-drive [--app <bundle-id>] activate | key <combo> | type <text> | text <text> | click <x> <y> [mods] | drag <x1> <y1> <x2> <y2> [mods] | scroll <x> <y> <lines> | resize <w> <h> | shot <png> | wid | running"

// Parse --app before the command; the rest are the command's arguments.
var rest = Array(CommandLine.arguments.dropFirst())
var bundleID = ProcessInfo.processInfo.environment["DX_APP"].flatMap { $0.isEmpty ? nil : $0 } ?? "dev.zed.Zed"
if rest.first == "--app" {
  guard rest.count >= 2 else { fail(usage, code: 2) }
  bundleID = rest[1]
  rest.removeFirst(2)
}
guard let cmd = rest.first else { fail(usage, code: 2) }
let args = Array(rest.dropFirst())

func targetApp() -> NSRunningApplication? {
  // $DX_PID picks one instance when several run (e.g. `open -na Ghostty` beside the owner's).
  if let raw = ProcessInfo.processInfo.environment["DX_PID"], let pid = pid_t(raw) {
    return NSRunningApplication(processIdentifier: pid)
  }
  return NSWorkspace.shared.runningApplications.first { $0.bundleIdentifier == bundleID }
}

func activate() {
  // Never launches the app: a walkthrough opens it on purpose, with the right project.
  guard let app = targetApp() else { fail("\(bundleID) is not running") }
  if NSWorkspace.shared.frontmostApplication?.bundleIdentifier == bundleID { return }
  app.activate(options: [.activateAllWindows])
  usleep(400_000)
  // A background process may not be allowed to take focus; `open -b` asks LaunchServices,
  // which may. Input must never go to whatever else is in front.
  if NSWorkspace.shared.frontmostApplication?.bundleIdentifier != bundleID {
    let p = Process(); p.executableURL = URL(fileURLWithPath: "/usr/bin/open")
    p.arguments = ["-b", bundleID]
    try? p.run(); p.waitUntilExit()
    for _ in 0..<20 where NSWorkspace.shared.frontmostApplication?.bundleIdentifier != bundleID { usleep(100_000) }
  }
  guard NSWorkspace.shared.frontmostApplication?.bundleIdentifier == bundleID else {
    fail("\(bundleID) did not come to the front; no input sent")
  }
  checkTarget()
}

/// Refuse input unless `bundleID` is frontmost and, when `$DX_WID` names a window, that
/// window is still on screen and is the app's front window. Checked before every event:
/// focus can move mid-sequence, and a closed target window sends typed text to whatever
/// app is behind it.
func checkTarget() {
  guard NSWorkspace.shared.frontmostApplication?.bundleIdentifier == bundleID else {
    fail("\(bundleID) is no longer in front; input stopped")
  }
  guard let wanted = ProcessInfo.processInfo.environment["DX_WID"].flatMap({ CGWindowID($0) }) else { return }
  guard let front = mainWindow()?[kCGWindowNumber as String] as? CGWindowID, front == wanted else {
    fail("window \(wanted) of \(bundleID) is gone or not in front; input stopped")
  }
}

func post(_ code: CGKeyCode, _ flags: CGEventFlags) {
  checkTarget()
  let src = CGEventSource(stateID: .hidSystemState)
  guard let down = CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: true),
        let up = CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: false)
  else { fail("cannot create key event (Accessibility permission?)") }
  down.flags = flags; up.flags = flags
  down.post(tap: .cghidEventTap); usleep(20_000); up.post(tap: .cghidEventTap); usleep(40_000)
}

func modifiers(_ spec: String) -> CGEventFlags {
  var flags = CGEventFlags()
  for part in spec.lowercased().split(separator: "+") {
    switch part {
    case "cmd": flags.insert(.maskCommand)
    case "shift": flags.insert(.maskShift)
    case "ctrl": flags.insert(.maskControl)
    case "alt", "opt": flags.insert(.maskAlternate)
    case "fn": flags.insert(.maskSecondaryFn)
    case "none": break
    default: fail("unknown modifier '\(part)'", code: 2)
    }
  }
  return flags
}

func key(_ combo: String) {
  var flags = CGEventFlags()
  var k = ""
  for part in combo.lowercased().split(separator: "+") {
    switch part {
    case "cmd": flags.insert(.maskCommand)
    case "shift": flags.insert(.maskShift)
    case "ctrl": flags.insert(.maskControl)
    case "alt", "opt": flags.insert(.maskAlternate)
    default: k = String(part)
    }
  }
  if k.hasPrefix("f"), k.count > 1 { flags.insert(.maskSecondaryFn) }
  guard let code = keyCodes[k] else { fail("unknown key '\(k)'", code: 2) }
  post(code, flags)
}

func typeText(_ s: String) {
  // Some apps (Zed) drop synthetic unicode key events; paste instead, then restore the
  // clipboard's previous text.
  let pb = NSPasteboard.general
  let saved = pb.string(forType: .string)
  pb.clearContents(); pb.setString(s, forType: .string)
  key("cmd+v"); usleep(250_000)
  pb.clearContents(); if let saved { pb.setString(saved, forType: .string) }
}

// US-layout keys for typed text: the character with no modifier, then with shift.
let plainKeys = "abcdefghijklmnopqrstuvwxyz0123456789-=[]\\;',./` "
let shiftedKeys = "ABCDEFGHIJKLMNOPQRSTUVWXYZ)!@#$%^&*(_+{}|:\"<>?~"
let shiftedBase = "abcdefghijklmnopqrstuvwxyz0123456789-=[]\\;',./`"

func typeKeys(_ s: String) {
  // One key press per character with the real US-layout key code and shift, as a keyboard
  // would send it (terminals map key codes, not just the text). A newline is return; any
  // other character outside the layout is sent as unicode text on key code 0.
  let src = CGEventSource(stateID: .privateState)
  for ch in s {
    if ch == "\n" { post(36, []); continue }
    let c = String(ch)
    if plainKeys.contains(ch), let code = keyCodes[ch == " " ? "space" : c] { post(code, []); continue }
    if let i = shiftedKeys.firstIndex(of: ch) {
      let base = String(shiftedBase[shiftedBase.index(shiftedBase.startIndex, offsetBy: shiftedKeys.distance(from: shiftedKeys.startIndex, to: i))])
      if let code = keyCodes[base] { post(code, .maskShift); continue }
    }
    checkTarget()
    var units = Array(c.utf16)
    guard let down = CGEvent(keyboardEventSource: src, virtualKey: 0, keyDown: true),
          let up = CGEvent(keyboardEventSource: src, virtualKey: 0, keyDown: false)
    else { fail("cannot create key event (Accessibility permission?)") }
    down.flags = []; up.flags = []
    down.keyboardSetUnicodeString(stringLength: units.count, unicodeString: &units)
    up.keyboardSetUnicodeString(stringLength: units.count, unicodeString: &units)
    down.post(tap: .cghidEventTap); usleep(15_000); up.post(tap: .cghidEventTap); usleep(25_000)
  }
}

/// The app's frontmost on-screen, layer-0 window (the window list is ordered front to back).
/// Not the largest: a walkthrough window resized small must not lose to another window.
func mainWindow() -> [String: Any]? {
  guard let app = targetApp(),
        let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)
          as? [[String: Any]]
  else { return nil }
  return list.first {
    ($0[kCGWindowOwnerPID as String] as? pid_t) == app.processIdentifier
      && ($0[kCGWindowLayer as String] as? Int) == 0
  }
}

func windowOrigin() -> CGPoint {
  guard let w = mainWindow(), let b = w[kCGWindowBounds as String] as? [String: CGFloat],
        let ox = b["X"], let oy = b["Y"]
  else { fail("no \(bundleID) window") }
  return CGPoint(x: ox, y: oy)
}

func mouse(_ type: CGEventType, _ pt: CGPoint, _ flags: CGEventFlags) {
  checkTarget()
  guard let event = CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: pt, mouseButton: .left)
  else { fail("cannot create mouse event") }
  event.flags = flags
  event.post(tap: .cghidEventTap)
  usleep(60_000)
}

func point(_ x: String, _ y: String) -> CGPoint {
  guard let x = Double(x), let y = Double(y) else { fail(usage, code: 2) }
  let o = windowOrigin()
  return CGPoint(x: o.x + CGFloat(x), y: o.y + CGFloat(y))
}

func windowID() -> CGWindowID? {
  mainWindow()?[kCGWindowNumber as String] as? CGWindowID
}

switch cmd {
case "activate":
  activate()
case "key":
  guard args.count == 1 else { fail(usage, code: 2) }
  activate(); key(args[0])
case "type":
  guard args.count == 1 else { fail(usage, code: 2) }
  activate(); typeText(args[0])
case "text":
  guard args.count == 1 else { fail(usage, code: 2) }
  activate(); typeKeys(args[0])
case "click":
  guard args.count == 2 || args.count == 3 else { fail(usage, code: 2) }
  activate()
  let flags = args.count == 3 ? modifiers(args[2]) : []
  let pt = point(args[0], args[1])
  mouse(.mouseMoved, pt, flags); mouse(.leftMouseDown, pt, flags); mouse(.leftMouseUp, pt, flags)
case "drag":
  guard args.count == 4 || args.count == 5 else { fail(usage, code: 2) }
  activate()
  let flags = args.count == 5 ? modifiers(args[4]) : []
  let from = point(args[0], args[1]), to = point(args[2], args[3])
  mouse(.mouseMoved, from, flags); mouse(.leftMouseDown, from, flags)
  for i in 1...10 {
    let t = CGFloat(i) / 10
    mouse(.leftMouseDragged, CGPoint(x: from.x + (to.x - from.x) * t, y: from.y + (to.y - from.y) * t), flags)
  }
  mouse(.leftMouseUp, to, flags)
case "scroll":
  guard args.count == 3, let lines = Int32(args[2]) else { fail(usage, code: 2) }
  activate()
  let pt = point(args[0], args[1])
  mouse(.mouseMoved, pt, [])
  let step: Int32 = lines > 0 ? 1 : -1
  for _ in 0..<abs(lines) {
    guard let e = CGEvent(scrollWheelEvent2Source: nil, units: .line, wheelCount: 1, wheel1: step, wheel2: 0, wheel3: 0)
    else { fail("cannot create scroll event") }
    e.location = pt
    e.post(tap: .cghidEventTap)
    usleep(50_000)
  }
case "resize":
  guard args.count == 2, let w = Double(args[0]), let h = Double(args[1]) else { fail(usage, code: 2) }
  activate()
  guard let app = targetApp() else { fail("\(bundleID) is not running") }
  let axApp = AXUIElementCreateApplication(app.processIdentifier)
  var win: CFTypeRef?
  guard AXUIElementCopyAttributeValue(axApp, kAXFocusedWindowAttribute as CFString, &win) == .success,
        let win
  else { fail("no focused \(bundleID) window (Accessibility permission?)") }
  var size = CGSize(width: w, height: h)
  guard let value = AXValueCreate(.cgSize, &size),
        AXUIElementSetAttributeValue(win as! AXUIElement, kAXSizeAttribute as CFString, value) == .success
  else { fail("cannot resize the window") }
case "wid":
  guard let id = windowID() else { print("none"); exit(1) }
  print(id)
case "running":
  guard let app = targetApp() else { print("not running"); exit(1) }
  print("\(bundleID) pid=\(app.processIdentifier)")
case "shot":
  guard args.count == 1 else { fail(usage, code: 2) }
  guard let id = windowID() else { fail("no \(bundleID) window") }
  let p = Process(); p.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
  p.arguments = ["-x", "-o", "-l", String(id), args[0]]
  do { try p.run() } catch { fail("screencapture: \(error)") }
  p.waitUntilExit()
  guard p.terminationStatus == 0, FileManager.default.fileExists(atPath: args[0]) else {
    fail("screencapture failed (Screen Recording permission?)")
  }
default:
  fail("unknown command '\(cmd)'\n\(usage)", code: 2)
}
