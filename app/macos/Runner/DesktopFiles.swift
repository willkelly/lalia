import Cocoa
import FlutterMacOS

/// Files and pictures from the clipboard and dropped on the window, behind the
/// channel that the Linux runner has too (lib/ui/desktop_files.dart). It lies
/// over the view of Flutter and only takes what is dragged.
class DesktopFiles: NSView {
  private static let pictureTypes: [NSPasteboard.PasteboardType] = [
    .png, NSPasteboard.PasteboardType("public.jpeg"),
    NSPasteboard.PasteboardType("org.webmproject.webp"),
    NSPasteboard.PasteboardType("com.compuserve.gif"),
  ]
  private static let promised = NSFilePromiseReceiver.readableDraggedTypes.map {
    NSPasteboard.PasteboardType($0)
  }
  /// What is no file goes through memory, so all of it together has a limit.
  private static let limit = 64 * 1024 * 1024
  /// Converts a picture and takes its size from the room that is left.
  private typealias Picture = (inout Int) -> [Any]
  private let channel: FlutterMethodChannel
  /// Reads and converts one after the other, beside the window.
  private let reading: OperationQueue = {
    let queue = OperationQueue()
    queue.maxConcurrentOperationCount = 1
    return queue
  }()

  init(over view: NSView, messenger: FlutterBinaryMessenger) {
    channel = FlutterMethodChannel(name: "lalia/path", binaryMessenger: messenger)
    super.init(frame: view.bounds)
    autoresizingMask = [.width, .height]
    registerForDraggedTypes(
      [.fileURL, .tiff] + DesktopFiles.pictureTypes + DesktopFiles.promised)
    channel.setMethodCallHandler { [reading] call, result in
      let board = NSPasteboard.general
      switch call.method {
      case "clipboardFiles":
        let paths = DesktopFiles.files(on: board)
        result(paths.isEmpty ? nil : paths)
      case "clipboardPicture":
        let pictures = DesktopFiles.pictures(in: board.pasteboardItems ?? [])
        if pictures.isEmpty {
          result(nil)
          return
        }
        reading.addOperation {
          var room = DesktopFiles.limit
          let files = pictures.map { $0(&room) }
          DispatchQueue.main.async { result(files) }
        }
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

  /// The pictures without a name, one for each item that has any. One that is
  /// only there as TIFF, like every screenshot, becomes a PNG.
  private static func pictures(in items: [NSPasteboardItem]) -> [Picture] {
    var found: [Picture] = []
    // The app refuses more than 32 and needs only one more to see that.
    for item in items where found.count <= 32 {
      if let type = item.availableType(from: pictureTypes) {
        let data = item.data(forType: type)
        found.append { room in loose("", data, &room) }
      } else if item.availableType(from: [.tiff]) != nil {
        let tiff = item.data(forType: .tiff)
        found.append { room in
          let picture = tiff.flatMap { NSBitmapImageRep(data: $0) }
          return loose("", picture?.representation(using: .png, properties: [:]), &room)
        }
      }
    }
    return found
  }

  /// A name with the bytes, or with the reason why there are none.
  private static func loose(_ name: String, _ data: Data?, _ room: inout Int) -> [Any] {
    guard let data = data else { return [name, "read"] }
    if data.count > room { return [name, "size"] }
    room -= data.count
    return [name, FlutterStandardTypedData(bytes: data)]
  }

  override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
    sender.draggingSourceOperationMask.contains(.copy) ? .copy : []
  }

  override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
    let point = convert(sender.draggingLocation, from: nil)
    let at = [Double(point.x), Double(bounds.height - point.y)]
    let board = sender.draggingPasteboard
    let paths = DesktopFiles.files(on: board)
    if !paths.isEmpty {
      drop(at, paths)
      return true
    }
    let items = board.pasteboardItems ?? []
    let promises =
      board.readObjects(forClasses: [NSFilePromiseReceiver.self])
      as? [NSFilePromiseReceiver] ?? []
    // A single thing is taken as the picture that it brings along, which is
    // there at once. Several are taken as files, so that they keep their names.
    let several = items.count > 1 && !promises.isEmpty
    let pictures = DesktopFiles.pictures(
      in: several
        ? items.filter { $0.availableType(from: DesktopFiles.promised) == nil }
        : items)
    if promises.isEmpty || !several && !pictures.isEmpty {
      reading.addOperation {
        var room = DesktopFiles.limit
        let files = pictures.map { $0(&room) }
        DispatchQueue.main.async { self.drop(at, files) }
      }
    } else {
      receive(promises, and: pictures, at)
    }
    return true
  }

  private func drop(_ at: [Double], _ what: [Any]) {
    channel.invokeMethod("drop", arguments: [at[0], at[1], what])
  }

  /// A program that only promises files, such as Photos, writes them into a
  /// folder of ours. Only their bytes are kept, in the order of the promises,
  /// and then the pictures that nobody promised.
  private func receive(
    _ promises: [NSFilePromiseReceiver], and pictures: [Picture], _ at: [Double]
  ) {
    let files = FileManager.default
    let folder = files.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    // The app refuses more than 32 and needs only one more to see that.
    if promises.count > 32 {
      drop(at, [[Any]](repeating: ["", "read"], count: 33))
      return
    }
    do {
      for i in promises.indices {
        try files.createDirectory(
          at: folder.appendingPathComponent("\(i)"), withIntermediateDirectories: true)
      }
    } catch {
      drop(at, [])
      return
    }
    // Only [reading] touches these, one operation after the other.
    var came = [[Any]?](repeating: nil, count: promises.count)
    var room = DesktopFiles.limit
    for (i, promise) in promises.enumerated() {
      promise.receivePromisedFiles(
        atDestination: folder.appendingPathComponent("\(i)"), options: [:],
        operationQueue: reading
      ) { url, error in
        // A promise is one file; more is only known from very old programs.
        guard came[i] == nil else { return }
        let name = url.lastPathComponent
        let size = (try? url.resourceValues(forKeys: [.fileSizeKey]))?.fileSize
        if error != nil {
          came[i] = [name, "read"]
        } else if let size = size, size > room {
          came[i] = [name, "size"]
        } else {
          came[i] = DesktopFiles.loose(name, try? Data(contentsOf: url), &room)
        }
        let all = came.compactMap { $0 }
        guard all.count == promises.count else { return }
        try? files.removeItem(at: folder)
        let what = all + pictures.map { $0(&room) }
        DispatchQueue.main.async { self.drop(at, what) }
      }
    }
  }
}
