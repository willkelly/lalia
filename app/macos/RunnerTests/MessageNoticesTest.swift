// Standalone with Runner/MessageNotices.swift only. No AppKit, Flutter,
// UserNotifications, real windows or clock.
private final class Recorder: NoticeCentre {
  var reads: [(NoticeAccess) -> Void] = []
  var prompts: [(Bool) -> Void] = []
  var adds: [MessageNotice] = []
  var pending: [String: (Bool) -> Void] = [:]
  var delivered: Set<String> = []
  var cancelled: [String] = []
  var removed: [String] = []
  var clicks: [String] = []
  var answers: [(Bool) -> Void] = []
  var raises = 0
  var results: [String: Bool] = [:]
  lazy var board = MessageNotices(
    centre: self,
    opened: { session, token, reply in
      self.clicks.append("\(session).\(token)")
      self.answers.append(reply)
    },
    raise: { self.raises += 1 })

  func settings(_ done: @escaping (NoticeAccess) -> Void) { reads.append(done) }
  func requestPermission(_ done: @escaping (Bool) -> Void) { prompts.append(done) }
  func add(_ notice: MessageNotice, done: @escaping (Bool) -> Void) {
    adds.append(notice)
    precondition(pending.updateValue(done, forKey: notice.id) == nil)
  }
  func removePending(_ id: String) { cancelled.append(id) }
  func removeDelivered(_ id: String) {
    removed.append(id)
    delivered.remove(id)
  }

  func finish(_ id: String, ok: Bool = true) {
    if ok { delivered.insert(id) }
    pending.removeValue(forKey: id)!(ok)
  }

  func attach(_ owner: String, sound: Bool = true) {
    let ready = NoticeAccess.ready(banners: true, history: true, sound: sound)
    board.status(owner, enable: false) { precondition($0 == ready) }
    reads.removeFirst()(ready)
  }

  func send(
    _ token: String, _ chat: String, owner: String = "first", ring: Bool = false,
    fresh: Bool = true
  ) {
    let notice = MessageNotice(
      session: owner, token: token, chat: chat, title: "A writer", body: "A <&> (spoiler)",
      ring: ring)
    board.show(notice, fresh: fresh) { ok in self.results[notice.id] = ok }
  }

  func present(_ id: String, _ expected: [Bool]) {
    var count = 0
    board.present(id) { banner, list, sound in
      count += 1
      precondition([banner, list, sound] == expected)
    }
    precondition(count == 1)
  }

  func respond(_ id: String, open: Bool = true) {
    var count = 0
    board.respond(id, open: open) { count += 1 }
    precondition(count == 1)
  }
}

@main
struct MessageNoticesTest {
  static func main() {
    permissions()
    foreground()
    replacements()
    activation()
    print("Message notices: fake centre checks passed")
  }

  static func permissions() {
    let f = Recorder()
    f.board.status("first", enable: false) { precondition($0 == .undecided) }
    f.reads.removeFirst()(.undecided)
    f.send("a", "room")
    precondition(f.prompts.isEmpty && f.adds.isEmpty)
    f.board.status("first", enable: true) { precondition($0 == .off) }
    f.reads.removeFirst()(.undecided)
    precondition(f.prompts.count == 1)
    f.prompts.removeFirst()(true)
    f.reads.removeFirst()(.off)
    f.board.status("first", enable: true) { precondition($0 == .off) }
    f.reads.removeFirst()(.off)
    precondition(f.prompts.isEmpty)
    precondition(
      NoticeAccess.allowed(banners: false, history: false, sound: true, provisional: false) == .off)
    let quiet = NoticeAccess.allowed(
      banners: true, history: true, sound: true, provisional: true)
    precondition(quiet == .ready(banners: false, history: true, sound: false))
    f.board.status("first", enable: false) { _ in }
    f.board.status("first", enable: false) { precondition($0 == quiet) }
    f.reads.removeLast()(quiet)
    f.reads.removeLast()(.off)
    f.send("b", "room", ring: true)
    precondition(f.adds.count == 1 && !f.adds[0].ring)
    f.present("first.b", [false, true, false])
    f.board.status("first", enable: false) { _ in }
    f.reads.removeFirst()(.off)
    f.finish("first.b")
    precondition(f.delivered.isEmpty)
    f.attach("first")
    precondition(f.adds.count == 1)
  }

  static func foreground() {
    let f = Recorder()
    f.attach("first")
    f.send("a", "private", ring: true)
    f.send("b", "channel")
    precondition(f.adds.map(\.id) == ["first.a", "first.b"])
    precondition(f.adds.map(\.ring) == [true, false])
    f.present("first.a", [true, true, true])
    f.present("first.b", [true, true, false])
    f.finish("first.a")
    f.board.close("first", token: "b")
    f.present("first.b", [false, false, false])
    f.finish("first.b")
    f.respond("first.b")
    precondition(f.clicks.isEmpty && f.delivered == ["first.a"])
    precondition(f.cancelled == ["first.b", "first.b"] && f.removed == f.cancelled)
    // Dismiss with no callback, then edit. No new banner or sound.
    f.delivered.remove("first.a")
    f.send("a", "private", fresh: false)
    precondition(f.delivered.isEmpty && f.adds.count == 2)
    f.send("c", "private")
    f.finish("first.c")
    f.send("c", "private", fresh: false)
    precondition(f.delivered.isEmpty && f.adds.count == 3)
  }

  static func replacements() {
    let f = Recorder()
    f.attach("first")
    f.send("a", "room")
    f.send("b", "room", ring: true)
    f.send("c", "room")
    f.send("d", "other")
    precondition(f.adds.map(\.id) == ["first.a", "first.d"])
    f.finish("first.a")
    precondition(f.adds.map(\.id) == ["first.a", "first.d", "first.c"])
    precondition(!f.adds.last!.ring && f.results["first.b"] == false)
    f.finish("first.c", ok: false)
    precondition(f.delivered.isEmpty && f.results["first.c"] == false)
    f.send("e", "room")
    f.board.detach()
    // No completion for d. Reuse both the chat and token in another session.
    f.attach("second")
    f.send("e", "room", owner: "second")
    f.finish("second.e")
    f.finish("first.e")
    f.respond("first.e")
    f.respond("first.e", open: false)
    f.board.detach("first")
    precondition(f.clicks.isEmpty && f.delivered == ["second.e"])
    f.present("second.e", [true, true, false])
  }

  static func activation() {
    let f = Recorder()
    f.attach("first")
    f.send("a", "room")
    f.finish("first.a")
    f.respond("first.a", open: false)
    f.respond("first.a")
    precondition(f.clicks.isEmpty)
    for token in ["b", "c", "d"] {
      f.send(token, "room")
      f.finish("first.\(token)")
      f.respond("first.\(token)")
      f.respond("first.\(token)")
      precondition(f.answers.count == 1 && f.delivered.isEmpty)
      if token == "d" { f.board.detach() }
      f.answers.removeFirst()(token != "b")
      precondition(f.raises == (token == "b" ? 0 : 1))
    }
    precondition(f.clicks == ["first.b", "first.c", "first.d"])
  }
}
