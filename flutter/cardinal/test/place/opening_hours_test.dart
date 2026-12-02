import 'package:cardinal/place/opening_hours.dart';
import 'package:flutter_test/flutter_test.dart';

import 'samples.dart';

/// Minutes after midnight.
int hm(int hours, [int minutes = 0]) => hours * 60 + minutes;

/// The mock's clock: Thursday 3 December 2026, at [hours]:[minutes]; [day] moves it
/// (0 is that Thursday, -3 the Monday before, 3 the Sunday after).
DateTime thu(int hours, [int minutes = 0, int day = 0]) =>
    DateTime(2026, 12, 3 + day, hours, minutes);

List<List<HoursSpan>> week(String value) => OpeningHours.parse(value)!.days;

void main() {
  test("the mock's clock is a Thursday", () {
    expect(thu(0).weekday, DateTime.thursday);
  });

  group('parse', () {
    test('reads 24/7 as open every minute', () {
      final hours = OpeningHours.parse('24/7')!;
      expect(hours.alwaysOpen, isTrue);
      expect(hours.days.every((d) => d.single.allDay), isTrue);
    });

    test('reads times without weekdays as every day', () {
      expect(week('06:30-16:00'), [
        for (var d = 0; d < 7; d++) [HoursSpan(hm(6, 30), hm(16))],
      ]);
    });

    test('reads weekday lists, ranges, several spans and days off', () {
      // The Wayward Cafe.
      final days = week(wayward['opening_hours']!);
      final split = [HoursSpan(hm(8), hm(14, 30)), HoursSpan(hm(16), hm(20))];
      final long = [HoursSpan(hm(8), hm(20))];
      expect(days, [split, split, <HoursSpan>[], split, long, long, long]);
    });

    test('wraps weekday ranges past Sunday', () {
      final days = week('Sa-Mo 10:00-14:00');
      expect(
        [for (final d in days) d.isNotEmpty],
        [true, false, false, false, false, true, true],
      );
    });

    test('keeps spans past midnight on the day they start', () {
      // Canon.
      final days = week(canon['opening_hours']!);
      expect(days[DateTime.friday - 1], [HoursSpan(hm(17), hm(25))]);
      expect(days[DateTime.wednesday - 1], [HoursSpan(hm(17), hm(24))]);
      expect(days[DateTime.monday - 1], isEmpty);
      expect(week('18:00-26:00')[0], [HoursSpan(hm(18), hm(26))]);
    });

    test('lets a later rule replace earlier days', () {
      final days = week('Mo-Sa 10:00-18:00; We 12:00-18:00; Sa off');
      expect(days[0], [HoursSpan(hm(10), hm(18))]);
      expect(days[2], [HoursSpan(hm(12), hm(18))]);
      expect(days[5], isEmpty);
      expect(days[6], isEmpty);
    });

    test('adds rules after a comma rather than replacing', () {
      final days = week('Mo-Fr 08:00-12:00, We 14:00-16:00');
      expect(days[2], [HoursSpan(hm(8), hm(12)), HoursSpan(hm(14), hm(16))]);
      expect(days[1], [HoursSpan(hm(8), hm(12))]);
      expect(week('Mo-Fr 08:00-12:00, Sa 09:00-12:00')[5], [
        HoursSpan(hm(9), hm(12)),
      ]);
    });

    test('ignores public holidays', () {
      // Long Brothers: `PH closed` among the weekday rules.
      final days = week(longBrothers['opening_hours']!);
      expect(days[0], isEmpty);
      expect(days[1], [HoursSpan(hm(10), hm(18))]);
      expect(days[2], [HoursSpan(hm(10), hm(20))]);
      expect(days[6], [HoursSpan(hm(11), hm(18))]);
      expect(week('Mo-Fr,PH 10:00-16:00')[0], [HoursSpan(hm(10), hm(16))]);
      expect(week('Mo-Fr,PH 10:00-16:00')[5], isEmpty);
      expect(OpeningHours.parse('24/7; PH off')!.alwaysOpen, isTrue);
    });

    test(
      'accepts single-digit hours, loose spacing and a trailing semicolon',
      () {
        expect(week('Mo - Fr 8:00 - 17:00 ;')[0], [HoursSpan(hm(8), hm(17))]);
      },
    );

    test('reads every sample with hours', () {
      for (final tags in [
        wayward,
        seattleArtMuseum,
        windyCityPie,
        broadcastCoffee,
        zigZag,
        toilets,
        volunteerPark,
        fairmont,
        mopop,
        canon,
        longBrothers,
        cvs,
        drinkingWater,
        uwajimaya,
        zoomCare,
        chevron,
        supercharger,
        boulevardParkLibrary,
      ]) {
        expect(
          OpeningHours.parse(tags['opening_hours']!),
          isNotNull,
          reason: tags['opening_hours'],
        );
      }
    });

    test(
      'fails whole on anything outside the subset, rather than guessing',
      () {
        for (final value in [
          '',
          ' ',
          'Jan-Mar 10:00-16:00',
          'Dec 25 off',
          'week 1-26 Mo 10:00-12:00',
          '2026 Mo 10:00-12:00',
          'Th[1] 10:00-20:00',
          'Su[-1] off',
          'sunrise-sunset',
          '10:00-sunset',
          '17:00+',
          'Mo-Fr 10:00-18:00 "by appointment"',
          'Mo-Fr 10:00-18:00 || "call ahead"',
          'Mo open',
          'Mo unknown',
          'SH off',
          'Mo-Fr',
          'Mon-Fri 9:00-17:00',
          '8am-5pm',
          '25:00-26:00',
          '10:60-11:00',
          '10:00-50:00',
          '10:00',
          '10:00-',
          'Mo-Fr 10:00-12:00, 13:00',
          'by appointment',
          'mo-fr 10:00-12:00',
          'Mo-Fr 10:00-12:00,',
        ]) {
          expect(OpeningHours.parse(value), isNull, reason: value);
        }
      },
    );

    test('says what it read in a debuggable form', () {
      expect(HoursSpan(hm(8), hm(25)).toString(), 'HoursSpan(08:00-25:00)');
    });

    test('compares by its week', () {
      expect(
        OpeningHours.parse('Mo-Su 08:00-21:00'),
        OpeningHours.parse('08:00-21:00'),
      );
      expect(
        OpeningHours.parse('Mo-Su 08:00-21:00').hashCode,
        OpeningHours.parse('08:00-21:00').hashCode,
      );
      expect(
        OpeningHours.parse('08:00-21:00'),
        isNot(OpeningHours.parse('08:00-20:00')),
      );
    });
  });

  group('statusAt', () {
    final wayward = OpeningHours.parse(
      'Mo,Tu,Th 08:00-14:30,16:00-20:00; Fr-Su 08:00-20:00; We off',
    )!;

    test('is open until the span ends, saying when it reopens', () {
      expect(
        wayward.statusAt(thu(9)),
        HoursStatus(HoursState.open, closesAt: thu(14, 30), opensAt: thu(16)),
      );
    });

    test('is closing soon within half an hour of the end', () {
      expect(wayward.statusAt(thu(13, 59)).state, HoursState.open);
      expect(
        wayward.statusAt(thu(14)),
        HoursStatus(
          HoursState.closingSoon,
          closesAt: thu(14, 30),
          opensAt: thu(16),
        ),
      );
      expect(wayward.statusAt(thu(14, 29)).state, HoursState.closingSoon);
    });

    test('is closed from the minute it closes, saying when it opens', () {
      expect(
        wayward.statusAt(thu(14, 30)),
        HoursStatus(HoursState.closed, opensAt: thu(16)),
      );
      expect(
        wayward.statusAt(thu(7, 59)),
        HoursStatus(HoursState.closed, opensAt: thu(8)),
      );
    });

    test('looks ahead past days off for the next opening', () {
      // Tuesday night: Wednesday is off, so Thursday.
      expect(
        wayward.statusAt(thu(21, 0, -2)),
        HoursStatus(HoursState.closed, opensAt: thu(8)),
      );
      // Sunday night: Monday morning, across the week's end.
      expect(
        wayward.statusAt(thu(20, 30, 3)),
        HoursStatus(HoursState.closed, opensAt: thu(8, 0, 4)),
      );
    });

    test('is open after midnight in a span from the day before', () {
      final canon = OpeningHours.parse(
        'We,Th,Su 17:00-24:00; Fr,Sa 17:00-01:00',
      )!;
      // Saturday 00:30, in Friday's span.
      expect(
        canon.statusAt(thu(0, 30, 2)),
        HoursStatus(
          HoursState.closingSoon,
          closesAt: thu(1, 0, 2),
          opensAt: thu(17, 0, 2),
        ),
      );
      // Thursday's ends at midnight; Friday starts at 17:00.
      expect(
        canon.statusAt(thu(23)),
        HoursStatus(HoursState.open, closesAt: thu(24), opensAt: thu(17, 0, 1)),
      );
      // Sunday into Monday: Sunday's span ends at midnight, Monday is closed.
      expect(canon.statusAt(thu(0, 30, 4)).state, HoursState.closed);
    });

    test('closes at the real end of hours that run on across midnight', () {
      final late = OpeningHours.parse('Fr 18:00-24:00; Sa 00:00-03:00')!;
      expect(
        late.statusAt(thu(23, 0, 1)),
        HoursStatus(
          HoursState.open,
          closesAt: thu(3, 0, 2),
          opensAt: thu(18, 0, 8),
        ),
      );
    });

    test('runs across the end of the week', () {
      final weekend = OpeningHours.parse('Su 20:00-24:00; Mo 00:00-02:00')!;
      expect(
        weekend.statusAt(thu(23, 0, 3)),
        HoursStatus(
          HoursState.open,
          closesAt: thu(2, 0, 4),
          opensAt: thu(20, 0, 10),
        ),
      );
      expect(weekend.statusAt(thu(1, 0, 4)).closesAt, thu(2, 0, 4));
    });

    test('is always open for 24/7, and for every day all day', () {
      expect(
        OpeningHours.parse('24/7')!.statusAt(thu(3)),
        const HoursStatus(HoursState.alwaysOpen),
      );
      expect(
        OpeningHours.parse('Mo-Su 00:00-24:00')!.statusAt(thu(3)).state,
        HoursState.alwaysOpen,
      );
      // Six days all day is not always.
      final six = OpeningHours.parse('Mo-Sa 00:00-24:00')!;
      expect(six.alwaysOpen, isFalse);
      expect(
        six.statusAt(thu(12)),
        HoursStatus(
          HoursState.open,
          closesAt: thu(0, 0, 3),
          opensAt: thu(0, 0, 4),
        ),
      );
    });

    test('is closed with no opening when every day is off', () {
      final never = OpeningHours.parse('Mo-Su off')!;
      expect(never.neverOpen, isTrue);
      expect(never.statusAt(thu(12)), const HoursStatus(HoursState.closed));
      expect(never.statusAt(thu(12)).isOpen, isFalse);
    });

    test('keeps a UTC moment in UTC', () {
      final hours = OpeningHours.parse('10:00-18:00')!;
      final status = hours.statusAt(DateTime.utc(2026, 12, 3, 12));
      expect(status.closesAt, DateTime.utc(2026, 12, 3, 18));
      expect(status.closesAt!.isUtc, isTrue);
    });

    test('reads the days by weekday number', () {
      expect(wayward.on(DateTime.wednesday), isEmpty);
      expect(wayward.on(DateTime.sunday), [HoursSpan(hm(8), hm(20))]);
    });
  });

  group('PlaceHours', () {
    test('keeps the raw value, what it parsed, and the hours check', () {
      final hours = PlaceHours.fromTags(seattleArtMuseum)!;
      expect(hours.raw, 'We,Fr-Su 10:00-17:00; Th 10:00-20:00');
      expect(hours.parsed, isNotNull);
      // check_date:opening_hours, not the newer check_date.
      expect(hours.checked, DateTime(2024, 8));
      expect(hours.checkedLabel, 'Checked Aug 2024');
    });

    test('falls back to check_date', () {
      expect(PlaceHours.fromTags(wayward)!.checkedLabel, 'Checked Oct 2026');
      expect(PlaceHours.fromTags(volunteerPark)!.checkedLabel, isNull);
    });

    test(
      'keeps a value it cannot read raw, for the sheet to show as written',
      () {
        final hours = PlaceHours.fromTags({
          'opening_hours': 'Mo-Fr 09:00-17:00; Jan off',
        })!;
        expect(hours.parsed, isNull);
        expect(hours.raw, 'Mo-Fr 09:00-17:00; Jan off');
      },
    );

    test('is null without opening_hours', () {
      expect(PlaceHours.fromTags(elSombrero), isNull);
      expect(PlaceHours.fromTags(const {'opening_hours': ' '}), isNull);
    });

    test('reads check months strictly', () {
      expect(checkMonth('2026-03-02'), DateTime(2026, 3));
      expect(checkMonth('2026-03'), DateTime(2026, 3));
      expect(checkMonth('2026'), isNull);
      expect(checkMonth('2026-13-01'), isNull);
      expect(checkMonth('March 2026'), isNull);
      expect(monthYear(DateTime(2025, 1)), 'Jan 2025');
    });
  });

  group('as words', () {
    test('a time of day', () {
      expect(hoursClock(hm(8)), '8 AM');
      expect(hoursClock(hm(14, 30)), '2:30 PM');
      expect(hoursClock(hm(12)), 'noon');
      expect(hoursClock(hm(0)), 'midnight');
      expect(hoursClock(hm(24)), 'midnight');
      expect(hoursClock(hm(25, 5)), '1:05 AM');
      expect(hoursClock(hm(8), h24: true), '08:00');
      expect(hoursClock(hm(26), h24: true), '02:00');
    });

    test('a span shares its AM or PM', () {
      expect(spanText(HoursSpan(hm(16), hm(20))), '4–8 PM');
      expect(spanText(HoursSpan(hm(8), hm(14, 30))), '8 AM–2:30 PM');
      expect(spanText(HoursSpan(hm(17), hm(25))), '5 PM–1 AM');
      expect(spanText(HoursSpan(hm(10), hm(12))), '10 AM–noon');
      expect(spanText(const HoursSpan(0, 1440)), 'Open 24 hours');
      expect(spanText(HoursSpan(hm(8), hm(20)), h24: true), '08:00–20:00');
    });

    final wayward = OpeningHours.parse(
      'Mo,Tu,Th 08:00-14:30,16:00-20:00; Fr-Su 08:00-20:00; We off',
    )!;
    String said(DateTime now) {
      final (:head, :detail) = statusText(wayward.statusAt(now), now);
      return detail == null ? head : '$head · $detail';
    }

    test('the status, with when it changes', () {
      expect(said(thu(9)), 'Open · until 2:30 PM, reopens 4 PM');
      expect(said(thu(14, 10)), 'Closes soon · 2:30 PM, reopens 4 PM');
      expect(said(thu(17)), 'Open · until 8 PM');
      expect(said(thu(15)), 'Closed · opens 4 PM');
      expect(said(thu(21)), 'Closed · opens tomorrow 8 AM');
      // Tuesday night: Wednesday is off.
      expect(said(thu(21, 0, -2)), 'Closed · opens Thu 8 AM');
    });

    test('always and never open', () {
      final always = OpeningHours.parse('24/7')!;
      expect(statusText(always.statusAt(thu(3)), thu(3)), (
        head: 'Open 24 hours',
        detail: null,
      ));
      final never = OpeningHours.parse('Mo-Su off')!;
      expect(statusText(never.statusAt(thu(3)), thu(3)), (
        head: 'Closed',
        detail: null,
      ));
    });
  });
}
