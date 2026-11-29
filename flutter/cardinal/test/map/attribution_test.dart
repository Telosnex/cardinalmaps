import 'package:cardinal/map/attribution.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:sparkle/sparkle.dart';

void main() {
  const map =
      '<a href="https://openmaptiles.org/">&copy; OpenMapTiles</a> '
      '<a href="https://www.openstreetmap.org/copyright">'
      '&copy; OpenStreetMap contributors</a>';
  // Stadia Maps' imagery attribution, exactly as its TileJSON gives it.
  const imagery =
      '<a href="https://stadiamaps.com/attribution/" target="_blank">&copy; Stadia '
      'Maps</a> &copy; CNES, Distribution Airbus DS, &copy; Airbus DS, &copy; '
      'PlanetObserver (Contains Copernicus Data)';

  test("Satellite's line is OpenStreetMap's, short, then the imagery's", () {
    final line = satelliteCredits([map, imagery]);
    expect(
      line,
      '<a href="https://www.openstreetmap.org/copyright">&copy; OpenStreetMap</a>'
      ' · $imagery',
    );
    // Shown with both links kept: "© OpenStreetMap · © Stadia Maps © CNES, …".
    final spans = parseAttribution(line!);
    expect(
      spans.map((s) => s.text).join(),
      '© OpenStreetMap · © Stadia Maps © CNES, Distribution Airbus DS, '
      '© Airbus DS, © PlanetObserver (Contains Copernicus Data)',
    );
    expect(spans, [
      AttributionSpan(
        '© OpenStreetMap',
        link: Uri.parse('https://www.openstreetmap.org/copyright'),
      ),
      const AttributionSpan(' · '),
      AttributionSpan(
        '© Stadia Maps',
        link: Uri.parse('https://stadiamaps.com/attribution/'),
      ),
      const AttributionSpan(
        ' © CNES, Distribution Airbus DS, © Airbus DS, © PlanetObserver '
        '(Contains Copernicus Data)',
      ),
    ]);
  });

  test('a plain imagery credit is kept as given', () {
    expect(
      satelliteCredits([map, '© Stadia Maps © CNES, Distribution Airbus DS']),
      '<a href="https://www.openstreetmap.org/copyright">&copy; OpenStreetMap</a>'
      ' · © Stadia Maps © CNES, Distribution Airbus DS',
    );
  });

  test('without the imagery credit yet, there is no line', () {
    expect(satelliteCredits([map]), isNull);
  });
}
