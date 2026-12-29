# Locall 开发指南

[Locall](../README.zh-CN.md) · [UDP 适配](udp-adapters.md) · [移动端构建](../mobile/README.zh-CN.md)

**查找约定** · [服务行为](spec.md) · [网络行为](connectivity.md) · [安全复测](security-checks.md) · [OpenAPI](../web/src/api/openapi.json)

维护文档时，面向用户的 README、安全与隐私、使用指南、CLI 和安装部署说明提供英文和简体中文，中文文件使用 `.zh-CN.md` 后缀。开发细节、规格、设计和规划只维护中文，直接用主题命名。

## 从源码运行

准备 Rust 1.98 或更高版本、rustfmt、本机编译工具链、Git 和 Bun。在仓库根目录执行命令。Linux 和 macOS 首次运行时可以用临时身份和独立的管理端口。

```sh
export LOCALL_DATA_DIR="$(mktemp -d)"
export LOCALL_DEV_LISTEN=127.0.0.1:14141
bun run dev
```

在 Windows PowerShell 中将 `$env:LOCALL_DATA_DIR` 设为独立目录，`$env:LOCALL_DEV_LISTEN` 设为 `'127.0.0.1:14141'`，再运行 `bun run dev`。

[开发脚本](../scripts/dev.ts)按锁文件安装依赖，启动 Rust 后端，等待管理接口就绪后启动带本机会话的 Vite。打开终端显示的 Vite 地址。Vite 从 5173 开始尝试，端口被占用时依次尝试后续端口。`bun run dev` 运行期间，回环地址上的管理页也会跳转到本次 Vite 服务，API 仍由后端处理。安装版保存的管理页目录保持不变。按 Ctrl+C 同时停止两个进程。另一个终端指定相同的 `LOCALL_DATA_DIR` 后，可运行 `bun run locall status` 等 [CLI 命令](cli.zh-CN.md)。

没有指定目录时，开发版和安装版**共用同一个节点**，包括身份、数据库和设置。同一目录只能由一个进程使用，打开时可能执行数据库迁移。测试数据放在仓库以外。

| 平台 | 默认数据目录 |
| --- | --- |
| Linux | `$XDG_DATA_HOME/locall` 或 `~/.local/share/locall` |
| macOS | `~/Library/Application Support/fun.eztools.locall` |
| Windows | `%LOCALAPPDATA%\eztools\locall\data` |

`bun run locall print-data-dir` 显示实际目录。`identity.key` 是设备身份，`local-management.token` 只供本机客户端使用，随宿主进程重启轮换。`management.url` 只记录地址。

自动识别的管理页跟随当前安装位置。若 0.2.0 曾通过 `--web-dir` 自定义页面，升级时用 `locall run --web-dir <目录>` 再指定一次。独立配置文件中的 `web_dir` 仍然有效。

### 单独调试

- 用 `bun run dev web` 连接正在运行的节点。[Vite](../web/vite.config.ts) 默认把 `/api` 代理到 `http://127.0.0.1:13131`。设置 `LOCALL_API_URL` 可切换后端。将 `LOCALL_LOCAL_TOKEN_FILE` 指向本机令牌文件可自动登录。此时 Vite 只监听 `127.0.0.1`，后端使用回环 IP，Vite 在服务端换取一次性启动票。不要转发启用自动登录的开发服务器。
- 用 `bun run locall run --listen 127.0.0.1:14141` 单独启动节点。监听地址依次取显式命令行参数、`--config` 配置、已保存设置和默认值。
- 适配应用时可以从 [UDP 示例](udp-adapters.md)开始，构建和报文测试都无需先配对设备。

## 工程结构

| 目录 | 职责 |
| --- | --- |
| [core](../crates/core/src) | 节点状态和 SQLx 迁移、配对、授权、服务规则、适配和传输 |
| [manage](../crates/manage/src) | Axum 会话、HTTP API、OpenAPI、宿主设置、测速和诊断 |
| [daemon](../crates/daemon/src) | 桌面进程、CLI、托盘和本机启动器 |
| [windows-launcher](../crates/windows-launcher) | Windows 无窗口启动入口 |
| [移动桥接](../crates/mobile/src)和[原生宿主](../mobile) | UniFFI 生命周期、Android 前台服务、iOS 应用和分享扩展 |
| [web](../web/src) | 共用的 React 和 Mantine 管理页、TanStack Query 与类型化 HTTP 调用 |
| [scripts](../scripts) 和 [packaging](../packaging) | Bun 工具、安装包和系统集成 |

配对、授权、目标解析和接入检查统一由节点处理。管理页和 CLI 调用 `/api/v1`。原生操作由[能力接口](../web/src/capabilities.ts)和 [Capacitor](../web/src/native.ts) 接入。[工作区清单](../Cargo.toml)指定了支持 TCP 路径及数据报选路的 iroh 和 noq 修订版。复现传输问题时沿用锁文件。

表结构变化时新增[迁移文件](../crates/core/migrations)。现有迁移内容及其 LF 换行符会影响 SQLx 校验值。

## 验证变更

新检出仓库直接运行单项 Bun 命令前，先执行 `bun install --frozen-lockfile`。按改动范围选择检查。

| 命令 | 覆盖范围或产物 |
| --- | --- |
| `bun run check` | 工具和管理页类型检查、管理页与 Worker 测试、Rust 格式检查 |
| `bun test web/tests` | 只运行管理页测试 |
| `bun test scripts/dev.test.ts` | 开发环境启动和 Vite 端口选择 |
| `cargo test --locked -p locall-core --test transport udp` | UDP 传输场景 |
| `cargo test --locked --workspace` | Rust 工作区测试 |
| `bun run generate api` | [OpenAPI](../web/src/api/openapi.json) 和 [TypeScript 声明](../web/src/api/schema.d.ts) |
| `bun run generate bindings` | 从 Rust 移动桥接生成 Android 和 iOS 绑定 |
| `bun run build:web` | 在 `web/dist/` 生成管理页 |
| `bun run generate icons` | 从 [SVG 母版](../branding/README.md) 生成管理页、桌面和移动端图标 |
| `bun run generate notices` | 在 `packaging/third-party/` 生成桌面依赖许可清单 |
| `bun run generate version` | 按工作区版本更新 Cargo.lock、OpenAPI 和 iOS 工程 |

HTTP 接口变更时一并提交生成的 API 文件。UniFFI 接口变更时一并提交两端绑定。

### 测试入口

| 范围 | 可执行示例 |
| --- | --- |
| 身份、配对、规则变更和授权 | [领域测试](../crates/core/tests/domain.rs) |
| 双节点转发、UDP、撤权与测速 | [传输测试](../crates/core/tests/transport.rs) |
| 管理会话、设置和 API 响应 | [管理测试](../crates/manage/tests/management.rs) |
| 接入续办、网络编辑和移动端投递 | [分享](../web/tests/shareService.test.ts) · [设置](../web/tests/settings.test.ts) · [原生桥接](../web/tests/native.test.ts) |
| CLI 目标选择、接入重试和语言偏好 | [选择器](../crates/daemon/src/cli/selector.rs) · [入口](../crates/daemon/src/cli/entry.rs) · [语言测试](../crates/daemon/tests/language.rs) |

[多端口聚合测试](../crates/core/tests/transport.rs)先等端口对就绪，再用单条流收发 1 MiB。两步各限 8 秒。失败时按阶段查看选中链路、实际端口对、重试间隔和收发字节数。

### 界面语言

应用文案同步更新英文和简体中文。管理页使用 i18next，文案在 [web/src/locales](../web/src/locales)。CLI 和托盘用 rust-i18n 内嵌 [locales/cli](../locales/cli)。[适配开发工具](../scripts/adapter/locales)有独立文案。节点消息和内置通道名使用[共享翻译](../locales/messages)。用稳定的英文消息作为翻译键，动态细节放在 `: ` 后。保留错误码、用户命名和第三方适配包文案。

## 构建安装包

桌面工具只需安装一次。[发布工作流](../.github/workflows/release.yml)使用 cargo-dist 0.34.0 和 cargo-about 0.9.3，Linux 另用 cargo-deb 3.8.0。Windows 需要 Inno Setup 6，macOS 使用系统打包工具。

```sh
cargo install cargo-dist --version 0.34.0 --locked
cargo install cargo-about --version 0.9.3 --locked
```

构建 DEB 还需执行 `cargo install cargo-deb --version 3.8.0 --locked`。在目标操作系统上运行 `bun run package desktop`，默认使用 Rust 宿主目标。例如在 macOS 上运行 `bun run package desktop --target aarch64-apple-darwin` 选择 Apple 芯片版本。

| 命令 | 产物 |
| --- | --- |
| `bun run package desktop` | `artifacts/desktop/<target>/` 下的安装包、便携归档和归档校验值 |
| `bun run package android` | `artifacts/android/Locall-android-arm64-debug.apk` |
| `bun run package android --release` | `artifacts/android/Locall-android-arm64-unsigned.apk`，供签名 |
| `bun run package ios` | 在 macOS 上生成 `artifacts/ios/Locall-unsigned.xcarchive` |

`--reuse-web` 复用管理页产物，桌面端同时复用许可清单。桌面端 `--no-build` 只用已有构建重新封装安装包。交付时从 `artifacts/` 取文件。SDK 和签名见[移动端指南](../mobile/README.zh-CN.md)。

### 发布版本

在 [Cargo.toml](../Cargo.toml) 修改 `workspace.package.version`，运行 `bun run generate version`，提交生成的变更。Apple 应用和 Windows 文件属性使用数字版本，Android 的 `versionCode` 沿用工作流构建号。

覆盖升级时，用上一版安装包配对两台设备，共享网页并修改接收端口。保留一种可用的寻址方式，离线环境可用固定地址。退出节点，覆盖安装后用原数据目录启动，核对设备 ID、配对、授权和原网址。安装包版本应与 `locall --version`、`locall status` 和设置页一致。

按上一个公开版本整理中英文变更说明，放在 `docs/releases/<版本号>.md`，例如 [0.2.0](releases/0.2.0.md)。新建 Release 时直接使用该文件，缺省时由 GitHub 生成。

在 [Locall 发布仓库](https://github.com/shengyusi-SYS/locall)推送匹配的版本标签（如 `v0.2.0`）。GitHub Actions 核对版本后构建管理页和许可清单，随后并行打包各平台。带有预发布后缀的标签（如 `v0.2.0-rc.1`）生成预发布版本。推送分支不会发布。

桌面安装包、便携包、签名 APK 和 `SHA256SUMS` 一起上传到 [Releases](https://github.com/shengyusi-SYS/locall/releases)。官网使用稳定版附件的固定文件名。未签名的 iOS 归档在对应工作流的 `ios-unsigned` 中下载。

某个平台失败时，在原工作流选择 **Re-run failed jobs**，复用已成功的构建。所有平台成功后才发布。[发布脚本](../scripts/publish.ts)遇到同标签的 Release 时只补缺失包，已有包沿用 GitHub 记录的 SHA-256，清单有变化才更新。同标签的草稿补齐后发布。

## 从本仓库部署中继

使用独立模板时见 [Worker 部署与访问控制](../cloudflare/README.zh-CN.md)。从 Locall 根目录部署需安装 Node.js 26、npm 并登录 Wrangler。将 `DEVICE_A` 和 `DEVICE_B` 设为完整 NodeID。命令会替换该 Worker 的白名单。仅打包加 `--dry-run`，本地运行加 `--local --port 8787`。

```sh
bun run cloudflare --name my-locall-relay --allow "$DEVICE_A" --allow "$DEVICE_B"
```

Wrangler 返回 `workers.dev` 地址时，脚本会输出混合模式的网络配置。按[命令行指南](cli.zh-CN.md#发现与中继)在两端应用。
