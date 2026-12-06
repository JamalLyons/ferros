// zedctl: drive Zed by keyboard and capture its window, for manual DAP smoke runs
// (tools/zed-e2e/README.md). Build: swiftc -O zedctl.swift -o .build/zedctl
// Usage:
//   zedctl activate | key <combo> | type <text> | palette <command> | click <x> <y>
//          | shot <out.png> | wid
// click takes points relative to the Zed window's top-left corner.
// combo: modifiers joined by '+', e.g. cmd+shift+p, f5, shift+f11, escape, enter
import AppKit
import CoreGraphics

let keyCodes: [String: CGKeyCode] = [
  "a":0,"s":1,"d":2,"f":3,"h":4,"g":5,"z":6,"x":7,"c":8,"v":9,"b":11,"q":12,"w":13,"e":14,"r":15,
  "y":16,"t":17,"1":18,"2":19,"3":20,"4":21,"6":22,"5":23,"=":24,"9":25,"7":26,"-":27,"8":28,"0":29,
  "]":30,"o":31,"u":32,"[":33,"i":34,"p":35,"enter":36,"l":37,"j":38,"'":39,"k":40,";":41,"\\":42,
  ",":43,"/":44,"n":45,"m":46,".":47,"tab":48,"space":49,"`":50,"delete":51,"escape":53,
  "f5":96,"f6":97,"f7":98,"f3":99,"f8":100,"f9":101,"f11":103,"f10":109,"f12":111,"f4":118,"f2":120,"f1":122,
  "left":123,"right":124,"down":125,"up":126,"home":115,"end":119,
]

func zedApp() -> NSRunningApplication? {
  NSWorkspace.shared.runningApplications.first { $0.bundleIdentifier == "dev.zed.Zed" }
}

func activate() {
  guard let app = zedApp() else { fatalError("Zed not running") }
  app.activate(options: [.activateAllWindows])
  usleep(400_000)
}

func post(_ code: CGKeyCode, _ flags: CGEventFlags) {
  let src = CGEventSource(stateID: .hidSystemState)
  let down = CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: true)!
  let up = CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: false)!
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
  guard let code = keyCodes[k] else { fatalError("unknown key \(k)") }
  post(code, flags)
}

func typeText(_ s: String) {
  // Zed drops synthetic unicode key events; paste instead, then restore the clipboard.
  let pb = NSPasteboard.general
  let saved = pb.string(forType: .string)
  pb.clearContents(); pb.setString(s, forType: .string)
  key("cmd+v"); usleep(250_000)
  pb.clearContents(); if let saved { pb.setString(saved, forType: .string) }
}

func windowID() -> CGWindowID? {
  guard let app = zedApp(),
        let list = CGWindowListCopyWindowInfo([.excludeDesktopElements], kCGNullWindowID) as? [[String: Any]]
  else { return nil }
  func area(_ w: [String: Any]) -> CGFloat {
    let b = w[kCGWindowBounds as String] as? [String: CGFloat] ?? [:]
    return (b["Width"] ?? 0) * (b["Height"] ?? 0)
  }
  return list.filter {
    ($0[kCGWindowOwnerPID as String] as? pid_t) == app.processIdentifier
      && ($0[kCGWindowLayer as String] as? Int) == 0
  }.max { area($0) < area($1) }?[kCGWindowNumber as String] as? CGWindowID
}

let args = Array(CommandLine.arguments.dropFirst())
guard let cmd = args.first else { fatalError("usage") }
switch cmd {
case "activate": activate()
case "key": activate(); key(args[1])
case "type": activate(); typeText(args[1])
case "palette":
  activate(); key("cmd+shift+p"); usleep(500_000); typeText(args[1]); usleep(700_000); key("enter")
case "click":
  // click <x> <y> in window points relative to the Zed window's top-left
  activate()
  let list = CGWindowListCopyWindowInfo([.excludeDesktopElements], kCGNullWindowID) as! [[String: Any]]
  let w = list.first { ($0[kCGWindowNumber as String] as? CGWindowID) == windowID() }!
  let b = w[kCGWindowBounds as String] as! [String: CGFloat]
  let pt = CGPoint(x: b["X"]! + CGFloat(Double(args[1])!), y: b["Y"]! + CGFloat(Double(args[2])!))
  for t in [CGEventType.mouseMoved, .leftMouseDown, .leftMouseUp] {
    CGEvent(mouseEventSource: nil, mouseType: t, mouseCursorPosition: pt, mouseButton: .left)!.post(tap: .cghidEventTap)
    usleep(60_000)
  }
case "wid": print(windowID().map(String.init) ?? "none")
case "shot":
  guard let id = windowID() else { fatalError("no Zed window") }
  let p = Process(); p.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
  p.arguments = ["-x", "-o", "-l", String(id), args[1]]; try! p.run(); p.waitUntilExit()
default: fatalError("unknown command \(cmd)")
}
