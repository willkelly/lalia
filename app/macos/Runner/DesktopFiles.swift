import Cocoa
import FlutterMacOS

/// Files from the clipboard and dropped on the window, behind the
/// channel that the Linux runner has too (lib/ui/desktop_files.dart). It lies
/// over the view of Flutter and only takes what is dragged.
class DesktopFiles: NSView {
  /// What is no file. Only the kind is looked at, never the content.
  private static let loose: [NSPasteboard.PasteboardType] =
    [
      .png, .tiff, NSPasteboard.PasteboardType("public.jpeg"),
      NSPasteboard.PasteboardType("org.webmproject.webp"),
      NSPasteboard.PasteboardType("com.compuserve.gif"),
    ] + NSFilePromiseReceiver.readableDraggedTypes.map { NSPasteboard.PasteboardType($0) }
  private let channel: FlutterMethodChannel

  init(over view: NSView, messenger: FlutterBinaryMessenger) {
    channel = FlutterMethodChannel(name: "lalia/path", binaryMessenger: messenger)
    super.init(frame: view.bounds)
    autoresizingMask = [.width, .height]
    registerForDraggedTypes([.fileURL] + DesktopFiles.loose)
    channel.setMethodCallHandler { call, result in
      let board = NSPasteboard.general
      switch call.method {
      case "clipboardFiles":
        let paths = DesktopFiles.files(on: board)
        result(paths.isEmpty ? nil : paths)
      case "clipboardPicture":
        result(board.availableType(from: DesktopFiles.loose) == nil ? nil : true)
      default:
        result(FlutterMethodNotImplemented)
      }
    }
    view.addSubview(self)
  }

  required init?(coder: NSCoder) {
    fatalError("The window makes it")
  }

  /// Clicks go to Flutter. Dragging does not ask this.
  override func hitTest(_ point: NSPoint) -> NSView? { nil }

  private static func files(on board: NSPasteboard) -> [String] {
    let options: [NSPasteboard.ReadingOptionKey: Any] = [.urlReadingFileURLsOnly: true]
    let urls = board.readObjects(forClasses: [NSURL.self], options: options) as? [URL]
    return (urls ?? []).map { $0.path }
  }

  override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
    sender.draggingSourceOperationMask.contains(.copy) ? .copy : []
  }

  override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
    let point = convert(sender.draggingLocation, from: nil)
    let at = [Double(point.x), Double(bounds.height - point.y)]
    let board = sender.draggingPasteboard
    let paths = DesktopFiles.files(on: board)
    let noFile = board.availableType(from: DesktopFiles.loose) != nil
    let what: Any = paths.isEmpty && noFile ? true : paths
    channel.invokeMethod("drop", arguments: [at[0], at[1], what])
    return true
  }
}
