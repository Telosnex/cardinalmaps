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
  `CARDINAL_REVENUECAT_IOS_KEY`, and `CARDINAL_SATELLITE_TILEJSON` for Satellite's
  imagery (section 5).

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
  - [ ] `CARDINAL_REVENUECAT_SIDELOAD_KEY`: the Web Billing config's public key
        (`strp_…`; `strp_sb_…` for the sandbox).
  - [ ] `CARDINAL_REVENUECAT_SIDELOAD_PURCHASE_LINK`: the Web Purchase Link, with no
        customer on it (Funnels → Purchase Links → Share URL; the Sandbox URL for sandbox
        builds). Kept out of git, as the keys are.
  - [ ] `CARDINAL_REVENUECAT_SIDELOAD_SCHEME`: the redemption links' scheme (`rc-…`).
        The sideload flavor's manifest takes it from here too.
  - [ ] `CARDINAL_REVENUECAT_IOS_KEY`: the App Store app's `appl_…` key, or the Test Store's.
  - A build without its key has no store: features stay locked and the paywall says
    subscriptions aren't available.
- [ ] Web Billing config for the sideload app: its products, its own redemption setup
      (the redemption deep link has to open `com.cardinalcarto.cardinal.direct`, not the
      Play app).
- [ ] Web Billing → Redemption Links: set **Enable only for Sandbox** first. Note the
      custom scheme it shows (`rc-…`): `CARDINAL_REVENUECAT_SIDELOAD_SCHEME`. Every
      sideload purchase is anonymous and redeemed by link, so the app can't sell without
      this; enable it for production before a production build ships. Leave the emails
      that replace an expired or spent link on: they're how a new install restores.
- [ ] A Web Purchase Link (Funnels → Purchase Links) for the current offering, the one
      whose monthly package the app prices itself from.
- [ ] A Stripe Customer Portal URL in the Stripe config, or Manage subscription has
      nowhere to go (`management_url` is empty without one).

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
- [ ] Complete Apple’s App Privacy form using the release checks in section 6.

## 4. Stripe (Web Billing, for sideloaded APKs)

- [ ] **Existing APK installs must reinstall.** GitHub/Obtainium APKs are now the sideload
      flavor, `com.cardinalcarto.cardinal.direct`, a different app from the old
      `com.cardinalcarto.cardinal` APKs: they install beside them and don't update them.
      Tell testers to uninstall the old one (its saved places and offline areas don't
      carry over) and point Obtainium at the new APK.

- [ ] Stripe account connected in RevenueCat (section 1); RevenueCat creates the Stripe
      products and prices from the Web Billing products.
- [ ] Sandbox purchase from the sideload build's paywall on a phone: checkout in the
      browser, then its last page's button back into the app, which unlocks.
- [ ] Restore on a second install (or after clearing the app's data): open the link in
      the receipt email, which is spent; a new one arrives by email; opening that
      unlocks, and the first install stays unlocked.

## 5. Stadia Maps (Satellite imagery)

The app asks Stadia Maps for the imagery itself, with a key built into the app (Stadia's
setup for mobile apps; their terms forbid proxying it). See
`flutter/cardinal/docs/offline-mode.md` (Satellite) for what the app does with it.

- [ ] A Stadia Maps account on the **Standard plan or higher**: satellite imagery isn't
      in the lower plans.
- [ ] **One API key per app**, as Stadia's terms require: create a property for Cardinal
      in the client dashboard and its own key; don't reuse a key from another app or
      site. (Whether the Play, sideload and iOS builds of Cardinal count as one app is
      worth confirming with Stadia.)
- [ ] Put the TileJSON URL, key included, in the build's `dart_defines.json` (gitignored;
      for CI, the `CARDINAL_DART_DEFINES` secret):
      `"CARDINAL_SATELLITE_TILEJSON":
      "https://tiles.stadiamaps.com/data/imagery.json?api_key=<key>"`. Never commit the
      key; `dart_defines.example.json` has a placeholder. A build without it shows the
      Satellite row as "Not available in this build".
- [ ] Accept that the key can be extracted from the APK or IPA, and that Premium's gate
      on Satellite is in the app only: watch usage in Stadia's dashboard, and rotate the
      key (a new build) if it's abused.
- [ ] Check a profile build: Satellite shows imagery, and the credit line reads "©
      OpenStreetMap · © Stadia Maps © CNES, Distribution Airbus DS, …".

## 6. App Privacy and Data safety

Use the release build and deployed services to complete each store’s form.
Reconcile both with the [published policy](https://cardinalcarto.com/privacy.html).
These checks cover voice sharing, Premium and selected map requests. They
are only part of the disclosures for the whole app.

### Voice sharing and reports

Cloning happens on the phone. **Create link** uploads the encrypted voice
before the share sheet opens. Anyone with the complete link has the key and
may be able to use other software to recover words from the recording.

When someone reports a link, [Cardinal stores the voice and its key](../deploy/cardinal-place/README.md#pending-reports)
with the reason and any details until the case is resolved. That copy can
survive link deletion or expiry. App uploads and reports carry a
[signing identity](../deploy/cardinal-place/README.md#identity-and-access)
that links actions from the same installation. Browser reports omit it.

| What to declare | [App Store Connect](https://developer.apple.com/app-store/app-privacy-details/) | [Google Play Console](https://support.google.com/googleplay/android-developer/answer/10787469?hl=en) |
| --- | --- | --- |
| Reported voice, readable with the key | Audio Data | Voice or sound recordings |
| Report reason and optional explanation | Other User Content | Other user-generated content |
| Public signing keys and ID for this installation | Device ID | Device or other IDs |

[Runner’s privacy manifest](../flutter/cardinal/ios/Runner/PrivacyInfo.xcprivacy)
uses Device ID for the code that identifies an installation of Cardinal.
The app generates its own signing keys without reading a hardware or
advertising ID. The service links each voice to the sender’s installation
and each in-app report to the reporter’s installation.

- [ ] **Apple** — Check the signed archive’s privacy report and App Store Connect
      answers. For voice sharing and moderation, all three types are linked to
      the user, used for App Functionality and never used for tracking.
      The report form displays neither a name nor an account, so it fails
      Apple’s test for optional disclosure.
- [ ] **Play** — Mark these uses as collected and non-ephemeral. Reports
      give Cardinal the key, so the encryption exception cannot cover all
      voices. Users can skip sharing and reporting. Check other uses of each
      data type before marking it optional for the whole app. Include App
      functionality and assess Fraud prevention, security, and compliance
      for blocking and abuse prevention.
- [ ] **Play sharing** — Recipients get the creator ID for blocking as well
      as the voice. Check whether the user-initiated sharing exception covers
      both and whether storage providers act only on Cardinal’s instructions.
- [ ] Open **How we handle reports** in the app and browser. Check the
      [published retention details](https://cardinalcarto.com/privacy.html#voice-reports)
      against the deployed service and bucket rules.

### Other checks for both stores

- [ ] **Purchases** — Include Purchase History for App Functionality and
      Analytics. [RevenueCat’s iOS guide](https://www.revenuecat.com/docs/platform-resources/apple-platform-resources/apple-app-privacy)
      and [Play guide](https://www.revenuecat.com/docs/platform-resources/google-platform-resources/google-plays-data-safety)
      cover different forms. [Cardinal starts subscription checks at launch](../flutter/cardinal/lib/main.dart),
      even for people who never subscribe. Verify the random app user ID,
      country inferred from IP, active customer counts and any dashboard
      integrations before deciding which other types are collected or shared.
- [ ] **Satellite** — Stadia Maps receives an IP address and the requested
      imagery tiles. Its [processing terms, Annex I](https://stadiamaps.com/legal/data-processing-addendum/)
      describe about 7–14 days of request logs. Assess location precision
      and sharing for those logs. Treat those requests as non-ephemeral.
- [ ] **Directions and search** — [Online routing](../flutter/cardinal/lib/directions/online_routing.dart)
      can send precise trip endpoints and reroute coordinates. [Online search](../flutter/cardinal/docs/offline-mode.md#search-location)
      sends the query and a coarse area when available. Check server and
      provider logs. Apple excludes request data discarded after the real-time
      response. Play asks for ephemeral collection too.
- [ ] Verify encryption in transit for all services and test the published
      deletion request process before answering Play’s security questions.

## 7. Open testing track (Play)

- [ ] New personal developer accounts (created after 2023-11-13) first need a closed test
      with at least 12 testers opted in for 14 days and production access approved; open
      testing becomes available only after that.
- [ ] Store listing, content rating, target audience, Data safety (section 6), app access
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
