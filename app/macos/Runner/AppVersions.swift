import Cocoa

// Decide before creating the engine. If the check itself fails the profile
// still knows whether an older program may open it.
enum AppVersions {
  private static var ended: URL?

  static func end(_ code: Int) {
    if let file = ended {
      try? Data("\(code)\n".utf8).write(to: file, options: .atomic)
      ended = nil
    }
  }

  static func start() {
    let app = Bundle.main.bundleURL
    let resource = app.appendingPathComponent("Contents/Resources/lalia-release-number")
    unsetenv("LALIA_VERSIONS")
    unsetenv("LALIA_DRAG")
    unsetenv("LALIA_UPDATES_OFF")
    guard FileManager.default.fileExists(atPath: resource.path) else { return }
    do {
      // The descriptor lives until exit. A helper takes an exclusive lock
      // on both bundles for the exchange.
      let fd = Darwin.open(app.path, O_RDONLY | O_CLOEXEC)
      guard fd >= 0, flock(fd, LOCK_SH) == 0 else { throw CocoaError(.fileReadUnknown) }
      let text = try String(contentsOf: resource, encoding: .utf8)
      guard let number = UInt64(text.trimmingCharacters(in: .whitespacesAndNewlines)),
        String(number) == Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String
      else { throw CocoaError(.fileReadCorruptFile) }
      let volume = try app.resourceValues(forKeys: [.volumeIsReadOnlyKey])
      if volume.volumeIsReadOnly == true || app.pathComponents.contains("AppTranslocation") {
        setenv("LALIA_DRAG", "1", 1)
        return
      }
      let folder = FileManager.default.homeDirectoryForCurrentUser
        .appendingPathComponent("Library/Application Support/lalia-versions", isDirectory: true)
      try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
      setenv("LALIA_VERSIONS", folder.path, 1)
      let env = ProcessInfo.processInfo.environment
      if app.deletingLastPathComponent().deletingLastPathComponent().path == folder.path {
        guard app.deletingLastPathComponent().lastPathComponent == String(number),
          env["LALIA_PLACE"]?.hasPrefix("/") == true else { throw CocoaError(.fileReadCorruptFile) }
        ended = folder.appendingPathComponent("\(number).ended")
        // Also covers an ordinary close at sign-in, without a chat window.
        _ = NotificationCenter.default.addObserver(
          forName: NSApplication.willTerminateNotification, object: nil, queue: .main
        ) { _ in AppVersions.end(0) }
        return
      }
      setenv("LALIA_PLACE", app.path, 1)
      guard (env["LALIA_FAILED"] ?? "").isEmpty else { return }
      let helper = app.appendingPathComponent("Contents/Helpers/lalia-mac-start")
      let result = Pipe()
      let check = Process()
      check.executableURL = helper
      check.arguments = ["check", app.path]
      check.standardOutput = result
      try check.run()
      check.waitUntilExit()
      guard check.terminationStatus == 0 else { throw CocoaError(.fileReadUnknown) }
      if !result.fileHandleForReading.readDataToEndOfFile().isEmpty {
        let restart = Process()
        restart.executableURL = helper
        restart.arguments = [String(getpid()), app.path]
        try restart.run()
        exit(0)
      }
    } catch {
      unsetenv("LALIA_VERSIONS")
      unsetenv("LALIA_PLACE")
      setenv("LALIA_UPDATES_OFF", "1", 1)
    }
  }
}
