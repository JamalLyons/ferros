// drive: send keys, text and clicks to one app by bundle id, and capture its window, for
// manual DX walkthroughs (tools/dx-walkthrough/README.md). Generalizes
// tools/zed-e2e/zedctl.swift from Zed to any app. AppKit and CoreGraphics only.
//
// Build (from the repository root): swiftc -O tools/dx-walkthrough/drive.swift -o target/dx-drive
//
// Usage:
//   dx-drive [--app <bundle-id>] activate | key <combo> | type <text> | click <x> <y>
//            | shot <out.png> | wid | running
// The target app is --app, else $DX_APP, else dev.zed.Zed (Zed). VS Code is com.microsoft.VSCode.
// key, type and click activate the app first. wid, shot and running send no input.
// click takes points relative to the app's largest window's top-left corner.
// combo: modifiers joined by '+', e.g. cmd+shift+p, f5, shift+f11, escape, enter.
// Exit status: 0 on success, 1 on a runtime failure (app not running, no window), 2 on usage.
import AppKit
import CoreGraphics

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

let usage = "usage: dx-drive [--app <bundle-id>] activate | key <combo> | type <text> | click <x> <y> | shot <png> | wid | running"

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
  NSWorkspace.shared.runningApplications.first { $0.bundleIdentifier == bundleID }
}

func activate() {
  // Never launches the app: a walkthrough opens it on purpose, with the right project.
  guard let app = targetApp() else { fail("\(bundleID) is not running") }
  app.activate(options: [.activateAllWindows])
  usleep(400_000)
}

func post(_ code: CGKeyCode, _ flags: CGEventFlags) {
  let src = CGEventSource(stateID: .hidSystemState)
  guard let down = CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: true),
        let up = CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: false)
  else { fail("cannot create key event (Accessibility permission?)") }
  down.flags = flags; up.flags = flags
  down.post(tap: .cghidEventTap); usleep(20_000); up.post(tap: .cghidEventTap); usleep(40_000)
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

/// The app's largest on-screen, layer-0 window.
func mainWindow() -> [String: Any]? {
  guard let app = targetApp(),
        let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)
          as? [[String: Any]]
  else { return nil }
  func area(_ w: [String: Any]) -> CGFloat {
    let b = w[kCGWindowBounds as String] as? [String: CGFloat] ?? [:]
    return (b["Width"] ?? 0) * (b["Height"] ?? 0)
  }
  return list.filter {
    ($0[kCGWindowOwnerPID as String] as? pid_t) == app.processIdentifier
      && ($0[kCGWindowLayer as String] as? Int) == 0
  }.max { area($0) < area($1) }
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
case "click":
  guard args.count == 2, let x = Double(args[0]), let y = Double(args[1]) else { fail(usage, code: 2) }
  activate()
  guard let w = mainWindow(), let b = w[kCGWindowBounds as String] as? [String: CGFloat],
        let ox = b["X"], let oy = b["Y"]
  else { fail("no \(bundleID) window") }
  let pt = CGPoint(x: ox + CGFloat(x), y: oy + CGFloat(y))
  for t in [CGEventType.mouseMoved, .leftMouseDown, .leftMouseUp] {
    guard let event = CGEvent(mouseEventSource: nil, mouseType: t, mouseCursorPosition: pt, mouseButton: .left)
    else { fail("cannot create mouse event") }
    event.post(tap: .cghidEventTap)
    usleep(60_000)
  }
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
