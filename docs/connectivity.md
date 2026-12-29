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

节点在 `change` 中标记连接、路径或已确认的出口变化（`path`），以及单独的选路原因、错误或回退提示变化（`status`）。网卡信息暂缺或补全时重建统计基线。仅凭补全网卡名称不会记录一次换路。

服务路径退出后，下一次收到业务数据时记录跨越这次退出、至少一秒的**接收间隔**（`receive_gap_ms`）。间隔可能包含应用空闲时间。离开中继时另记**中继时长**（`relay_duration_ms`），连续切换中继站点合并计时。

[当前 iroh fork](https://github.com/shengyusi-SYS/iroh/commit/882cbbc421f0570adee8cb9e6e23fafe1e4be1ea) 透传路径退出原因。最后一条 UDP 直连意外关闭且尚有可用路径时，复用设备级打洞调度提前尝试恢复。

单路直连有可接管的备选时，从[业务接入](../crates/core/src/transport/services/flow.rs)开始沿用[聚合路径的保活设置](#多端口聚合)。有可用中继时[并行检查](../crates/core/src/transport/services/links/ports.rs)允许的直连路径，避免 IPv6 和 IPv4 先后超时。只有直连可用时，备用路径保留默认超时。服务空闲或失去备选后，单路直连恢复默认值。

TCP 转发和 UDP 映射在等待接入应答时就跟随服务换路。连接仍存活时，原 QUIC 流沿新路径继续，Locall 不重新发起接入或重放应用首包。接入成功后才计入活跃流。手动探测始终使用指定路径。

切换路径和恢复收发可能有时间差。路径退出时，[noq 修订版](https://github.com/shengyusi-SYS/noq/commit/fcf47418b3e9909a2ff38c635c32427c174c9fc4) 采用[上游 #770](https://github.com/n0-computer/noq/pull/770) 的做法，为迟到的确认留出两个探测超时周期（PTO），随后在剩余路径上重传仍未确认的可靠数据。PTO 随路径时延变化。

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

「检查设备」和 `locall links --check` 共用节点返回的 `diagnosis`。目录已响应时，单个远程发现来源的失败只在明细中显示。失联时优先核对当前发现的地址和固定地址，历史端口仅供参考。固定地址指向其他设备时始终提示核对。

### 固定直连端口

默认由系统分配 UDP 端口，关闭独立 TCP 监听。开启后两者共用 `direct_port`，建议值为 `13132`。按地址配对和补充已配对设备地址都接受 IP 或域名，省略端口时使用 `13132`。外部端口不同时填写实际映射，例如 `nas.example.org:4600` 或 `[2001:db8::20]:4600`。

### 附近设备

转发运行时，局域网发现默认持续公告和浏览 `_locall._udp.local.`。每张网卡只公告稳定的 NodeID、本链路地址、UDP 端口和配对窗口状态。设备名和凭据通过已认证连接交换。在「设置 → 网络」关闭「局域网发现」后停止收发并清空附近候选。已有配对和[应用发现](udp-adapters.md)保持不变。

[设备发现](../crates/core/src/transport/discovery.rs)向附近列表和 iroh `AddressLookup` 提供同一份记录，使用 `mdns-sd` 或 Apple Bonjour 按网卡公告。同一设备的地址按 NodeID 合并，记录失效时仅撤销其提供的候选。IPv6 链路本地地址使用接收端的接口编号，无法唯一确定时跳过该地址。

[配对窗口](../crates/core/src/transport/pairing.rs)有效期十分钟。列表只显示已开窗且尚未配对的设备。点选配对需要可用的同网直连路径。`RequestInvite` 返回与请求方绑定的一次性邀请。双方同时点选时，由 NodeID 较小的一方发起。领取后关闭窗口，两端进入同一核验会话。主动关闭窗口仍可继续已领取的核验。

同网分享链接和同网配对邀请按允许的网卡和地址族各附一个候选地址及实际 UDP 端口，省略中继和公网映射，无需等待远程发布。

### 基础设施

- [基础设施](../crates/core/src/transport/infrastructure.rs)默认使用 iroh 公共服务。混合模式合并公共和指定的中继，并向公共和指定的发现服务发布设备 ID 及中继地址。私有模式只启用指定的中继和远程发现服务，过滤邀请和发现记录中的其他中继。完整中继网址可能随发现记录或地址提示传给对端。保存或启用自建中继时，[统一校验](../crates/core/src/node/settings.rs)拒绝账号、密码、查询参数和片段。旧配置不符合要求时提示地址序号，保留配置供修改。中继拒绝身份或协议且有其他选择时，本次运行会将它移出候选列表。
- [地址探测](../crates/core/src/transport/probes.rs)与转发分开启动。自动模式优先使用中继 QAD，跳过 `*.workers.dev`。仅混合模式在启动三秒后按地址族用 Cloudflare STUN 补充缺失的映射。自定义服务器替代内置探测，关闭探测同时停用 QAD 和 STUN。独立探测共用直连 UDP 端口，网络变化时撤回旧映射并重新探测。HTTP(S) 代理仅用于 Pkarr 及中继相关请求。
- 私有模式下仍可有 DNS 解析、直连、局域网发现和中继连通性检查。使用默认解析器时，系统 DNS 失败后可能回退到公共解析器。配置中继后，iroh 可通过 HTTPS 测量站点延迟，并通过 HTTP 检测需要登录的网络。关闭 QAD 和 STUN 不会关闭这些检查。

### 中继路径

两端通过 [WebSocket](https://www.iroh.computer/blog/iroh-0-91-0-the-last-relay-break) 连接中继，转发端到端的 QUIC 包。HTTPS 中继使用 WSS，通常走 TCP 443。[自建 Worker](../cloudflare/README.zh-CN.md) 也能承载这条路径。UDP 地址探测与中继传输相互独立。

本机登录中继后的 Ping/Pong 只测到该站点。服务选路比较经中继往返对端的延迟。试连时先复用该服务可用的中继路径。需要新建或恢复路径时，[中继选择](../crates/core/src/transport/services/links/relay.rs)从对端已知的站点中筛出本机策略允许且未判定断开的地址，优先尝试待恢复的固定站点。

任一端均可请求试连。由 QUIC 客户端调用 [`open_relay_path`](https://github.com/shengyusi-SYS/iroh/blob/00efbe1c449dd20cdadf2b46a70166670f24dd66/iroh/src/endpoint/connection.rs#L1237-L1249) 验证备选，两端按同一路径 ID 探测。此操作不更改设备的主中继。

## TCP 直连

### 独立 TCP 建连

能通过 TCP 连接固定直连端口的设备可以获得本机 NodeID。[拨号端](../crates/core/src/transport/tcp/bootstrap.rs)据此寻址，通过 TCP 路径上的 iroh 连接核验身份。已配对设备必须匹配原 NodeID。地址指向其他设备时保留已有授权和其他候选。

新设备[按地址配对](cli.zh-CN.md#按地址配对)需要监听方开放配对窗口，首次建连无需历史记录、设备发现或中继。双方确认后，拨号端保存输入的域名或 IP。已配对设备再次按地址连接时沿用已有配对和授权。监听端漏收最后一次确认时，可在下次收到对端的已认证连接时完成同步。

### 协商 TCP

已配对设备可以同时保持多条[主 TCP 通道](../crates/core/src/transport/tcp.rs)，按帧传输 QUIC 包。多项服务可复用同一套接字，各自选择路径和 IP 版本。[复用现成通道](../crates/core/src/transport/tcp/acquire.rs)无需排队。只有新建请求等待设备协商，轮到时再检查有无可复用通道。路径验证和试连由各服务独立完成。聚合附加端口归单项服务。

1. 双端在绑定服务时声明 `tcp_plan` 能力。双方支持时，由使用方负责定时重试。任一端发起[试连](../crates/core/src/transport/services/tcp.rs)时，双方按同一编号复用通道或发起新协商。NodeID 较小的一端经已认证的设备控制连接[交换候选](../crates/core/src/transport/tcp/negotiation.rs)。控制连接可以走中继。
2. [出口线索](../crates/core/src/transport/tcp/hints.rs)依次取同一设备上正在使用的 TCP 或 UDP 直连、可用备用路径、控制连接。同级优先本地网段，排除聚合附加端口。首选出口在局域网时跳过网关映射。多个私网 IPv4 并存时，双方交换能唯一对应到已验证出口的 TCP 地址。缺少明确映射时，可用观察到的公网 IP 和该套接字的 **TCP 端口**尝试公网连接。
3. [打洞](../crates/core/src/transport/tcp/candidates.rs)和[监听](../crates/core/src/transport/tcp/direct.rs)各保留至多八个本机地址。按网卡和地址族筛选后，[地址排序](../crates/core/src/transport/tcp/addresses.rs)先保留首选，再覆盖另一地址族和不同的 IPv6 /64，最后补充同前缀地址。配对、检查和连接固定地址时，每批 DNS 结果沿用同一顺序。连接对方监听端口时保留系统默认选源。若同一对端 IP 的现有直连用过其他 IPv4 源地址，且当前策略仍允许，也会一并尝试。IPv6 还可尝试同一网卡上的同类地址。
4. 已保存的地址、[对方的监听](../crates/core/src/transport/tcp/direct.rs)和[同端口打洞](../crates/core/src/transport/tcp/punch.rs)在同一轮尝试。固定地址按解析后的实际地址族参与拨号。反向接入、对端监听或打洞可用时，无需等待域名解析。`tcp.bind` 仅约束打洞。打洞先将监听和外拨套接字绑定到同一源地址与端口，再开始监听。发起端发送同步消息后等待信令路径的半个往返时间，另一端收到消息即开始。双方确认同一条 TCP 流后接入原 iroh 端点。
5. QUIC 客户端为这项服务打开路径，双端确认同一路径 ID。手动试连还要在该路径上探测往返延迟。复用时发现对端已释放、路径验证失败或定向探测超时，在同一请求内重新建连一次。其他服务保留原路径。套接字退出时才撤掉关联的全部路径。

仅 TCP 服务重连时，先用可用的地址族恢复访问，再尝试切回固定的地址族。一次 TCP 试连共用 40 秒，含重试和探测。候选交换、同步、建连和就绪确认分别最多等待 10、5、10 和 5 秒。网关映射计入候选交换。附加 TCP 端口每轮协商共用 10 秒。

### 查看 TCP 尝试

用 `GET /api/v1/links/history` 指定 `peer_id` 查看设备记录。再传入 `service_id` 和 `direction`，只查这项服务的[尝试](../crates/core/src/transport/services/tcp.rs)。`tcp_carrier` 表示设备通道状态，`tcp_attempt` 记录对应范围的最近一次尝试。设备仍保留 TCP 通道时，服务可能已切到中继。以 `open_paths` 的 `selectable` 判断可选路径，以 `selected` 判断实际选路。服务记录和设备失败记录保留至多 15 分钟。

`tcp_attempt.local_egress` 记录这次建立或复用 TCP 通道时的出口。即使通道已关闭，仍可与当前路由对照。

`ipv6_route` 在查看详情时查询系统当前的路由。优先用最近一次 TCP 尝试的 IPv6 目标，多个目标取首个能查到路由的地址。没有 IPv6 尝试时查询已打开的 IPv6 路径，当前路径优先。

- `interface` 和 `next_hop` 是出口网卡和下一跳。`gateway_count` 统计该网卡的默认网关，`routers` 列出从邻居发现记录中识别出的路由器及其通告的公网前缀。同一网卡可能收到两台路由器的通告，而系统路由表只列出一个默认网关。
- `prefix.network` 只展示网络前缀。`from_socket` 为真时使用本机套接字的源地址。没有确定的源地址时，只有网卡上所有公网地址都属于同一前缀才显示网卡前缀。
- `prefix.next_hop_advertises` 表示是否观察到下一跳通告该前缀。只有查到通告者且下一跳可比时才判断。值为 `false` 时，可对照同一目标连接成功和失败时的源前缀与下一跳，检查 TCP 回程是否随网关变化。

[通告查询](../crates/core/src/network/gateway/advertisements.rs)在 macOS 读取系统 [ndp](https://github.com/apple-oss-distributions/network_cmds/blob/main/ndp.tproj/ndp.c) 的路由器与前缀列表，在 Linux 读取已运行的 [systemd-networkd](https://www.freedesktop.org/software/systemd/man/latest/org.freedesktop.network1.html) 提供的 `DescribeLink` 记录。各网卡的通告记录复用 15 秒，换网后清空。缺少通告记录时保留可获取的路由和前缀。诊断不参与选路。

服务自动重试时保留上一次失败的原因和时间，直到重试完成。手动试连显示实时进度，取消后恢复上一次已完成的结果和原时间。没有旧结果时只显示设备通道现状。换网清除旧记录。

`source` 区分已保存的固定地址（`fixed`）、对方提供的监听（`advertised`）、本机监听（`listener`）和打洞（`negotiated`）。前三种用 `listener_port` 显示监听端口。成功时记录最终选用的连接，握手失败时保留本端最先接通的套接字信息。`inferred_port` 表示本轮包含假设 NAT 保留 TCP 端口的候选，不能据此确定公网映射。

| `stage` | 含义 | 对应错误码 |
| --- | --- | --- |
| `resolve` | 缺少匹配地址，或只有其他私网的地址 | `TCP_NO_ADDRESS` / `TCP_NO_PUBLIC_CANDIDATE` |
| `bind` | 绑定本机套接字 | `TCP_BIND_FAILED` |
| `dial` | 全部外拨均被明确拒绝、仍有外拨未响应，或其他外拨失败 | `TCP_DIAL_REFUSED` / `TCP_DIAL_TIMEOUT` / `TCP_DIAL_FAILED` |
| `accept` | 无法接收连接 | `TCP_ACCEPT_FAILED` |
| `handshake` | 候选交换或同步未完成 | `TCP_SIGNAL_TIMEOUT` / `TCP_HANDSHAKE_FAILED` |
| `connected` | TCP 已接通，等待 Locall 核对身份、确认同一条流和通道就绪 | `TCP_HANDSHAKE_TIMEOUT` / `TCP_HANDSHAKE_FAILED` / `TCP_SIGNAL_TIMEOUT` |
| `ready` | 设备通道就绪 | — |
| `validate` / `validated` | 服务路径验证 | `TCP_VALIDATION_FAILED`、`TCP_PATH_LIMIT`、`TCP_PATH_PENDING` |
| `probe` / `probed` | 沿该路径实测延迟 | `PATH_RETIRED`、`PATH_PROBE_TIMEOUT` |

`timings` 分别记录候选交换（`exchange_ms`）、同步等待（`sync_ms`）、建立 TCP（`connect_ms`）、Locall 握手（`handshake_ms`）和服务路径验证（`validate_ms`）。选中地址族的首个套接字接通时开始计算握手耗时。拨号与握手共用建连时限，最后的就绪信令超时单独报 `TCP_SIGNAL_TIMEOUT`。固定端口的接收方在识别出本轮凭据后才能将入站连接归入本轮。复用通道时只记录本次验证。

`families` 按 IPv4、IPv6 分别记录外拨次数（`dial_count`）、其中被明确拒绝的次数（`refused_count`）和绑定失败数（`bind_failures`）。绑定失败和反向接入都不计入外拨。部分外拨被拒时仍可等待其余地址和反向连接，最终超时也保留拒绝次数。一方胜出后，另一方保留最后阶段并标记为「未采用」（`superseded`）。

`requested_ip_version` 是指定的地址族，`ip_version` 是实际结果。`reused` 表示复用现有通道，`retried` 表示复用失败后重新建连。设备通道 `ready` 时，某项服务的验证仍可能失败。实际承载业务的路径见 `open_paths` 中 `selected` 为真的一项。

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

提交和恢复都使用 [`ApplyPath`](../crates/core/src/protocol.rs)。[业务试用](#业务流量试用)中断时，`adaptive.id` 指定双方要用的路径，`adaptive.reason` 表示沿用直连（`direct`，包括 TCP）或中继（`relay`），或回到原路（`restored`）。可选的 `trial_interruption` 补充说明实时通道接入（`realtime`）或采样未完成（`inconclusive`）。接收端忽略不认识的补充原因，识别后通过 `decision_reason` 向 WebUI 和 CLI 展示。

- **探测**沿指定路径往返 5 次，取中位数。**试连**先复用或验证路径，再探测。可选 TCP、UDP 或中继。UDP 需指定 IPv4 或 IPv6，TCP 也可自动选择地址族。使用 UDP 直连时还可试连客户端新源端口。连续试连保留仍可用的原路径，无需访问目标应用。
- **临时切换与固定**都先探测目标。临时选择随路径或连接关闭而失效。固定路径先匹配当前 ID，原 ID 消失后按直连协议和地址族，或中继主机和端口匹配。新试连的 UDP 端口按同一地址族参与匹配，聚合成员不单独参与。固定目标失效时按偏好回退，恢复后切回。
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
- `bandwidth` 还会在连续两个活跃窗口收发速率的较大值达到 32 KiB/s 时复核。任一端本地应用接收受阻时跳过试用。
- 任一端最近 5 秒有交互或媒体通道活动时，跳过提速试用。试用中接入时，在下一次采样结束比较（`realtime`），沿用当前可用路径，不固定、不记录提速。路径失效仍可回退，实时流量结束后持续受阻的传输可再次比较。
- 按偏好和探测延迟选一个备选，在原路采样 4 秒。优先观察受阻方向，否则取流量较大的方向。试切后等 1 秒，再按 2 秒一个窗口采样。收到的流量连续两个窗口都更快且平均提速至少 20% 才保留备选。
- 两端用已就绪的端口继续传输。任一端增加端口时丢弃跨越变动的样本，从当前读数重新起算。一次试用最多观察四个窗口。减路、替换端口、换网或主动测速使原样本失效。
- 试用期间，任一端可用「本次保留」临时选中正在试用的路径，也可以改选其他路径。手动选择生效后，双方丢弃旧比较结果，其他服务继续独立选路。
- 回到原路时，`restored` 表示提速不明显，`inconclusive` 表示没有可比结果。两端只记住有效比较后选中路径的接收速率。传输稳定时不重复试切，新传输或持续降速超过 30% 可复核。无结果时，同一传输持续受阻仍可复核。间隔至少 30 秒，手动重新选优可跳过冷却。

### TCP 传输与诊断

每个 [TCP 通道](../crates/core/src/transport/carrier.rs)独立排队。通道已有一批数据等待写入时，iroh 通知 noq 在组包前跳过该目的地址，队列腾出空间后唤醒共用它的服务。读写只合并就绪数据。Linux 和 Android 把 `TCP_NOTSENT_LOWAT` 设为 16 KiB，控制内核待发积压，已在途的数据由系统 TCP 管理。

在连接详情展开端口或运行 `locall links --paths` 查看两层指标。`routing.ports[]` 的 RTT、发包、判丢和流量对应这条服务的 QUIC 路径。`tcp` 记录本机待写包数、累计写入等待和队列丢弃，`tcp.socket` 按系统能力返回 RTT、重传字节、拥塞窗口、在途和待发字节。TCP 指标属于整条套接字，多个服务可能共用，换通道后重新计数。QUIC 判丢可能来自本机排队或交付延迟，判断网络重传要看 TCP 计数的增量。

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
3. 每条服务连接逐个补充端口。QUIC 验证通过且双方确认[路径 ID 与主路径的关联](../crates/core/src/transport/services/links/ports.rs)后，端口就绪。QUIC 负责排序和重传，各路径独立控制拥塞。[Brutal](../crates/core/src/transport/tuning.rs) 将每个方向的目标速率分配到就绪端口。
4. 聚合中的路径一秒未发包时，[QUIC](https://github.com/shengyusi-SYS/noq/commit/e4e0f94f21ee5e6c32f8021a852ad65b19520255) 会在这条路径上发保活包。确认包可能从其他路径返回，因此收包不会推迟保活。路径空闲超时为 4 秒，响应较慢时可延长。
5. 补充失败时，已有端口继续传输。同一主路径和出口下的缺口共用一次退避，发起端通过 `routing.port_retry_in_ms` 显示下次重试时间。主路径或出口变化后按新路径重新判断。

双方各自按发送方向调度。[noq](https://github.com/shengyusi-SYS/noq/blob/fcf47418b3e9909a2ff38c635c32427c174c9fc4/noq-proto/src/connection/scheduler.rs) 在流允许的端口组内，按平滑 RTT、在途字节和交付速率估算下一包的到达时间。速率优先用拥塞控制器的估算，其次用近期确认量，冷启动时用拥塞窗口。发送队列已满的端口会让出发送机会。

当一路持续收到业务确认，另一路预计要多等一个往返以上，调度器暂缓向慢路分配这组流的数据。每轮发送重新判断，快路的确认过期或探测超时后，其他就绪端口可以重新分担流量。确认、保活和单独固定的流照常发送。就绪路数表示可用端口对，实际分配看各端口的流量增量。

## 本机网络出口

| 模式 | 行为 |
| --- | --- |
| `system` | 默认跟随系统路由，包括当前 VPN。 |
| `prefer_physical` | 优先物理网络，可能绕过 VPN。桌面和 iOS 按地址族选择，缺少物理网络或无法绑定时使用系统路由。Android 由 `cellular` 决定移动数据的使用时机。 |
| `interface` | 仅使用指定网卡，可选 VPN 网卡。`tcp.bind` 必须属于该网卡。 |

[网卡清单](../crates/core/src/network/interfaces.rs)来自被管理节点。设置、局域网发现、TCP 候选和诊断使用同一份快照。

### Android 移动数据

在 `prefer_physical` 下，IPv4 和 IPv6 共用一个 Android 网络句柄。仅提供 IPv4 的 Wi-Fi 不会因缺少 IPv6 地址而触发蜂窝回退。

| `cellular` | 行为 |
| --- | --- |
| `fallback`（默认） | 优先 Wi-Fi 和有线网络，两者都断开时才使用蜂窝，恢复后切回。 |
| `auto` | 按 Android 推荐顺序选择物理网络，无法绑定时允许使用系统路由。 |
| `never` | 只使用 Wi-Fi 或有线网络。 |

`fallback` 和 `never` 按网络是否连接判断。系统评分变化、单次探测失败、某个对端不可达都不单独触发蜂窝回退。指定网卡或使用这两种策略时，TCP 打洞只采用属于所选网络的本地地址，停用自动 TCP 端口映射。

### 作用范围

| 宿主 | 跟随系统之外的可选模式 | 可约束的通信 |
| --- | --- | --- |
| Linux、macOS | `prefer_physical`、`interface` | `udp`、`tcp`、`lan`、`infrastructure` |
| iOS | `prefer_physical` | `udp`、`tcp`、`lan`、`infrastructure` |
| Windows、Android | `prefer_physical` | `udp`、`tcp`、`lan`。部分基础设施请求仍由系统选路。 |

- [UDP 绑定](../crates/core/src/network/bind.rs)覆盖 iroh 初次绑定、重绑、共用套接字的地址探测和路径验证。[TCP](../crates/core/src/transport/tcp)覆盖监听、独立拨号和同时打开。自动 TCP 端口映射要求系统网关和出口匹配。
- [局域网发现](../crates/core/src/transport/discovery.rs)在允许的网卡上公告和查询。Android 通过[网络回调](../mobile/android/app/src/main/java/fun/eztools/locall/NodeNetworks.kt)提供网络句柄和 DNS，在 Wi-Fi 发现期间持有组播锁。Apple 宿主使用 Bonjour。
- 基础设施包括中继与代理连接、远程发现、独立探测及 [DNS](../crates/core/src/network/dns.rs)，包括固定地址的域名解析。指定网卡时需要能通过该网卡访问的 DNS 服务器。本机 DNS 代理无法保证上游出口。
- 管理连接、本机应用访问、转发入口监听和[适配器 DNS-SD](udp-adapters.md)维持各自的作用范围。

系统限制仍然生效。Android 的 VPN 策略可能限制底层网络的使用。WSL 只能看到 Linux 网络，无法判断流量离开 WSL 后 Windows 如何选路。使用代理时，Locall 报告本机到代理的出口。

### 换网与端口

[换网处理](../crates/core/src/transport/handover.rs)先更新网卡快照。系统网络变化交给 iroh 检测，绑定的网卡或 Android 网络句柄改变时主动触发同一 Endpoint 重绑。保留有效的控制连接、服务连接和应用入口，移除已失效或策略不再允许的附加通道。iroh 的网络事件统一刷新地址探测、DNS 和发现连接池。

同一网络补齐地址时更新候选。仅改变未选网络的顺序时保留当前绑定。固定直连端口由 UDP 和 TCP 分别监听。重绑前先释放旧套接字。停止转发时，Endpoint 在发送完关闭帧后释放 UDP 端口，后台任务随节点退出。

同一网卡的 IPv6 下一跳可以单独变化。等待 TCP 自动恢复的服务按失败的目的地址合并[路由查询](../crates/core/src/network/gateway.rs)。桌面端读取系统为该地址选择的网卡和下一跳，移动端观察对应网络可见的 IPv6 网关集合。首次观测只建立基线。

网关变化时，使用方可以提前重试，提供方也可发起一次协商。变化发生在自动协商期间时，[尝试记录](../crates/core/src/transport/services/tcp/records.rs)合并通知，只有同一目的地址再次失败且服务仍需要 TCP IPv6 时才补试一次。手动试连保持单次。成功、取消、目标变更或换网后丢弃本轮通知。已有可用路径继续承载流量，系统路由和监听端口保持原样。

### 配置与实际状态

`GET /api/v1/settings/interfaces` 返回宿主的 `supported_modes`、`supports_cellular_policy`、`scope` 和 `interfaces`。用清单中的 `id` 填写 `interface_id`。`PATCH /api/v1/settings` 整体替换提交的 `egress` 对象，省略时保留已保存的选择。`tcp` 只更新提交的字段。将 `bind` 设为 `null` 会同时清空打洞的本地地址和对外地址，只清空对外地址时将 `candidate` 设为 `null`。

| 字段 | 含义 |
| --- | --- |
| `egress` | 已保存的偏好。 |
| `active_egress` | 当前转发使用的策略。有待应用的出口变更时，`network_pending` 包含 `egress`。 |
| `mobile_network` | Android 在当前策略下选中的物理网络类型。 |
| `local_egress` | 根据实际套接字或路由判断的出口，包含 `kind`、`interface_id`、`name`、`on_lan` 和可选的 `fallback_reason`。无法确定时类型为 `unknown`。 |

仅当直连两端地址属于实际出口网卡的同一子网时才标注局域网。仅凭发现记录无法判定。网卡切换会重置速率采样，结束使用旧出口的测速。导出诊断时省略网卡详情及固定地址。

无可用的指定网卡或允许的物理网络时，转发进入 `waiting`，管理页保持可用。需要转发的操作返回 `EGRESS_UNAVAILABLE`。恢复网络或改用可用出口后自动继续，手动暂停则保持暂停。不支持的模式或冲突的绑定地址返回 `INVALID_ARGUMENT`。

## 控制与保活

- [设备控制连接](../crates/core/src/transport/control.rs)的 ALPN 为 `locall/8`，处理配对、分享链接预览与领取、名称、目录同步、按需获取使用方脚本和 TCP 协商。服务 ALPN `locall/service/2` 负责绑定服务、协商链路设置以及打开目标流或 UDP 会话。
- [控制帧](../crates/core/src/protocol.rs)使用四字节大端长度，单帧最多 16 KiB。带类型标记的 JSON 响应可以跨帧，总量上限 2 MiB。只有完整响应才生效。
- [连接管理器](../crates/core/src/transport/peers.rs)持续保活已启用入口对应的设备，其他设备按需连接，空闲租期为 120 秒。活跃设备每 30 秒[刷新目录](../crates/core/src/transport/peers/directory.rs)，网络失败时带随机抖动退避重试。同一设备的并发检查和后台刷新共用一次目录请求，完成后主动检查会重新请求。
- 打开通道最多等待十秒获取可用路径。提供方连接 TCP 目标的超时为五秒。接入成功后转发原始数据，包括读取应答时已一起读到的字节。会话中断后不重放业务数据。

## 传输调优

每台设备在本机已生效的全局默认值上叠加服务设置。同一远程服务的本地入口共用这些设置。有效配置变化会重连受影响的服务。将某个字段改回继承时只移除该字段的覆盖值。

每个发送方向按实际承载方式使用本机 QUIC 算法。切换路径会启用对应的策略，系统 TCP 的拥塞控制仍由操作系统管理。单流接收窗口、连接接收窗口和发送窗口默认分别为 8、32 和 32 MiB。

| 发送设置 | 选项 | 自动时 |
| --- | --- | --- |
| 默认算法 `congestion`，用于 UDP 直连 | 自动、BBR3、CUBIC、Brutal | BBR3 |
| TCP 直连 `tcp_congestion` | 自动、BBR3、CUBIC | 沿用默认算法，Brutal 对应 CUBIC |
| 中继 `relay_congestion` | 自动、BBR3、CUBIC | 沿用默认算法，Brutal 对应 CUBIC |

每个使用 Brutal 的 UDP 发送端取本机上行和对端声明的下行中较小的非零值，只有一个非零值时用该值，都为零时使用 CUBIC。仅 Brutal 配置会声明下行目标。目标速率只对应一个发送方向，实际吞吐量取决于链路条件。

启用丢包补偿时，[Brutal](../crates/core/src/transport/tuning/brutal.rs)按最近五秒的收包确认和丢包情况估算送达率，至少采样 50 个包，调度速率最多增加 25%。拥塞窗口取两倍带宽时延积，且不低于初始窗口。

服务传输接口提供协商前的 `defaults`、`overrides` 和 `effective`。服务可以覆盖拥塞控制、上行、下行和丢包补偿。更新时省略字段保留原值，传入 `null` 恢复继承，速率为零时由对端提供目标。窗口大小统一由节点设置。

[选路](../crates/core/src/transport/services/links.rs) · [配置解析](../crates/core/src/model/tuning.rs) · [拥塞控制](../crates/core/src/transport/tuning.rs)
