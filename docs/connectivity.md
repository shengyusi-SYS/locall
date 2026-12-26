# 网络连接规格

[Locall](../README.zh-CN.md) · [使用指南](guide.zh-CN.md) · [命令行](cli.zh-CN.md) · [服务行为](spec.md)

## 连接与路径

每个转发运行实例使用一个 iroh 端点。设备控制和各项服务分别建立 QUIC 连接。服务连接由两端设备、方向和服务 ID 确定。同一服务的目标、入口和测速共用该连接。修改链路模式或聚合上限会重连对应服务，保留授权。

```mermaid
flowchart LR
  subgraph N["一个 iroh 端点"]
    C["设备控制连接"]
    A["网页服务连接"]
    B["文件服务连接"]
  end
  C --> R["中继"]
  A --> U["UDP 直连"]
  B --> T["TCP 直连"]
  R --> P["对端"]
  U --> P
  T --> P
```

图中是一种可能的组合。控制连接也可以直连，多条 QUIC 连接也能共用一条 TCP 通道。仅凭设备在线无法判断某项服务正在走哪条路径，或目标应用能否接入。

应用协议决定入口接受哪类数据。提供方选择的**链路模式**决定两台设备之间可以走哪些路径。UDP 应用可以走 TCP 链路，TCP 应用也可以走 UDP 链路。

**直连**表示这条路径未使用 iroh 中继。操作系统仍可能将流量送入 VPN。

| 提供方设置 | 可用服务路径 |
| --- | --- |
| 自动 | UDP 直连、TCP 直连、iroh 中继 |
| UDP | 仅 UDP 直连 |
| TCP | 仅 TCP 直连 |
| 中继 | 仅 iroh 中继 |

模式约束服务载荷和测速，QUIC 确认包遵循传输层策略。[流](../crates/core/src/transport/services/links.rs)和[数据报](../crates/core/src/transport/services/datagrams.rs)分别应用路径选择。底层 TCP 通道失效时，使用它的多项服务可能同时中断。

### 识别中断

设备的控制请求超时或暂时不可达，控制连接仍在时记为 `degraded`。已有的服务会话继续保留对应入口和应用适配组，其他服务仍以目录为准。提供方明确停止服务或撤销共享时照常生效。

[时间线](../crates/core/src/transport/links.rs)按控制连接或服务连接保留近 15 分钟的采样。每条记录的 `path_id` 对应当前选中路径，`ended` 说明前一条路径或连接为何结束。两者可同时出现，例如旧路径超时、同一服务已回退到中继。未选中的备用路径关闭不会记为业务中断。闲置释放后下次访问会重新连接。

[当前 iroh fork](https://github.com/shengyusi-SYS/iroh/commit/b69db9980429b984de084f05939da18210121bea) 透传路径退出原因。最后一条 UDP 直连意外关闭且尚有可用路径时，复用设备级打洞调度提前尝试恢复。要区分业务停止收包、路径超时、重打洞和恢复直连，可对照接收速率与 `RUST_LOG=locall=info,iroh::_events::path=debug,iroh::_events::qnt=debug` 的事件时间。

## 设备发现

[建连](../crates/core/src/transport/discovery.rs)在同一期限内使用多个来源的候选地址。新发现可以唤醒等待中的请求，设备是否在线取决于已认证连接。

| 来源 | 有效范围 |
| --- | --- |
| 局域网 | 允许的网卡上仍有效的记录，换网时刷新。 |
| [分享链接与配对邀请](spec.md#链接寻址) | 按提供方的 NodeID 寻址。分享链接用于预览和领取，配对邀请用于建立核验会话。 |
| [历史地址](../crates/core/src/node/history.rs) | 按地址族保留最近一次已认证的 UDP 直连地址，另存对端提供的中继提示。拨号时按当前中继清单筛选。 |
| [固定地址](../crates/core/src/node/addresses.rs) | 按 NodeID 保存在本机。每次拨号重新解析域名，TCP 和 UDP 共用本次结果。修改后唤醒等待中的请求，保留健康连接。 |
| 远程发现 | DNS 和 Pkarr 按[当前基础设施](#基础设施)查询。发布检查单独核对远程来源。 |

解除配对时清除保存的地址。[固定地址](cli.zh-CN.md#本机网络与固定地址)只补充设备候选，[服务选路](#服务选路)仍按服务限制和偏好执行。

### 固定直连端口

默认由系统分配 UDP 端口，关闭独立 TCP 监听。开启后两者共用 `direct_port`，建议值为 `13132`。按地址配对和补充已配对设备地址都接受 IP 或域名，省略端口时使用 `13132`。外部端口不同时填写实际映射，例如 `nas.example.org:4600` 或 `[2001:db8::20]:4600`。

### 附近设备

转发运行时，局域网发现默认持续公告和浏览 `_locall._udp.local.`。每张网卡只公告稳定的 NodeID、本链路地址、UDP 端口和配对窗口状态。设备名和凭据通过已认证连接交换。在「设置 → 网络」关闭「局域网发现」后停止收发并清空附近候选。已有配对和[应用发现](udp-adapters.md)保持不变。

[设备发现](../crates/core/src/transport/discovery.rs)向附近列表和 iroh `AddressLookup` 提供同一份记录，使用 `mdns-sd` 或 Apple Bonjour 按网卡公告。同一设备的地址按 NodeID 合并，记录失效时仅撤销其提供的候选。IPv6 链路本地地址使用接收端的接口编号，无法唯一确定时跳过该地址。

[配对窗口](../crates/core/src/transport/pairing.rs)有效期十分钟。列表只显示已开窗且尚未配对的设备。点选配对需要可用的同网直连路径。`RequestInvite` 返回与请求方绑定的一次性邀请。双方同时点选时，由 NodeID 较小的一方发起。领取后关闭窗口，两端进入同一核验会话。主动关闭窗口仍可继续已领取的核验。

同网分享链接和同网配对邀请按允许的网卡和地址族各附一个候选地址及实际 UDP 端口，省略中继和公网映射，无需等待远程发布。

### 基础设施

- [基础设施](../crates/core/src/transport/infrastructure.rs)默认使用 iroh 公共服务。混合模式合并公共和指定的中继，并向公共和指定的发现服务发布设备 ID 及中继地址。私有模式只启用指定服务，也会过滤邀请和发现记录中的其他中继。中继拒绝身份或协议且有其他选择时，本次运行会将它移出候选列表。
- [地址探测](../crates/core/src/transport/probes.rs)与转发分开启动。自动模式优先使用中继 QAD，跳过 `*.workers.dev`。仅混合模式在启动三秒后按地址族用 Cloudflare STUN 补充缺失的映射。自定义服务器替代内置探测，关闭探测同时停用 QAD 和 STUN。独立探测共用直连 UDP 端口，网络变化时撤回旧映射并重新探测。HTTP(S) 代理仅用于 Pkarr 及中继相关请求。

### 中继路径

两端通过 [WebSocket](https://www.iroh.computer/blog/iroh-0-91-0-the-last-relay-break) 连接中继，转发端到端的 QUIC 包。HTTPS 中继使用 WSS，通常走 TCP 443。[自建 Worker](../cloudflare/README.zh-CN.md) 也能承载这条路径。UDP 地址探测与中继传输相互独立。

本机登录中继后的 Ping/Pong 只测到该站点。服务选路比较经中继往返对端的延迟。试连时先复用该服务可用的中继路径。需要新建或恢复路径时，[中继选择](../crates/core/src/transport/services/links/relay.rs)从对端已知的站点中筛出本机策略允许且未判定断开的地址，优先尝试待恢复的固定站点。

任一端均可请求试连。由 QUIC 客户端调用 [`open_relay_path`](https://github.com/shengyusi-SYS/iroh/blob/00efbe1c449dd20cdadf2b46a70166670f24dd66/iroh/src/endpoint/connection.rs#L1237-L1249) 验证备选，两端按同一路径 ID 探测。此操作不更改设备的主中继。

## TCP 直连

### 独立 TCP 建连

能通过 TCP 连接固定直连端口的设备可以获得本机 NodeID。[拨号端](../crates/core/src/transport/tcp/bootstrap.rs)据此寻址，通过 TCP 路径上的 iroh 连接核验身份。已配对设备必须匹配原 NodeID。地址指向其他设备时保留已有授权和其他候选。

新设备[按地址配对](cli.zh-CN.md#按地址配对)需要监听方开放配对窗口，首次建连无需历史记录、设备发现或中继。双方确认后，拨号端保存输入的域名或 IP。已配对设备再次按地址连接时沿用已有配对和授权。监听端漏收最后一次确认时，可在下次收到对端的已认证连接时完成同步。

### 协商 TCP

每对设备最多共用一条[主 TCP 通道](../crates/core/src/transport/tcp.rs)，按帧传输 QUIC 包。试连指定 IPv4 或 IPv6 时，两端使用相同限制。若现有通道使用另一地址族，本次跳过拨号，继续保留原通道。

1. 双方可先拨各自保存的[固定地址](../crates/core/src/transport/tcp/fixed.rs)。域名解析后按请求的地址族筛选。没有可达监听时，NodeID 较小的一端通过已认证的设备控制连接[发起协商](../crates/core/src/transport/tcp/negotiation.rs)，即使控制流量走中继也可进行。
2. [候选收集](../crates/core/src/transport/tcp/candidates.rs)先看与该设备之间的活跃服务连接，再看控制连接。每项服务先看当前使用的 UDP 直连路径，也采纳已验证且可选的 UDP 备选，排除聚合附加端口。线索包括本机 IP、地址族和对端 IP。端口取自 TCP 声明或映射，UDP 可达不能证明 TCP 入站可达。
3. 每端自动绑定最多八个本地套接字，从同一地址和端口[监听和外拨](../crates/core/src/transport/tcp/punch.rs)。发起端发送同步消息后等信令路径的半个往返时间，另一端收到消息即开始。双方确认同一条 TCP 流后接入原 iroh 端点。每项服务单独验证这条路径。试连时等两端均就绪后再测延迟。

主通道的候选交换、同步、建连和就绪确认分别最多等待 10、5、10 和 5 秒。网关映射计入候选交换，拨号仍有完整的建连时间。附加 TCP 端口每轮协商共用 10 秒。

### 查看 TCP 尝试

用 `GET /api/v1/links/history` 指定 `peer_id` 查看控制连接，同时传入 `service_id` 和 `direction` 可查看服务连接。`tcp_carrier` 表示设备通道当前状态，`tcp_attempt` 给出最近一次[尝试](../crates/core/src/transport/tcp/attempt.rs)的时间、来源、阶段、错误及已知的地址族和出口。失败记录最多显示 15 分钟。没有记录时无法判断此前是否尝试过。

| `stage` | 含义 | 对应错误码 |
| --- | --- | --- |
| `skipped` | 已有通道的地址族与请求不符 | `TCP_FAMILY_BUSY` |
| `resolve` | 解析或筛选候选地址 | `TCP_NO_ADDRESS` |
| `bind` | 绑定本机套接字 | `TCP_BIND_FAILED` |
| `dial` / `accept` | 外拨或接受连接 | `TCP_DIAL_FAILED` / `TCP_ACCEPT_FAILED` |
| `handshake` / `connected` | 正在协商，或套接字已接通但通道尚未就绪 | `TCP_SIGNAL_TIMEOUT` / `TCP_HANDSHAKE_FAILED` |
| `ready` | 设备通道就绪 | — |
| `validate` / `validated` | 此服务路径验证失败或已通过 | 失败时为 `TCP_VALIDATION_FAILED` |

`timings` 只显示本端实测的候选交换（`exchange_ms`）、同步等待（`sync_ms`）、套接字建连（`connect_ms`）和服务路径验证（`validate_ms`）。`families` 记录实际参加建连的 IPv4 和 IPv6 结果。一方胜出时，仍在等待的另一方显示为「未采用」。

跳过拨号或验证失败只影响该服务的记录，共用通道仍可显示 `ready`。要确认实际承载业务的路径，查看服务的 `open_paths` 中 `selected` 为真的一项。

## 服务选路

双方均可在活跃服务连接上[探测和选择路径](../crates/core/src/transport/services/routing.rs)。提供方按顺序处理变更，两端按同一 QUIC 路径 ID 确认选择。切换影响这对设备上该服务双向的流和数据报。控制连接与其他服务各自选路。

先按提供方的链路模式筛选，再依次应用**临时选择、固定路径、选路偏好**。只有自动模式允许更改偏好。提供方将固定目标和偏好保存在对应授权中。[首次授权和重新授权](../crates/core/src/node/grants.rs)默认使用 `latency`。重复共享保留已有偏好和固定路径，包括原有的 `direct`。

| 偏好 | 选路规则 |
| --- | --- |
| `direct` | 优先 UDP 直连。直连之间可按延迟和交付情况切换，两种直连均不可用时走中继。 |
| `tcp` | 即使 UDP 已通也主动准备 TCP 直连。依次选 TCP 直连、WebSocket 中继、UDP 直连。提供方的「仅 TCP」只允许第一种。 |
| `relay` | 优先中继。中继不可用时按 `direct` 回退，恢复后切回。 |
| `latency`（默认） | 在直连和中继间比较延迟，持续受阻时按实际传输情况试用其他路径。 |
| `bandwidth` | 持续传输时按[双端接收量](#业务流量试用)比较不同传输方式，包括中继。 |

首次选路使用已验证且符合限制的路径。无测量结果时，[同一优先级内](../crates/core/src/transport/services/policy.rs)依次考虑 UDP 直连、TCP 直连和中继。同级按延迟改选时，往返时间需至少降低 10% 且不少于 1 毫秒。更高优先级的路径恢复时可直接切回。

### 探测与切换

从 `GET /api/v1/links/paths` 获取服务连接的 `routing.session` 和可选路径，再向 `POST /api/v1/links/paths/{session}` 提交操作。路径 ID 仅在当前连接内有效。命令行示例见[选择服务路径](cli.zh-CN.md#选择服务路径)。

提供方在每条服务连接上串行[提交双端选择](../crates/core/src/transport/services/routing/commit.rs)。对端明确拒绝时沿用原路。回执丢失、本端应用或保存失败时，先在原连接上恢复上次确认的选择。按同一发起方的 QUIC 双向流编号拒绝迟到的旧操作。只有恢复也无法确认时才关闭这条服务连接，后续访问按已保存的配置重连。其他服务和本机入口保留，已有应用会话可能需要重新连接。

- **探测**沿指定路径往返 5 次，取中位数。**试连**先复用或验证路径，再探测。可选 TCP、UDP 或中继。UDP 需指定 IPv4 或 IPv6，TCP 也可自动选择地址族。使用 UDP 直连时还可试连客户端新源端口。连续试连保留仍可用的原路径，无需访问目标应用。
- **临时切换与固定**都先探测目标。临时选择随路径或连接关闭而失效。固定路径先匹配当前 ID，原 ID 消失后按 UDP 地址族、TCP 直连方式或中继主机和端口匹配。新试连的 UDP 端口按同一地址族参与匹配，聚合成员不单独参与。固定目标失效时按偏好回退，恢复后切回。
- **重新选优**和更改偏好都保留手动选择。重新选优时，带宽优先等待持续业务，其他偏好按优先级和探测中位数比较。
- **按偏好选择**清除临时和固定选择，保留偏好。提供方更改链路模式会清除固定设置，撤销授权或替换共享目标会同时重置偏好。

## 服务自适应选路

自动模式下，生效中的临时选择和固定路径优先。其余情况由提供方协调[自动复核](../crates/core/src/transport/services/adaptive.rs)，使用方可以报告自己观察到的退化。主路径失效直接恢复，无需等复核。复核前按偏好准备缺少的 TCP 路径，延迟和带宽优先也可准备中继。已走中继时可复用其他中继路径，或从对端已知且允许的站点中补开一条。没有可用备选时保持原路。

### 延迟与丢包复核

- 双端约每 5 秒采样。有业务时，发送至少 100 包且丢包率达到 3%，或 RTT 比最近 3–6 个健康样本的中位数同时增加至少 50% 和 20 毫秒，记为一次恶化。
- `direct` 和 `relay` 使用 UDP 直连时、`latency` 使用任一路径时，连续两次恶化可触发探测。中继路径上除带宽优先外也可触发。当前中继的往返探测超时仍允许比较已验证的备选，同一备选连续两次胜出才切换。因质量切到 TCP 后，有业务且 UDP 可用时每隔至少 30 秒复评。
- `latency` 也会比较已有路径的平滑 RTT。同一备选连续两个活跃窗口达到延迟优势才改选。刚试连的备选留给用户选择。空闲、采样中断和主动测速打断连续判断，主路径或出口变化后重建基线。

### 业务流量试用

[业务试用](../crates/core/src/transport/services/adaptive/bandwidth.rs)只借用应用流量。双方交换各自实际接收的字节数、发送等待情况及采样条件。

- `latency` 和 `direct` 在连续两个窗口出现[发送阻塞](../crates/core/src/transport/services/demand.rs)后复核。延迟优先允许比较直连和中继。其他偏好在同一优先级中试用，当前走中继时均可比较其他站点。即使接收量为零、延迟正常也能触发。仅有低速读数时维持原路。
- `bandwidth` 还会在连续两个活跃窗口收发速率的较大值达到 32 KiB/s 时复核。任一端本地应用接收受阻，或最近 5 秒有交互、媒体通道活动时，跳过吞吐试用。
- 按偏好和探测延迟选一条不同传输方式的备选。先在原路采样 4 秒，优先观察受阻方向，否则取流量较大的方向。试切后留 1 秒让聚合端口加入，再采样两次，每次 2 秒。原方向持续传输、两次都更快且平均提速至少 20% 才保留备选，否则恢复原路。
- 采样期间任一端的聚合成员变动、换网或主动测速都会使样本失效，即使采样结束时路数相同。用户更改选择后放弃旧结果。传输稳定时保持已比较的路径，新传输或持续降速超过 30% 可再复评，间隔至少 30 秒。手动重新选优可跳过冷却。

## 多端口聚合

提供方按服务设置 `parallel`，可选 1（默认）、2 或 4。双方在服务握手时确认上限，双向生效。每条服务连接仅聚合当前直连方式下已验证的端口对。中继保持单路。单独修改上限保留固定路径、选路偏好和传输调优。

| 流量 | 使用的路径 |
| --- | --- |
| 转发的 TCP、普通优先级的可靠 UDP 通道、主动测速 | 当前直连主路径和已验证的附加端口 |
| 交互或媒体类 UDP 通道、实时数据报 | 主路径 |
| 中继流量 | 一条中继路径 |

临时选择和固定设置决定主路径，附加端口跟随主路径的传输方式和出口。切换 UDP 与 TCP 时重新组建端口组。

1. 绑定服务时，提供方返回链路模式和端口上限。[QUIC 客户端](../crates/core/src/transport/services/parallel.rs)沿用主路径的本机网络，按需建立附加连接。首笔业务可以直接用主路径传输。
2. 自动补路和手动试连共用 UDP 新端口探测。新源端口连接对方原有监听端口，同时通过 iroh 的 `punch_udp_from` 请求对端探测。对端不支持协调探测时仍可直接验证。[TCP](../crates/core/src/transport/tcp/negotiation.rs) 复用固定监听地址，或为每个新端口单独协调同时打开。
3. 每条服务连接逐个补充端口。QUIC 验证通过且双方确认[路径 ID 与主路径的关联](../crates/core/src/transport/services/links/ports.rs)后，[noq 调度器](https://github.com/shengyusi-SYS/noq/commit/f93c8809551ee7f965ed92b38815a31d1e92ef3d)可以把同一条流分配到这些路径。QUIC 负责排序和重传，各路径独立控制拥塞。[Brutal](../crates/core/src/transport/tuning.rs) 将每个方向的目标速率分配到活跃端口。
4. 聚合中的路径一秒未发包时，[QUIC](https://github.com/shengyusi-SYS/noq/commit/e4e0f94f21ee5e6c32f8021a852ad65b19520255) 会在这条路径上发保活包。确认包可能从其他路径返回，因此收包不会推迟保活。路径空闲超时为 4 秒，响应较慢时可延长。
5. 补充失败时，已有端口继续传输。同一主路径和出口下的缺口共用一次退避，发起端通过 `routing.port_retry_in_ms` 显示下次重试时间。主路径或出口变化后按新路径重新判断。

## 本机网络出口

| 模式 | 行为 |
| --- | --- |
| `system` | 默认跟随系统路由，包括当前 VPN。 |
| `prefer_physical` | 按地址族优先选择物理网络。缺少可用网络或套接字无法绑定时跟随系统路由。对端可能看到物理网络的公网地址，也可能使用蜂窝流量。 |
| `interface` | 仅使用指定网卡支持的地址族，可选 VPN 网卡。网卡消失时保留管理页。网卡恢复后自动恢复转发，手动停止的除外。 |

[网卡清单](../crates/core/src/network/interfaces.rs)来自被管理节点。设置、局域网发现、TCP 候选和诊断使用同一份快照。使用 `system` 或 `prefer_physical` 时，协商打洞优先采用明确设置的 `tcp.bind`。在 `interface` 模式下，绑定地址必须属于选定网卡。

### 作用范围

| 宿主 | 跟随系统之外的可选模式 | 可约束的通信 |
| --- | --- | --- |
| Linux、macOS | `prefer_physical`、`interface` | `udp`、`tcp`、`lan`、`infrastructure` |
| iOS | `prefer_physical` | `udp`、`tcp`、`lan`、`infrastructure` |
| Windows、Android | `prefer_physical` | `udp`、`tcp`、`lan`。部分基础设施请求仍由系统选路。 |

- [UDP 绑定](../crates/core/src/network/bind.rs)覆盖 iroh 初次绑定、重绑、共用套接字的地址探测和路径验证。[TCP](../crates/core/src/transport/tcp)覆盖监听、独立拨号和同时打开。自动 TCP 端口映射要求系统网关和出口匹配，指定网卡时停用。
- [局域网发现](../crates/core/src/transport/discovery.rs)在允许的网卡上公告和查询。Android 通过[网络回调](../mobile/android/app/src/main/java/fun/eztools/locall/NodeNetworks.kt)提供网络句柄和 DNS，在 Wi-Fi 发现期间持有组播锁。Apple 宿主使用 Bonjour。
- 基础设施包括中继与代理连接、远程发现、独立探测及 [DNS](../crates/core/src/network/dns.rs)，包括固定地址的域名解析。指定网卡时需要能通过该网卡访问的 DNS 服务器。本机 DNS 代理无法保证上游出口。
- 管理连接、本机应用访问、转发入口监听和[适配器 DNS-SD](udp-adapters.md)维持各自的作用范围。

系统限制仍然生效。Android 的 VPN 策略可能限制底层网络的使用。WSL 只能看到 Linux 网络，无法判断流量离开 WSL 后 Windows 如何选路。使用代理时，Locall 报告本机到代理的出口。

### 配置与实际状态

`GET /api/v1/settings/interfaces` 返回宿主的 `supported_modes`、`scope` 和 `interfaces`。用清单中的 `id` 填写 `interface_id`。`PATCH /api/v1/settings` 整体替换提交的 `egress` 对象，省略时保留已保存的选择。`tcp` 只更新提交的字段。将 `bind` 设为 `null` 会同时清空打洞的本地地址和对外地址，只清空对外地址时将 `candidate` 设为 `null`。

| 字段 | 含义 |
| --- | --- |
| `egress` | 已保存的偏好。 |
| `active_egress` | 当前转发使用的策略。有待应用的出口变更时，`network_pending` 包含 `egress`。 |
| `local_egress` | 根据实际套接字或路由判断的出口，包含 `kind`、`interface_id`、`name`、`on_lan` 和可选的 `fallback_reason`。无法确定时类型为 `unknown`。 |

仅当直连两端地址属于实际出口网卡的同一子网时才标注局域网。仅凭发现记录无法判定。网卡切换会重置速率采样，结束使用旧出口的测速。导出诊断时省略网卡详情及固定地址。

不支持的模式或冲突的绑定地址返回 `INVALID_ARGUMENT`。指定网卡不可用时返回 `EGRESS_UNAVAILABLE`，可重新连接网卡或改用其他网络。临时回退不改变保存的偏好。

## 控制与保活

- 设备 ALPN `locall/8` 处理配对、分享链接预览与领取、名称、目录同步、按需获取使用方脚本和 TCP 协商。服务 ALPN `locall/service/2` 负责绑定服务、协商链路设置以及打开目标流或 UDP 会话。
- [控制帧](../crates/core/src/protocol.rs)使用四字节大端长度，单帧最多 16 KiB。带类型标记的 JSON 响应可以跨帧，总量上限 2 MiB。只有完整响应才生效。
- 已启用入口对应的设备持续保活，其他设备按需连接。[连接管理器](../crates/core/src/transport/peers.rs)合并重复任务，每 30 秒刷新活跃目录，网络失败时带随机抖动退避重试。按需连接的空闲租期为 120 秒。
- 打开通道最多等待十秒获取可用路径。提供方连接 TCP 目标的超时为五秒。接入成功后转发原始数据，包括读取应答时已一起读到的字节。会话中断后不重放业务数据。

## 传输调优

每台设备在本机已生效的全局默认值上叠加服务设置。同一远程服务的本地入口共用这些设置。有效配置变化会重连受影响的服务。将某个字段改回继承时只移除该字段的覆盖值。

自动拥塞控制使用 BBR3。单流接收窗口、连接接收窗口和发送窗口默认分别为 8、32 和 32 MiB。Brutal 用于 UDP 直连。每个使用 Brutal 的发送端取本机上行和对端声明的下行中较小的非零值，只有一个非零值时用该值。仅 Brutal 配置会声明下行目标。没有目标速率、走 TCP 或走中继时，Brutal 回退到 CUBIC。目标速率只对应一个发送方向，实际吞吐量取决于链路条件。

启用丢包补偿时，[Brutal](../crates/core/src/transport/tuning/brutal.rs)按最近五秒的收包确认和丢包情况估算送达率，至少采样 50 个包，调度速率最多增加 25%。拥塞窗口取两倍带宽时延积，且不低于初始窗口。

服务传输接口提供协商前的 `defaults`、`overrides` 和 `effective`。服务可以覆盖拥塞控制、上行、下行和丢包补偿。更新时省略字段保留原值，传入 `null` 恢复继承，速率为零时由对端提供目标。窗口大小统一由节点设置。

[选路](../crates/core/src/transport/services/links.rs) · [配置解析](../crates/core/src/model/tuning.rs) · [拥塞控制](../crates/core/src/transport/tuning.rs)
