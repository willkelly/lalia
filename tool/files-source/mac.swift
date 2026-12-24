// A program that offers things by copying and by dragging, as Finder or a
// browser does. For tool/desktop-files.py; see gtk-source.c for Linux.
// files-source COPY|DRAG KIND=FILE... [next KIND=FILE...]...
// KIND is file for the file itself, or png, tiff or text for what is in it.
// "promise=FILE" is only dragged: the file is written when somebody takes it.
// A png after it is what the promise brings along. "next" begins another thing.
import Cocoa

func say(_ text: String) {
  print(text)
  fflush(stdout)
}

let kinds: [String: NSPasteboard.PasteboardType] = [
  "file": .fileURL, "png": .png, "tiff": .tiff, "text": .string,
]

/// A promise that brings the picture along, as a browser does.
class Promise: NSFilePromiseProvider {
  var file: URL!
  var picture: Data?

  override func writableTypes(for board: NSPasteboard) -> [NSPasteboard.PasteboardType] {
    super.writableTypes(for: board) + (picture == nil ? [] : [.png])
  }

  override func writingOptions(
    forType type: NSPasteboard.PasteboardType, pasteboard: NSPasteboard
  ) -> NSPasteboard.WritingOptions {
    type == .png ? [] : super.writingOptions(forType: type, pasteboard: pasteboard)
  }

  override func pasteboardPropertyList(forType type: NSPasteboard.PasteboardType) -> Any? {
    type == .png ? picture : super.pasteboardPropertyList(forType: type)
  }
}

class Source: NSView, NSDraggingSource, NSFilePromiseProviderDelegate {
  var offers: [NSPasteboardWriting] = []
  /// How many promises are still to be kept.
  var promises = 0

  override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

  override func draw(_ dirty: NSRect) {
    NSColor.red.setFill()
    dirty.fill()
  }

  override func mouseDown(with event: NSEvent) {
    let items = offers.map { offer -> NSDraggingItem in
      let item = NSDraggingItem(pasteboardWriter: offer)
      let picture = NSImage(size: NSSize(width: 20, height: 20))
      item.setDraggingFrame(NSRect(x: 0, y: 0, width: 20, height: 20), contents: picture)
      return item
    }
    beginDraggingSession(with: items, event: event, source: self)
  }

  func draggingSession(
    _ session: NSDraggingSession, sourceOperationMaskFor context: NSDraggingContext
  ) -> NSDragOperation { .copy }

  func draggingSession(
    _ session: NSDraggingSession, endedAt point: NSPoint, operation: NSDragOperation
  ) {
    say("dragged, taken \(operation.rawValue)")
    // Promises may be kept only after the drag. The last one ends this process.
    if operation.isEmpty || !offers.contains(where: { $0 is Promise }) { exit(0) }
  }

  func filePromiseProvider(_ provider: NSFilePromiseProvider, fileNameForType type: String)
    -> String
  { (provider as! Promise).file.lastPathComponent }

  func filePromiseProvider(
    _ provider: NSFilePromiseProvider, writePromiseTo url: URL,
    completionHandler done: @escaping (Error?) -> Void
  ) {
    do {
      try FileManager.default.copyItem(at: (provider as! Promise).file, to: url)
      done(nil)
    } catch {
      say("FAILED: \(error)")
      done(error)
    }
    promises -= 1
    // The answer must have left this process before it ends.
    if promises == 0 { DispatchQueue.main.asyncAfter(deadline: .now() + 2) { exit(0) } }
  }
}

let words = CommandLine.arguments
let source = Source(frame: NSRect(x: 0, y: 0, width: 100, height: 100))
for word in words.dropFirst(2) {
  if word == "next" || source.offers.isEmpty { source.offers.append(NSPasteboardItem()) }
  if word == "next" { continue }
  let parts = word.split(separator: "=", maxSplits: 1).map(String.init)
  let url = URL(fileURLWithPath: parts[1])
  if parts[0] == "promise" {
    let promise = Promise(fileType: "public.png", delegate: source)
    promise.file = url
    source.promises += 1
    source.offers[source.offers.count - 1] = promise
  } else if let promise = source.offers.last as? Promise {
    promise.picture = try! Data(contentsOf: url)
  } else {
    let item = source.offers.last as! NSPasteboardItem
    if parts[0] == "file" {
      item.setString(url.absoluteString, forType: .fileURL)
    } else {
      item.setData(try! Data(contentsOf: url), forType: kinds[parts[0]]!)
    }
  }
}
if words[1] == "COPY" {
  NSPasteboard.general.clearContents()
  let good = NSPasteboard.general.writeObjects(source.offers)
  say(good ? "offered" : "FAILED: copy")
  // A file can be gone from the clipboard when the program that copied it has
  // ended. Finder does not end, and this waits until it is killed.
  if good { dispatchMain() }
  exit(1)
}
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let screen = NSScreen.main!.visibleFrame
let window = NSWindow(
  contentRect: NSRect(x: 0, y: screen.maxY - 100, width: 100, height: 100),
  styleMask: .borderless, backing: .buffered, defer: false)
window.level = .floating
window.contentView = source
window.orderFrontRegardless()
DispatchQueue.main.async { say("offered") }
app.run()
