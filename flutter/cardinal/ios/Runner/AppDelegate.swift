import Flutter
import UIKit

@main
@objc class AppDelegate: FlutterAppDelegate, FlutterImplicitEngineDelegate {
  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    // Go mode's question notifications; the rest are passed on to Flutter's plugins.
    GoLiveActivity.shared.becomeNotificationDelegate()
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }

  /// Navigation's own location updates, kept for as long as the engine is.
  private var navigationFixes: FlutterEventChannel?
  /// Whether those are needed with the screen off, as that changes.
  private var navigationBackground: FlutterMethodChannel?
  private let navigationFixHandler = NavigationFixes()

  func didInitializeImplicitFlutterEngine(_ engineBridge: FlutterImplicitEngineBridge) {
    GeneratedPluginRegistrant.register(with: engineBridge.pluginRegistry)
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "CardinalNavigation") {
      let channel = FlutterEventChannel(
        name: "cardinal/navigation/fixes", binaryMessenger: registrar.messenger())
      channel.setStreamHandler(navigationFixHandler)
      navigationFixes = channel
      let background = FlutterMethodChannel(
        name: "cardinal/navigation/background", binaryMessenger: registrar.messenger())
      let fixes = navigationFixHandler
      background.setMethodCallHandler { call, result in
        guard call.method == "setBackground", let needed = call.arguments as? Bool else {
          result(FlutterMethodNotImplemented)
          return
        }
        fixes.setBackground(needed)
        result(nil)
      }
      navigationBackground = background
      // A car's screen is told of the trip from this engine (see `CarPlayBridge`).
      CarPlayBridge.shared.attachPhone(messenger: registrar.messenger())
    }
    // Directions and places other apps ask for (see `MapRequests`).
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "CardinalMapRequests") {
      MapRequests.shared.attach(registrar: registrar)
    }
    // Go mode's Live Activity (see `GoLiveActivity`).
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "CardinalGoActivity") {
      GoLiveActivity.shared.attach(messenger: registrar.messenger())
    }
  }
}
