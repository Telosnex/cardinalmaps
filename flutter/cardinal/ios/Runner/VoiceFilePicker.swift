import AVFoundation
import Flutter
import UIKit
import UniformTypeIdentifiers

/// Read the selected document in place. Only a short mono clip goes to Dart.
final class VoiceFilePicker: NSObject, UIDocumentPickerDelegate {
  private var channel: FlutterMethodChannel?
  private var pending: FlutterResult?

  func attach(messenger: FlutterBinaryMessenger, engine: FlutterEngine) {
    let channel = FlutterMethodChannel(
      name: "cardinal/speech/audio_file", binaryMessenger: messenger)
    self.channel = channel
    channel.setMethodCallHandler { [weak engine, weak self] call, result in
      guard call.method == "pick" else {
        result(FlutterMethodNotImplemented)
        return
      }
      guard let self, self.pending == nil, let screen = engine?.viewController,
        screen.viewIfLoaded?.window != nil, screen.presentedViewController == nil
      else {
        result(FlutterError(code: "unavailable", message: nil, details: nil))
        return
      }
      let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.audio], asCopy: false)
      picker.delegate = self
      picker.modalPresentationStyle = .fullScreen
      self.pending = result
      screen.present(picker, animated: true)
    }
  }

  func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
    finish(nil)
  }

  func documentPicker(
    _ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]
  ) {
    guard let url = urls.first else {
      finish(nil)
      return
    }
    DispatchQueue.global(qos: .userInitiated).async {
      let clip = Self.read(url)
      DispatchQueue.main.async {
        if let clip {
          self.finish(clip)
        } else {
          self.finish(FlutterError(code: "invalid_audio", message: nil, details: nil))
        }
      }
    }
  }

  private func finish(_ value: Any?) {
    let result = pending
    pending = nil
    result?(value)
  }

  private static func read(_ url: URL) -> [String: Any]? {
    let access = url.startAccessingSecurityScopedResource()
    defer {
      if access { url.stopAccessingSecurityScopedResource() }
    }
    var clip: [String: Any]?
    let coordinator = NSFileCoordinator(filePresenter: nil)
    coordinator.coordinate(readingItemAt: url, options: [], error: nil) { local in
      clip = try? decode(local)
    }
    return clip
  }

  private static func decode(_ url: URL) throws -> [String: Any]? {
    let file = try AVAudioFile(forReading: url, commonFormat: .pcmFormatFloat32, interleaved: false)
    let format = file.processingFormat
    guard (8000...192000).contains(format.sampleRate), (1...8).contains(format.channelCount),
      let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 4096)
    else { return nil }

    let rate = Int(format.sampleRate)
    let channels = Int(format.channelCount)
    let limit = rate * 8
    var samples = [Float]()
    samples.reserveCapacity(limit)
    while samples.count < limit {
      let frames = min(buffer.frameCapacity, AVAudioFrameCount(limit - samples.count))
      try file.read(into: buffer, frameCount: frames)
      guard buffer.frameLength > 0 else { break }
      guard let data = buffer.floatChannelData else { return nil }
      for frame in 0..<Int(buffer.frameLength) {
        var sum: Float = 0
        for channel in 0..<channels { sum += data[channel][frame] }
        guard sum.isFinite else { return nil }
        samples.append(max(-1, min(1, sum / Float(channels))))
      }
    }
    guard !samples.isEmpty else { return nil }
    return [
      "sampleRate": rate,
      "samples": FlutterStandardTypedData(float32: samples.withUnsafeBytes { Data($0) }),
    ]
  }
}
