import Contacts
import Flutter
import MapKit
import UIKit

/// Requests from other apps to show a place or give directions, passed to the phone's
/// Flutter engine (`map_requests.dart`, on `cardinal/maps`):
///
/// - directions that Maps hands to a routing app (the Maps capability: the modes in
///   `MKDirectionsApplicationSupportedModes`, and the `com.apple.maps.directionsrequest`
///   document type), decoded here with MapKit into the trip's two ends and its mode;
/// - `geo-navigation:` URLs, which the system sends the default navigation app (the
///   `com.apple.developer.navigation-app` entitlement, and the `geo-navigation` URL
///   scheme), passed on as they are for Dart to read;
/// - `geo:` URIs (RFC 5870, and Android's `?q=` for an address), which web pages and
///   other apps link places and addresses with, also passed on as they are.
///
/// Each comes to a scene: the phone's, through Flutter's scene life cycle, at launch
/// (`willConnectTo`) or while the app runs (`openURLContexts`); or the car's, which
/// `CarPlaySceneDelegate` hands on. They're kept until the engine says it's `ready`,
/// since one that opens the app arrives before Dart runs, and the engine is given those
/// kept as the answer; after that each is sent as it comes (`request`).
///
/// A request is a map: `{type: directions, from, to, mode}`, each end null if the
/// request has none, `{current: true}` for where you are, or else `lat`, `lng`, and as
/// much as Maps knows of `name`, `street`, `housenumber`, `postcode`, `city`, `region`
/// and `countryCode`, or just an `address` to look up if it has no coordinate; `mode` is
/// `driving`, `walking`, `cycling` or `transit`, or null for any other. Or `{type: url, url}`.
///
/// Everything here is on the main thread, as Flutter's channels and scenes are.
final class MapRequests: NSObject, FlutterSceneLifeCycleDelegate {
  static let shared = MapRequests()

  private var channel: FlutterMethodChannel?
  private var ready = false
  private var pending: [[String: Any]] = []

  /// Listens to the phone's engine, and to its scene's URLs, from when it's made.
  func attach(registrar: FlutterPluginRegistrar) {
    let channel = FlutterMethodChannel(
      name: "cardinal/maps", binaryMessenger: registrar.messenger())
    channel.setMethodCallHandler { [weak self] call, result in
      guard let self, call.method == "ready" else { return result(FlutterMethodNotImplemented) }
      self.ready = true
      result(self.pending)
      self.pending = []
    }
    self.channel = channel
    registrar.addSceneDelegate(self)
  }

  /// Passes on those of [urls] that are requests; whether there were any.
  @discardableResult
  func open(_ urls: [URL]) -> Bool {
    var handled = false
    for url in urls {
      guard let request = Self.request(url) else { continue }
      handled = true
      if ready, let channel {
        channel.invokeMethod("request", arguments: request)
      } else {
        pending.append(request)
      }
    }
    return handled
  }

  // MARK: The phone's scene

  // The selectors are spelled out: these are optional requirements, which Swift would
  // otherwise leave uncalled if its name for one differed.

  @objc(scene:willConnectToSession:options:)
  func scene(
    _ scene: UIScene, willConnectTo session: UISceneSession,
    options connectionOptions: UIScene.ConnectionOptions?
  ) -> Bool {
    guard let contexts = connectionOptions?.urlContexts, !contexts.isEmpty else { return false }
    return open(contexts.map(\.url))
  }

  @objc(scene:openURLContexts:)
  func scene(_ scene: UIScene, openURLContexts URLContexts: Set<UIOpenURLContext>) -> Bool {
    open(URLContexts.map(\.url))
  }

  // MARK: Reading requests

  /// What [url] asks for, or nil if it's no request of ours.
  static func request(_ url: URL) -> [String: Any]? {
    if let scheme = url.scheme?.lowercased(), scheme == "geo-navigation" || scheme == "geo" {
      return ["type": "url", "url": url.absoluteString]
    }
    guard MKDirections.Request.isDirectionsRequest(url) else { return nil }
    let request = MKDirections.Request(contentsOf: url)
    return [
      "type": "directions",
      "from": end(request.source),
      "to": end(request.destination),
      "mode": mode(request.transportType),
    ]
  }

  /// Pass a single mode by its Dart `TravelMode` name. Leave the choice open for
  /// `.any` and combinations of modes.
  static func mode(_ type: MKDirectionsTransportType) -> Any {
    switch type {
    case .automobile: return "driving"
    case .walking: return "walking"
    case .cycling: return "cycling"
    case .transit: return "transit"
    default: return NSNull()
    }
  }

  /// One end of the trip. `placemark` is what every iOS the app runs on has, though
  /// iOS 26 has newer ways to read the same.
  private static func end(_ item: MKMapItem?) -> Any {
    guard let item else { return NSNull() }
    if item.isCurrentLocation { return ["current": true] }
    let placemark = item.placemark
    var end: [String: Any] = [:]
    let street = placemark.thoroughfare
    let housenumber = placemark.subThoroughfare
    // An address without a name of its own is named for its first line.
    let firstLine = [housenumber, street].compactMap { $0 }.joined(separator: " ")
    if let name = item.name, !name.isEmpty, name != firstLine, name != street {
      end["name"] = name
    }
    end["street"] = street
    end["housenumber"] = housenumber
    end["postcode"] = placemark.postalCode
    end["city"] = placemark.locality
    end["region"] = placemark.administrativeArea
    end["countryCode"] = placemark.isoCountryCode
    let coordinate = placemark.coordinate
    if CLLocationCoordinate2DIsValid(coordinate)
      && !(coordinate.latitude == 0 && coordinate.longitude == 0)
    {
      end["lat"] = coordinate.latitude
      end["lng"] = coordinate.longitude
    } else if let postal = placemark.postalAddress {
      end["address"] = CNPostalAddressFormatter.string(from: postal, style: .mailingAddress)
        .replacingOccurrences(of: "\n", with: ", ")
    } else if let name = item.name {
      end["address"] = name
    }
    // Even an empty item is distinct from an omitted source, which means start here.
    return end
  }
}
