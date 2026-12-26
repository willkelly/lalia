// A program that offers one thing by copying and by dragging, as Finder or a
// browser does. For tool/desktop-files.py; see gtk-source.c for Linux.
// files-source COPY|DRAG KIND=FILE...
// KIND is file for the file itself, or png, tiff or text for what is in it.
// "promise=FILE" is only dragged: the file is written when somebody takes it.
import Cocoa

func say(_ text: String) {
  print(text)
  fflush(stdout)
}

let kinds: [String: NSPasteboard.PasteboardType] = [
  "file": .fileURL, "png": .png, "tiff": .tiff, "text": .string,
]

class Source: NSView, NSDraggingSource, NSFilePromiseProviderDelegate {
  var offer: NSPasteboardWriting = NSPasteboardItem()
  var promised: URL?

  override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

  override func draw(_ dirty: NSRect) {
    NSColor.red.setFill()
    dirty.fill()
  }

  override func mouseDown(with event: NSEvent) {
    let item = NSDraggingItem(pasteboardWriter: offer)
    let picture = NSImage(size: NSSize(width: 20, height: 20))
    item.setDraggingFrame(NSRect(x: 0, y: 0, width: 20, height: 20), contents: picture)
    beginDraggingSession(with: [item], event: event, source: self)
  }

  func draggingSession(
    _ session: NSDraggingSession, sourceOperationMaskFor context: NSDraggingContext
  ) -> NSDragOperation { .copy }

  func draggingSession(
    _ session: NSDraggingSession, endedAt point: NSPoint, operation: NSDragOperation
  ) {
    say("dragged, taken \(operation.rawValue)")
    // The promise is kept after the drag.
    if promised == nil || operation.isEmpty { exit(0) }
  }

  func filePromiseProvider(_ provider: NSFilePromiseProvider, fileNameForType type: String)
    -> String
  { promised!.lastPathComponent }

  func filePromiseProvider(
    _ provider: NSFilePromiseProvider, writePromiseTo url: URL,
    completionHandler done: @escaping (Error?) -> Void
  ) {
    do {
      try FileManager.default.copyItem(at: promised!, to: url)
      done(nil)
    } catch {
      say("FAILED: \(error)")
      done(error)
    }
    // The answer must have left this process before it ends.
    DispatchQueue.main.asyncAfter(deadline: .now() + 2) { exit(0) }
  }
}

let words = CommandLine.arguments
let source = Source(frame: NSRect(x: 0, y: 0, width: 100, height: 100))
let item = NSPasteboardItem()
source.offer = item
for word in words.dropFirst(2) {
  let parts = word.split(separator: "=", maxSplits: 1).map(String.init)
  let url = URL(fileURLWithPath: parts[1])
  if parts[0] == "promise" {
    source.promised = url
    source.offer = NSFilePromiseProvider(fileType: "public.png", delegate: source)
  } else if parts[0] == "file" {
    item.setString(url.absoluteString, forType: .fileURL)
  } else {
    item.setData(try! Data(contentsOf: url), forType: kinds[parts[0]]!)
  }
}
if words[1] == "COPY" {
  NSPasteboard.general.clearContents()
  let good = NSPasteboard.general.writeObjects([item])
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
