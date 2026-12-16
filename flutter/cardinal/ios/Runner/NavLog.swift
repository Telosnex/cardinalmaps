import UIKit
import os

/// Main-thread diagnostics for the current turn-by-turn recording. Use the
/// native writer directly so teardown doesn't depend on either Flutter engine.
@MainActor
final class NavLog: NSObject {
  static let shared = NavLog()
  private let log = Logger(subsystem: "com.cardinalcarto.cardinal", category: "Navigation")
  private let launchMs = Int64(Date().timeIntervalSince1970 * 1000)
  private let pid = ProcessInfo.processInfo.processIdentifier
  private var lastFix: CFTimeInterval = 0

  /// An app launch can precede navigation by hours. Include the launch time
  /// and the current car state even if no transition happens during the trip.
  weak var car: CarPlaySceneDelegate?

  func observeApplication() {
    log.notice(
      "App launched pid=\(self.pid, privacy: .public) launch_ms=\(self.launchMs, privacy: .public)"
    )
    let center = NotificationCenter.default
    for name in [
      UIApplication.didReceiveMemoryWarningNotification,
      UIApplication.willResignActiveNotification,
      UIApplication.didEnterBackgroundNotification,
      UIApplication.willEnterForegroundNotification,
      UIApplication.didBecomeActiveNotification,
      UIApplication.willTerminateNotification,
    ] {
      center.addObserver(self, selector: #selector(applicationChanged(_:)), name: name, object: nil)
    }
  }

  @objc private func applicationChanged(_ notification: Notification) {
    let warning = notification.name == UIApplication.didReceiveMemoryWarningNotification
    event(notification.name.rawValue, warning: warning)
  }

  struct Sampling {
    private var recording: Int64 = -1
    private var next: CFTimeInterval = 0

    mutating func due(_ generation: Int64, at now: CFTimeInterval) -> Bool {
      guard generation >= 0, generation != recording || now >= next else { return false }
      recording = generation
      next = now + 5
      return true
    }
  }

  private var sampling = Sampling()

  func receivedLocation() {
    lastFix = CACurrentMediaTime()
    sample()
  }

  static func ageMs(_ time: CFTimeInterval) -> String {
    time == 0 ? "unknown" : String(Int((CACurrentMediaTime() - time) * 1000))
  }

  /// Sample on existing location and car frame callbacks. No additional
  /// timer to run in free drive or when iOS has suspended updates.
  func sample() {
    let generation = cardinal_nav_log_generation()
    guard sampling.due(generation, at: CACurrentMediaTime()) else { return }
    record("sample", generation: generation, warning: false)
  }

  /// Only fixed event names and counters. Keep transitions in the device
  /// console too, including a relaunch that goes straight to free drive.
  func event(_ name: String, warning: Bool = false) {
    log.notice("pid=\(self.pid, privacy: .public) \(name, privacy: .public)")
    let generation = cardinal_nav_log_generation()
    guard generation >= 0 else { return }
    record(name, generation: generation, warning: warning)
  }

  private func record(_ name: String, generation: Int64, warning: Bool) {
    let app = UIApplication.shared.applicationState
    let footprint = cardinal_footprint_bytes()
    let available = os_proc_available_memory()
    let message = "ios \(name) pid=\(pid) launch_ms=\(launchMs) app=\(app.rawValue)"
      + " footprint_bytes=\(footprint) available_bytes=\(available)"
      + " thermal=\(ProcessInfo.processInfo.thermalState.rawValue)"
      + " fix_ms=\(Self.ageMs(lastFix))"
      + " car=\(car?.diagnostics ?? "disconnected")"
    message.withCString { cardinal_nav_log_swift(generation, $0, warning) }
  }
}
