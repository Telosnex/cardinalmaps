/// A place's `opening_hours`, read into a week of hours, and whether it's open at a
/// given moment.
///
/// Only the common subset of the syntax is read, and anything outside it fails whole:
/// [OpeningHours.parse] returns null, and the place sheet shows the tag as written
/// rather than hours that might be wrong.
///
/// | Read                                   | Example                                   |
/// |----------------------------------------|-------------------------------------------|
/// | Always open                            | `24/7`                                    |
/// | Every day, without weekdays            | `06:30-16:00`                             |
/// | Weekday lists and ranges, wrapping     | `Mo,Tu,Th 08:00-14:30`, `Fr-Su`, `Sa-Mo`  |
/// | Several time spans                     | `08:00-14:30,16:00-20:00`                 |
/// | Days off                               | `We off`, `Mo closed`                     |
/// | Past midnight                          | `Fr,Sa 17:00-01:00`, `18:00-26:00`        |
/// | Midnight as the end of a day           | `17:00-24:00`                             |
/// | Later rules overriding earlier days    | `Mo-Sa 10:00-18:00; We 12:00-18:00`       |
/// | Additional rules after a comma         | `Mo-Fr 08:00-12:00, Sa 09:00-12:00`       |
/// | Public holidays, ignored               | `PH off`, `Mo-Fr,PH 10:00-16:00`          |
///
/// | Rejected (null)                        | Example                                   |
/// |----------------------------------------|-------------------------------------------|
/// | Months, dates, weeks, years            | `Jan-Mar`, `Dec 25 off`, `week 1-26`      |
/// | Nth weekdays                           | `Th[1] 10:00-20:00`                       |
/// | Sun times, open ends                   | `sunrise-sunset`, `17:00+`                |
/// | Comments, fallbacks, `open`/`unknown`  | `"by appointment"`, `\|\|`, `Mo open`     |
/// | School holidays                        | `SH off`                                  |
/// | Weekdays without times                 | `Mo-Fr`                                   |
/// | Malformed times                        | `8am-5pm`, `25:00-26:00`, `10:60-11:00`   |
///
/// Holidays are ignored because the app doesn't know which days are holidays: the
/// hours shown are an ordinary week's.
library;

import 'package:collection/collection.dart';
import 'package:flutter/foundation.dart';

/// A span of time a place is open on one day, in minutes after that day's midnight.
/// [end] is after [start], and may pass midnight (1440): a bar open Friday 17:00–01:00
/// is Friday's span 1020–1500.
@immutable
class HoursSpan {
  const HoursSpan(this.start, this.end) : assert(start < end);

  final int start;
  final int end;

  /// Whether it's the whole day, midnight to midnight.
  bool get allDay => start == 0 && end >= _day;

  @override
  bool operator ==(Object other) =>
      other is HoursSpan && other.start == start && other.end == end;

  @override
  int get hashCode => Object.hash(start, end);

  @override
  String toString() => 'HoursSpan(${_clock(start)}-${_clock(end)})';

  static String _clock(int minutes) =>
      '${(minutes ~/ 60).toString().padLeft(2, '0')}:'
      '${(minutes % 60).toString().padLeft(2, '0')}';
}

/// What a place is at one moment, for the sheet to say and color.
enum HoursState {
  /// Open, and not closing within [OpeningHours.closingSoon]: "Open · until 8 PM".
  open,

  /// Open, closing within [OpeningHours.closingSoon]: "Closes soon · 2:30 PM".
  closingSoon,

  /// Closed: "Closed · opens tomorrow 8 AM", or with no opening, just "Closed".
  closed,

  /// Open every minute of the week: "Open 24 hours".
  alwaysOpen,
}

/// Whether a place is open at one moment, and when that changes.
///
/// | [state]                   | [closesAt]          | [opensAt]                         |
/// |---------------------------|---------------------|-----------------------------------|
/// | [HoursState.open]         | when it next closes | when it opens again after that    |
/// | [HoursState.closingSoon]  | when it next closes | when it opens again after that    |
/// | [HoursState.closed]       | null                | when it next opens; null if never |
/// | [HoursState.alwaysOpen]   | null                | null                              |
///
/// Times are on the same wall clock as the moment asked about, and to the minute.
@immutable
class HoursStatus {
  const HoursStatus(this.state, {this.closesAt, this.opensAt});

  final HoursState state;
  final DateTime? closesAt;
  final DateTime? opensAt;

  /// Whether it's open, closing soon or not.
  bool get isOpen => state != HoursState.closed;

  @override
  bool operator ==(Object other) =>
      other is HoursStatus &&
      other.state == state &&
      other.closesAt == closesAt &&
      other.opensAt == opensAt;

  @override
  int get hashCode => Object.hash(state, closesAt, opensAt);

  @override
  String toString() =>
      'HoursStatus($state, closesAt: $closesAt, opensAt: $opensAt)';
}

const _day = 24 * 60;
const _week = 7 * _day;

/// A week of opening hours: for each weekday, the spans it's open.
@immutable
class OpeningHours {
  OpeningHours._(List<List<HoursSpan>> days)
    : days = List.unmodifiable([
        for (final d in days) List<HoursSpan>.unmodifiable(d),
      ]);

  /// How close to closing a place is [HoursState.closingSoon].
  static const closingSoon = Duration(minutes: 30);

  /// Each weekday's spans, in order, Monday first ([DateTime.monday] is index 0). A
  /// span past midnight belongs to the day it starts on; a day off has none.
  final List<List<HoursSpan>> days;

  /// The spans of [weekday], as [DateTime.weekday] numbers it (1 is Monday).
  List<HoursSpan> on(int weekday) => days[weekday - 1];

  /// [value], an `opening_hours` tag, as a week; or null if any of it is outside the
  /// subset read (see the library's documentation) or it says nothing.
  static OpeningHours? parse(String value) {
    try {
      return _Parser(value).parse();
    } on FormatException {
      return null;
    }
  }

  /// The open times of the week, in minutes after Monday's midnight, merged and in
  /// order. One that runs from Sunday into Monday ends after [_week].
  late final List<(int, int)> _timeline = () {
    final spans = <(int, int)>[];
    for (final (i, day) in days.indexed) {
      for (final span in day) {
        final start = i * _day + span.start;
        final end = i * _day + span.end;
        if (end <= _week) {
          spans.add((start, end));
        } else {
          // Sunday into Monday.
          spans.add((start, _week));
          spans.add((0, end - _week));
        }
      }
    }
    spans.sort((a, b) => a.$1.compareTo(b.$1));
    final merged = <(int, int)>[];
    for (final span in spans) {
      if (merged.isNotEmpty && span.$1 <= merged.last.$2) {
        final last = merged.removeLast();
        merged.add((last.$1, span.$2 > last.$2 ? span.$2 : last.$2));
      } else {
        merged.add(span);
      }
    }
    // Joined across Sunday midnight, as one span.
    if (merged.length > 1 && merged.first.$1 == 0 && merged.last.$2 == _week) {
      final first = merged.removeAt(0);
      final last = merged.removeLast();
      merged.add((last.$1, _week + first.$2));
    }
    return merged;
  }();

  /// Whether it's open every minute of the week.
  bool get alwaysOpen =>
      _timeline.length == 1 &&
      _timeline.single.$1 == 0 &&
      _timeline.single.$2 >= _week;

  /// Whether it's open at no time in the week.
  bool get neverOpen => _timeline.isEmpty;

  /// Whether it's open at [now], in the place's own time: only [now]'s weekday, hour and
  /// minute are read, so it must be on the place's wall clock.
  HoursStatus statusAt(DateTime now) {
    if (alwaysOpen) return const HoursStatus(HoursState.alwaysOpen);
    final t = (now.weekday - 1) * _day + now.hour * 60 + now.minute;
    DateTime at(int minutesFromNow) =>
        (now.isUtc ? DateTime.utc : DateTime.new)(
          now.year,
          now.month,
          now.day,
          now.hour,
          now.minute + minutesFromNow,
        );
    for (final (start, end) in _timeline) {
      // Either now, or now a week on for a span crossing Sunday midnight.
      for (final moment in [t, t + _week]) {
        if (start <= moment && moment < end) {
          final closes = end - moment;
          final reopens = _nextStart(t + closes);
          return HoursStatus(
            closes <= closingSoon.inMinutes
                ? HoursState.closingSoon
                : HoursState.open,
            closesAt: at(closes),
            opensAt: reopens == null ? null : at(closes + reopens),
          );
        }
      }
    }
    final opens = _nextStart(t);
    return HoursStatus(
      HoursState.closed,
      opensAt: opens == null ? null : at(opens),
    );
  }

  /// Minutes from [t] (minutes after Monday's midnight, possibly past the week) to the
  /// next start of a span after it, or null if none starts.
  int? _nextStart(int t) {
    int? best;
    for (final (start, _) in _timeline) {
      var wait = (start - t) % _week;
      if (wait == 0) wait = _week;
      if (best == null || wait < best) best = wait;
    }
    return best;
  }

  static const _equality = DeepCollectionEquality();

  @override
  bool operator ==(Object other) =>
      other is OpeningHours && _equality.equals(other.days, days);

  @override
  int get hashCode => _equality.hash(days);

  @override
  String toString() => 'OpeningHours($days)';
}

const _weekdays = ['Mo', 'Tu', 'We', 'Th', 'Fr', 'Sa', 'Su'];

/// Reads the subset of `opening_hours` in the library's documentation, throwing a
/// [FormatException] at anything else.
///
/// rules    := rule ((';' | ',' before a weekday) rule)*
/// rule     := [weekdays] (spans | 'off' | 'closed') | '24/7'
/// weekdays := day ['-' day] (',' day ['-' day])*  (day: Mo..Su, or PH)
/// spans    := time '-' time (',' time '-' time)*
class _Parser {
  _Parser(this.text);

  final String text;
  int _at = 0;

  /// Each weekday's spans so far.
  final _days = List.generate(7, (_) => <HoursSpan>[]);

  OpeningHours parse() {
    var any = false;
    var additional = false;
    while (true) {
      _skipSpace();
      if (_done) break;
      if (_eat(';')) {
        additional = false;
        continue;
      }
      _rule(additional: additional);
      any = true;
      _skipSpace();
      if (_done) break;
      if (_eat(';')) {
        additional = false;
      } else if (_eat(',')) {
        // A comma between rules adds to the days it names rather than replacing them.
        _skipSpace();
        if (_dayAhead() == null && !_wordAhead('PH')) {
          _fail('a rule after a comma');
        }
        additional = true;
      } else {
        _fail('";" between rules');
      }
    }
    if (!any) _fail('a rule');
    for (final day in _days) {
      day.sort((a, b) => a.start.compareTo(b.start));
    }
    return OpeningHours._(_days);
  }

  void _rule({required bool additional}) {
    if (_eatWord('24/7')) {
      for (final day in _days) {
        if (!additional) day.clear();
        day.add(const HoursSpan(0, _day));
      }
      return;
    }
    final (days, named) = _daySelector();
    _skipSpace();
    final List<HoursSpan> spans;
    if (_eatWord('off') || _eatWord('closed')) {
      spans = const [];
    } else if (_digitAhead) {
      spans = _spans();
    } else {
      _fail('times, "off" or "closed"');
    }
    // A rule for public holidays alone says nothing about an ordinary week.
    if (named && days.isEmpty) return;
    for (final d in named ? days : {0, 1, 2, 3, 4, 5, 6}) {
      if (!additional || spans.isEmpty) _days[d].clear();
      _days[d].addAll(spans);
    }
  }

  /// The weekdays at the start of a rule, Monday as 0, and whether there were any
  /// (public holidays alone are none, but named).
  (Set<int>, bool) _daySelector() {
    final days = <int>{};
    var named = false;
    while (true) {
      _skipSpace();
      if (_eatWord('PH')) {
        named = true;
      } else if (_dayAhead() case final first?) {
        named = true;
        _at += 2;
        _skipSpace();
        if (_eat('-')) {
          _skipSpace();
          final last = _dayAhead() ?? _fail('a weekday');
          _at += 2;
          for (var d = first; ; d = (d + 1) % 7) {
            days.add(d);
            if (d == last) break;
          }
        } else {
          days.add(first);
        }
      } else {
        if (named) _fail('a weekday');
        return (days, false);
      }
      _skipSpace();
      // A comma continues the list only if a weekday follows.
      final mark = _at;
      if (!_eat(',')) return (days, named);
      _skipSpace();
      if (_dayAhead() == null && !_wordAhead('PH')) {
        _at = mark;
        return (days, named);
      }
    }
  }

  List<HoursSpan> _spans() {
    final spans = <HoursSpan>[];
    while (true) {
      _skipSpace();
      final start = _time();
      if (start >= _day) _fail('a start before midnight');
      _skipSpace();
      if (!_eat('-')) _fail('"-" in a time span');
      _skipSpace();
      var end = _time();
      // Ending at or before it starts, it ends the next day.
      if (end <= start) end += _day;
      if (end > 2 * _day) _fail('an end within a day of the start');
      spans.add(HoursSpan(start, end));
      _skipSpace();
      final mark = _at;
      if (!_eat(',')) break;
      _skipSpace();
      if (!_digitAhead) {
        // A comma before the next rule.
        _at = mark;
        break;
      }
    }
    return spans;
  }

  /// `H:MM` or `HH:MM`, as minutes; hours up to 48 for times past midnight.
  int _time() {
    final match = RegExp(r'(\d{1,2}):(\d\d)').matchAsPrefix(text, _at);
    if (match == null) _fail('a time');
    final hours = int.parse(match[1]!);
    final minutes = int.parse(match[2]!);
    if (minutes >= 60 || hours > 48) _fail('a time');
    _at = match.end;
    // Followed by `+` or more digits, it's an open end or something else.
    if (!_done && RegExp(r'[0-9+:]').hasMatch(text[_at])) _fail('a time');
    return hours * 60 + minutes;
  }

  int? _dayAhead() {
    if (_at + 2 > text.length) return null;
    final day = _weekdays.indexOf(text.substring(_at, _at + 2));
    if (day < 0) return null;
    // `Mo` and not, say, `Mon` or `Mo[1]`.
    if (_at + 2 < text.length &&
        RegExp(r'[A-Za-z\[]').hasMatch(text[_at + 2])) {
      _fail('a weekday');
    }
    return day;
  }

  bool get _digitAhead => !_done && RegExp(r'\d').hasMatch(text[_at]);

  bool _wordAhead(String word) {
    if (!text.startsWith(word, _at)) return false;
    final end = _at + word.length;
    return end == text.length || !RegExp(r'[A-Za-z0-9\[]').hasMatch(text[end]);
  }

  bool _eatWord(String word) {
    if (!_wordAhead(word)) return false;
    _at += word.length;
    return true;
  }

  bool _eat(String c) {
    if (!text.startsWith(c, _at)) return false;
    _at += c.length;
    return true;
  }

  void _skipSpace() {
    while (!_done && text[_at].trim().isEmpty) {
      _at++;
    }
  }

  bool get _done => _at >= text.length;

  Never _fail(String expected) =>
      throw FormatException('expected $expected', text, _at);
}

/// A place's hours as the sheet shows them: [parsed] if [raw] could be read, else
/// [raw] as written; and when a mapper last checked them.
@immutable
class PlaceHours {
  const PlaceHours({required this.raw, this.parsed, this.checked});

  /// The `opening_hours` tag as written.
  final String raw;

  /// [raw] as a week, or null if it's outside the subset read.
  final OpeningHours? parsed;

  /// The month a mapper last checked them, from `check_date:opening_hours`, else
  /// `check_date`; or null if neither is a date. The day is the first of the month.
  final DateTime? checked;

  /// "Checked Oct 2026", or null if [checked] is.
  String? get checkedLabel =>
      checked == null ? null : 'Checked ${monthYear(checked!)}';

  /// The hours [tags] give, or null if they have no `opening_hours`.
  static PlaceHours? fromTags(Map<String, String> tags) {
    final raw = tags['opening_hours']?.trim();
    if (raw == null || raw.isEmpty) return null;
    return PlaceHours(
      raw: raw,
      parsed: OpeningHours.parse(raw),
      checked:
          checkMonth(tags['check_date:opening_hours']) ??
          checkMonth(tags['check_date']),
    );
  }
}

/// The month of a `check_date`-style tag, `YYYY-MM-DD` or `YYYY-MM`, as the first of
/// that month; or null for anything else.
DateTime? checkMonth(String? date) {
  final match = RegExp(r'^(\d{4})-(\d\d)(-\d\d)?$')
      .firstMatch(date?.trim() ?? '');
  if (match == null) return null;
  final month = int.parse(match[2]!);
  if (month < 1 || month > 12) return null;
  return DateTime(int.parse(match[1]!), month);
}

const _months = [
  'Jan',
  'Feb',
  'Mar',
  'Apr',
  'May',
  'Jun',
  'Jul',
  'Aug',
  'Sep',
  'Oct',
  'Nov',
  'Dec',
];

/// "Oct 2026".
String monthYear(DateTime date) => '${_months[date.month - 1]} ${date.year}';

/// The weekdays' short names, Monday first, as the hours section labels its rows.
const weekdayNames = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];

/// [minutes] after a midnight as a time of day (a time past the next midnight wraps):
/// "8 AM", "2:30 PM", "noon", "midnight"; with [h24], "08:00", "14:30", "00:00".
String hoursClock(int minutes, {bool h24 = false}) {
  final m = minutes % _day;
  final hour = m ~/ 60;
  final minute = m % 60;
  if (h24) {
    return '${hour.toString().padLeft(2, '0')}:'
        '${minute.toString().padLeft(2, '0')}';
  }
  if (m == 0) return 'midnight';
  if (m == 12 * 60) return 'noon';
  final h12 = hour % 12 == 0 ? 12 : hour % 12;
  final suffix = hour < 12 ? 'AM' : 'PM';
  return minute == 0
      ? '$h12 $suffix'
      : '$h12:${minute.toString().padLeft(2, '0')} $suffix';
}

/// [span] as a day's row says it: "8 AM–2:30 PM", and "4–8 PM" when both ends share
/// AM or PM; with [h24], "08:00–14:30". A span all day is "Open 24 hours".
String spanText(HoursSpan span, {bool h24 = false}) {
  if (span.allDay) return 'Open 24 hours';
  var start = hoursClock(span.start, h24: h24);
  final end = hoursClock(span.end, h24: h24);
  if (!h24 &&
      start.length > 3 &&
      end.length > 3 &&
      start.endsWith('M') &&
      start.substring(start.length - 2) == end.substring(end.length - 2)) {
    start = start.substring(0, start.length - 3);
  }
  return '$start–$end';
}

/// What the sheet says of [status], found at [now]: a [head] to color by its state, and
/// a [detail] after it, if there's one.
///
/// | [HoursStatus.state]       | head          | detail                                |
/// |---------------------------|---------------|---------------------------------------|
/// | [HoursState.alwaysOpen]   | Open 24 hours | none                                  |
/// | [HoursState.open]         | Open          | until 2:30 PM (, reopens 4 PM)        |
/// | [HoursState.closingSoon]  | Closes soon   | 2:30 PM (, reopens 4 PM)              |
/// | [HoursState.closed]       | Closed        | opens 4 PM / tomorrow 8 AM / Fri 8 AM |
/// | [HoursState.closed], never opening | Closed | none                               |
///
/// "reopens" is said only when it opens again the same day it closes.
({String head, String? detail}) statusText(
  HoursStatus status,
  DateTime now, {
  bool h24 = false,
}) {
  String clock(DateTime t) => hoursClock(t.hour * 60 + t.minute, h24: h24);
  bool sameDay(DateTime a, DateTime b) =>
      a.year == b.year && a.month == b.month && a.day == b.day;
  String reopens() {
    final closes = status.closesAt!;
    final opens = status.opensAt;
    return opens != null && sameDay(opens, closes)
        ? ', reopens ${clock(opens)}'
        : '';
  }

  switch (status.state) {
    case HoursState.alwaysOpen:
      return (head: 'Open 24 hours', detail: null);
    case HoursState.open:
      return (
        head: 'Open',
        detail: 'until ${clock(status.closesAt!)}${reopens()}',
      );
    case HoursState.closingSoon:
      return (
        head: 'Closes soon',
        detail: '${clock(status.closesAt!)}${reopens()}',
      );
    case HoursState.closed:
      final opens = status.opensAt;
      if (opens == null) return (head: 'Closed', detail: null);
      final today = DateTime(now.year, now.month, now.day);
      final days = DateTime(
        opens.year,
        opens.month,
        opens.day,
      ).difference(today).inDays;
      final when = switch (days) {
        0 => '',
        1 => 'tomorrow ',
        _ => '${weekdayNames[opens.weekday - 1]} ',
      };
      return (head: 'Closed', detail: 'opens $when${clock(opens)}');
  }
}
