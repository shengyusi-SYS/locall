# 编写 UDP 适配包

[Locall](../README.zh-CN.md) · [开发指南](development.md)

一个适配包描述一种应用。它告诉 Locall 哪些本机端口需要一起接入，也可以根据 UDP 会话的首包决定是否接收。原应用无需改造。

| 应用需求 | 适用方式 |
| --- | --- |
| 单个固定 UDP 端口 | `locall service add udp://57110 --fixed --name OSC` |
| 多个端口，各自映射本地地址 | 自定义多端口服务 |
| 固定端口偏移、共用本地 IP 或需要发现实例 | 编写适配清单 |
| 根据 UDP 首包决定是否建立会话 | 在清单中加入提供方或使用方脚本 |

先看应用如何收发数据。客户端向本地入口发包，Locall 在提供方创建 UDP 套接字，把报文发往清单指定的回环端口。回复需要从该目标返回这个套接字。若协议把任意对端地址写进载荷、协商无法预先确定的端口，或要求服务端先发包，当前接口不足以直接适配。

## 重放示例

安装 [Rust 和 Bun](development.md) 后，在仓库根目录构建 [SuperCollider 示例](../examples/adapters/supercollider)。这一步在本机执行，无需启动节点或音频服务。

```sh
bun install --frozen-lockfile
cargo build --locked -p locall-daemon
bun run adapter build examples/adapters/supercollider
./target/debug/locall adapter test artifacts/adapters/supercollider.json --channel osc --packet 2f737461747573002c000000 --json
```

结果包含 `"accepted": true`、`"channel": "osc"` 和 `"bytes": 12`。将样包换为 `00`，应收到 `ADAPTER_REJECTED` 和非零退出码。示例是按 [OSC 格式](https://opensoundcontrol.stanford.edu/spec-1_0.html) 编码的 [SuperCollider `/status` 查询](https://doc.sccode.org/Reference/Server-Command-Reference.html)。

开发自己的适配包时，复制示例目录为 `my-osc`，修改 `adapter.json` 中的 `id` 和 `name`。保留 `packet.hex` 作为可重复输入。只需端口映射时，移除 `provider.ts`。运行 `bun run adapter build my-osc`，产物位于 `artifacts/adapters/<id>.json`。

若 `bun run adapter init` 对空目录报 `EEXIST`，可按上面的方法直接复制示例。

## 定义端口

下面的示例同时使用 41000 端口的 TCP 和 UDP，以及 41001 端口的 UDP。将它保存到不含脚本的目录中，命名为 `adapter.json`，即可得到纯声明式适配包。

```json
{
  "api": 1,
  "id": "studio-link",
  "name": "Studio Link",
  "version": "1.0.0",
  "base_port": 41000,
  "channels": [
    { "key": "control", "name": "Control", "protocol": "tcp" },
    { "key": "osc", "name": "OSC", "protocol": "udp", "priority": "interactive" },
    { "key": "audio", "name": "Audio", "protocol": "udp", "offset": 1, "priority": "media" }
  ]
}
```

| 字段 | 约束 |
| --- | --- |
| `api` | 整数 `1`。清单和通道均拒绝未知字段。 |
| `id`、`version`、通道的 `key` | 1–48 个英文字母、数字、点、连字符或下划线。`sunshine` 为保留 ID。通道键在包内唯一，更新时应保持稳定。 |
| `name` | 适配包和每个通道都需要名称。去除首尾空白后非空，最多 200 个 UTF-8 字节。 |
| `base_port` | 首通道的端口。用 `service add --base-port` 选择另一个实例。 |
| `channels` | 1–32 个通道，首项为主入口。 |
| `protocol`、`offset` | 协议为 `tcp` 或 `udp`。有符号偏移默认值为零，首项必须为零。每个 `base_port + offset` 应落在 1–65535，协议和端口的组合不能重复。 |
| `priority` | UDP 数据报按 `interactive`、`normal`（默认）、`media` 的顺序出队。 |
| `reliable` | UDP 默认值为 `false`。设为 `true` 后，每个报文在可靠流上按长度分帧，丢包可能延迟后续报文。TCP 只接受这两个 UDP 选项的默认值。 |
| `discovery` | 可选，填写与首通道协议一致的单个 DNS-SD 类型，如 `_studio._tcp.local.`。格式为 `_<name>._tcp.local.` 或 `_<name>._udp.local.`，保留末尾的点。 |

提供方单独选择 **服务链路**。即使设备间强制使用 TCP 直连，两端应用看到的 UDP 通道仍然是 UDP。数据报模式允许丢包和乱序。大报文由 Locall 内部分片，单个报文最大 65,507 字节。详见[传输规格](spec.md#udp-会话与应用适配)。

### 实例发现与固定端口

第一个下划线后的服务标签由 1 至 15 个 ASCII 字母、数字或连字符组成，至少含一个字母。连字符不能位于首尾，也不能连续。

提供方用 `locall adapter instances <id>` 查找声明类型的本机实例。Locall 用回环地址连接所选端口，仅向已授权设备同步服务信息。使用方在整组端口监听成功后，可向同机客户端公告主地址。Apple 平台用 Bonjour LocalOnly，其他平台限定在回环接口。Locall 不转发局域网组播。客户端未收到公告时可手动输入主地址。

[Sunshine 模板](../crates/core/src/adapter/sunshine.json)以 HTTP 47989 为基准。HTTPS 和 RTSP 使用 TCP 偏移 −5 和 +21，视频、控制、音频使用 UDP 偏移 +9、+10、+11。管理页 47990 不在共享范围内。使用这个内置模板时，[桌面发现](../crates/core/src/adapter/discovery/desktop.rs)要求三个 TCP 端口由同一个 `sunshine` 或 `sunshine.exe` 进程监听。媒体套接字可以稍后出现。手动填写 HTTP 端口仍需通过相同的进程检查。

## 判断首包

Bun 分别将 `provider.ts` 和 `client.ts` 打成 ES 模块，写入 `provider_script` 和 `client_script`。可选一方或两方执行。含脚本的包必须有 UDP 通道。同一角色的源码文件和清单内的模块字段只保留一种。

```ts
import type { FirstPacket } from './locall';

const accept: FirstPacket = (packet, channel) => {
  if (channel !== 'osc') return true;
  return packet.length > 0 && packet[0] === 0x2f;
};

export default accept;
```

将示例保存为 `my-osc/client.ts`，与[类型声明](../examples/adapters/supercollider/locall.d.ts)放在同一目录。每个 UDP 通道都会调用脚本，这里只要求 `osc` 通道以斜杠开头。[仓库示例](../examples/adapters/supercollider/provider.ts)还会检查对齐并识别 OSC Bundle。

- 使用方脚本在打开远端 UDP 通道前执行，提供方脚本在首包交给目标前执行。两者都收到报文副本和稳定的通道键。
- 默认导出函数必须同步返回布尔值。`false` 拒绝本次会话。通过后原始首包只交付一次，修改副本不会改变原包。后续报文不再调用脚本，逐条命令的鉴权由应用负责。
- 每个入口按来源 IP 和端口分别建立映射。空闲 60 秒后，再发包会开启新会话。
- 每次调用使用独立的 QuickJS-NG 运行时，堆上限 4 MiB，中断预算 50 毫秒，含模块初始化。每个角色打包为单个模块，最多 256 KiB。宿主不提供文件、网络、子进程或外部模块加载接口。
- 受限构建（包括 iOS Release）拒绝安装含脚本的包，不能运行使用方脚本。只有提供方执行脚本的服务仍可接入。

用开发命令监听文件变更，保存后自动重建并重放样包。第二条命令运行上一步的使用方脚本。每次用 Ctrl+C 退出。

```sh
bun run adapter dev examples/adapters/supercollider
bun run adapter dev my-osc --role client --channel osc --packet 2f737461747573002c000000
```

开发命令依次查找 `LOCALL_BIN`、调试构建和 `PATH` 中的 `locall`。构建和重放不改变已安装的服务。

## 共享示例服务

先用 [CLI](cli.zh-CN.md) 或管理页配对两台设备。以下命令使用已安装的 CLI，也可将 `locall` 替换为 `./target/debug/locall`。在提供方启动 SuperCollider，让它监听 UDP 57110。先查看包内容，再确认安装。

```sh
locall start
locall adapter install artifacts/adapters/supercollider.json --preview
locall adapter install artifacts/adapters/supercollider.json
locall service add --adapter supercollider --name Studio
locall service share Studio
```

预览显示解析后的包和摘要。安装时会加载模块，执行顶层代码。管理页可在 **设置 → 应用适配** 导入 JSON 文件或 HTTPS 链接。CLI 分别从网址预览、安装时会下载两次。需要核对内容时，先下载到本地，再预览和安装同一文件。序列化后的包应控制在 1 MiB 以内。非交互安装含脚本的包需加 `--yes`。

在使用方的管理页接入 **Studio**，或将 `Workstation` 换成提供设备的名称后执行 `locall entry use Workstation Studio`。用 `locall entry list` 查看本地 IP 和端口。

### 验证双向收发

`adapter test` 只验证脚本。要检查到 SuperCollider 的完整链路，在使用方电脑上将下方代码保存为 `probe.ts`，运行 `bun probe.ts 127.0.0.1 57110`，其中 IP 和端口换成入口显示的值。应在同一套接字收到 `/status.reply`。

```ts
import { createSocket } from 'node:dgram';

const [host, port] = Bun.argv.slice(2);
const socket = createSocket('udp4');
const timeout = setTimeout(() => {
  console.error('No reply');
  process.exitCode = 1;
  socket.close();
}, 5000);

socket.once('message', packet => {
  clearTimeout(timeout);
  console.log(packet.toString().split('\0')[0]);
  socket.close();
});
socket.send(Buffer.from('2f737461747573002c000000', 'hex'), Number(port), host);
```

### 批准使用方脚本

示例只含提供方脚本。若包中含使用方脚本，把 `Workstation` 换成提供设备名称，在使用设备上执行第一条命令。审阅返回的 `source` 后，将同一份输出里的 `approval` 值赋给 `APPROVAL`，再执行第二条命令。

```sh
locall entry use Workstation Studio --review-script
locall entry use Workstation Studio --approve-script "$APPROVAL"
```

批准适用于同一提供设备上使用该包版本的所有服务。CLI 绑定提供设备、整包摘要和已审阅脚本摘要（`client_digest`）。任一项变化都需重新审阅。使用方按需获取源码并校验 BLAKE3 摘要。服务目录只提供使用方脚本，导出整包则包含两侧脚本。

### 服务换版

先安装新包。Locall 将解析后的适配包用 Serde 重新序列化并计算 BLAKE3 摘要。已有服务仍绑定原摘要，即使版本号相同也不会自动换版。用 `locall adapter list --json` 查看完整摘要并分别设置 `NEW_DIGEST` 和 `OLD_DIGEST`。

```sh
locall adapter list --details
locall service update Studio --adapter "$NEW_DIGEST" --preview
locall service update Studio --adapter "$NEW_DIGEST"
locall adapter export "$NEW_DIGEST" -o studio.json
locall adapter remove "$OLD_DIGEST"
```

仅修改基准端口会保留共享，使用方的入口组跟随新端口。同一应用新增通道时，原授权和有效分享链接也可能涵盖新增端口，更新前请检查共享名单。更换应用 ID 或已有通道的协议会使授权失效。适配包换版会重建 UDP 会话。需要确认的更新在非交互执行时加 `--yes`。旧版本没有服务引用后才可移除。

## 排查接入问题

| 现象 | 检查项 |
| --- | --- |
| `GROUP_CONFLICT` | 所有通道必须在同一个回环 IP 上使用声明的端口。释放冲突端口，整组重试。 |
| `ADAPTER_APPROVAL_REQUIRED` | 在要求批准的设备上检查安装内容或使用方脚本。 |
| `ADAPTER_SCRIPT` 或 `ADAPTER_SCRIPT_TIMEOUT` | 用相同的角色、通道和报文重放。检查导入、返回值、模块初始化工作量和内存分配。 |
| 样包通过，应用无回复 | 检查目标的 UDP 监听、服务实际基准端口和发送端接收回复的套接字。对照 `entry list --details` 和 `service grants Studio --details`。 |

[清单校验](../crates/core/src/adapter.rs) · [脚本宿主](../crates/core/src/adapter/script.rs) · [UDP 会话](../crates/core/src/transport/services/udp.rs)
