# 用命令行管理 Locall

[Locall](../README.zh-CN.md) · [English](cli.md) · [使用指南](guide.zh-CN.md) · [网络规格](connectivity.md)

桌面端运行 `locall start` 后，可以直接在终端管理服务。运行 `locall` 看常用命令，给任一命令加 `--help` 看参数。

| 日常操作 | 命令 |
| --- | --- |
| 选择共享内容和接收设备，或先保存 | `locall service add` |
| 粘贴服务链接、配对或继续核验 | `locall pair` |
| 接入已授权的服务 | `locall entry use` |
| 查找本机网址、地址或 Moonlight 主机 | `locall entry list` |
| 选择正在使用的服务，检查或切换路径 | `locall links --choose` |

## 把服务共享给另一台设备

假设 **Workstation** 上的网页在 8080 端口运行。创建名为 **Docs** 的服务，发送链接或让对方扫描二维码。

```sh
locall service add http://localhost:8080 --name Docs
locall service share Docs --link --qr
```

在 **Laptop** 上运行 `locall pair`，选择 **粘贴配对邀请或服务分享链接**，避免链接进入命令历史。脚本可将链接通过标准输入传给 `locall share accept -`。加 `--preview` 只[预览服务](../SECURITY.zh-CN.md#谁能访问)，会联系提供方，不占领取名额。

打开终端显示的本机网址。端口冲突时，接受建议或运行提示中的 `locall entry use` 命令。也可以修改其中的 `--port ENDPOINT=PORT` 自选本机端口。Workstation 仍使用 8080。再次打开链接会沿用本机地址。

- 群分享可用 `locall service share Docs --link --limit 5`，最多五台设备。默认限一台，每台设备只计一次。
- `--duration` 可选 `1h`、`1d`（默认）、`7d`、`permanent`。临时访问从生成时起算，长期访问需在一天内领取。
- 同网时可加 `--lan`。SSH 窗口放不下二维码时，在本地运行 `ssh Workstation 'locall service share Docs --link --qr-file -' > share.png`。
- 已配对时，在 Workstation 执行 `locall service share Docs Laptop`，在 Laptop 执行 `locall entry use Workstation Docs`。省略设备名可从菜单选择分享方式。

## 配对常用设备

运行 `locall pair invite --qr` 生成配对邀请，另一端在十分钟内用 `locall pair` 接收，核对并确认两端的验证码。

### 附近配对

一端运行 `locall pair open`，另一端运行 `locall pair nearby` 选择设备。脚本可用 `locall pair nearby --json` 列出设备，再用 `locall pair nearby --peer NODE_ID` 选择。组播受限时改用 `locall pair invite --lan --qr`。

### 按地址配对

在有公网 IP 或 DDNS 的设备上开启固定直连端口，再开放配对。默认端口为 `13132`，TCP 和 UDP 共用。首次配对需要对方能通过 TCP 连到这个端口。

```sh
locall settings set --direct-port
locall forwarding restart
locall pair open
```

另一端运行 `locall pair connect nas.example.org`，在两端核对并确认验证码。若路由器映射的外部端口为 `4600`，填 `nas.example.org:4600`。配对成功后，发起连接的一端会记住地址。

## 管理访问

将示例中的名称和 ID 换成自己的。服务和设备通常可按唯一名称、设备备注或至少 8 位的 ID 前缀选择。`share close` 和 `share revoke` 也可直接传入原链接。

| 提供方操作 | 命令 |
| --- | --- |
| 查看本机服务和共享对象 | `locall service list` |
| 查看 Docs 的分享链接和领取情况 | `locall share list --service Docs` |
| 停止新设备领取，保留已授予的访问权 | `locall share close ID` |
| 只收回 Laptop 通过该链接领取的访问权，名额不返还 | `locall share revoke ID Laptop` |
| 结束一次分享并收回该链接授予的全部访问权 | `locall share revoke ID` |
| 区分已授权、已连接和使用中的设备 | `locall service grants Docs` |
| 查看设备 ID、流量和最近接入情况 | `locall service grants Docs --details` |
| 对所有使用方停用或启用服务，保留授权 | `locall service update Docs --enabled false` 或 `--enabled true` |
| 更换常规服务端口并保留共享 | `locall service update Docs --target http://localhost:8081` |
| 共享固定 SSH 端口 | `locall service add 22 --fixed --name SSH`，再执行 `locall service share SSH` |
| 预览更换固定端口会影响哪些设备 | `locall service update SSH --target 2222 --preview` |
| 跟随桌面程序的 TCP 端口 | 用 `locall programs` 找到程序路径，设为 `PROGRAM`，再执行 `locall service add --program "$PROGRAM" --name Editor` |
| 将多个端口归入一项服务 | `locall service add --name Tools --endpoint Web=8080 --endpoint OSC=udp://57110` |
| 查找并选用 Sunshine 实例 | `locall adapter instances sunshine`，再执行 `locall service add --adapter sunshine --base-port 47989 --name Games` |
| 仅停止向 Laptop 共享 Docs | `locall service unshare Docs Laptop` |

同一端口同时有 TCP 和 UDP 监听时，终端提示选择应用协议。脚本可指定 `tcp://8080` 或 `udp://8080`。未匹配到监听时默认 TCP。

固定端口换目标后需要重新共享。核对预览后去掉 `--preview` 再执行。将撤销授权或更换适配包版本时需确认，脚本可加 `--yes`。

| 使用方操作 | 命令 |
| --- | --- |
| 刷新对方的共享目录 | `locall service remote Workstation --refresh` |
| 查看入口 ID、各通道地址和连接详情 | `locall entry list --details` |
| 只看 Docs 的实际链路和实时流量 | `locall entry list --service Docs --watch` |
| 释放或恢复整项服务的本机端口，任选一个入口 ID | `locall entry update ID --service-enabled false` 或 `--service-enabled true` |
| 单独暂停或恢复一个入口 | `locall entry update ID --enabled false` 或 `--enabled true` |
| 修改独立入口的本地端口 | `locall entry update ID --port 18080` |
| 移除本机入口，保留对方授权 | `locall entry remove ID` |

名为 SSH 的入口就绪后，`--details` 会给出使用实际端口的命令。SMB 入口使用非默认端口时，请确认客户端能指定端口。

应用模板按组暂停、恢复和移除。Moonlight 添加主机时，默认端口只需填写主机地址，自定义端口请复制显示的完整地址。

如需[批准使用方脚本](udp-adapters.md#批准使用方脚本)，先给 `locall entry use` 加上 `--review-script`。核对源码后，改用 `--approve-script` 并传入同一份输出中的 `approval` 值。

## 监测质量与选择链路

先访问一次服务，再运行 `locall links --choose`。选中服务和对端，查看当前路径和原因。选择「检查其他路径，不切换」测量延迟。备选可用时，可继续使用当前路径、临时切换或固定。

| 想了解什么 | 命令 |
| --- | --- |
| 谁正在使用 Docs，流量有多大 | `locall service grants Docs --watch` |
| 当前路径、选路原因、各端口延迟、TCP 重传与写入等待 | `locall links --paths` |
| 设备控制请求、当前 IPv6 路由和路径变化 | `locall links --history Laptop` |
| 最近一次 TCP 尝试和近 15 分钟的路径变化及原因 | `locall links --history Laptop --service-id ID --direction incoming` |
| 能否找到对端并读取服务目录 | `locall links --check Laptop` |
| 本机监听、地址映射和中继状态 | `locall links` |
| 本机登录中继后到该站点的延迟 | `locall links --probe-relay HOST` |
| 换网后重新探测并重试等待中的连接 | `locall links --reprobe` |

历史查询使用**完整服务 ID**，提供方从 `locall service list --json` 取 `id` 并用 `incoming`，使用方从 `locall entry list --details` 取服务 ID 并用 `outgoing`。省略服务 ID 和方向则查看设备控制连接。

`--history` 显示最近一次 TCP 尝试和最近六次路径变化。加上 `--service-id` 和 `--direction` 查看指定服务的结果。通过固定监听接通时可看到接收连接的一端及端口。**接收间隔**是路径退出前后两次收到业务数据的时间差，可能包含应用空闲时间。**中继时长**是连接连续使用中继的时间。加 `--json` 可读完整采样。

**当前 IPv6 路由**列出下一跳和公网前缀的通告者。`--json` 中的 `ipv6_route.prefix.next_hop_advertises` 为 `false` 时，仅观察到其他路由器通告此前缀。缺少记录时该值为空。

用 `--paths` 查看当前路径、端口对和发起端的补路重试时间。设备 TCP 通道就绪后，服务仍可能走中继。

### 选择服务路径

**提供方设定限制。** 默认 `--link auto` 允许 UDP 直连、TCP 直连和中继。`locall service update Docs --link tcp` 仅允许 TCP 直连。设为 `udp` 或 `relay` 则仅允许 UDP 直连或中继。更改限制会断开这项服务的现有连接并清除固定路径。

**双方均可在限制内选路。** 选择影响这一对设备上这项服务的双向流量。从 `locall links --paths` 复制完整路径 ID `SESSION.PATH`，点号前的部分是连接 ID `SESSION`。重连后重新获取 ID。

| 命令 | 效果 |
| --- | --- |
| `locall links --probe SESSION.PATH` | 测量已有路径到对端的往返延迟 |
| `locall links --try tcp SESSION` | 检查 TCP 直连。用 `tcp6`、`tcp4`、`udp6` 或 `udp4` 指定协议和地址族 |
| `locall links --try relay SESSION` | 检查这项服务经中继到对端的完整路径 |
| `locall links --try udp-new SESSION` | 正在使用 UDP 直连时，检查新的客户端源端口 |
| `locall links --select SESSION.PATH` | 临时切换，路径关闭或连接结束后失效 |
| `locall links --pin SESSION.PATH` | 固定直连协议和 IP 版本，或指定中继。不可用时暂用其他允许的路径，恢复后切回 |
| `locall links --prefer SESSION tcp` | 保存 TCP 优先，依次考虑 TCP 直连、中继和 UDP 直连 |
| `locall links --optimize SESSION` | 按偏好重新选优，保留手动选择 |
| `locall links --auto SESSION` | 清除临时选择和固定路径，保留已保存的偏好和提供方限制 |

`--probe` 和 `--try` 保持原路。其他服务正在使用 TCP IPv4 时，可以对这项服务试连 `tcp6`，再用返回的路径 ID 执行 `--select`，只切换这项服务。临时选择优先于固定路径，固定路径优先于偏好。

在 `--link auto` 下，新授权和重新授权默认使用 `latency`。已有共享保留原来的[偏好](connectivity.md#服务选路)，包括 `direct`。用 `locall links --prefer SESSION latency` 切换到推荐设置。更改偏好会保留手动选择。

`latency` 仅在传输持续受阻时用实际流量比较路径，`bandwidth` 在持续传输时也会比较速度。另可选 `direct`、`tcp` 和 `relay`。交互或媒体通道活跃时跳过提速试用。

试用期间，在 `locall links --choose` 里选「本次保留」，或执行 `locall links --paths` 给出的 `--select` 命令，也可以改选其他路径。手动选择后，这项服务结束比较。

`--paths` 和 `--history` 显示试用结果。实时通道接入时停止比较，沿用当前路径。提速不明显或采样未完成时回到原路。没有可比结果时，传输持续受阻可再试。

### 测量吞吐

任选一端发起。提供方运行 `locall service measure Docs Laptop`，使用方运行 `locall entry measure` 选择服务。

结果按发起方视角报告延迟、就绪路数和双向吞吐。加 `--sustained` 时每个方向最多测试 8 秒。每个节点同时只能参与一次测速。测试流量经过服务连接，不调用业务应用。

### 多端口聚合

提供方运行 `locall service update Docs --parallel 2`，让单次传输尝试两路直连。`4` 最多四路，`1` 恢复默认。修改后仅重连该服务。Locall 根据交付速度[分配流量](connectivity.md#多端口聚合)，慢路可能暂时空闲。实时数据报仍走主路径，中继保持单路。

### 按需调优

先保存并查看待应用项。重启转发会应用所有待生效的网络设置，并中断当前传输。转发已停止时，下次开启即生效。

```sh
locall settings set --congestion bbr3 --tcp-congestion cubic --relay-congestion auto
locall settings show
locall forwarding restart
```

`--congestion` 设置本机的默认 QUIC 发送算法。TCP 直连和中继可以分别选择 `auto`、`bbr3`、`cubic`。自动时沿用默认算法，默认是 Brutal 时改用 CUBIC。系统 TCP 的拥塞控制由操作系统管理。

单项服务可覆盖本机默认值。下面让 Workstation 向 Laptop 发送时，UDP 直连以 20 Mbps 为目标，TCP 直连使用 BBR3。在 Workstation 上运行第一条命令，在 Laptop 上运行第二条。

```sh
locall service tune Docs --congestion brutal --upload 20Mbps --tcp-congestion bbr3
locall service tune Docs --device Workstation --congestion brutal --download 20Mbps
```

在 Workstation 上运行 `locall service tune Docs` 查看参数和继承来源。加 `--inherit tcp-congestion` 只恢复 TCP 继承，加 `--reset` 恢复此服务的全部本机默认值。[生效配置](connectivity.md#传输调优)变化可能重连该服务。

## 运行和管理节点

- `locall open` 启动或复用桌面节点并打开管理页。`locall run` 在前台运行。
- `locall status` 查看运行中的节点版本和状态，`locall --version` 查看已安装的 CLI 版本。覆盖安装后重启节点。
- `locall forwarding stop` 暂停转发并保留管理页，`locall forwarding start` 恢复，`locall stop` 退出进程。
- `locall settings set --start-on-boot true` 开启桌面登录自启。`locall settings show --json` 的 `start_on_boot` 反映系统注册状态，查询失败时为 `null`。
- `locall settings set --listen 127.0.0.1:14141` 更改管理地址，用 `locall restart` 应用。默认端口为 13131。
- `locall password` 设置或修改管理密码。忘记密码时先停止节点，再在本机运行 `locall recover-password`。自启与托管见[桌面说明](../packaging/README.txt)。
- 远程管理需要在被管理设备上用 `run --allow-lan --listen <IP:port> --tls-cert <cert.pem> --tls-key <key.pem>` 配置 HTTPS。另一台设备运行 `locall --url https://host.example.org:13131 device list`，按提示输入管理密码。自有 CA 可用 `--ca-cert` 指定。访问入口建立在被管理设备上。
- `locall diagnostics -o report.json` 导出诊断快照。分享前请检查设备名、标识、服务名、地址和错误详情。

## 连接增强与私有基础设施

### 本机网络与固定地址

运行 `locall settings interfaces --json` 查看被管理节点支持的[网络出口](connectivity.md#本机网络出口)。在转发运行时可先保存多项设置，再执行一次 `locall forwarding restart` 应用。

| 操作 | 命令 |
| --- | --- |
| 优先物理网络或恢复跟随系统 | `locall settings set --egress prefer-physical` 或 `--egress system` |
| Android 禁用转发的移动数据 | `locall settings set --egress prefer-physical --cellular never` |
| 仅使用指定网卡 | `locall settings set --egress-interface ID` |
| 关闭默认开启的局域网发现 | `locall settings set --lan-discovery false` |
| 自定义固定直连端口 | `locall settings set --direct-port 4600`，设为 `0` 关闭。 |

Android 选用物理网络时，`--cellular fallback`（默认）仅在 Wi-Fi 和有线网络都断开时使用移动数据，`auto` 按系统推荐，`never` 等待 Wi-Fi 或有线网络恢复。用 `locall status` 查看转发状态和所选网络。

已配对时，用 `locall device addresses Workstation --set nas.example.org --set 192.168.1.20` 替换本机保存的地址。省略选项可查看，用 `--clear` 清空。IPv6 可直接填 `2001:db8::20`，指定端口时写成 `'[2001:db8::20]:4600'`。

### 发现与中继

默认使用 iroh 公共服务。要加入[自建中继和发现](../cloudflare/README.zh-CN.md)，在各节点执行以下命令。混合模式向公共和自建发现服务同时发布设备 ID 和中继地址。

```sh
locall settings set --infrastructure hybrid \
  --relay https://relay.example.org --discovery https://relay.example.org/pkarr
locall forwarding restart
```

重复传入 `--relay` 或 `--discovery` 可替换相应列表，省略的设置保持原值。中继网址可能传给对端。请使用不含账号、密码、查询参数和片段的地址。以下配置使用自建中继，关闭远程发现、QAD 和 STUN，[DNS 和其他连通性检查](../SECURITY.zh-CN.md#连接时谁能看到什么)仍可能运行。将它保存为 `network.json`，运行 `locall settings set --file network.json` 和 `locall forwarding restart`。中继需允许所有参与设备接入。

```json
{
  "infrastructure_mode": "private",
  "relay_urls": ["https://relay.example.org"],
  "discovery_urls": [],
  "address_probes": { "mode": "disabled" },
  "proxy_url": ""
}
```

### UDP 地址探测与代理

- 用 `--probe auto` [自动发现地址](connectivity.md#基础设施)，用 `--probe disabled` 同时关闭 QAD 和 STUN。用 `--probe quic://qad.example.org:7842 --probe stun://stun.example.org:3478` 指定服务器。探测共用直连 UDP 套接字，不转发业务流量。
- `--proxy http://127.0.0.1:8080` 为 Pkarr 和中继设置 HTTP(S) 代理。中继需要代理支持 CONNECT 和 WebSocket。此设置不代理 DNS、UDP 探测或设备直连。请勿携带账号、密码或路径。
- 用 `locall settings set --infrastructure default --probe auto --clear-proxy` 恢复默认行为，再执行 `locall forwarding restart`。保存的自建服务列表会保留。

## 脚本与语言

脚本用 `locall pair list --json` 读取待办，核验码一致后在双方运行 `locall pair confirm PAIRING_ID`。端口冲突时，使用方可加 `--port ENDPOINT=PORT` 指定本机端口。

`--json` 将结果写到标准输出。命令执行失败时，在标准错误返回 `code` 和 `message`。使用 `--watch --json` 时每行一份快照。脚本按 `code` 判断结果，保留完整 ID。用 `locall completion bash` 生成 Bash 补全脚本，其他终端见 `locall completion --help`。

语言优先级为 `--lang`、`LOCALL_LANG`、当前用户保存的偏好、系统语言。`locall lang en` 或 `locall lang zh-CN` 保存默认语言，`locall lang auto` 恢复跟随系统。`locall lang --json` 显示偏好、实际语言和来源。
