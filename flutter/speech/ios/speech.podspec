#
# To learn more about a Podspec see http://guides.cocoapods.org/syntax/podspec.html.
# Run `pod lib lint speech_flutter.podspec` to validate before publishing.
#
Pod::Spec.new do |s|
  s.name             = 'speech'
  s.version          = '0.0.1'
  s.summary          = 'A new Flutter FFI plugin project.'
  s.description      = <<-DESC
A new Flutter FFI plugin project.
                       DESC
  s.homepage         = 'http://example.com'
  s.license          = { :file => '../LICENSE' }
  s.author           = { 'Your Company' => 'email@example.com' }
  s.module_name      = 'speech_flutter'

  # This will ensure the source files in Classes/ are included in the native
  # builds of apps using this FFI plugin. Podspec does not support relative
  # paths, so Classes contains a forwarder C file that relatively imports
  # `../src/*` so that the C sources can be shared among all target platforms.
  s.source           = { :path => '.' }
  s.source_files = 'Classes/**/*'
  s.resources = 'PrivacyInfo.xcprivacy'
  s.dependency 'Flutter'
  s.platform = :ios, '11.0'

  # Flutter.framework does not contain a i386 slice.
  s.pod_target_xcconfig = { 'DEFINES_MODULE' => 'YES', 'EXCLUDED_ARCHS[sdk=iphonesimulator*]' => 'i386' }
  s.swift_version = '5.0'

  s.script_phase = {
    :name => 'Build Rust library',
    # First argument is relative path to the `rust` folder, second is name of rust library
    :script => 'sh "$PODS_TARGET_SRCROOT/../cargokit/build_pod.sh" ../../../crates/speech_flutter speech_flutter',
    :execution_position => :before_compile,
    :input_files => ['${BUILT_PRODUCTS_DIR}/cargokit_phony'],
    # Let XCode know that the static library referenced in -force_load below is
    # created by this build step.
    :output_files => ["${PODS_CONFIGURATION_BUILD_DIR}/speech_flutter/libspeech_flutter.a"],
  }
  s.pod_target_xcconfig = {
    'DEFINES_MODULE' => 'YES',
    # Flutter.framework does not contain a i386 slice.
    'EXCLUDED_ARCHS[sdk=iphonesimulator*]' => 'i386',
    # xn-gemm compiles Apple AMX microkernels on every aarch64 target and only gates
    # their use behind its (off) `experimental-apple-amx` feature, and App Store Connect
    # rejects AMX's undocumented opcodes (ITMS-90755). They're unreferenced, but a Rust
    # staticlib exports every symbol, and the linker never strips an exported one. So hide
    # the Rust-mangled symbols (_R…, _ZN…) and dead-strip: the C-ABI entry points Dart
    # looks up (frb*, frbgen_*, Dart_*_DL, store_dart_post_cobject…) stay exported.
    'OTHER_LDFLAGS' => '-force_load ${PODS_CONFIGURATION_BUILD_DIR}/speech_flutter/libspeech_flutter.a -Wl,-unexported_symbol,__R* -Wl,-unexported_symbol,__ZN*',
    'DEAD_CODE_STRIPPING' => 'YES',
  }
end