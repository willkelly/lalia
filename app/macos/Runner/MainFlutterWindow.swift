import Cocoa
import FlutterMacOS

class MainFlutterWindow: NSWindow, NSWindowDelegate {
  private var windowChannel: FlutterMethodChannel?
  #if LALIA_MAC_VOICE
    private(set) var voice: LaliaVoiceChannel?
    #if LALIA_MAC_FILMS
      private var pictures: LaliaPictures?
    #endif
  #endif
  private var notifications: DesktopNotifications?

  func withdrawNotifications() { notifications?.detach() }

  func presentWindow() {
    guard (NSApp.delegate as? AppDelegate)?.leaving != true else { return }
    if isMiniaturized { deminiaturize(nil) }
    NSApp.activate()
    makeKeyAndOrderFront(nil)
  }

  override func awakeFromNib() {
    AppVersions.start()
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
    #if LALIA_MAC_VOICE
      let engine = flutterViewController.engine
      voice = LaliaVoiceChannel(messenger: engine.binaryMessenger)
      #if LALIA_MAC_FILMS
        voice?.attachFilms(messenger: engine.binaryMessenger, textures: engine)
        pictures = LaliaPictures(messenger: engine.binaryMessenger, textures: engine)
      #endif
    #endif
    notifications = DesktopNotifications(
      window: self, messenger: flutterViewController.engine.binaryMessenger)
    _ = DesktopFiles(
      over: flutterViewController.view,
      messenger: flutterViewController.engine.binaryMessenger)

    let channel = FlutterMethodChannel(
      name: "lalia/window",
      binaryMessenger: flutterViewController.engine.binaryMessenger)
    channel.setMethodCallHandler { [weak self] call, result in
      switch call.method {
      case "exitCode":
        if let code = call.arguments as? Int { AppVersions.end(code) }
        result(nil)
      case "mentions":
        guard let count = call.arguments as? Int, count >= 0 else {
          result(FlutterError(code: "invalid", message: nil, details: nil))
          return
        }
        NSApp.dockTile.badgeLabel = count == 0 ? nil : (count > 99 ? "99+" : String(count))
        result(nil)
      #if LALIA_MAC_FILMS
      case "awake":
        guard let on = call.arguments as? Bool else {
          result(FlutterError(code: "invalid", message: nil, details: nil))
          return
        }
        self?.voice?.setFilmAwake(on)
        result(nil)
      #endif
      case "drain":
        #if LALIA_MAC_VOICE
          self?.voice?.drain()
        #endif
        (NSApp.delegate as? AppDelegate)?.leaving = true
        self?.orderOut(nil)
        result(nil)
      case "raise":
        self?.presentWindow()
        // Activation is a request. If the browser kept focus, bounce once.
        DispatchQueue.main.async { [weak self] in
          if self?.isVisible == true && !NSApp.isActive {
            NSApp.requestUserAttention(.informationalRequest)
          }
        }
        result(nil)
      case "show":
        #if LALIA_MAC_VOICE
          self?.voice?.show()
        #endif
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

  #if LALIA_MAC_VOICE
    func finishMedia() {
      #if LALIA_MAC_FILMS
        pictures?.close()
        pictures = nil
      #endif
      voice?.finish()
      voice = nil
    }

    func windowWillClose(_ notification: Notification) {
      finishMedia()
    }
  #endif
}
