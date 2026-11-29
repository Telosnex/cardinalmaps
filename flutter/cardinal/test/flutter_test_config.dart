import 'dart:async';

import 'package:cardinal/user_agent.dart';

/// Every test's setup: the app's `User-Agent` as a build of `version: 0.2.0+2` sends
/// it, without asking the platform, which a test has no answer from.
Future<void> testExecutable(FutureOr<void> Function() testMain) async {
  debugUserAgent = 'Cardinal/0.2.0+2';
  await testMain();
}
