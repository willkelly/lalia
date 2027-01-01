// Only the disposable Mac runner opens this app. No window, profile or network.
import Cocoa

final class Trial: NSObject, NSApplicationDelegate {
  func applicationDidFinishLaunching(_ notification: Notification) {
    DispatchQueue.main.async {
      let env = ProcessInfo.processInfo.environment
      let folder = FileManager.default.homeDirectoryForCurrentUser
        .appendingPathComponent("Library/Application Support/lalia-versions")
      func file(_ name: String) -> URL { folder.appendingPathComponent(name) }
      let number = Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as! String
      let place = env["LALIA_PLACE"]!
      let seen = "\(env["LALIA_OLDER"]!):\(env["LALIA_FAILED"] ?? "")"
      precondition((number == "4") == (place == Bundle.main.bundlePath))
      try! seen.write(to: file("seen-\(number)"), atomically: true, encoding: .utf8)
      if number == "4" { exit(0) }
      precondition(!FileManager.default.fileExists(atPath: file("5.ended").path))
      let action = try! String(contentsOf: file("action"), encoding: .utf8)
      if action == "kill" { kill(getpid(), SIGKILL) }
      if action == "opened" {
        try! Data().write(to: file("5.opened"))
      } else {
        AppVersions.end(Int(action)!)
      }
      // Deliberately different from .ended. The helper must read the file.
      exit(0)
    }
  }
}

AppVersions.start()
if CommandLine.arguments.last == "expect-updates-off" {
  precondition(getenv("LALIA_VERSIONS") == nil && getenv("LALIA_PLACE") == nil)
  precondition(String(cString: getenv("LALIA_UPDATES_OFF")!) == "1")
  exit(0)
}
precondition(getenv("LALIA_VERSIONS") != nil && getenv("LALIA_UPDATES_OFF") == nil)
let app = NSApplication.shared
let trial = Trial()
app.delegate = trial
app.run()
