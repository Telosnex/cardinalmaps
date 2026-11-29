import 'package:cardinal/offline/offline_mode.dart';
import 'package:cardinal/premium/entitlements.dart';
import 'package:cardinal/premium/paywall.dart';
import 'package:cardinal/premium/purchases.dart';
import 'package:cardinal/ui/theme.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../fakes/fake_purchases.dart';

void main() {
  group('the paywall controller', () {
    Future<(PaywallController, FakePurchases, Entitlements)> open({
      FakePurchases? service,
    }) async {
      final store = service ?? FakePurchases();
      final entitlements = await fakeEntitlements(store);
      final controller = PaywallController(entitlements);
      await pumpEventQueue();
      addTearDown(controller.dispose);
      return (controller, store, entitlements);
    }

    test('is unavailable in a build without a store', () {
      final controller = PaywallController(Entitlements(const NoPurchases()));
      expect(controller.phase, PaywallPhase.unavailable);
    });

    test('is unavailable where buying isn\'t built (Web Billing)', () async {
      final (controller, store, _) = await open(
        service: FakePurchases(store: PremiumStore.webBilling),
      );
      expect(controller.phase, PaywallPhase.unavailable);
      expect(store.offers, 0);
    });

    test('loading to ready, with the offer', () async {
      final service = FakePurchases(holdOffer: true);
      final entitlements = await fakeEntitlements(service);
      final controller = PaywallController(entitlements);
      addTearDown(controller.dispose);
      expect(controller.phase, PaywallPhase.loading);
      service.answerOffer(fakeOffer);
      await pumpEventQueue();
      expect(controller.phase, PaywallPhase.ready);
      expect(controller.offer, fakeOffer);
    });

    test('loading to offer failed, then retried to ready', () async {
      final service = FakePurchases(holdOffer: true);
      final entitlements = await fakeEntitlements(service);
      final controller = PaywallController(entitlements);
      addTearDown(controller.dispose);
      service.failOffer();
      await pumpEventQueue();
      expect(controller.phase, PaywallPhase.offerFailed);
      final loading = controller.load();
      expect(controller.phase, PaywallPhase.loading);
      service.answerOffer(fakeOffer);
      await loading;
      expect(controller.phase, PaywallPhase.ready);
    });

    test('no current offering is a failed offer', () async {
      final (controller, _, _) = await open(
        service: FakePurchases(offering: null),
      );
      expect(controller.phase, PaywallPhase.offerFailed);
    });

    test('purchasing to done, unlocking', () async {
      final (controller, store, entitlements) = await open();
      final buying = controller.purchase();
      expect(controller.phase, PaywallPhase.purchasing);
      expect(store.purchases, [fakeOffer]);
      store.purchaseSucceeds();
      await buying;
      expect(controller.phase, PaywallPhase.done);
      expect(entitlements.status.state, EntitlementState.active);
    });

    test('a second tap while purchasing buys nothing more', () async {
      final (controller, store, _) = await open();
      controller.purchase();
      controller.purchase();
      expect(store.purchases, hasLength(1));
    });

    test('cancelled goes back to ready, saying nothing', () async {
      final (controller, store, entitlements) = await open();
      final buying = controller.purchase();
      store.purchaseFails(PurchaseFailureKind.cancelled);
      await buying;
      expect(controller.phase, PaywallPhase.ready);
      expect(controller.message, isNull);
      expect(entitlements.status.state, EntitlementState.inactive);
    });

    for (final (kind, message) in [
      (PurchaseFailureKind.network, "Couldn't reach the store."),
      (
        PurchaseFailureKind.pending,
        'Your payment is pending. Premium unlocks when it goes through.',
      ),
      (PurchaseFailureKind.other, "The purchase didn't go through."),
      (
        PurchaseFailureKind.notAllowed,
        "Purchases aren't allowed on this device.",
      ),
    ]) {
      test('failed (${kind.name}) goes back to ready, saying so', () async {
        final (controller, store, _) = await open();
        final buying = controller.purchase();
        store.purchaseFails(kind);
        await buying;
        expect(controller.phase, PaywallPhase.ready);
        expect(controller.message, message);
      });
    }

    test('a pending payment that clears closes it', () async {
      final (controller, store, _) = await open();
      final buying = controller.purchase();
      store.purchaseFails(PurchaseFailureKind.pending);
      await buying;
      store.update(const PremiumInfo(active: true));
      await pumpEventQueue();
      expect(controller.phase, PaywallPhase.done);
    });

    test('already owned restores', () async {
      final (controller, store, _) = await open();
      final buying = controller.purchase();
      store.purchaseFails(PurchaseFailureKind.alreadyOwned);
      await pumpEventQueue();
      expect(controller.phase, PaywallPhase.restoring);
      store.restoreFinds(const PremiumInfo(active: true));
      await buying;
      expect(controller.phase, PaywallPhase.done);
    });

    test('restoring to done when a subscription is found', () async {
      final (controller, store, entitlements) = await open();
      final restoring = controller.restore();
      expect(controller.phase, PaywallPhase.restoring);
      store.restoreFinds(const PremiumInfo(active: true));
      await restoring;
      expect(controller.phase, PaywallPhase.done);
      expect(entitlements.allows(PremiumFeature.topo), isTrue);
    });

    test('restoring nothing goes back to ready, saying so', () async {
      final (controller, store, _) = await open();
      final restoring = controller.restore();
      store.restoreFinds(const PremiumInfo(active: false));
      await restoring;
      expect(controller.phase, PaywallPhase.ready);
      expect(controller.message, 'No subscription found.');
    });

    test('a failed restore goes back to where it was', () async {
      final (controller, store, _) = await open(
        service: FakePurchases(offering: null),
      );
      expect(controller.phase, PaywallPhase.offerFailed);
      final restoring = controller.restore();
      store.restoreFails(PurchaseFailureKind.network);
      await restoring;
      expect(controller.phase, PaywallPhase.offerFailed);
      expect(controller.message, "Couldn't reach the store.");
    });

    test('a purchase clears the last message', () async {
      final (controller, store, _) = await open();
      final restoring = controller.restore();
      store.restoreFinds(const PremiumInfo(active: false));
      await restoring;
      controller.purchase();
      expect(controller.message, isNull);
    });

    test('premium turning active from elsewhere closes it', () async {
      final (controller, store, _) = await open();
      store.update(const PremiumInfo(active: true));
      await pumpEventQueue();
      expect(controller.phase, PaywallPhase.done);
    });

    test('opened while the answer is coming, active closes it', () async {
      final service = FakePurchases(holdInfo: true);
      final entitlements = Entitlements(service);
      final starting = entitlements.start();
      final controller = PaywallController(entitlements);
      addTearDown(controller.dispose);
      await pumpEventQueue();
      expect(controller.phase, PaywallPhase.ready);
      service.answerInfo(const PremiumInfo(active: true));
      await starting;
      expect(controller.phase, PaywallPhase.done);
    });

    test('opened while active is done at once', () async {
      final controller = PaywallController(await activeEntitlements());
      addTearDown(controller.dispose);
      expect(controller.phase, PaywallPhase.done);
    });
  });

  group('the paywall sheet', () {
    Future<Future<bool>> pumpSheet(
      WidgetTester tester,
      Entitlements entitlements, {
      TargetPlatform? platform,
    }) async {
      late Future<bool> closed;
      await tester.pumpWidget(
        PremiumScope(
          entitlements: entitlements,
          child: MaterialApp(
            theme: platform == null
                ? null
                : appTheme(Brightness.light, platform: platform),
            home: Scaffold(
              body: Builder(
                builder: (context) => TextButton(
                  onPressed: () =>
                      closed = showPaywall(context, PremiumFeature.topo),
                  child: const Text('open'),
                ),
              ),
            ),
          ),
        ),
      );
      await tester.tap(find.text('open'));
      await tester.pumpAndSettle();
      return closed;
    }

    testWidgets('shows the price from the offer, with its trial', (
      tester,
    ) async {
      await pumpSheet(tester, await fakeEntitlements());
      expect(find.text('Cardinal Premium'), findsOneWidget);
      expect(find.text(PremiumFeature.topo.pitch), findsOneWidget);
      expect(find.text(r'Free for 1 week, then $4.99/month.'), findsOneWidget);
      expect(find.text('Start free trial'), findsOneWidget);
      expect(find.text('Restore purchases'), findsOneWidget);
      expect(find.text('Manage subscription'), findsNothing);
      // App Store guideline 3.1.2.
      expect(find.text('Privacy policy'), findsOneWidget);
      expect(find.text('Terms of service'), findsOneWidget);
      expect(
        find.text(
          'Renews monthly until you cancel. Cancel anytime in Google Play.',
        ),
        findsOneWidget,
      );
    });

    testWidgets('without a trial, it says Subscribe', (tester) async {
      await pumpSheet(
        tester,
        await fakeEntitlements(
          FakePurchases(offering: const PremiumOffer(price: r'$4.99')),
        ),
      );
      expect(find.text(r'$4.99/month.'), findsOneWidget);
      expect(find.text('Subscribe'), findsOneWidget);
    });

    testWidgets('buying closes it, unlocked', (tester) async {
      final service = FakePurchases();
      final closed = await pumpSheet(tester, await fakeEntitlements(service));
      await tester.tap(find.text('Start free trial'));
      await tester.pump();
      expect(find.byType(CircularProgressIndicator), findsOneWidget);
      service.purchaseSucceeds();
      await tester.pumpAndSettle();
      expect(find.text('Cardinal Premium'), findsNothing);
      expect(await closed, isTrue);
    });

    testWidgets('closing it without buying answers false', (tester) async {
      final closed = await pumpSheet(tester, await fakeEntitlements());
      await tester.tapAt(const Offset(10, 10));
      await tester.pumpAndSettle();
      expect(await closed, isFalse);
    });

    testWidgets('nothing in it moves from loading to ready to a message', (
      tester,
    ) async {
      final service = FakePurchases(holdOffer: true);
      await pumpSheet(tester, await fakeEntitlements(service));
      Rect at(Finder f) => tester.getRect(f);
      final button = find.byType(FilledButton);
      final restore = find.widgetWithText(TextButton, 'Restore purchases');
      final sheet = find.byType(PaywallSheet);
      final loading = [at(sheet), at(button), at(restore)];
      expect(tester.widget<FilledButton>(button).onPressed, isNull);

      service.answerOffer(fakeOffer);
      await tester.pumpAndSettle();
      expect([at(sheet), at(button), at(restore)], loading);

      await tester.tap(button);
      await tester.pump();
      expect([at(sheet), at(button), at(restore)], loading);

      service.purchaseFails(PurchaseFailureKind.network);
      await tester.pumpAndSettle();
      expect(find.text("Couldn't reach the store."), findsOneWidget);
      expect([at(sheet), at(button), at(restore)], loading);
    });

    testWidgets('a failed offer offers to try again, in place', (tester) async {
      final service = FakePurchases(holdOffer: true);
      await pumpSheet(tester, await fakeEntitlements(service));
      final button = find.byType(FilledButton);
      final before = tester.getRect(button);
      service.failOffer();
      await tester.pumpAndSettle();
      expect(find.text("Couldn't reach the store."), findsOneWidget);
      expect(find.text('Try again'), findsOneWidget);
      expect(tester.getRect(button), before);

      await tester.tap(find.text('Try again'));
      await tester.pump();
      service.answerOffer(fakeOffer);
      await tester.pumpAndSettle();
      expect(find.text('Start free trial'), findsOneWidget);
    });

    testWidgets('restore finding nothing says so', (tester) async {
      final service = FakePurchases();
      await pumpSheet(tester, await fakeEntitlements(service));
      await tester.tap(find.text('Restore purchases'));
      await tester.pump();
      expect(
        tester.widget<FilledButton>(find.byType(FilledButton)).onPressed,
        isNull,
      );
      service.restoreFinds(const PremiumInfo(active: false));
      await tester.pumpAndSettle();
      expect(find.text('No subscription found.'), findsOneWidget);
    });

    testWidgets('a customer with a subscription can manage it', (tester) async {
      await pumpSheet(
        tester,
        await fakeEntitlements(
          FakePurchases(
            current: PremiumInfo(
              active: false,
              manageUrl: Uri.parse('https://play.google.com/store/account'),
            ),
          ),
        ),
      );
      expect(find.text('Manage subscription'), findsOneWidget);
    });

    testWidgets('a build without a store says so', (tester) async {
      final closed = await pumpSheet(tester, Entitlements(const NoPurchases()));
      expect(
        find.text("Subscriptions aren't available in this build."),
        findsOneWidget,
      );
      expect(find.text('Start free trial'), findsNothing);
      await tester.tap(find.text('Close'));
      await tester.pumpAndSettle();
      expect(await closed, isFalse);
    });

    testWidgets('on iOS, it names the App Store', (tester) async {
      await pumpSheet(
        tester,
        await fakeEntitlements(FakePurchases(store: PremiumStore.appStore)),
        platform: TargetPlatform.iOS,
      );
      expect(
        find.text(
          'Renews monthly until you cancel. Cancel anytime in the App Store.',
        ),
        findsOneWidget,
      );
      expect(find.text('Start free trial'), findsOneWidget);
    });
  });

  group('unlockPremium', () {
    testWidgets('answers at once when premium is active', (tester) async {
      final entitlements = await activeEntitlements();
      late Future<bool> unlocked;
      await tester.pumpWidget(
        PremiumScope(
          entitlements: entitlements,
          child: MaterialApp(
            home: Builder(
              builder: (context) => TextButton(
                onPressed: () => unlocked = unlockPremium(
                  context,
                  PremiumFeature.nearbyElsewhere,
                ),
                child: const Text('go'),
              ),
            ),
          ),
        ),
      );
      await tester.tap(find.text('go'));
      await tester.pumpAndSettle();
      expect(find.byType(PaywallSheet), findsNothing);
      expect(await unlocked, isTrue);
    });

    test(
      'premium is Topo, satellite and Nearby from elsewhere; not traffic',
      () {
        expect(PremiumFeature.values, [
          PremiumFeature.topo,
          PremiumFeature.satellite,
          PremiumFeature.nearbyElsewhere,
        ]);
        for (final feature in PremiumFeature.values) {
          expect(feature.pitch, startsWith('Unlock '));
          expect(feature.pitch, isNot(contains('traffic')));
        }
      },
    );

    testWidgets('opens the paywall for each locked stub feature', (
      tester,
    ) async {
      for (final feature in [
        PremiumFeature.satellite,
        PremiumFeature.nearbyElsewhere,
      ]) {
        final service = FakePurchases();
        late Future<bool> unlocked;
        await tester.pumpWidget(
          PremiumScope(
            entitlements: await fakeEntitlements(service),
            child: MaterialApp(
              key: ValueKey(feature),
              home: Builder(
                builder: (context) => TextButton(
                  onPressed: () => unlocked = unlockPremium(context, feature),
                  child: const Text('go'),
                ),
              ),
            ),
          ),
        );
        await tester.tap(find.text('go'));
        await tester.pumpAndSettle();
        expect(find.text(feature.pitch), findsOneWidget);
        await tester.tap(find.text('Start free trial'));
        await tester.pump();
        service.purchaseSucceeds();
        await tester.pumpAndSettle();
        expect(await unlocked, isTrue);
      }
    });

    testWidgets('satellite is off in offline mode, even with premium, and '
        'needs no paywall', (tester) async {
      for (final active in [true, false]) {
        final entitlements = active
            ? await activeEntitlements()
            : await fakeEntitlements();
        late Future<bool> unlocked;
        await tester.pumpWidget(
          PremiumScope(
            entitlements: entitlements,
            child: OfflineModeScope(
              mode: OfflineMode.fixed(true),
              child: MaterialApp(
                key: ValueKey(active),
                home: Builder(
                  builder: (context) => TextButton(
                    onPressed: () => unlocked = unlockPremium(
                      context,
                      PremiumFeature.satellite,
                    ),
                    child: const Text('go'),
                  ),
                ),
              ),
            ),
          ),
        );
        await tester.tap(find.text('go'));
        await tester.pumpAndSettle();
        expect(find.byType(PaywallSheet), findsNothing);
        expect(await unlocked, isFalse);
      }
    });

    testWidgets('offline mode leaves features that work offline alone', (
      tester,
    ) async {
      late Future<bool> unlocked;
      await tester.pumpWidget(
        PremiumScope(
          entitlements: await activeEntitlements(),
          child: OfflineModeScope(
            mode: OfflineMode.fixed(true),
            child: MaterialApp(
              home: Builder(
                builder: (context) => TextButton(
                  onPressed: () =>
                      unlocked = unlockPremium(context, PremiumFeature.topo),
                  child: const Text('go'),
                ),
              ),
            ),
          ),
        ),
      );
      await tester.tap(find.text('go'));
      await tester.pumpAndSettle();
      expect(await unlocked, isTrue);
    });
  });
}
