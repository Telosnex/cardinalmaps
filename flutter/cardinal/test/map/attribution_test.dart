import 'package:cardinal/map/attribution.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  const map =
      '<a href="https://openmaptiles.org/">&copy; OpenMapTiles</a> '
      '<a href="https://www.openstreetmap.org/copyright">'
      '&copy; OpenStreetMap contributors</a>';
  const imagery = '© Stadia Maps © CNES, Distribution Airbus DS';

  test("Satellite's line is OpenStreetMap's, short, then the imagery's", () {
    expect(
      satelliteCredits([map, imagery]),
      '<a href="https://www.openstreetmap.org/copyright">&copy; OpenStreetMap</a>'
      ' · © Stadia Maps © CNES, Distribution Airbus DS',
    );
  });

  test('without the imagery credit yet, there is no line', () {
    expect(satelliteCredits([map]), isNull);
  });
}
