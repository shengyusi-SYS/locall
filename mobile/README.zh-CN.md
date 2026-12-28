# Android 和 iOS 版 Locall

[Locall](../README.zh-CN.md) · [English](README.md) · [开发指南](../docs/development.md)

Android 可直接安装[已签名的 arm64 APK](https://github.com/shengyusi-SYS/locall/releases/latest/download/Locall-android-arm64.apk)。iOS 需用 Xcode 签名。配对与日常使用见[使用指南](../docs/guide.zh-CN.md)。

## 从源码构建

在[桌面开发环境](../docs/development.md#从源码运行)基础上为 Capacitor 准备 Node.js 22 或更高版本。在仓库根目录执行命令。[打包脚本](../scripts/mobile.ts)会构建共享管理页、生成两端原生绑定并同步所选平台。工作区的 `sync` 和 `open` 命令会关闭当前用户的 Capacitor CLI 遥测。

### Android

将 `JAVA_HOME` 指向 JDK 21，`ANDROID_HOME` 指向 SDK 根目录，并把 Android SDK 命令行工具加入 `PATH`。

```sh
sdkmanager --licenses
sdkmanager --channel=0 --install "platforms;android-36" "build-tools;35.0.0" "ndk;29.0.14206865"
rustup target add aarch64-linux-android
cargo install --locked cargo-ndk --version 4.1.2
bun run package android
```

要复用其他已安装的 NDK，可设置 `ANDROID_NDK_HOME`。脚本用 cargo-ndk 提供的编译设置生成 QuickJS 绑定，按 API 24 为 arm64-v8a 编译 Rust 库，最后检查 APK 是否包含核心库和 JNA 桥接。Gradle 编译和目标 SDK 均为 API 36。

用 `adb install -r artifacts/android/Locall-android-arm64-debug.apk` 安装调试版。加 `--release` 生成未签名的正式包。

[发布工作流](../.github/workflows/release.yml)用运行序号设置 `LOCALL_ANDROID_VERSION_CODE`，并通过 Android SDK 的 `apksigner` 签名和验签。仓库的 Actions Secrets 中，`ANDROID_KEYSTORE_BASE64` 存放 Base64 编码的 PKCS#12 密钥库，别名为 `locall`，`ANDROID_KEYSTORE_PASSWORD` 是密钥库与私钥共用的密码。后续版本复用同一密钥，才能覆盖安装。

[NodeHostService](android/app/src/main/java/fun/eztools/locall/NodeHostService.kt) 通过带通知的前台服务运行转发。系统恢复服务时可在没有 WebView 的情况下按已保存的设置恢复转发。[开机广播接收器](android/app/src/main/java/fun/eztools/locall/NodeHostBootReceiver.kt)单独检查自启偏好。主动停止转发后，应用进程存活期间仍可使用本机管理页。

### iOS

准备 macOS、Xcode 和 CocoaPods。CI 使用 Xcode 26.3。[Podfile](ios/App/Podfile) 的最低系统版本为 iOS 15.5。打包命令面向通用 arm64 设备。

```sh
rustup target add aarch64-apple-ios
bun run package ios
```

`artifacts/ios/Locall-unsigned.xcarchive` 是未签名归档。真机调试使用 `mobile/ios/App/App.xcworkspace`，**App** 和 **ShareExtension** 选择同一签名团队。扩展的 Bundle ID 使用主应用的 Bundle ID 加 `.ShareExtension`。

[分享扩展](ios/App/ShareExtension/ShareViewController.swift)从文本或链接中提取邀请，存入扩展的钥匙串访问组。主应用可以读取该组，节点身份仍保存在主应用的私有组。调整签名或工程配置后，执行 `bun mobile/scripts/configure-ios-share.ts --check`。个人团队 ID 只在本地配置。

打开 Locall 后查看邀请。iOS 挂起应用时转发可能暂停。[Rust 构建阶段](../crates/mobile/scripts/build-ios.sh)在 Release 下启用 `restricted-adapters`。可使用声明式模板，也可接入仅在远端提供方执行脚本的服务。本机执行脚本会返回 `ADAPTER_UNSUPPORTED`。

## 更新原生宿主

- [MobileHost](../crates/mobile/src/lib.rs) 持有节点和本机管理服务。管理接口保存开机启动和转发偏好，`resume` 按最新偏好恢复转发。Android 在启动转发前提升为前台服务，通知栏的「停止」可直接关闭转发。`HostInfo.setup_token` 是可复用的本机登录凭据，请勿记录到日志。
- 修改 UniFFI 后执行 `bun run generate bindings`。同时提交 `android/app/src/main/uniffi` 下的 Kotlin 文件和 `ios/App/App/Generated` 下的 Swift、头文件及模块映射。
- 只同步新构建的 `web/dist/` 时，执行 `bun run --cwd mobile sync android` 或 `bun run --cwd mobile sync ios`。打包命令加 `--reuse-web` 可复用现有管理页。
- 在仓库根目录运行 `bun run generate icons`，从 [Locall 标志](../branding/locall.svg) 生成各平台图标和启动图。[生成说明](../branding/README.md)列出了各平台使用的版本。
