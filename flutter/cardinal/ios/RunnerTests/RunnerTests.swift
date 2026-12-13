import CarPlay
import Testing
import UIKit
@testable import Runner

struct RunnerTests {

  @Test @MainActor
  func carPlayMapAndGuidanceChangeTogether() {
    let map = UIViewController()
    let template = CPMapTemplate()

    CarPlaySceneDelegate.applyContentStyle(.dark, to: map, template: template)
    #expect(map.overrideUserInterfaceStyle == .dark)
    let night = template.guidanceBackgroundColor

    CarPlaySceneDelegate.applyContentStyle(.light, to: map, template: template)
    #expect(map.overrideUserInterfaceStyle == .light)
    #expect(template.guidanceBackgroundColor != night)

    CarPlaySceneDelegate.applyContentStyle(.unspecified, to: map, template: template)
    #expect(map.overrideUserInterfaceStyle == .dark)
    #expect(template.guidanceBackgroundColor == night)
  }

}
