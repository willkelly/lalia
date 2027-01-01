import Cocoa
import FlutterMacOS

@main
class AppDelegate: FlutterAppDelegate {
  /// The window is gone and the process only says goodbye to the network.
  var leaving = false
  /// Dart has said that all is saved and the goodbye is over.
  private var mayEnd = false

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

  // Not Flutter's own way: that takes a second Cmd+Q for the yes of Dart, and
  // stops a log off. See app-layer.md. The words are those of close_question.h.
  override func applicationShouldTerminate(_ sender: NSApplication)
    -> NSApplication.TerminateReply
  {
    let event = NSAppleEventManager.shared().currentAppleEvent
    let reason = event?.attributeDescriptor(forKeyword: AEKeyword(kAEQuitReason))?.typeCodeValue
    let ends = [OSType(kAEReallyLogOut), OSType(kAERestart), OSType(kAEShutDown)]
    // What counts is on the disk by then.
    if let reason, ends.contains(reason) {
      AppVersions.end(0)
      // Logout skips the Dart close request. Never wait for the centre.
      (mainFlutterWindow as? MainFlutterWindow)?.withdrawNotifications()
      #if LALIA_MAC_VOICE
        // Stop both lines, but never hold up a log off.
        (mainFlutterWindow as? MainFlutterWindow)?.voice?.drain()
      #endif
      return .terminateNow
    }
    guard !mayEnd, let view = mainFlutterWindow?.contentViewController as? FlutterViewController
    else {
      #if LALIA_MAC_VOICE
        // The hidden window can outlive the engine.
        (mainFlutterWindow as? MainFlutterWindow)?.finishMedia()
      #endif
      return .terminateNow
    }
    let question = #"{"method":"System.requestAppExit","args":[{"type":"cancelable"}]}"#
    view.engine.binaryMessenger.send(
      onChannel: "flutter/platform", message: Data(question.utf8)
    ) { reply in
      // Anything but a clear yes may mean that something is not saved.
      if reply != Data(#"[{"response":"exit"}]"#.utf8) { return }
      self.mayEnd = true
      sender.terminate(nil)
    }
    return .terminateCancel
  }

  // Hiding the window for the goodbye is not the end. Dart ends the process.
  override func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
    return !leaving
  }

  override func applicationSupportsSecureRestorableState(_ app: NSApplication) -> Bool {
    return true
  }
}
