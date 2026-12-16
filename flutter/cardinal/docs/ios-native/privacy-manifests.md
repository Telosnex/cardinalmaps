# iOS storage privacy manifests

Runner uses available space to show what will fit and keep room to spare
when downloading an offline area. The count stays on the device.
The routing pod links the Rust call to `statvfs` into `routing_flutter.framework`.
Runner and routing both declare [Apple’s disk space reasons][reasons]
`85F4.1` for display and `E174.1` for disabling downloads that would leave too little room.

Each [bundle that uses a required reason API][bundles] includes its own
`PrivacyInfo.xcprivacy`. The app and its four Rust frameworks use `C617.1` for
file metadata inside the app container.

| Bundle | Local use |
| --- | --- |
| Runner | Choose the most recently installed historical traffic file |
| geocoder_flutter | Check the offline search index directory and files |
| routing_flutter | Read routing tile metadata and identify session log files |
| sparkle_flutter | Detect changes to the map style file |
| speech_flutter | Check model and voice file sizes before loading |

## Check the release archive

Archive Runner in Xcode. In the archive’s `Products/Applications` directory, run

```sh
set -e
for bundle in Runner.app Runner.app/Frameworks/{geocoder,routing,sparkle,speech}_flutter.framework
do
  plutil -lint "$bundle/PrivacyInfo.xcprivacy"
  plutil -p "$bundle/PrivacyInfo.xcprivacy"
done
```

Confirm the reasons above. In Organizer, generate the archive’s privacy report
and verify the storage declarations. On a device, select an offline area.
Check that free space appears and an area that would exhaust it disables Download.

[reasons]: https://developer.apple.com/documentation/bundleresources/app-privacy-configuration/nsprivacyaccessedapitypes/nsprivacyaccessedapitype
[bundles]: https://developer.apple.com/documentation/bundleresources/describing-use-of-required-reason-api
