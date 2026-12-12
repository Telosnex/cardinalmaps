import AVFoundation
import Flutter
import os

/// Navigation's voice from on-device synthesis, on `cardinal/speech/player`
/// (`PlatformPcmPlayer` in `pcm_player.dart`, which lists the methods): mono float
/// samples, written as they're made, played by an `AVAudioPlayerNode` through an
/// `AVAudioEngine` of the utterance's own.
///
/// It plays in the audio session `SpeechSession` activates and lets go of, as Dart says,
/// and never activates or lets go of it itself. `prepare` sets the session up as
/// `PlatformSpeaker` has `flutter_tts` set it up: playback, so it speaks with the screen
/// locked (with the `audio` background mode); other audio ducked, and spoken audio such
/// as a podcast paused; Bluetooth A2DP; the voice prompt mode. It's set again as an
/// utterance starts if anything has changed it since, such as recording a voice
/// (`VoiceRecorder`).
///
/// Starting the engine activates the session if `SpeechSession` hasn't yet, as it's about
/// to. Each utterance's engine is stopped before `finish` or `stop` is answered: iOS won't
/// let go of a session whose audio is running, and stops the audio if made to, so it's
/// quiet before Dart lets go.
///
/// All of it is done on `queue`, never the main thread (starting an engine takes tens of
/// milliseconds), in the order asked. Samples are scheduled on the node as they come, and
/// kept until it says they've been played back: it plays them in order, and silence when
/// it runs out, as when synthesis falls behind, carrying on as more comes. `finish` is
/// answered once the last has been played back (`.dataPlayedBack`, which counts the
/// output's latency), or false if that hasn't come a couple of seconds after it should.
///
/// A change to the output's format, as when Bluetooth or CarPlay connects mid-utterance,
/// stops the engine: a new one is made for the new route, and what hadn't been played back
/// is scheduled again, from the start of the piece that was playing, so a word or two may
/// be heard twice. An interruption (a call, Siri) ends the utterance: the rest is dropped,
/// and `finish` answered false; one started during a call fails to start, and `start` is
/// answered `unavailable`. Media services being reset ends it too, and the category is
/// set again.
final class PcmPlayer {
  private static let log = Logger(subsystem: "com.cardinalcarto.cardinal", category: "Speech")

  /// Where the player and `VoiceRecorder` do everything, one thing at a time.
  static let queue = DispatchQueue(
    label: "com.cardinalcarto.cardinal.speech-audio", qos: .userInitiated)

  /// The session's options for the voice, as `PlatformSpeaker` sets them through
  /// `flutter_tts`.
  private static let options: AVAudioSession.CategoryOptions = [
    .duckOthers, .interruptSpokenAudioAndMixWithOthers, .allowBluetoothA2DP,
  ]

  /// How many times an utterance's engine is made again for a changed output before the
  /// utterance is given up on.
  private static let restarts = 3

  private var channel: FlutterMethodChannel?

  /// Whether a voice is being recorded (`VoiceRecorder`), when the voice can't speak; asked
  /// on `queue`.
  var recording: () -> Bool = { false }

  // What follows is `queue`'s.

  /// Whether `prepare` has been asked for, after which the category is kept to the voice's.
  private var prepared = false
  private var utterance: Utterance?

  /// Whether an utterance is under way, finishing included: no voice is recorded then.
  var active: Bool { utterance != nil }

  /// One utterance: its samples, as scheduled and not yet played back, and the engine
  /// playing them.
  private final class Utterance {
    let format: AVAudioFormat
    var engine: AVAudioEngine
    var node: AVAudioPlayerNode
    var observer: NSObjectProtocol?
    /// Counts engines stopped, so a node's callbacks count only while it's playing.
    var generation = 0
    var restarts = 0
    var pending: [AVAudioPCMBuffer] = []
    /// Whether it takes samples: until it's finished.
    var open = true
    var finishing: FlutterResult?

    init(format: AVAudioFormat, engine: AVAudioEngine, node: AVAudioPlayerNode) {
      self.format = format
      self.engine = engine
      self.node = node
    }
  }

  func attach(messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(
      name: "cardinal/speech/player", binaryMessenger: messenger)
    channel.setMethodCallHandler { [weak self] call, result in
      guard let self else { return result(nil) }
      self.handle(call, result)
    }
    self.channel = channel
    let center = NotificationCenter.default
    _ = center.addObserver(
      forName: AVAudioSession.interruptionNotification, object: nil, queue: nil
    ) { [weak self] note in
      guard
        let raw = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt,
        AVAudioSession.InterruptionType(rawValue: raw) == .began
      else { return }
      Self.queue.async { self?.end(played: false, why: "interrupted") }
    }
    _ = center.addObserver(
      forName: AVAudioSession.mediaServicesWereResetNotification, object: nil, queue: nil
    ) { [weak self] _ in
      Self.queue.async {
        guard let self else { return }
        // Its engine went with the media services: let go of, not stopped.
        self.end(played: false, why: "media services were reset", stopping: false)
        if self.prepared && !self.recording() { self.setCategory() }
      }
    }
  }

  private func handle(_ call: FlutterMethodCall, _ result: @escaping FlutterResult) {
    switch call.method {
    case "prepare":
      Self.queue.async { Self.reply(result, self.prepare()) }
    case "start":
      let rate = (call.arguments as? [String: Any])?["sampleRate"] as? Int ?? 0
      Self.queue.async { Self.reply(result, self.start(rate: rate)) }
    case "write":
      // Answered at once: what follows is done in order on the queue.
      result(nil)
      guard let samples = call.arguments as? FlutterStandardTypedData, samples.type == .float32
      else { return }
      Self.queue.async { self.write(samples.data) }
    case "finish":
      Self.queue.async { self.finish(result) }
    case "stop":
      Self.queue.async {
        self.end(played: false)
        Self.reply(result, nil)
      }
    default:
      result(FlutterMethodNotImplemented)
    }
  }

  /// Answers Dart, on the main thread.
  static func reply(_ result: @escaping FlutterResult, _ answer: Any?) {
    DispatchQueue.main.async { result(answer) }
  }

  private func prepare() -> Any? {
    prepared = true
    // Not under a recording, whose category it is for now: it's set as the next
    // utterance starts.
    if recording() { return nil }
    return setCategory()
  }

  /// Sets the session's category to the voice's, unless it is already.
  @discardableResult
  private func setCategory() -> Any? {
    let session = AVAudioSession.sharedInstance()
    if session.category == .playback && session.mode == .voicePrompt
      && session.categoryOptions.isSuperset(of: Self.options)
    {
      return nil
    }
    do {
      try session.setCategory(.playback, mode: .voicePrompt, options: Self.options)
      return nil
    } catch {
      Self.log.error(
        "Couldn't set the voice's category: \(error.localizedDescription, privacy: .public)")
      return FlutterError(code: "failed", message: error.localizedDescription, details: nil)
    }
  }

  private func start(rate: Int) -> Any? {
    if recording() {
      return FlutterError(code: "busy", message: "A voice is being recorded", details: nil)
    }
    end(played: false)
    guard
      rate > 0,
      let format = AVAudioFormat(
        commonFormat: .pcmFormatFloat32, sampleRate: Double(rate), channels: 1,
        interleaved: false)
    else {
      return FlutterError(code: "unavailable", message: "No sample rate", details: nil)
    }
    if prepared { setCategory() }
    do {
      let (engine, node) = try Self.play(format)
      let utterance = Utterance(format: format, engine: engine, node: node)
      utterance.observer = observe(utterance)
      self.utterance = utterance
      return nil
    } catch {
      Self.log.error("Couldn't start the voice: \(error.localizedDescription, privacy: .public)")
      return FlutterError(code: "unavailable", message: error.localizedDescription, details: nil)
    }
  }

  /// An engine playing a node that plays [format], mixed to the output.
  private static func play(_ format: AVAudioFormat) throws -> (AVAudioEngine, AVAudioPlayerNode) {
    let engine = AVAudioEngine()
    let node = AVAudioPlayerNode()
    engine.attach(node)
    engine.connect(node, to: engine.mainMixerNode, format: format)
    engine.prepare()
    try engine.start()
    node.play()
    return (engine, node)
  }

  /// Watches [utterance]'s engine for a change to the output, which stops it.
  private func observe(_ utterance: Utterance) -> NSObjectProtocol {
    let generation = utterance.generation
    return NotificationCenter.default.addObserver(
      forName: .AVAudioEngineConfigurationChange, object: utterance.engine, queue: nil
    ) { [weak self, weak utterance] _ in
      Self.queue.async {
        guard let self, let utterance, self.utterance === utterance,
          utterance.generation == generation
        else { return }
        self.restart(utterance)
      }
    }
  }

  /// Plays what's left of [utterance] on a new engine, after the output changed.
  private func restart(_ utterance: Utterance) {
    Self.log.notice("The voice's output changed; starting it again")
    stopEngine(utterance)
    utterance.restarts += 1
    if utterance.restarts > Self.restarts {
      return end(played: false, why: "the output kept changing")
    }
    do {
      let (engine, node) = try Self.play(utterance.format)
      utterance.engine = engine
      utterance.node = node
    } catch {
      return end(
        played: false,
        why: "it couldn't start again: \(error.localizedDescription)", stopping: false)
    }
    utterance.observer = observe(utterance)
    let pending = utterance.pending
    utterance.pending = []
    for buffer in pending { schedule(buffer, on: utterance) }
    if utterance.finishing != nil { watch(utterance) }
  }

  private func write(_ data: Data) {
    guard let utterance, utterance.open else { return }
    let frames = data.count / MemoryLayout<Float>.size
    guard
      frames > 0,
      let buffer = AVAudioPCMBuffer(
        pcmFormat: utterance.format, frameCapacity: AVAudioFrameCount(frames)),
      let channel = buffer.floatChannelData?[0]
    else { return }
    buffer.frameLength = AVAudioFrameCount(frames)
    data.withUnsafeBytes { (raw: UnsafeRawBufferPointer) in
      if let from = raw.baseAddress {
        memcpy(channel, from, frames * MemoryLayout<Float>.size)
      }
    }
    schedule(buffer, on: utterance)
  }

  private func schedule(_ buffer: AVAudioPCMBuffer, on utterance: Utterance) {
    utterance.pending.append(buffer)
    let generation = utterance.generation
    utterance.node.scheduleBuffer(buffer, completionCallbackType: .dataPlayedBack) {
      [weak self, weak utterance] _ in
      Self.queue.async {
        guard let self, let utterance, self.utterance === utterance,
          utterance.generation == generation,
          let index = utterance.pending.firstIndex(where: { $0 === buffer })
        else { return }
        utterance.pending.remove(at: index)
        self.check(utterance)
      }
    }
  }

  private func finish(_ result: @escaping FlutterResult) {
    guard let utterance else { return Self.reply(result, false) }
    if let earlier = utterance.finishing { Self.reply(earlier, false) }
    utterance.open = false
    utterance.finishing = result
    check(utterance)
    if self.utterance === utterance { watch(utterance) }
  }

  /// Ends [utterance] as played, if it's finished and all of it has been played back.
  private func check(_ utterance: Utterance) {
    if utterance.finishing != nil && utterance.pending.isEmpty { end(played: true) }
  }

  /// Gives up on [utterance] if what's left of it hasn't been played back a couple of
  /// seconds after it should have been, as by an engine that stopped without saying.
  private func watch(_ utterance: Utterance) {
    let frames = utterance.pending.reduce(0) { $0 + Int($1.frameLength) }
    let seconds = Double(frames) / utterance.format.sampleRate + 2
    let generation = utterance.generation
    Self.queue.asyncAfter(deadline: .now() + seconds) { [weak self, weak utterance] in
      guard let self, let utterance, self.utterance === utterance,
        utterance.generation == generation
      else { return }
      self.end(played: false, why: "it wasn't played back in time")
    }
  }

  /// Ends the utterance under way, if any: its engine is stopped (if [stopping]) before
  /// its `finish` is answered [played].
  private func end(played: Bool, why: String? = nil, stopping: Bool = true) {
    guard let utterance else { return }
    self.utterance = nil
    if let why { Self.log.notice("The voice stopped: \(why, privacy: .public)") }
    if stopping {
      stopEngine(utterance)
    } else if let observer = utterance.observer {
      NotificationCenter.default.removeObserver(observer)
    }
    utterance.pending = []
    if let finishing = utterance.finishing { Self.reply(finishing, played) }
    utterance.finishing = nil
  }

  private func stopEngine(_ utterance: Utterance) {
    if let observer = utterance.observer { NotificationCenter.default.removeObserver(observer) }
    utterance.observer = nil
    // Its node's callbacks, as it stops, are for nothing.
    utterance.generation += 1
    utterance.node.stop()
    utterance.engine.stop()
  }
}
