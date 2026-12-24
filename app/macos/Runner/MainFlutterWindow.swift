import Cocoa
import FlutterMacOS

class MainFlutterWindow: NSWindow, NSWindowDelegate {
  private var windowChannel: FlutterMethodChannel?

  override func awakeFromNib() {
    let flutterViewController = FlutterViewController()
    // As large as on the other systems, or as the space beside menu and Dock.
    var windowFrame = self.frame
    if let area = NSScreen.main?.visibleFrame {
      let width = min(1280, area.width)
      let height = min(720, area.height)
      windowFrame = NSRect(
        x: area.midX - width / 2, y: area.midY - height / 2, width: width, height: height)
    }
    self.contentViewController = flutterViewController
    self.setFrame(windowFrame, display: true)

    RegisterGeneratedPlugins(registry: flutterViewController)
    _ = DesktopFiles(
      over: flutterViewController.view,
      messenger: flutterViewController.engine.binaryMessenger)

    let channel = FlutterMethodChannel(
      name: "lalia/window",
      binaryMessenger: flutterViewController.engine.binaryMessenger)
    channel.setMethodCallHandler { [weak self] call, result in
      switch call.method {
      case "drain":
        (NSApp.delegate as? AppDelegate)?.leaving = true
        self?.orderOut(nil)
        result(nil)
      case "show":
        (NSApp.delegate as? AppDelegate)?.leaving = false
        self?.makeKeyAndOrderFront(nil)
        result(nil)
      default:
        result(FlutterMethodNotImplemented)
      }
    }
    windowChannel = channel
    self.delegate = self

    super.awakeFromNib()
  }

  // The app saves first and then hides the window itself.
  func windowShouldClose(_ sender: NSWindow) -> Bool {
    NSApp.terminate(nil)
    return false
  }
}
