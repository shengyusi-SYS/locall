# 安全复测

[安全与隐私](../SECURITY.zh-CN.md) · [Security and privacy](../SECURITY.md) · [构建环境](development.md)

以下是维护者对 [0.2.1](https://github.com/shengyusi-SYS/locall/releases/tag/v0.2.1) 的发布前自查。复测请使用独立的测试节点和浏览器配置，记录两端版本、平台、安装包摘要和实际结果。发现问题请[私密报告](https://github.com/shengyusi-SYS/locall/security/advisories/new)。

| 对象 | 已核对的结果 |
| --- | --- |
| Linux x64 · WSL | 从 [0.2.0 正式 DEB](https://github.com/shengyusi-SYS/locall/releases/tag/v0.2.0) 逐端升级到本地构建的 0.2.1 候选包。三个节点身份保留，原有授权、入口端口和实际收发正常。下文七项分享检查通过。 |
| Chromium 149 | 旧的本机和密码登录都失效。重开、刷新、跨标签退出和改密正常。另一端口收到 Cookie 时没有收到管理页的第二份凭据。 |
| Android 17 · arm64 | 真机覆盖安装 Release 构建，沿用开发签名。转发恢复，系统分享只把链接填入 WebView，忽略后返回应用未重放，抽查应用日志未见测试标记。正式 APK 的签名和安装用例分开核对。 |

## 管理页升级与退出

1. 在 0.2.0 测试节点设置管理密码。用独立浏览器配置运行 `locall open`，另用一个配置通过管理密码登录。保持测试节点的数据目录和管理地址不变，停止旧版，启动新版。
2. 刷新两个页面，应都需要重新登录。再次运行 `locall open`，刷新页面，再用同一浏览器配置打开相同管理地址。两页都应可用。
3. 在另一端口运行下文的临时网页。用同一浏览器访问 `http://127.0.0.1:18080/api/v1/sample`。在开发者工具中检查请求头。路径匹配时可能带有 Cookie，但不得带 `X-Locall-Session`。该路径返回 404 也可检查请求。只记录字段是否存在。
4. 用密码登录后打开第二个标签页。在一个标签页退出，另一个也应回到登录页。此次还延迟了另一个标签页的改名响应，退出后再返回响应，页面仍保持退出。
5. 重新登录，在测试节点运行 `locall password` 更改密码。刷新后旧登录应失效，本机仍可通过 `locall open` 重新打开。

## Android 系统分享

用测试设备打开 Locall，确保没有待处理的真实邀请。从文本应用分享 `before locall://invite/v2/sample after` 到 Locall。检查「接收邀请」输入框内只有中间的示例链接。返回并忽略这条邀请，再次打开应用，应不再显示。示例只供检查接收，无需提交配对。

用 Android SDK 的 `apksigner verify --print-certs Locall-android-arm64.apk` 分别查看两版正式 APK。核对签名有效、证书摘要相同。用 `aapt dump badging` 核对包名 `fun.eztools.locall`、递增的版本号和非调试构建。

## 0.2.1 源码回归

在对应版本检出目录运行。测试需要允许回环监听。

```sh
cargo test --locked -p locall-core -p locall-manage -p locall-mobile -p locall-daemon \
  --lib --bin locall --test domain --test management --test transport -- --test-threads=3 \
  launch_ticket_is_single_use persistent_sessions local_host_authenticates local_management_survives \
  share_link_ explicit_web_url existing_port_rules web_dir_tests database_files_stay_private \
  custom_relays_must legacy_relay_blocks script_approval_requires paired_nodes_forward_and_revoke \
  scripted_udp_confirms_the_exact_revision application_group_routes_two_udp_sources \
  services_keep_independent_connections revoke_ csrf_json lan_management_requires \
  identity_survives first_packet_runs diagnostics_preview service_switches_release_ports
bun run check
```

WSL 上通过 25 项 Rust 定向用例、94 项 Bun 用例和类型检查。签名版 macOS 启动器图标检查仅在 macOS 运行。

- [管理接口](../crates/manage/tests/management.rs)覆盖一次性启动票并发兑换、两份凭据不匹配、退出和改密。另检查[数据库权限](../crates/core/src/store.rs)及[中继地址设置](../crates/core/src/node/settings.rs)。
- [传输](../crates/core/tests/transport.rs)覆盖并发领取、独立授权、复用 TCP 通道时的服务隔离、UDP 撤权和脚本换版。
- [移动收件箱](../web/tests/nativeInvitations.test.ts)覆盖原文清理、重载和过期。[CLI 脚本批准](../crates/daemon/src/cli/adapters.rs)核对提供方、包和脚本与审阅时一致。

## 用发布包验证分享

分别从两个版本的 Releases 下载软件和对应的 `SHA256SUMS`，分目录保存。Linux x64 可在下载目录运行以下命令，预期输出 `Locall-linux-x64.deb: OK`。

```sh
grep '  Locall-linux-x64.deb$' SHA256SUMS | sha256sum -c -
```

在提供设备上开一个只有测试文件的临时网页。下列命令适用于 Linux 和 macOS，结束时按 Ctrl+C。

```sh
site=$(mktemp -d)
printf 'Locall check\n' > "$site/check.txt"
python3 -m http.server 18080 --bind 127.0.0.1 --directory "$site"
```

在提供方创建服务 A，地址填 `http://127.0.0.1:18080/check.txt?view=example#demo`。另建服务 B，填一个空闲端口，仅用来核对列表。先用两台测试设备完成配对，第三台设备用于访客领取。

第 2 步接入后，在使用方用下面的命令读取文件。如果入口端口有变化，把命令中的 `18080` 换成实际端口。

```sh
curl --noproxy '*' --max-time 5 -fsS http://127.0.0.1:18080/check.txt
```

| 步骤 | 预期结果 |
| --- | --- |
| 1. 配对后刷新共享目录 | 还看不到 A 或 B。 |
| 2. 只共享 A，使用方接入后运行 curl | 列表只有 A，输出 `Locall check`。 |
| 3. 停止向该设备共享 A，保留原网页服务 | 使用方刷新后列表为空，原入口无法再读取文件。提供设备仍能直接读取。 |
| 4. 为 A 生成两个名额的链接，访客先预览 | 提供方的领取记录为空。用 `locall --json share accept - --preview` 从标准输入读取链接，0.2.1 提供方只返回网页来源，0.2.0 提供方会返回完整示例网址。 |
| 5. 访客领取后点「停止领取」 | 另一台设备仍有名额也无法领取，返回 `SHARE_CLOSED`。已领取者可以继续访问和重新连接。 |
| 6. 收回访客访问权 | 旧入口无法重连，访客用同一链接再次领取返回 `SHARE_REVOKED`。 |
| 7. 生成新链接，两个接收设备都领取后点「结束分享」 | 两台设备的入口都停止提供该服务。 |

复测后结束测试分享，移除测试服务。不要公开真实邀请、完整 JSON 或终端截图。

**跨版本复测**在第 2 步只升级提供方。使用方仍能通过原端口访问，未获授权的 0.2.0 访客预览新链接时看不到路径、查询和片段。已有独立授权的使用方仍能看到完整网址。再升级使用方和访客，核对第 3 至 7 步。访客领取后，刷新共享目录应能看到完整网址。

本次用同机三个临时节点、两个回环 TCP 回声服务，关闭公共基础设施、局域网发现与地址探测。撤权和结束分享时还保持了活动 TCP 连接，确认原连接断开、原端口释放。上面的网页和 curl 便于手工核对新连接。

## 0.2.0 历史结果

以下记录对应 [04677ef 源码](https://github.com/shengyusi-SYS/locall/tree/04677ef9930903ba340d26f67cb18a433e999aa0)和同版发行包。旧版第 4 步能看到完整网址，在 0.2.1 中应判为失败。

**0.2.0 到期复测**可创建一小时的临时分享，保持活动连接，观察到期后已有连接和新请求。此次先核对一小时选项写入的时长为 3,600,000 毫秒，再用剩余 12 秒的临时测试数据重启提供方。截止前能够收发数据，到期后连接关闭、入口释放，提供方显示授权失效。未进行完整一小时等待或存储故障测试。

**0.2.0 管理会话**另用一次性节点验证。一个客户端完成本机登录后，另一个终端通过 `locall password` 更改该测试节点的密码。原客户端查询会话时显示未登录，本机宿主仍可以重新登录。浏览器隔离规则另用离线 Chromium 和合成标记检查，没有读取实际用户的 Cookie。

### 复核 0.2.0 源码基线

在单独的检出目录运行，避免影响正在使用的节点。先按[开发指南](development.md#从源码运行)准备本机工具链。

```sh
git clone --depth 1 --branch v0.2.0 https://github.com/shengyusi-SYS/locall.git locall-check
cd locall-check
bun install --frozen-lockfile
bun test web/tests/shareService.test.ts web/tests/native.test.ts web/tests/settings.test.ts \
  web/tests/cloudflare.test.ts cloudflare/worker.test.mjs
cargo test --locked -p locall-core -p locall-manage -p locall-mobile \
  --lib --test domain --test management --test transport -- --test-threads=3 \
  invitation_has late_pairing revoke_ share_link paired_nodes application_group scripted_udp \
  identity_survives persistent_sessions csrf_json link_monitor_requires diagnostics_preview \
  local_host_authenticates local_management_survives first_packet_runs service_switches \
  transport::infrastructure::tests:: normalizes_probe_servers
```

| 检查范围 | v0.2.0 结果 |
| --- | --- |
| [配对、身份和授权](../crates/core/tests/domain.rs)、[传输和访问撤回](../crates/core/tests/transport.rs) | 10 项通过，包括并发领取、待处理接入、TCP 断开、UDP 会话撤回和脚本换版。 |
| [管理接口](../crates/manage/tests/management.rs)、[移动宿主](../crates/mobile/src/lib.rs) | 6 项通过，覆盖登录、改密、来源与请求头、诊断导出和宿主重启。移动宿主运行在 Linux 上。 |
| [脚本运行限制](../crates/core/src/adapter/script.rs)、[基础设施](../crates/core/src/transport/infrastructure.rs)与[地址探测](../crates/core/src/transport/probes.rs) | 7 项通过，覆盖脚本预算、私有中继过滤、模式切换和探测配置。 |
| [管理页及移动桥接](../web/tests)、[Worker](../cloudflare/worker.test.mjs) | 42 项通过，包含共享对象变化、邀请处理、设置和发现记录校验。 |

## 核对依赖和发布流程

从干净源码目录运行。公告库持续更新，复测时请记录工具版本与日期。将命中的包与实际构建目标、功能开关、输入来源逐项比对。开发工具、锁文件可选依赖和已打包的运行时组件应分开判断。

```sh
cargo audit --no-yanked
cargo tree --locked -p locall-daemon --target x86_64-unknown-linux-gnu -e normal,build
bun audit
(cd cloudflare && npm audit --package-lock-only --ignore-scripts)
osv-scanner scan source --no-resolve -L Cargo.lock -L bun.lock -L cloudflare/package-lock.json
gitleaks dir . --redact=100
zizmor --offline .github/workflows
```

0.2.0 自查使用 [RustSec](https://rustsec.org/)、[OSV-Scanner](https://google.github.io/osv-scanner/)、[Gitleaks](https://github.com/gitleaks/gitleaks)、[OpenGrep](https://github.com/opengrep/opengrep) 和 [zizmor](https://docs.zizmor.sh/) 等工具。扫描发现依赖公告和工作流加固项。Gitleaks 在公开源码快照中未检出密钥。

本页记录的 0.2.1 回归未覆盖 iOS 真机、所有网络环境、存储故障或独立渗透测试。
