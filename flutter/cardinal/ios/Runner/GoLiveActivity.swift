import ActivityKit
import Flutter
import UIKit
import UserNotifications

/// Go mode's Live Activity, from the app's side, for `lib/go/live_activity.dart` on
/// `cardinal/go/activity`:
///
/// - `start` `{appName, content}`: starts the activity (iOS 16.2 and later), ending any
///   other first; answers whether it started. It doesn't where Live Activities are
///   turned off for the app, and can only start with the app in front.
/// - `update` `{content, alert}`: shows `content`, alerting the rider (the Dynamic
///   Island expands, the Lock Screen card lights up, with a sound) when `alert` is
///   `{title, body}`. With no activity running and the app in front, it's started
///   again, unless the rider swiped it away; then not until Live Activities are next
///   turned on. An alert with `notify: true` (the approach alert, not a question's)
///   is posted as a local notification instead while no activity shows and the app
///   isn't in front: Live Activities turned off, below iOS 16.2, or swiped away.
/// - `end` `{content, dismissal}`: ends it showing `content`, taken away as `dismissal`
///   says: `{policy: immediate}`, `{policy: default}` or `{policy: after, at}` (ms).
/// - `requestNotificationPermission`: answers whether notifications may be shown.
///
/// It calls `answer` `{question, answer}` with each answer to a question, from the
/// activity's buttons (`GoAnswerIntent`, which runs here) or a notification's actions;
/// and `open` as an alert or a question posted in the activity's place is tapped, for
/// go mode's screen.
///
/// A question is asked in a notification with actions when the activity can't take the
/// answer (below iOS 17, or with no activity running) and the app isn't in front, where
/// go mode's screen asks it. The notification goes as the question does, once it's
/// answered, or as the app comes to the front.
///
/// No push updates: the app updates the activity itself, kept running by background
/// location while go mode follows a trip.
///
/// Everything here is on the main thread, as Flutter's channels are.
final class GoLiveActivity: NSObject, UNUserNotificationCenterDelegate {
  static let shared = GoLiveActivity()

  private static let notificationId = "cardinal.go.question"
  private static let actionPrefix = "cardinal.go.answer."
  private static let questionKey = "goQuestion"
  private static let answersKey = "goAnswers"
  private static let alertNotificationId = "cardinal.go.alert"
  private static let alertKey = "goAlert"

  private var channel: FlutterMethodChannel?
  private let center = UNUserNotificationCenter.current()

  /// A question go mode is waiting on, as last sent.
  private struct Asked: Equatable {
    var id: String
    var text: String
    var answers: [String]
    var labels: [String]
  }

  private var asked: Asked?

  /// The question a notification was posted for, while it's showing.
  private var notified: String?

  /// The ActivityKit half, made on iOS 16.2 and later as the engine starts.
  private var runnerBox: AnyObject?

  @available(iOS 16.2, *)
  private var runner: GoActivityRunner {
    if let runner = runnerBox as? GoActivityRunner { return runner }
    let runner = GoActivityRunner()
    runner.onChange = { [weak self] in self?.syncNotification() }
    runnerBox = runner
    return runner
  }

  /// Takes notification responses and presentations for the app, passing on those that
  /// aren't go mode's to Flutter's app delegate, which passes them to plugins. Called
  /// as the app finishes launching, so a response that launched it isn't missed.
  func becomeNotificationDelegate() {
    center.delegate = self
  }

  /// Listens to the phone's engine from when it's made.
  func attach(messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(name: "cardinal/go/activity", binaryMessenger: messenger)
    channel.setMethodCallHandler { [weak self] call, result in
      self?.handle(call, result: result) ?? result(FlutterMethodNotImplemented)
    }
    self.channel = channel
    GoAnswerRelay.handler = { [weak self] question, answer in
      self?.answered(question: question, answer: answer)
    }
    if #available(iOS 16.2, *) {
      // Ends what a run of the app that's over left showing.
      _ = runner
    }
    let notifications = NotificationCenter.default
    notifications.addObserver(
      self, selector: #selector(appStateChanged),
      name: UIApplication.didEnterBackgroundNotification, object: nil)
    notifications.addObserver(
      self, selector: #selector(appStateChanged),
      name: UIApplication.didBecomeActiveNotification, object: nil)
  }

  private func handle(_ call: FlutterMethodCall, result: @escaping FlutterResult) {
    let arguments = call.arguments as? [String: Any] ?? [:]
    switch call.method {
    case "start":
      let content = arguments["content"] as? [String: Any]
      asked = Self.asked(in: content)
      if #available(iOS 16.2, *),
        let state = Self.decode(content),
        let appName = arguments["appName"] as? String
      {
        // Answered once the activities before have ended and this one is asked for.
        runner.start(attributes: GoActivityAttributes(appName: appName), state: state) {
          [weak self] started in
          self?.syncNotification()
          result(started)
        }
        return
      }
      syncNotification()
      result(false)
    case "update":
      let content = arguments["content"] as? [String: Any]
      asked = Self.asked(in: content)
      let alert = arguments["alert"] as? [String: Any]
      if #available(iOS 16.2, *), let state = Self.decode(content) {
        runner.update(
          state: state,
          alert: alert.map {
            (title: $0["title"] as? String ?? "", body: $0["body"] as? String ?? "")
          })
      }
      if let alert, alert["notify"] as? Bool == true {
        notifyInPlace(title: alert["title"] as? String ?? "", body: alert["body"] as? String ?? "")
      }
      syncNotification()
      result(nil)
    case "end":
      asked = nil
      center.removePendingNotificationRequests(withIdentifiers: [Self.alertNotificationId])
      center.removeDeliveredNotifications(withIdentifiers: [Self.alertNotificationId])
      if #available(iOS 16.2, *), let state = Self.decode(arguments["content"] as? [String: Any]) {
        runner.end(state: state, dismissal: Self.dismissal(arguments["dismissal"] as? [String: Any]))
      }
      syncNotification()
      result(nil)
    case "requestNotificationPermission":
      center.requestAuthorization(options: [.alert, .sound]) { granted, _ in
        DispatchQueue.main.async { result(granted) }
      }
    default:
      result(FlutterMethodNotImplemented)
    }
  }

  // MARK: Answers

  /// Passes an answer on to go mode, and takes away the notification that asked it.
  private func answered(question: String, answer: String) {
    if notified == question { withdrawNotification() }
    channel?.invokeMethod("answer", arguments: ["question": question, "answer": answer])
  }

  // MARK: Notifications

  @objc private func appStateChanged() {
    syncNotification()
  }

  /// Whether the activity is showing and can take answers: buttons on a Live Activity
  /// need iOS 17.
  private var activityTakesAnswers: Bool {
    if #available(iOS 17.0, *) {
      return runner.takesAnswers
    }
    return false
  }

  /// Whether the activity is showing.
  private var activityShowing: Bool {
    if #available(iOS 16.2, *) {
      return runner.showing
    }
    return false
  }

  /// Posts an alert as a notification, where there's no activity to alert with and the
  /// app isn't in front (where go mode's screen says the same).
  private func notifyInPlace(title: String, body: String) {
    guard !activityShowing, UIApplication.shared.applicationState != .active else { return }
    let content = UNMutableNotificationContent()
    content.title = title
    content.body = body
    content.sound = .default
    content.userInfo = [Self.alertKey: true]
    let request = UNNotificationRequest(
      identifier: Self.alertNotificationId, content: content, trigger: nil)
    center.add(request) { error in
      if let error { NSLog("go: alert notification: %@", String(describing: error)) }
    }
  }

  /// Posts the notification for the question go mode is waiting on, or takes it away,
  /// as the question, the activity and the app's state say.
  private func syncNotification() {
    guard let asked, !activityTakesAnswers,
      UIApplication.shared.applicationState != .active
    else {
      withdrawNotification()
      return
    }
    if notified == asked.id { return }
    post(asked)
  }

  private func post(_ asked: Asked) {
    notified = asked.id
    // One category for each set of answers, its actions titled as Dart words them.
    let category = UNNotificationCategory(
      identifier: "cardinal.go." + asked.answers.joined(separator: "."),
      actions: asked.labels.enumerated().map { index, label in
        UNNotificationAction(identifier: Self.actionPrefix + String(index), title: label, options: [])
      },
      intentIdentifiers: [],
      options: [])
    let content = UNMutableNotificationContent()
    content.title = asked.text
    content.sound = .default
    content.categoryIdentifier = category.identifier
    content.userInfo = [Self.questionKey: asked.id, Self.answersKey: asked.answers]
    let request = UNNotificationRequest(identifier: Self.notificationId, content: content, trigger: nil)
    let center = self.center
    // Other code registers categories too (plugins): ours are added to theirs, not put in
    // their place. The notification is added once they're registered.
    center.getNotificationCategories { existing in
      var categories = existing.filter { $0.identifier != category.identifier }
      categories.insert(category)
      center.setNotificationCategories(categories)
      center.getNotificationCategories { _ in
        center.add(request) { error in
          if let error { NSLog("go: question notification: %@", String(describing: error)) }
        }
      }
    }
  }

  private func withdrawNotification() {
    guard notified != nil else { return }
    notified = nil
    center.removePendingNotificationRequests(withIdentifiers: [Self.notificationId])
    center.removeDeliveredNotifications(withIdentifiers: [Self.notificationId])
  }

  func userNotificationCenter(
    _ center: UNUserNotificationCenter,
    didReceive response: UNNotificationResponse,
    withCompletionHandler completionHandler: @escaping @Sendable () -> Void
  ) {
    let info = response.notification.request.content.userInfo
    if info[Self.alertKey] != nil {
      // Tapped: go mode's screen, as a tap on the activity shows it.
      if response.actionIdentifier == UNNotificationDefaultActionIdentifier {
        channel?.invokeMethod("open", arguments: nil)
      }
      completionHandler()
      return
    }
    guard let question = info[Self.questionKey] as? String else {
      if let flutter = UIApplication.shared.delegate as? UNUserNotificationCenterDelegate {
        flutter.userNotificationCenter?(
          center, didReceive: response, withCompletionHandler: completionHandler)
      } else {
        completionHandler()
      }
      return
    }
    let answers = info[Self.answersKey] as? [String] ?? []
    if response.actionIdentifier.hasPrefix(Self.actionPrefix),
      let index = Int(response.actionIdentifier.dropFirst(Self.actionPrefix.count)),
      answers.indices.contains(index)
    {
      answered(question: question, answer: answers[index])
    } else {
      // Tapped or dismissed: the notification is gone either way. Tapped, the app
      // opens on go mode's screen, which asks, as a tap on the activity shows it.
      if notified == question { notified = nil }
      if response.actionIdentifier == UNNotificationDefaultActionIdentifier {
        channel?.invokeMethod("open", arguments: nil)
      }
    }
    completionHandler()
  }

  func userNotificationCenter(
    _ center: UNUserNotificationCenter,
    willPresent notification: UNNotification,
    withCompletionHandler completionHandler: @escaping @Sendable (UNNotificationPresentationOptions) -> Void
  ) {
    let info = notification.request.content.userInfo
    if info[Self.questionKey] != nil || info[Self.alertKey] != nil {
      // Go mode's screen asks, and says, while the app is in front.
      completionHandler([])
    } else if let flutter = UIApplication.shared.delegate as? UNUserNotificationCenterDelegate {
      flutter.userNotificationCenter?(
        center, willPresent: notification, withCompletionHandler: completionHandler)
    } else {
      completionHandler([])
    }
  }

  // MARK: Decoding

  @available(iOS 16.2, *)
  private static func decode(_ content: [String: Any]?) -> GoActivityAttributes.ContentState? {
    guard let content, JSONSerialization.isValidJSONObject(content) else { return nil }
    do {
      let data = try JSONSerialization.data(withJSONObject: content)
      return try JSONDecoder().decode(GoActivityAttributes.ContentState.self, from: data)
    } catch {
      NSLog("go: live activity content: %@", String(describing: error))
      return nil
    }
  }

  private static func asked(in content: [String: Any]?) -> Asked? {
    guard let question = content?["question"] as? [String: Any],
      let id = question["id"] as? String,
      let text = question["text"] as? String,
      let choices = question["choices"] as? [[String: Any]]
    else { return nil }
    return Asked(
      id: id, text: text,
      answers: choices.map { $0["answer"] as? String ?? "" },
      labels: choices.map { $0["label"] as? String ?? "" })
  }

  @available(iOS 16.2, *)
  private static func dismissal(_ dismissal: [String: Any]?) -> ActivityUIDismissalPolicy {
    switch dismissal?["policy"] as? String {
    case "default":
      return .default
    case "after":
      guard let at = (dismissal?["at"] as? NSNumber)?.doubleValue else { return .immediate }
      return .after(Date(timeIntervalSince1970: at / 1000))
    default:
      return .immediate
    }
  }
}

/// Starts, updates and ends the activity with ActivityKit.
@available(iOS 16.2, *)
final class GoActivityRunner {
  typealias State = GoActivityAttributes.ContentState

  /// Called when whether the activity can take answers may have changed.
  var onChange: (() -> Void)?

  private var activity: Activity<GoActivityAttributes>?
  private var attributes: GoActivityAttributes?
  private var latest: State?

  /// The rider swiped the activity away, or turned Live Activities off: it isn't started
  /// again in this trip until they're turned on.
  private var gone = false

  /// ActivityKit's calls, one after another, in the order they were made.
  private var work: Task<Void, Never>?
  private var watching: Task<Void, Never>?
  private var enablement: Task<Void, Never>?
  private let authorization = ActivityAuthorizationInfo()

  init() {
    // Go mode doesn't outlive the app: any activity left is from a run that's over.
    for stale in Activity<GoActivityAttributes>.activities {
      Task { await stale.end(nil, dismissalPolicy: .immediate) }
    }
    let updates = authorization.activityEnablementUpdates
    enablement = Task { [weak self] in
      for await enabled in updates {
        await MainActor.run { self?.enabledChanged(enabled) }
      }
    }
  }

  deinit {
    enablement?.cancel()
    watching?.cancel()
  }

  /// Whether there's an activity showing that can take answers.
  var takesAnswers: Bool {
    activity?.activityState == .active
  }

  /// Whether there's an activity showing, to alert with.
  var showing: Bool {
    activity?.activityState == .active
  }

  /// Ends any activity showing, then starts one showing [state], calling [started]
  /// on the main thread with whether it started. The new one is asked for only once
  /// the others have ended, so there are never two cards, nor more activities than
  /// ActivityKit allows. Until then, updates only change what it will show.
  func start(
    attributes: GoActivityAttributes, state: State, started: @escaping (Bool) -> Void
  ) {
    if let current = activity { finish(current, state: nil, dismissal: .immediate) }
    // An ended activity from the trip before may still be on the Lock Screen.
    for other in Activity<GoActivityAttributes>.activities {
      enqueue { await other.end(nil, dismissalPolicy: .immediate) }
    }
    self.attributes = attributes
    latest = state
    gone = false
    starts += 1
    let start = starts
    starting = true
    enqueue { [weak self] in
      await MainActor.run {
        var didStart = false
        if let self, self.starts == start {
          self.starting = false
          didStart = self.request()
        }
        started(didStart)
      }
    }
  }

  /// Counts [start]s, so a start overtaken by a newer one before its turn asks for
  /// nothing.
  private var starts = 0

  /// Whether a [start] is waiting for the activities before to end.
  private var starting = false

  func update(state: State, alert: (title: String, body: String)?) {
    latest = state
    // A start waiting its turn shows [latest] when it comes. It's made with the app
    // in front, where nothing alerts, so no alert is lost by waiting.
    if starting { return }
    if activity == nil, !gone, UIApplication.shared.applicationState == .active {
      // Live Activities were turned back on, or the start failed: started now, and
      // alerting below if this update alerts.
      if !request() || alert == nil { return }
    }
    guard let activity else { return }
    let configuration = alert.map {
      AlertConfiguration(
        title: LocalizedStringResource(stringLiteral: $0.title),
        body: LocalizedStringResource(stringLiteral: $0.body),
        sound: .default)
    }
    enqueue {
      await activity.update(
        ActivityContent(state: state, staleDate: nil), alertConfiguration: configuration)
    }
  }

  func end(state: State, dismissal: ActivityUIDismissalPolicy) {
    attributes = nil
    latest = nil
    gone = false
    // A start still waiting its turn finds nothing to show, and starts nothing.
    starting = false
    guard let current = activity else { return }
    finish(current, state: state, dismissal: dismissal)
  }

  private func finish(
    _ ending: Activity<GoActivityAttributes>, state: State?, dismissal: ActivityUIDismissalPolicy
  ) {
    activity = nil
    watching?.cancel()
    watching = nil
    enqueue {
      await ending.end(
        state.map { ActivityContent(state: $0, staleDate: nil) }, dismissalPolicy: dismissal)
    }
    onChange?()
  }

  /// Starts an activity showing what was last sent; whether it started.
  private func request() -> Bool {
    guard let attributes, let latest, authorization.areActivitiesEnabled else { return false }
    do {
      let started = try Activity.request(
        attributes: attributes,
        content: ActivityContent(state: latest, staleDate: nil),
        pushType: nil)
      activity = started
      watch(started)
      onChange?()
      return true
    } catch {
      NSLog("go: live activity: %@", String(describing: error))
      return false
    }
  }

  /// Notices the activity ending other than by the app: swiped away by the rider, or
  /// ended by the system as Live Activities are turned off.
  private func watch(_ started: Activity<GoActivityAttributes>) {
    watching?.cancel()
    watching = Task { [weak self] in
      for await state in started.activityStateUpdates {
        let over = state == .dismissed || state == .ended
        await MainActor.run {
          guard let self, self.activity?.id == started.id else { return }
          if over {
            self.activity = nil
            self.gone = true
          }
          self.onChange?()
        }
        if over { return }
      }
    }
  }

  private func enabledChanged(_ enabled: Bool) {
    if enabled {
      gone = false
      if activity == nil, !starting, latest != nil,
        UIApplication.shared.applicationState == .active
      {
        _ = request()
      }
    }
    onChange?()
  }

  private func enqueue(_ job: @escaping () async -> Void) {
    let previous = work
    work = Task {
      await previous?.value
      await job()
    }
  }
}
