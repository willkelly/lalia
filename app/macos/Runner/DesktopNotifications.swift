import Cocoa
import FlutterMacOS
import UserNotifications

private struct SystemCentre: NoticeCentre {
  let centre: UNUserNotificationCenter

  func settings(_ done: @escaping (NoticeAccess) -> Void) {
    centre.getNotificationSettings { settings in
      let answer: NoticeAccess
      switch settings.authorizationStatus {
      case .notDetermined: answer = .undecided
      case .denied: answer = .off
      case .authorized, .provisional:
        answer = .allowed(
          banners: settings.alertSetting == .enabled,
          history: settings.notificationCenterSetting == .enabled,
          sound: settings.soundSetting == .enabled,
          provisional: settings.authorizationStatus == .provisional)
      default: answer = .unavailable
      }
      DispatchQueue.main.async { done(answer) }
    }
  }

  func requestPermission(_ done: @escaping (Bool) -> Void) {
    centre.requestAuthorization(options: [.alert, .sound]) { _, error in
      // A refusal also completes successfully. Read settings again either way.
      DispatchQueue.main.async { done(error == nil) }
    }
  }

  func add(_ notice: MessageNotice, done: @escaping (Bool) -> Void) {
    let content = UNMutableNotificationContent()
    content.title = notice.title
    content.body = notice.body
    content.sound = notice.ring ? .default : nil
    let request = UNNotificationRequest(identifier: notice.id, content: content, trigger: nil)
    centre.add(request) { error in
      DispatchQueue.main.async { done(error == nil) }
    }
  }

  func removePending(_ id: String) {
    centre.removePendingNotificationRequests(withIdentifiers: [id])
  }

  func removeDelivered(_ id: String) {
    centre.removeDeliveredNotifications(withIdentifiers: [id])
  }
}

/// Retained by the window from awakeFromNib, before launch finishes.
final class DesktopNotifications: NSObject, UNUserNotificationCenterDelegate {
  private let messages: MessageNotices
  private let channel: FlutterMethodChannel

  init(window: NSWindow, messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(name: "lalia/notify", binaryMessenger: messenger)
    let centre = UNUserNotificationCenter.current()
    self.channel = channel
    messages = MessageNotices(
      centre: SystemCentre(centre: centre),
      opened: { session, token, accepted in
        channel.invokeMethod("opened", arguments: ["session": session, "token": token]) { reply in
          DispatchQueue.main.async { accepted(reply as? Bool == true) }
        }
      },
      raise: { [weak window] in
        guard let window, (NSApp.delegate as? AppDelegate)?.leaving != true else { return }
        if window.isMiniaturized { window.deminiaturize(nil) }
        NSApp.activate()
        window.makeKeyAndOrderFront(nil)
      })
    super.init()
    centre.delegate = self
    channel.setMethodCallHandler { [weak self] call, result in
      guard let self else { return result(false) }
      self.handle(call, result)
    }
  }

  func detach() { messages.detach() }

  private func key(_ value: Any?) -> String? {
    guard let key = value as? String, key.utf8.count == 16,
      key.utf8.allSatisfy({
        switch $0 {
        case 48...57, 65...90, 97...122, 45, 95: return true
        default: return false
        }
      })
    else { return nil }
    return key
  }

  private func handle(_ call: FlutterMethodCall, _ result: @escaping FlutterResult) {
    guard let args = call.arguments as? [String: Any], let session = key(args["session"])
    else { return result(false) }
    switch call.method {
    case "status", "enable":
      messages.status(session, enable: call.method == "enable") { result($0.reply) }
    case "show":
      guard let token = key(args["token"]), let chat = args["chat"] as? String,
        let title = args["title"] as? String, let body = args["body"] as? String,
        let fresh = args["fresh"] as? Bool, let ring = args["ring"] as? Bool
      else { return result(false) }
      let notice = MessageNotice(
        session: session, token: token, chat: chat, title: title, body: body, ring: ring)
      messages.show(notice, fresh: fresh) { result($0) }
    case "close":
      guard let token = key(args["token"]) else { return result(false) }
      messages.close(session, token: token)
      result(true)
    case "detach":
      messages.detach(session)
      result(true)
    default:
      result(FlutterMethodNotImplemented)
    }
  }

  func userNotificationCenter(
    _ center: UNUserNotificationCenter, willPresent notification: UNNotification,
    withCompletionHandler completion: @escaping (UNNotificationPresentationOptions) -> Void
  ) {
    let id = notification.request.identifier
    DispatchQueue.main.async {
      self.messages.present(id) { banner, history, sound in
        var options: UNNotificationPresentationOptions = []
        if banner { options.insert(.banner) }
        if history { options.insert(.list) }
        if sound { options.insert(.sound) }
        completion(options)
      }
    }
  }

  func userNotificationCenter(
    _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
    withCompletionHandler completion: @escaping () -> Void
  ) {
    let id = response.notification.request.identifier
    let open = response.actionIdentifier == UNNotificationDefaultActionIdentifier
    DispatchQueue.main.async {
      self.messages.respond(id, open: open, done: completion)
    }
  }
}
