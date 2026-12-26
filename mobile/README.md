# Locall on Android and iOS

[Quick start](../README.md) · [简体中文](README.zh-CN.md) · [Using Locall](../docs/guide.md)

## Android

Download the [signed arm64 APK](https://github.com/shengyusi-SYS/locall/releases/latest/download/Locall-android-arm64.apk). Open it on the phone or install it from a computer with ADB.

```sh
adb install -r Locall-android-arm64.apk
```

Android shows a notification while Locall is forwarding. To build the APK yourself, set up the Android SDK, NDK, JDK 21 and cargo-ndk as shown in the [release workflow](../.github/workflows/release.yml). Run `bun run package android` for a debug build or add `--release` for an unsigned APK.

## iOS

The CI archive is unsigned. For a device build, use a Mac with Xcode, CocoaPods, Node.js 22 or later and the [source build tools](../README.md#run-from-source).

```sh
rustup target add aarch64-apple-ios
bun run package ios
```

Sign **App** and **ShareExtension** with the same team in `mobile/ios/App/App.xcworkspace`. Keep the extension’s bundle ID equal to the app’s bundle ID plus `.ShareExtension`. The app reads invitations from the extension’s keychain group and keeps its node identity in its private group.

After sharing an invitation into Locall, open the app to continue. Forwarding can pause when iOS suspends the app. Release builds support declarative templates and scripts running on the remote provider.

[Build and host details (Chinese)](README.zh-CN.md)

Run `bun run generate icons` at the repository root to regenerate app icons and launch images from the [Locall logo](../branding/locall.svg).
