import Cocoa
import FlutterMacOS

/// One path channel per overlay. Only an attached overlay follows the clock.
final class DesktopPath {
  let channel: FlutterMethodChannel
  private let center: NotificationCenter
  private let reload: () -> Void
  private var observer: NSObjectProtocol?

  init(
    messenger: FlutterBinaryMessenger, center: NotificationCenter = .default,
    reload: @escaping () -> Void = tzset
  ) {
    channel = FlutterMethodChannel(name: "lalia/path", binaryMessenger: messenger)
    self.center = center
    self.reload = reload
  }

  func attach(while attached: @escaping () -> Bool) {
    guard observer == nil else { return }
    observer = center.addObserver(
      forName: .NSSystemTimeZoneDidChange, object: nil, queue: .main
    ) { [weak self] _ in
      guard let self = self, self.observer != nil, attached() else { return }
      self.reload()
      self.channel.invokeMethod("timeZoneChanged", arguments: nil)
    }
  }

  func detach() {
    if let observer = observer { center.removeObserver(observer) }
    observer = nil
  }

  deinit { detach() }
}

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
  private nonisolated static let limit = 64 * 1024 * 1024
  /// Converts a picture and takes its size from the room that is left.
  typealias Picture = (inout Int) -> [Any]
  private let path: DesktopPath
  private var drops: Drops?
  /// Reads and converts one after the other, beside the window.
  private let reading: OperationQueue = {
    let queue = OperationQueue()
    queue.maxConcurrentOperationCount = 1
    return queue
  }()

  init(over view: NSView, messenger: FlutterBinaryMessenger) {
    path = DesktopPath(messenger: messenger)
    super.init(frame: view.bounds)
    autoresizingMask = [.width, .height]
    registerForDraggedTypes(
      [.fileURL, .tiff] + DesktopFiles.pictureTypes + DesktopFiles.promised)
    path.channel.setMethodCallHandler { [reading] call, result in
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

  override func viewDidMoveToWindow() {
    super.viewDidMoveToWindow()
    drops?.detach()
    drops = window.map { Drops(window: $0) }
    if window == nil {
      path.detach()
    } else {
      path.attach { [weak self] in self?.window != nil }
    }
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
  private nonisolated static func loose(_ name: String, _ data: Data?, _ room: inout Int) -> [Any] {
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
      path.channel.invokeMethod("drop", arguments: [at[0], at[1], paths])
      return true
    }
    guard let drop = drops?.start(path, at) else { return false }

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
      reading.addOperation { [weak drop] in
        guard drop != nil else { return }
        var room = DesktopFiles.limit
        let files = pictures.map { $0(&room) }
        DispatchQueue.main.async { [weak drop] in drop?.complete(files) }
      }
    } else {
      // AppKit needs the request before we return, even if Dart hasn't replied.
      drop.receive(promises, and: pictures, on: reading)
    }
    return true
  }

  /// One attachment of the overlay. Closing can leave the view in its window.
  final class Drops: NSObject {
    private let center: NotificationCenter
    private var pending: [Drop]? = []

    init(window: NSObject, center: NotificationCenter = .default) {
      self.center = center
      super.init()
      center.addObserver(
        self, selector: #selector(closing(_:)), name: NSWindow.willCloseNotification, object: window)
      // The app can also quit with the window hidden and still attached.
      center.addObserver(
        self, selector: #selector(closing(_:)), name: NSApplication.willTerminateNotification,
        object: nil)
    }

    func start(_ path: DesktopPath, _ at: [Double]) -> Drop? {
      guard pending != nil else { return nil }
      let drop = Drop(path: path) { [weak self] ended in
        self?.pending?.removeAll { $0 === ended }
      }
      pending?.append(drop)
      drop.start(at)
      return drop
    }

    @objc private func closing(_ notification: Notification) { detach() }

    func detach() {
      guard let drops = pending else { return }
      pending = nil
      center.removeObserver(self)
      for drop in drops { drop.end() }
    }

    deinit { detach() }
  }

  /// The overlay owns each drop until both halves arrive, in either order.
  /// Only the main thread pairs them, ends the drop and owns its directory.
  final class Drop {
    private weak var path: DesktopPath?
    private let ended: (Drop) -> Void
    private var id: Int?
    private var items: [[Any]]?
    private var folder: URL?
    private var batch: Batch?

    fileprivate init(path: DesktopPath, ended: @escaping (Drop) -> Void) {
      self.path = path
      self.ended = ended
    }

    fileprivate func start(_ at: [Double]) {
      guard let path = path else { return }
      path.channel.invokeMethod("startDrop", arguments: at) { [weak self] reply in
        let id = reply as? Int
        if Thread.isMainThread {
          self?.answered(id)
        } else {
          DispatchQueue.main.async { [weak self] in self?.answered(id) }
        }
      }
    }

    private func answered(_ id: Int?) {
      guard path != nil, self.id == nil else { return }
      guard let id = id else { return end() }
      self.id = id
      finishIfReady()
    }

    func complete(_ items: [[Any]]) {
      guard path != nil, self.items == nil else { return }
      clearFiles()
      self.items = items
      finishIfReady()
    }

    private func finishIfReady() {
      guard let path = path, let id = id, let items = items else { return }
      end()
      path.channel.invokeMethod("finishDrop", arguments: [id, items])
    }

    fileprivate func end() {
      guard path != nil else { return }
      path = nil
      items = nil
      clearFiles()
      ended(self)
    }

    private func clearFiles() {
      batch = nil
      if let folder = folder {
        try? FileManager.default.removeItem(at: folder)
        self.folder = nil
      }
    }

    deinit { clearFiles() }

    func destination(in parent: URL = FileManager.default.temporaryDirectory) throws -> URL {
      let files = FileManager.default
      let folder = parent.appendingPathComponent(UUID().uuidString)
      // Claim the directory only if we created it.
      try files.createDirectory(at: folder, withIntermediateDirectories: false)
      self.folder = folder
      return folder
    }

    /// Only the serial reading queue uses a batch. Wait for all the replies
    /// so the files get their share of the room in the order shown.
    final class Batch {
      private var came: [Result<URL, Error>?]
      private let room: Int
      private let pictures: [Picture]
      private let sizeOf: (URL) -> Int?

      init(
        count: Int, pictures: [Picture], room: Int = DesktopFiles.limit,
        sizeOf: @escaping (URL) -> Int? = {
          (try? $0.resourceValues(forKeys: [.fileSizeKey]))?.fileSize
        }
      ) {
        came = Array(repeating: nil, count: count)
        self.pictures = pictures
        self.room = room
        self.sizeOf = sizeOf
      }

      func read(_ i: Int, _ url: URL, _ error: Error?) -> [[Any]]? {
        // Take only the first reply from each receiver.
        guard came[i] == nil else { return nil }
        if let error = error {
          came[i] = .failure(error)
        } else {
          came[i] = .success(url)
        }
        let all = came.compactMap { $0 }
        guard all.count == came.count else { return nil }
        var room = self.room
        let files = all.map { result -> [Any] in
          guard case .success(let url) = result else { return ["", "read"] }
          let name = url.lastPathComponent
          guard let size = sizeOf(url) else { return [name, "read"] }
          if size > room { return [name, "size"] }
          return DesktopFiles.loose(name, try? Data(contentsOf: url), &room)
        }
        return files + pictures.map { $0(&room) }
      }
    }

    @MainActor fileprivate func receive(
      _ promises: [NSFilePromiseReceiver], and pictures: [Picture], on reading: OperationQueue
    ) {
      guard path != nil else { return }
      // The app refuses more than 32 and needs only one more to see that.
      if promises.count > 32 {
        complete([[Any]](repeating: ["", "read"], count: 33))
        return
      }
      let folder: URL
      do {
        folder = try destination()
      } catch {
        complete([])
        return
      }
      let batch = Batch(count: promises.count, pictures: pictures)
      self.batch = batch
      for (i, promise) in promises.enumerated() {
        guard path != nil else { return }
        promise.receivePromisedFiles(
          atDestination: folder, options: [:], operationQueue: reading
        ) { [weak self, weak batch] url, error in
          guard let items = batch?.read(i, url, error) else { return }
          DispatchQueue.main.async { [weak self] in self?.complete(items) }
        }
      }
    }
  }
}
