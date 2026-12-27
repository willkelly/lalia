// Compile with Runner/DesktopFiles.swift and FlutterMacOS. No NSApplication,
// engine, view, system notification or process time change.
import Cocoa
import FlutterMacOS

final class Recorder: NSObject, FlutterBinaryMessenger {
  var reloads = 0
  var calls = 0
  var starts: [[Double]] = []
  var replies: [FlutterBinaryReply] = []
  var finishes: [(Int, [[Any]])] = []

  func send(onChannel channel: String, message: Data?) {
    send(onChannel: channel, message: message, binaryReply: nil)
  }

  func send(onChannel channel: String, message: Data?, binaryReply callback: FlutterBinaryReply?) {
    precondition(Thread.isMainThread && channel == "lalia/path")
    let call = FlutterStandardMethodCodec.sharedInstance().decodeMethodCall(message!)
    if call.method == "startDrop" {
      guard let at = call.arguments as? [Double], let callback = callback else {
        fatalError("missing location or reply")
      }
      starts.append(at)
      replies.append(callback)
      return
    }
    precondition(callback == nil)
    if call.method == "finishDrop" {
      guard let args = call.arguments as? [Any], args.count == 2,
        let id = args[0] as? Int, let items = args[1] as? [[Any]]
      else { fatalError("missing drop or items") }
      finishes.append((id, items))
      return
    }
    precondition(reloads == calls + 1)
    precondition(call.method == "timeZoneChanged" && call.arguments == nil)
    calls += 1
  }

  func setMessageHandlerOnChannel(
    _ channel: String, binaryMessageHandler handler: FlutterBinaryMessageHandler?
  ) -> FlutterBinaryMessengerConnection {
    fatalError("unexpected handler")
  }

  func cleanUpConnection(_ connection: FlutterBinaryMessengerConnection) {
    fatalError("unexpected connection")
  }
}

let recorder = Recorder()
let center = NotificationCenter()
let path = DesktopPath(messenger: recorder, center: center) {
  precondition(Thread.isMainThread)
  recorder.reloads += 1
}
func change() { center.post(name: .NSSystemTimeZoneDidChange, object: nil) }

change()
var attached = false
path.attach { attached }
change()
attached = true
center.post(name: Notification.Name("other"), object: nil)
precondition(recorder.calls == 0 && recorder.reloads == 0)
path.attach { attached }
change()
change()
precondition(recorder.calls == 2 && recorder.reloads == 2)
path.detach()
change()
precondition(recorder.calls == 2 && recorder.reloads == 2)
path.attach { attached }
change()
precondition(recorder.calls == 3 && recorder.reloads == 3)

// One reply comes before the data, the other after. The recorder holds
// the engine's callbacks even past window close.
// The launcher verifies this private directory before running the check.
let scratch = ProcessInfo.processInfo.environment["TMPDIR"]!
precondition(scratch.hasPrefix("/"))
let parent = URL(fileURLWithPath: scratch, isDirectory: true)
let window = NSObject()
let drops = DesktopFiles.Drops(window: window, center: center)
func reply(_ index: Int, _ id: Int?) {
  recorder.replies[index](FlutterStandardMethodCodec.sharedInstance().encodeSuccessEnvelope(id))
}
let first = drops.start(path, [1.5, 2])!
let second = drops.start(path, [3, 4])!
precondition(recorder.starts == [[1.5, 2], [3, 4]])
let firstFolder = try first.destination(in: parent)
let bytes = Data([1, 2, 3])
first.complete([["picture", FlutterStandardTypedData(bytes: bytes)]])
precondition(!exists(firstFolder))
reply(1, 42)
precondition(recorder.finishes.isEmpty)
second.complete([])
second.complete([["late", "read"]])
reply(0, 1 << 40)
precondition(recorder.finishes.count == 2)
precondition(recorder.finishes[0].0 == 42 && recorder.finishes[0].1.isEmpty)
let (id, items) = recorder.finishes[1]
precondition(id == 1 << 40 && items.count == 1 && items[0].count == 2)
precondition(items[0][0] as? String == "picture")
precondition((items[0][1] as? FlutterStandardTypedData)?.data == bytes)

func exists(_ folder: URL) -> Bool { FileManager.default.fileExists(atPath: folder.path) }
let refused = drops.start(path, [5, 6])!
let refusedFolder = try refused.destination(in: parent)
let waiting = drops.start(path, [7, 8])!
let waitingFolder = try waiting.destination(in: parent)
try FileManager.default.createSymbolicLink(
  at: refusedFolder.appendingPathComponent("other"), withDestinationURL: waitingFolder)
reply(2, nil)
refused.complete([])
reply(3, 77)
center.post(name: NSWindow.willCloseNotification, object: NSObject())
precondition(!exists(refusedFolder) && exists(waitingFolder))
center.post(name: NSWindow.willCloseNotification, object: window)
precondition(!exists(waitingFolder) && drops.start(path, [0, 0]) == nil)
waiting.complete([["late", "read"]])

let next = DesktopFiles.Drops(window: window, center: center)
let unanswered = next.start(path, [9, 10])!
let folder = try unanswered.destination(in: parent)
next.detach()
precondition(!exists(folder))
reply(4, 88)
unanswered.complete([])
precondition(recorder.starts.count == 5 && recorder.finishes.count == 2)

let quitting = DesktopFiles.Drops(window: window, center: center)
weak var pending = quitting.start(path, [11, 12])
let lastFolder = try pending!.destination(in: parent)
center.post(name: NSApplication.willTerminateNotification, object: nil)
precondition(pending == nil && !exists(lastFolder))
reply(5, 99)
precondition(recorder.finishes.count == 2)

// The second promise arrives first. Either file fits, but only one can
// go through, and the picture gets what is left after both promises.
let drag = DesktopFiles.Drops(window: window, center: center)
let drop = drag.start(path, [13, 14])!
reply(6, 100)
let destination = try drop.destination(in: parent)
let initialContents = try FileManager.default.contentsOfDirectory(atPath: destination.path)
let earlier = destination.appendingPathComponent("earlier")
let later = destination.appendingPathComponent("later")
try bytes.write(to: earlier)
try Data([4, 5]).write(to: later)
var remaining: [Int] = []
let batch = DesktopFiles.Drop.Batch(
  count: 2, pictures: [{ room in
    remaining.append(room)
    return ["", "size"]
  }], room: 3)
precondition(batch.read(1, later, nil) == nil)
precondition(batch.read(1, earlier, nil) == nil && remaining.isEmpty)
let result = batch.read(0, earlier, nil)!
precondition(batch.read(0, earlier, nil) == nil)

// Both URLs point to readable bytes. An error rules out even asking
// for the size, and a missing size rules out taking the bytes.
var measured: [URL] = []
let failed = DesktopFiles.Drop.Batch(count: 2, pictures: []) { url in
  measured.append(url)
  return nil
}
precondition(failed.read(0, earlier, nil) == nil)
let measuredEarly = measured
let errors = failed.read(1, later, CocoaError(.fileReadUnknown))!
drop.complete(result)
precondition(!exists(destination) && recorder.finishes.count == 3)
let (dragID, taken) = recorder.finishes[2]
precondition(dragID == 100 && taken.count == 3)
precondition(taken[0][0] as? String == "earlier")
precondition((taken[0][1] as? FlutterStandardTypedData)?.data == bytes)
precondition(taken[1] as? [String] == ["later", "size"])
precondition(taken[2] as? [String] == ["", "size"] && remaining == [0])
precondition(measuredEarly.isEmpty && measured == [earlier])
precondition(errors as? [[String]] == [["earlier", "read"], ["", "read"]])
precondition(initialContents.isEmpty)
