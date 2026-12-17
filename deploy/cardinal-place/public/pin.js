// Match pinCoordinates in Flutter. Only canonical decimal coordinates can
// reach a card, preview URL or native handoff.
export function sharedPin(path) {
  const match = /^\/pin\/(-?\d{1,2}\.\d{6}),(-?\d{1,3}\.\d{6})$/.exec(path);
  if (!match) return null;
  const lat = Number(match[1]), lon = Number(match[2]);
  if (Math.abs(lat) > 90 || Math.abs(lon) > 180 ||
      path !== `/pin/${lat.toFixed(6)},${lon.toFixed(6)}`) return null;
  return { lat, lon };
}
