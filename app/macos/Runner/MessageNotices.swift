// All entry points and completions run on the window thread. The system
// adapter and the standalone recorder supply the same operations.
enum NoticeAccess: Equatable {
  case unavailable, undecided, off
  case ready(banners: Bool, history: Bool, sound: Bool)

  static func allowed(banners: Bool, history: Bool, sound: Bool, provisional: Bool) -> Self {
    let banner = banners && !provisional
    if !banner && !history { return .off }
    return .ready(banners: banner, history: history, sound: sound && !provisional)
  }

  var reply: [String: Any] {
    switch self {
    case .unavailable: return ["state": "unavailable"]
    case .undecided: return ["state": "undecided"]
    case .off: return ["state": "off"]
    case let .ready(banners, history, sound):
      return ["state": "ready", "banners": banners, "history": history, "sound": sound]
    }
  }
}

struct MessageNotice {
  let session, token, chat, title, body: String
  var ring: Bool
  var id: String { "\(session).\(token)" }
}

protocol NoticeCentre {
  func settings(_ done: @escaping (NoticeAccess) -> Void)
  func requestPermission(_ done: @escaping (Bool) -> Void)
  func add(_ notice: MessageNotice, done: @escaping (Bool) -> Void)
  func removePending(_ id: String)
  func removeDelivered(_ id: String)
}

final class MessageNotices {
  private let centre: NoticeCentre
  private let opened: (String, String, @escaping (Bool) -> Void) -> Void
  private let raise: () -> Void

  init(
    centre: NoticeCentre,
    opened: @escaping (String, String, @escaping (Bool) -> Void) -> Void,
    raise: @escaping () -> Void
  ) {
    self.centre = centre
    self.opened = opened
    self.raise = raise
  }

  // One board per window. A new attachment, even of the same profile,
  // starts with no authority to deliver or activate anything.
  private var session: String?
  private var access = NoticeAccess.unavailable
  private var check = 0
  private var asking = false

  func status(_ owner: String, enable: Bool, done: @escaping (NoticeAccess) -> Void) {
    if owner != session {
      guard !enable else { return done(.unavailable) }
      detach()
      session = owner
    }
    check += 1
    let ticket = check
    func finish(_ answer: NoticeAccess) {
      guard self.check == ticket else { return done(.unavailable) }
      self.access = answer
      switch answer {
      case .ready: break
      case .unavailable, .undecided, .off: self.withdraw()
      }
      done(answer)
    }
    centre.settings { answer in
      guard self.check == ticket, enable, answer == .undecided, !self.asking else {
        return finish(answer)
      }
      self.asking = true
      self.centre.requestPermission { succeeded in
        self.asking = false
        self.centre.settings { current in
          finish(!succeeded && current == .undecided ? .unavailable : current)
        }
      }
    }
  }

  private final class Slot {
    var sending = false
    var submitted: MessageNotice?
    var waiting: (MessageNotice, (Bool) -> Void)?
    var opening: String?
  }
  private var slots: [String: Slot] = [:]

  private func remove(_ id: String) {
    centre.removePending(id)
    centre.removeDelivered(id)
  }

  private func retire(_ slot: Slot) {
    slot.opening = nil
    if let notice = slot.submitted {
      slot.submitted = nil
      remove(notice.id)
    }
    if let (_, done) = slot.waiting {
      slot.waiting = nil
      done(false)
    }
  }

  private func withdraw() {
    for slot in slots.values { retire(slot) }
    slots = slots.filter { $0.value.sending }
  }

  func detach(_ owner: String? = nil) {
    guard owner == nil || owner == session else { return }
    session = nil
    check += 1
    access = .unavailable
    withdraw()
    slots.removeAll()
  }

  func close(_ owner: String, token: String) {
    let id = "\(owner).\(token)"
    if let (chat, slot) = slots.first(where: {
      $0.value.submitted?.id == id || $0.value.waiting?.0.id == id || $0.value.opening == id
    }) {
      retire(slot)
      if !slot.sending { slots.removeValue(forKey: chat) }
    } else {
      // Cleanup can outlive the Dart attachment that requested it.
      remove(id)
    }
  }

  func show(_ notice: MessageNotice, fresh: Bool, done: @escaping (Bool) -> Void) {
    guard notice.session == session, case .ready = access else { return done(false) }
    guard fresh else {
      close(notice.session, token: notice.token)
      return done(false)
    }
    let slot = slots[notice.chat] ?? Slot()
    slots[notice.chat] = slot
    retire(slot)
    slot.waiting = (notice, done)
    submit(slot)
  }

  // An add in flight serializes just this chat. Close invalidates it now;
  // a late success removes its own identifier again before the next add.
  private func submit(_ slot: Slot) {
    guard !slot.sending, let (wish, done) = slot.waiting,
      case let .ready(_, _, sound) = access
    else { return }
    slot.waiting = nil
    slot.sending = true
    var notice = wish
    notice.ring = notice.ring && sound
    slot.submitted = notice
    centre.add(notice) { ok in
      slot.sending = false
      let live = slot.submitted?.id == notice.id
      if !live || !ok { self.remove(notice.id) }
      if live && !ok { slot.submitted = nil }
      done(live && ok)
      if self.slots[notice.chat] === slot {
        self.submit(slot)
        if !slot.sending && slot.submitted == nil && slot.opening == nil {
          self.slots.removeValue(forKey: notice.chat)
        }
      }
    }
  }

  private func current(_ id: String) -> (Slot, MessageNotice)? {
    for slot in slots.values {
      if let notice = slot.submitted, notice.id == id { return (slot, notice) }
    }
    return nil
  }

  func present(_ id: String, done: (Bool, Bool, Bool) -> Void) {
    guard let (_, notice) = current(id), case let .ready(banners, history, sound) = access
    else { return done(false, false, false) }
    done(banners, history, sound && notice.ring)
  }

  func respond(_ id: String, open: Bool, done: () -> Void) {
    // The system must get its completion even if Dart never answers.
    defer { done() }
    guard let (slot, notice) = current(id) else { return }
    slot.submitted = nil
    remove(id)
    guard open else {
      if !slot.sending { slots.removeValue(forKey: notice.chat) }
      return
    }
    slot.opening = id
    opened(notice.session, notice.token) { accepted in
      guard self.session == notice.session, slot.opening == id else { return }
      slot.opening = nil
      if !slot.sending { self.slots.removeValue(forKey: notice.chat) }
      if accepted { self.raise() }
    }
  }
}
