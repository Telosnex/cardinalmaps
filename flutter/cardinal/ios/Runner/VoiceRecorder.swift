import AVFoundation
import Flutter
import os

/// Recording a voice for navigation's spoken directions, on `cardinal/speech/recorder`,
/// with its levels on `cardinal/speech/recorder/levels` (`PlatformVoiceRecorder` in
/// `voice_recorder.dart`, which lists the methods and events).
///
/// `start` asks for the microphone if the app hasn't been asked yet. iOS asks only once:
/// a refusal, then or before, is answered `permanentlyDenied`, as only Settings can allow
/// it after.
///
/// It records from an `AVAudioEngine`'s input, at the microphone's own rate (usually
/// 48 kHz; iOS won't tap it at another), keeping the first channel. For the recording
/// the audio session is the recorder's: its category is set to record, in the
/// measurement mode, which keeps iOS's own processing of the voice to a minimum, as
/// Android's `VOICE_RECOGNITION` source does; and activated, which stops other apps'
/// audio. When the recording ends the session is let go of, letting their audio come
/// back, and its category is put back as it was, for navigation's voice. The samples
/// stay in memory, never written anywhere, until `stop` hands them over or `cancel`
/// drops them.
///
/// It won't record while navigation's voice is speaking (`PcmPlayer.active`): `start` is
/// answered `busy`. Nor will the voice speak while it records.
///
/// A recording stops by itself at its longest, and when it's cut off: by an interruption
/// (a call, Siri), a change to the input (a headset plugged in), or media services being
/// reset. Either is sent as an event, and what came before is kept for `stop`.
///
/// It works on `PcmPlayer.queue`, the player's, never the main thread: setting the session
/// up and letting it go take a while. The input's tap adds samples from a thread of its
/// own.
final class VoiceRecorder: NSObject, FlutterStreamHandler {
  private static let log = Logger(subsystem: "com.cardinalcarto.cardinal", category: "Speech")
  private static var queue: DispatchQueue { PcmPlayer.queue }

  private let player: PcmPlayer
  private var methods: FlutterMethodChannel?
  private var levels: FlutterEventChannel?

  /// The main thread's.
  private var sink: FlutterEventSink?

  /// The recording under way, or one that stopped by itself and `stop` hasn't taken; the
  /// queue's.
  private var recording: Recording?

  /// How the session was set up before a recording, to be put back after.
  private struct Setup {
    let category: AVAudioSession.Category
    let mode: AVAudioSession.Mode
    let options: AVAudioSession.CategoryOptions
  }

  private final class Recording {
    let id: Int
    let rate: Double
    /// The most frames it takes.
    let most: Int
    let engine: AVAudioEngine
    let setup: Setup
    var observer: NSObjectProtocol?
    /// Whether the microphone is still on; the queue's.
    var capturing = true
    /// Whether it was cut off; the queue's.
    var interrupted = false
    /// The samples and whether they've reached [most], the tap's and the queue's, under
    /// [lock].
    let lock = NSLock()
    var samples: [Float] = []
    var full = false

    init(id: Int, rate: Double, most: Int, engine: AVAudioEngine, setup: Setup) {
      self.id = id
      self.rate = rate
      self.most = most
      self.engine = engine
      self.setup = setup
    }
  }

  init(player: PcmPlayer) {
    self.player = player
    super.init()
    player.recording = { [weak self] in self?.recording?.capturing == true }
  }

  func attach(messenger: FlutterBinaryMessenger) {
    let methods = FlutterMethodChannel(
      name: "cardinal/speech/recorder", binaryMessenger: messenger)
    methods.setMethodCallHandler { [weak self] call, result in
      guard let self else { return result(nil) }
      self.handle(call, result)
    }
    self.methods = methods
    let levels = FlutterEventChannel(
      name: "cardinal/speech/recorder/levels", binaryMessenger: messenger)
    levels.setStreamHandler(self)
    self.levels = levels
    let center = NotificationCenter.default
    _ = center.addObserver(
      forName: AVAudioSession.interruptionNotification, object: nil, queue: nil
    ) { [weak self] note in
      guard
        let raw = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt,
        AVAudioSession.InterruptionType(rawValue: raw) == .began
      else { return }
      Self.queue.async { self?.cutOff("interrupted") }
    }
    _ = center.addObserver(
      forName: AVAudioSession.mediaServicesWereResetNotification, object: nil, queue: nil
    ) { [weak self] _ in
      Self.queue.async { self?.cutOff("media services were reset") }
    }
  }

  func onListen(withArguments arguments: Any?, eventSink events: @escaping FlutterEventSink)
    -> FlutterError?
  {
    sink = events
    return nil
  }

  func onCancel(withArguments arguments: Any?) -> FlutterError? {
    sink = nil
    return nil
  }

  private func handle(_ call: FlutterMethodCall, _ result: @escaping FlutterResult) {
    switch call.method {
    case "start":
      let arguments = call.arguments as? [String: Any]
      let id = arguments?["id"] as? Int ?? 0
      let maxMillis = arguments?["maxMillis"] as? Int ?? 8_000
      Self.queue.async { self.start(id: id, maxMillis: maxMillis, result) }
    case "stop":
      Self.queue.async { self.stop(result) }
    case "cancel":
      Self.queue.async {
        self.cancel()
        PcmPlayer.reply(result, nil)
      }
    default:
      result(FlutterMethodNotImplemented)
    }
  }

  private func start(id: Int, maxMillis: Int, _ result: @escaping FlutterResult) {
    cancel()
    if player.active { return PcmPlayer.reply(result, "busy") }
    switch Self.permission() {
    case .granted:
      begin(id: id, maxMillis: maxMillis, result)
    case .denied:
      PcmPlayer.reply(result, "permanentlyDenied")
    case .undetermined:
      Self.ask { granted in
        Self.queue.async {
          if granted {
            self.begin(id: id, maxMillis: maxMillis, result)
          } else {
            PcmPlayer.reply(result, "permanentlyDenied")
          }
        }
      }
    }
  }

  private enum Permission { case granted, denied, undetermined }

  private static func permission() -> Permission {
    if #available(iOS 17.0, *) {
      switch AVAudioApplication.shared.recordPermission {
      case .granted: return .granted
      case .denied: return .denied
      default: return .undetermined
      }
    } else {
      switch AVAudioSession.sharedInstance().recordPermission {
      case .granted: return .granted
      case .denied: return .denied
      default: return .undetermined
      }
    }
  }

  /// Shows the system's question; [answer] is called on a thread of its choosing.
  private static func ask(_ answer: @escaping (Bool) -> Void) {
    if #available(iOS 17.0, *) {
      AVAudioApplication.requestRecordPermission(completionHandler: answer)
    } else {
      AVAudioSession.sharedInstance().requestRecordPermission(answer)
    }
  }

  private func begin(id: Int, maxMillis: Int, _ result: @escaping FlutterResult) {
    // Checked again: the voice may have started while the question was up.
    if player.active { return PcmPlayer.reply(result, "busy") }
    let session = AVAudioSession.sharedInstance()
    let setup = Setup(
      category: session.category, mode: session.mode, options: session.categoryOptions)
    do {
      try session.setCategory(.record, mode: .measurement, options: [])
      try session.setActive(true)
    } catch {
      Self.log.error(
        "Couldn't set up the session to record: \(error.localizedDescription, privacy: .public)")
      release(setup)
      return PcmPlayer.reply(result, "unavailable")
    }
    let engine = AVAudioEngine()
    let input = engine.inputNode
    let format = input.outputFormat(forBus: 0)
    // No input, as with no microphone: tapping it would raise.
    guard format.sampleRate > 0 && format.channelCount > 0 else {
      Self.log.error("No microphone to record from")
      release(setup)
      return PcmPlayer.reply(result, "unavailable")
    }
    let recording = Recording(
      id: id, rate: format.sampleRate,
      most: Int(format.sampleRate * Double(maxMillis) / 1000), engine: engine, setup: setup)
    // About ten levels a second.
    input.installTap(
      onBus: 0, bufferSize: AVAudioFrameCount(format.sampleRate / 10), format: format
    ) { [weak self, weak recording] buffer, _ in
      guard let self, let recording else { return }
      self.heard(buffer, in: recording)
    }
    engine.prepare()
    do {
      try engine.start()
    } catch {
      Self.log.error(
        "Couldn't start the microphone: \(error.localizedDescription, privacy: .public)")
      input.removeTap(onBus: 0)
      release(setup)
      return PcmPlayer.reply(result, "unavailable")
    }
    recording.observer = NotificationCenter.default.addObserver(
      forName: .AVAudioEngineConfigurationChange, object: engine, queue: nil
    ) { [weak self] _ in
      Self.queue.async { self?.cutOff("the input changed") }
    }
    self.recording = recording
    PcmPlayer.reply(result, "started")
  }

  /// Takes [buffer], on the tap's thread: its samples, up to the recording's most, and
  /// its level.
  private func heard(_ buffer: AVAudioPCMBuffer, in recording: Recording) {
    guard let channel = buffer.floatChannelData?[0] else { return }
    let count = Int(buffer.frameLength)
    guard count > 0 else { return }
    var sum: Float = 0
    for i in 0..<count { sum += channel[i] * channel[i] }
    let level = Double((sum / Float(count)).squareRoot())
    recording.lock.lock()
    let room = max(recording.most - recording.samples.count, 0)
    recording.samples.append(contentsOf: UnsafeBufferPointer(start: channel, count: min(count, room)))
    let reached = !recording.full && recording.samples.count >= recording.most
    if reached { recording.full = true }
    recording.lock.unlock()
    DispatchQueue.main.async { self.sink?(level) }
    if reached {
      Self.queue.async { self.ended(recording, "limit") }
    }
  }

  /// The recording under way stopped by itself, for [why].
  private func cutOff(_ why: String) {
    guard let recording, recording.capturing else { return }
    Self.log.notice("Recording stopped: \(why, privacy: .public)")
    recording.interrupted = true
    ended(recording, "interrupted")
  }

  /// [recording] stopped by itself, as [end] (`limit` or `interrupted`): the microphone
  /// goes, and Dart is told; the samples are kept for `stop`.
  private func ended(_ recording: Recording, _ end: String) {
    guard self.recording === recording, recording.capturing else { return }
    finish(recording)
    release(recording.setup)
    let event: [String: Any] = ["id": recording.id, "end": end]
    DispatchQueue.main.async { self.sink?(event) }
  }

  private func stop(_ result: @escaping FlutterResult) {
    guard let recording else { return PcmPlayer.reply(result, nil) }
    self.recording = nil
    let capturing = recording.capturing
    if capturing { finish(recording) }
    recording.lock.lock()
    let samples = recording.samples
    recording.lock.unlock()
    let data = samples.withUnsafeBufferPointer { Data(buffer: $0) }
    let answer: [String: Any] = [
      "samples": FlutterStandardTypedData(float32: data),
      "sampleRate": Int(recording.rate),
      "interrupted": recording.interrupted,
    ]
    PcmPlayer.reply(result, answer)
    // After the answer: letting go of the session takes a while.
    if capturing { release(recording.setup) }
  }

  private func cancel() {
    guard let recording else { return }
    self.recording = nil
    if recording.capturing {
      finish(recording)
      release(recording.setup)
    }
  }

  /// Turns [recording]'s microphone off.
  private func finish(_ recording: Recording) {
    recording.capturing = false
    if let observer = recording.observer { NotificationCenter.default.removeObserver(observer) }
    recording.observer = nil
    recording.engine.inputNode.removeTap(onBus: 0)
    recording.engine.stop()
  }

  /// Lets go of the session, letting other apps' audio come back, and puts its category
  /// back as [setup] had it.
  private func release(_ setup: Setup) {
    let session = AVAudioSession.sharedInstance()
    do {
      try session.setActive(false, options: .notifyOthersOnDeactivation)
    } catch {
      Self.log.error(
        "Couldn't let go of the recording session: \(error.localizedDescription, privacy: .public)")
    }
    do {
      try session.setCategory(setup.category, mode: setup.mode, options: setup.options)
    } catch {
      Self.log.error(
        "Couldn't put the session's category back: \(error.localizedDescription, privacy: .public)")
    }
  }
}
