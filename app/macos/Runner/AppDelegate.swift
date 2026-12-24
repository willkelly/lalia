import Cocoa
import FlutterMacOS

@main
class AppDelegate: FlutterAppDelegate {
  /// The window is gone and the process only says goodbye to the network.
  var leaving = false

  // macOS would only wake this ending process. A new one waits for the
  // profile and cuts the goodbye short.
  override func applicationShouldHandleReopen(
    _ sender: NSApplication, hasVisibleWindows flag: Bool
  ) -> Bool {
    if !leaving { return true }
    leaving = false
    let configuration = NSWorkspace.OpenConfiguration()
    configuration.createsNewApplicationInstance = true
    configuration.environment = ProcessInfo.processInfo.environment
    NSWorkspace.shared.openApplication(at: Bundle.main.bundleURL, configuration: configuration)
    return false
  }

  // Flutter answers "cancel" and asks Dart, which would stop a log off. What
  // counts is on the disk by then, so it may end like this. See app-layer.md.
  override func applicationShouldTerminate(_ sender: NSApplication)
    -> NSApplication.TerminateReply
  {
    let event = NSAppleEventManager.shared().currentAppleEvent
    let reason = event?.attributeDescriptor(forKeyword: AEKeyword(kAEQuitReason))?.typeCodeValue
    let ends = [OSType(kAEReallyLogOut), OSType(kAERestart), OSType(kAEShutDown)]
    if let reason, ends.contains(reason) { return .terminateNow }
    return super.applicationShouldTerminate(sender)
  }

  // Hiding the window for the goodbye is not the end. Dart ends the process.
  override func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
    return !leaving
  }

  override func applicationSupportsSecureRestorableState(_ app: NSApplication) -> Bool {
    return true
  }
}
