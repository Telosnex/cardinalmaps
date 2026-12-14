/// Short driving directions for the voice picker, speed and pitch controls, and cloning previews.
const navigationVoiceSamples = [
  'Turn right onto Cedar Street.',
  'In two blocks, turn left onto Maple Avenue.',
  'Turn left at the light onto Broadway.',
  'Take the next right onto Pine Street.',
  'In five hundred feet, turn right onto Lakeview Drive.',
  'Turn left onto Market Street at the stop sign.',
  'Take the second left onto Willow Lane.',
  'At the next light, turn right onto Grand Avenue.',
  'In a quarter mile, turn left onto River Road.',
  'Take the first right onto Elm Street.',

  'Bear left onto Cherry Blossom Lane.',
  'Make a sharp right onto Summit Road.',
  'In three hundred feet, bear right onto Sunset Boulevard.',
  'Turn slightly left onto Chestnut Street.',
  'Make a sharp left onto Quarry Road.',
  'Veer right onto Bayshore Drive.',
  'At the light, turn slightly right onto Jackson Avenue.',
  'In half a mile, bear left onto Ridge Road.',
  'Take the sharp right onto Mill Street.',
  'Turn slightly left onto Orchard Way.',

  'Continue straight onto Union Street.',
  'Stay on Madison Avenue for two miles.',
  'Head north on Highland Road.',
  'Follow the curve to the right onto Birch Lane.',
  'Go straight through the light onto King Street.',
  'Continue west on Ocean Boulevard.',
  'Follow Park Avenue as it bends left.',
  'Head southeast on Forest Drive.',
  'Continue on Main Street for six blocks.',
  'Go straight across Fifth Avenue.',

  'Keep right at the fork onto Harbor Drive.',
  'Take the left fork onto Mountain View Road.',
  'Stay left to continue on Franklin Street.',
  'At the split, keep right toward Lincoln Avenue.',
  'Bear right to stay on Valley Road.',
  'Keep left at the fork toward Airport Way.',
  'Stay right to continue on Beacon Street.',
  'Take the right fork onto Cypress Lane.',
  'Where the road splits, bear left onto Alpine Drive.',
  'Keep left to stay on Riverside Parkway.',

  'At the roundabout, take the first exit onto Ash Street.',
  'Take the second exit at the roundabout onto Queen Street.',
  'At the traffic circle, take the third exit onto College Avenue.',
  'Enter the roundabout and exit onto Bridge Road.',
  'Go straight through the roundabout onto Central Avenue.',
  'At the roundabout, turn right onto Portland Street.',
  'Take the first exit from the circle onto Magnolia Drive.',
  'At the roundabout, turn left onto Prospect Road.',
  'Take the second exit onto Pearl Street.',
  'At the next roundabout, take the third exit onto Oak Avenue.',

  'Merge onto Interstate Five north.',
  'Take the ramp on the right toward Highway One.',
  'In half a mile, merge onto the Pacific Highway.',
  'Take the left ramp onto the Garden State Parkway.',
  'Merge right onto the Capital Beltway.',
  'Follow signs for Interstate Ten west.',
  'Take the entrance ramp to the Cross Island Parkway.',
  'Merge left onto the Bayside Expressway.',
  'Take the ramp toward Route Sixty-Six.',
  'Join the East River Parkway heading south.',

  'Take exit seven for Airport Boulevard.',
  'In one mile, take the exit for Washington Street.',
  'Exit right onto Frontage Road.',
  'Take exit twelve toward Westlake Avenue.',
  'Use the left exit for the Lincoln Tunnel.',
  'In two miles, take exit forty for Canyon Road.',
  'Take the next exit onto Lakeshore Drive.',
  'Leave the highway at the Walnut Street exit.',
  'Take exit nine and merge onto Commerce Drive.',
  'In a quarter mile, exit right toward Ocean Avenue.',

  'Use the left lane to turn left onto Adams Street.',
  'Move into the right lane for Canal Road.',
  'Use either of the two left lanes to turn left onto State Street.',
  'Stay in the middle lane toward Pioneer Road.',
  'Use the right two lanes to enter the Bay Bridge.',
  'Keep to the left lane on North Avenue.',
  'Use the right lane to turn right onto Spruce Street.',
  'Stay in the through lane on Jefferson Boulevard.',
  'Move one lane left toward Roosevelt Way.',
  'Use the two right lanes for Hillside Parkway.',

  'Make a U-turn at Harrison Street.',
  'In two hundred feet, make a U-turn onto Division Street.',
  'Cross the railroad tracks, then turn right onto Depot Road.',
  'After the bridge, turn left onto Water Street.',
  'At the end of the road, turn right onto Linden Avenue.',
  'Beyond the underpass, bear left onto Foster Road.',
  'At the next light, make a U-turn on Mission Street.',
  'Turn right onto School Street just before the tunnel.',
  'Cross the river on the Fremont Bridge.',
  'Turn left onto Vine Street after the second light.',

  'Turn left onto James Street, then keep right.',
  'Take a right onto Pinehurst Drive, then bear left.',
  'Merge onto Victory Boulevard, then take the next exit.',
  'Turn right onto Spring Street, then turn left onto Third Avenue.',
  'Continue onto Lake Road, then take the first left.',
  'Turn left onto Rosewood Drive, then keep left.',
  'Bear right onto Grant Avenue, then continue straight.',
  'Take the ramp to Highland Parkway, then merge left.',
  'Turn right onto Baker Street, then take the second left.',
  'Keep left onto Mason Road, then turn right onto Oak Lane.',
];

final _shuffled = navigationVoiceSamples.toList()..shuffle();
int _next = 0;

/// Share a shuffle across previews, even when switching voices or reopening
/// the page. Don't repeat the last line when starting a new shuffle.
String nextNavigationVoiceSample() {
  if (_next == _shuffled.length) {
    final previous = _shuffled.last;
    do {
      _shuffled.shuffle();
    } while (_shuffled.first == previous);
    _next = 0;
  }
  return _shuffled[_next++];
}
