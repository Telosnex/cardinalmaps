// Go mode's Live Activity: what it shows, and the answers tapped on it.
//
// Built into both the Runner app and the GoActivity widget extension: the app starts and
// updates the activity with these types, and the extension draws them. Answers tapped on
// the activity run `GoAnswerIntent` in the app's process (a `LiveActivityIntent`), which
// hands them to the app through `GoAnswerRelay`.
//
// The content is decoded from what `lib/go/live_activity.dart` sends: the property names
// here are the keys there. Everything shown is already worded in Dart.

import ActivityKit
import AppIntents
import Foundation

@available(iOS 16.1, *)
struct GoActivityAttributes: ActivityAttributes {
  /// Shown on the Lock Screen card, beside the badge.
  var appName: String

  struct ContentState: Codable, Hashable {
    var badge: Badge
    var headsign: String?
    /// The compact Dynamic Island's trailing value: "in 9 min", "5 stops", "Answer".
    var compact: Span
    /// The minimal Dynamic Island's few characters.
    var minimal: String
    var headline: Headline
    var track: Track?
    var trackStart: [Span]
    var trackEnd: [Span]
    var question: Question?
    /// Calling for attention, as the approach alert does.
    var attention: Bool
  }

  /// The route's badge, or a glyph alone.
  struct Badge: Codable, Hashable {
    /// `bus`, `tram`, `subway`, `rail`, `ferry`, `cableway`, `transit`, `walk`, `bike`
    /// or `destination`.
    var glyph: String
    var name: String?
    /// `RRGGBB`.
    var color: String?
    var textColor: String?
  }

  /// Some words, in a tone: `plain`, `secondary`, `live`, `late`, `you`, `accent` or
  /// `strong`.
  struct Span: Codable, Hashable {
    var text: String
    var tone: String
  }

  /// A count with its verb ("leaves in" 9 min), or a sentence in its place.
  struct Headline: Codable, Hashable {
    var verb: String?
    var value: String?
    var unit: String?
    var tone: String
    var sentence: String?
    var detail: [Span]
  }

  /// The bar: positions from 0 to 1. `walk` is the rider's dots to the stop and the time
  /// to spare up to the vehicle, or to the destination with no vehicle; `line` is the
  /// route's line with its stops.
  struct Track: Codable, Hashable {
    var kind: String
    var stop: Double
    var you: Double?
    var vehicle: Double?
    var ticks: [Double]
    var passed: Double
  }

  /// A question go mode is waiting on, and its answers.
  struct Question: Codable, Hashable {
    var id: String
    var text: String
    var choices: [Choice]
  }

  struct Choice: Codable, Hashable {
    /// `stillOn` or `gotOff`, as `GoAnswer` names them.
    var answer: String
    var label: String
  }
}

/// Where answers tapped on the activity go: the app sets `handler` once its engine is up.
/// The widget extension never sets it, and never needs to, since `GoAnswerIntent` runs
/// in the app.
enum GoAnswerRelay {
  /// Set, and called, on the main thread.
  static var handler: ((_ question: String, _ answer: String) -> Void)?

  /// Hands the answer to the app, on the main thread. With no handler, no trip is being
  /// followed (the app was started afresh to run the intent), so whatever activity is
  /// still showing is from a trip that's gone, and is ended.
  static func deliver(question: String, answer: String) async {
    let delivered = await MainActor.run { () -> Bool in
      guard let handler else { return false }
      handler(question, answer)
      return true
    }
    if delivered { return }
    if #available(iOS 16.2, *) {
      for activity in Activity<GoActivityAttributes>.activities {
        await activity.end(nil, dismissalPolicy: .immediate)
      }
    }
  }
}

/// An answer tapped on the activity. As a `LiveActivityIntent`, the system performs it in
/// the app's process, starting the app in the background if it isn't running.
@available(iOS 17.0, *)
struct GoAnswerIntent: LiveActivityIntent {
  static let title: LocalizedStringResource = "Answer Go Mode"
  static let isDiscoverable = false

  @Parameter(title: "Question")
  var question: String

  @Parameter(title: "Answer")
  var answer: String

  init() {}

  init(question: String, answer: String) {
    self.question = question
    self.answer = answer
  }

  func perform() async throws -> some IntentResult {
    await GoAnswerRelay.deliver(question: question, answer: answer)
    return .result()
  }
}
