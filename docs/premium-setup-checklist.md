# Premium setup checklist

What has to exist outside the repo before the app's paywall works (see
`flutter/cardinal/docs/premium.md` for how the app behaves). Checked against RevenueCat's
and Google's docs on 2026-11-28; consoles move things around, so treat menu paths as
approximate.

Names the app relies on:

- Entitlement identifier: `premium` (`premiumEntitlement` in
  `flutter/cardinal/lib/premium/purchases.dart`).
- The paywall sells the **current offering's Monthly package** (`$rc_monthly`).
- App IDs: `com.cardinalcarto.cardinal` (Play flavor, iOS) and
  `com.cardinalcarto.cardinal.direct` (sideload flavor).
- Dart defines: `CARDINAL_REVENUECAT_ANDROID_KEY`, `CARDINAL_REVENUECAT_SIDELOAD_KEY`,
  `CARDINAL_REVENUECAT_IOS_KEY`.

## 1. RevenueCat

- [ ] Create a project.
- [ ] Add apps:
  - [ ] **Google Play**: package `com.cardinalcarto.cardinal`, for the Play flavor.
  - [ ] **The sideload flavor's own Android app**: package
        `com.cardinalcarto.cardinal.direct`. The Android SDK needs an Android app's key,
        and the package differs from the Play app's, so it gets its own app in the same
        project (no Play listing or service credentials behind it). Its purchases come
        from Web Billing, redeemed into it, and the `premium` entitlement is shared across
        the project.
  - [ ] **App Store**: bundle ID `com.cardinalcarto.cardinal`.
  - [ ] **Web Billing** (RevenueCat Billing): connect the Stripe account. Under App
        Information, add the app name, icon and at least one store link (redemption links
        need them).
  - [ ] **Test Store**: for profile builds before the stores are ready.
- [ ] Create the entitlement `premium`.
- [ ] Add the products once they exist in each store (sections 2–4) and attach each one to
      `premium`:
  - [ ] Play: `<subscription id>:<base plan id>`.
  - [ ] App Store: the auto-renewable subscription's product ID.
  - [ ] Web Billing: a monthly product with the same trial length.
  - [ ] Test Store: a monthly product with a trial.
- [ ] Create an offering (e.g. `default`), make it **Current**, and add a **Monthly**
      package holding the Play, App Store, Web Billing and Test Store products.
- [ ] Copy the public SDK keys into the build's `dart_defines.json` (gitignored; for CI,
      the `CARDINAL_DART_DEFINES` secret):
  - [ ] `CARDINAL_REVENUECAT_ANDROID_KEY`: the Play app's `goog_…` key, or the Test Store's
        `test_…` key for Test Store builds.
  - [ ] `CARDINAL_REVENUECAT_SIDELOAD_KEY`: the sideload app's key.
  - [ ] `CARDINAL_REVENUECAT_IOS_KEY`: the App Store app's `appl_…` key, or the Test Store's.
  - A build without its key has no store: features stay locked and the paywall says
    subscriptions aren't available.
- [ ] Web Billing config for the sideload app: its products, its own redemption setup
      (the redemption deep link has to open `com.cardinalcarto.cardinal.direct`, not the
      Play app).
- [ ] Web Billing → Redemption Links: set **Enable only for Sandbox** first. Note the
      custom scheme it shows (`rc-…`). The sideload flavor needs it in its manifest once
      redemption is built (it's a stub for now).

## 2. Google Play Console

- [ ] **Payments profile / merchant account**: Setup → Payments profile; link it to the
      developer account so the app can sell.
- [ ] **Subscription**: Monetize with Play → Products → Subscriptions → Create.
  - [ ] Base plan: auto-renewing, billing period 1 month, prices per country.
  - [ ] Offer on that base plan: **Free trial** phase of the chosen length, eligibility
        "New customer acquisition" (never had this subscription). The app shows the trial
        only when Play offers it to that customer.
  - [ ] Activate the base plan and the offer.
- [ ] **License testers**: Settings (All apps) → License testing: add the testers' Google
      accounts to a list and select it.
- [ ] **Service account for RevenueCat**:
  - [ ] In Google Cloud (same project as below): enable the Google Play Android Developer
        API and the Google Play Developer Reporting API.
  - [ ] Create a service account with the **Pub/Sub Editor** and **Monitoring Viewer**
        roles (Pub/Sub Admin if topic creation fails), and a JSON key for it.
  - [ ] Play Console → Users and permissions → invite the service account's email; add
        the app; grant: View app information and download bulk reports; View financial
        data, orders and cancellation survey responses; Manage orders and subscriptions;
        Manage store presence.
  - [ ] Upload the JSON in RevenueCat → Play app → Service Account Credentials JSON, then
        delete the local file. It can take up to 36 hours to start working.
- [ ] **Real-time developer notifications (RTDN)**:
  - [ ] Enable Pub/Sub in the same Google Cloud project.
  - [ ] RevenueCat → Play app settings → Connect to Google, copy the Topic ID.
  - [ ] Play Console → Monetize with Play → Monetization setup → Real-time developer
        notifications: paste the topic, content "Subscriptions, voided purchases, and all
        one-time products", save, **Send test notification**.
  - [ ] Check RevenueCat shows "Last received". If not, add
        `google-play-developer-notifications@system.gserviceaccount.com` as a Pub/Sub
        Publisher on the topic and test again.

### Testing purchases on Play

- [ ] Build the Play flavor (`flutter build appbundle --release --flavor play
      --dart-define-from-file=dart_defines.json`) and upload it to a **closed testing**
      track. It needn't be rolled out, but it must show as available there.
- [ ] Add the tester accounts to the track's list and open its opt-in URL signed in as
      each. Without this, products don't load.
- [ ] A tester who's on the track and a license tester gets the test card. Test monthly
      subscriptions renew about every 5 minutes, at most six times.
- [ ] Profile builds on the dev phone (`flutter build apk --profile --flavor play`) work
      against the Test Store key without any of the above.

## 3. App Store Connect

- [ ] Sign the Paid Apps Agreement and fill in banking and tax.
- [ ] Create a subscription group and an auto-renewable subscription, 1 month, with an
      introductory offer: free trial of the chosen length.
- [ ] Create an In-App Purchase key (Users and Access → Integrations → In-App Purchase),
      upload the `.p8`, key ID and issuer ID to RevenueCat's App Store app.
- [ ] App Store Server Notifications (V2): paste the URL RevenueCat gives into the app's
      production and sandbox fields.
- [ ] Xcode: add the **In-App Purchase** capability to the Runner target (not needed for
      the Test Store). purchases_flutter resolves through Swift Package Manager on the next
      `flutter build ios`; no Podfile change.
- [ ] App Review needs the privacy policy and terms (EULA) links in the App Store listing
      too. The paywall and Settings link https://cardinalcarto.com/privacy.html and
      https://cardinalcarto.com/terms.html; both pages must be live before review.
- [ ] Update the App Privacy answers to match section 5.

## 4. Stripe (Web Billing, for sideloaded APKs)

- [ ] **Existing APK installs must reinstall.** GitHub/Obtainium APKs are now the sideload
      flavor, `com.cardinalcarto.cardinal.direct`, a different app from the old
      `com.cardinalcarto.cardinal` APKs: they install beside them and don't update them.
      Tell testers to uninstall the old one (its saved places and offline areas don't
      carry over) and point Obtainium at the new APK.

- [ ] Stripe account connected in RevenueCat (section 1); RevenueCat creates the Stripe
      products and prices from the Web Billing products.
- [ ] Sandbox purchase through a Web Purchase Link on a phone with the sideload build, once
      redemption is built. Until then the sideload paywall says subscriptions aren't
      available.

## 5. Data safety form (Play) and privacy policy

The new data is (a) the route's start, end and stops, sent through our relay to Stadia
Maps for traffic-aware driving routes, for subscribers, once the relay exists; and (b)
purchase history and an app-scoped anonymous ID through RevenueCat and Google Play. Both
Stadia (through our relay) and RevenueCat process the data on our behalf and on our
instructions, so under Play's definitions they're service providers: the data is
**collected**, not **shared**.

Draft answers (add to what the form already declares):

| Data type | Collected | Shared | Ephemeral | Required? | Purposes |
| --- | --- | --- | --- | --- | --- |
| Location → Precise location | Yes | No | **No.** The relay keeps no route points, but Stadia may keep requests under its own policy. Change to Yes only if Stadia confirms in writing that it keeps nothing beyond the request | Optional (only when a subscriber asks for driving directions with traffic) | App functionality |
| Financial info → Purchase history | Yes | No | No | Optional (only when subscribing) | App functionality, Account management |
| Device or other IDs | Yes (RevenueCat's anonymous app user ID) | No | No | Optional (only in builds with a store) | App functionality, Account management |

- Precise rather than approximate: a route's ends are exact addresses or the device's own
  fix, well under 3 km².
- Is all user data encrypted in transit? **Yes**, if the relay is HTTPS-only (it must be).
- Can users request deletion? **Yes** only once there's a way: a contact address for
  RevenueCat deletion (RevenueCat supports deleting a customer by app user ID) and a relay
  that keeps no route points. Confirm before ticking.
- "Ephemeral" stays **No** until Stadia confirms its retention in writing. The privacy page
  says Stadia "may keep them under their own privacy policies", so Yes would contradict it.

Privacy policy paragraph (draft):

> **Premium features and purchases.** If you subscribe to Cardinal Premium, purchases are
> handled by Google Play, the App Store or Stripe, and managed for us by RevenueCat.
> RevenueCat receives a random identifier created on your device (not your name or any
> account), the store's record of your subscription, and basic device information such as
> the app version and platform, so the app can tell whether your subscription is active. If
> you buy through our web checkout, Stripe and RevenueCat also keep the email address you
> enter, to send receipts and a link to manage your subscription. We don't receive your
> payment details. When you ask a subscriber feature for driving directions that account
> for traffic, the app sends the trip's start, end and any stops to our routing relay, which
> forwards them to Stadia Maps to compute the route. Our relay doesn't store them; Stadia
> may keep them under its own privacy policy. Directions without traffic are computed on
> your device and nothing about them leaves it.

This draft is superseded by the privacy page in the cardinalcarto.com repo (`privacy.html`),
which is the source of truth.

## 6. Open testing track (Play)

- [ ] New personal developer accounts (created after 2023-11-13) first need a closed test
      with at least 12 testers opted in for 14 days and production access approved; open
      testing becomes available only after that.
- [ ] Store listing, content rating, target audience, Data safety (section 5), app access
      instructions (say that premium features need a subscription) are complete.
- [ ] Testing → Open testing → Create track release: upload the **Play flavor** AAB
      (`flutter build appbundle --release --flavor play
      --dart-define-from-file=dart_defines.json`, with the Play key, never the Test Store
      key), release name and notes.
- [ ] Countries/regions for the track.
- [ ] Review release → Start rollout to Open testing; it goes through review.
- [ ] Check a purchase from a license tester account on the open track, then the
      subscription appearing in RevenueCat's customer view and a renewal arriving through
      RTDN.
