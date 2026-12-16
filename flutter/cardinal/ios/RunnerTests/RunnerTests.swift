import CarPlay
import MapKit
import Testing
import UIKit
@testable import Runner

struct RunnerTests {

  @Test @MainActor
  func mapsPassesOnlyAnExplicitTravelModeToDart() {
    #expect(MapRequests.mode(.cycling) as? String == "cycling")
    #expect(MapRequests.mode(.walking) as? String == "walking")
    #expect(MapRequests.mode(.automobile) as? String == "driving")
    #expect(MapRequests.mode(.transit) as? String == "transit")
    #expect(MapRequests.mode(.any) is NSNull)
    #expect(MapRequests.mode([.walking, .cycling]) is NSNull)
  }

  @Test @MainActor
  func navLogSamplesOncePerIntervalAndImmediatelyOnANewTrip() {
    var sampling = NavLog.Sampling()
    func due(_ generation: Int64, _ time: CFTimeInterval) -> Bool {
      sampling.due(generation, at: time)
    }
    #expect(!due(-1, 0))
    #expect(due(1, 1))
    #expect(!due(1, 1))
    #expect(!due(1, 5.99))
    #expect(due(1, 6))
    #expect(due(2, 6.1))
    #expect(!due(-1, 12))
  }

  @Test @MainActor
  func carPlayCancellationIgnoresUpdatesUntilThePhoneEndsTheTrip() {
    let bridge = CarPlayBridge()
    var states: [String] = []
    bridge.onTrip = { states.append($0?["state"] as? String ?? "idle") }
    bridge.receiveTrip(["state": "rerouting"])
    bridge.cancelNavigation()
    #expect(bridge.trip == nil)
    #expect(states == ["rerouting", "idle"])
    bridge.cancelNavigation()
    bridge.receiveTrip(["state": "onRoute"])
    #expect(bridge.trip == nil)
    bridge.receiveTrip(nil)
    bridge.receiveTrip(["state": "acquiring"])
    #expect(states == ["rerouting", "idle", "acquiring"])

    // A disconnect can drop the idle message. A new connection starts fresh.
    bridge.cancelNavigation()
    bridge.setConnected(false)
    bridge.setConnected(true)
    bridge.receiveTrip(["state": "onRoute"])
    #expect(states.last == "onRoute")
  }

  @Test @MainActor
  func carPlayGuidanceFollowsGlassIndependentlyOfDayMap() {
    let map = UIViewController()
    let template = CPMapTemplate()

    func panel(_ appearance: UIUserInterfaceStyle) -> UIColor {
      let traits = UITraitCollection(traitsFrom: [
        UITraitCollection(userInterfaceIdiom: .carPlay),
        UITraitCollection(userInterfaceStyle: appearance),
      ])
      return template.guidanceBackgroundColor.resolvedColor(with: traits)
    }

    CarPlaySceneDelegate.applyContentStyle(.light, to: map, template: template)
    #expect(map.overrideUserInterfaceStyle == .light)
    let cream = UIColor(red: 245 / 255, green: 243 / 255, blue: 236 / 255, alpha: 1)
    let gray = UIColor(red: 88 / 255, green: 87 / 255, blue: 90 / 255, alpha: 1)
    #expect(panel(.light) == cream)
    #expect(panel(.dark) == gray)

    let night = UIColor(red: 0.17, green: 0.17, blue: 0.18, alpha: 1)
    for style in [UIUserInterfaceStyle.dark, .unspecified] {
      CarPlaySceneDelegate.applyContentStyle(style, to: map, template: template)
      #expect(map.overrideUserInterfaceStyle == .dark)
      #expect(panel(.light) == night)
      #expect(panel(.dark) == night)
    }
  }

}
