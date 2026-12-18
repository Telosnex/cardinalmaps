// Compiled with dart2js for the cardinal.place Worker. Only read the
// address fields, never a POI's display name, tags, or geometry.
import 'dart:js_interop';

import 'package:cardinal_address/cardinal_address.dart';
import 'package:cardinal_address/lookup.dart';

@JS()
external set cardinalAddress(JSObject api);

extension type _Admin(JSObject _) implements JSObject {
  external String? get placetype;
  external String? get name;
}

extension type _Address(JSObject _) implements JSObject {
  external String? get housenumber;
  external String? get street;
  external String? get postcode;
  external String? get unit;
}

extension type _Result(JSObject _) implements JSObject {
  external String? get country_code;
  external JSArray<_Admin>? get admins;
  external _Address? get address;
  external String get kind;
  external JSArray<JSNumber> get center;

  PostalAddress get postal => PostalAddress(
    countryCode: country_code,
    admins: [
      for (final admin in admins?.toDart ?? const <_Admin>[])
        if ((admin.placetype, admin.name) case (String type, String name))
          (type, name),
    ],
    housenumber: address?.housenumber,
    street: address?.street,
    postcode: address?.postcode,
    unit: address?.unit,
  );

  AddressCandidate get candidate => (
    kind: kind,
    lat: center[1].toDartDouble,
    lon: center[0].toDartDouble,
    address: postal,
  );
}

extension type _Link(JSObject _) implements JSObject {
  external String get address;
  external double get lat;
  external double get lon;

  AddressLookup get lookup => AddressLookup(address, lat, lon);
}

@JSExport()
class WorkerAddress {
  String format(_Result result) =>
      result.postal.lines(includeUnit: true).join(', ');

  JSAny? parameters(_Link link) => link.lookup.parameters.jsify();

  String? resolve(_Link link, JSArray<_Result> results) =>
      link.lookup.resolve(results.toDart.map((r) => r.candidate));
}

void main() {
  cardinalAddress = createJSInteropWrapper(WorkerAddress());
}
