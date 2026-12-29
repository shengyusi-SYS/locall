# Use a shared service

[Quick start](../README.md) · [简体中文](guide.zh-CN.md) · [CLI](cli.md) · [Security and privacy](../SECURITY.md)

Open the service under **Shared with you** and enter the **Local entry** address in your app. Keep the original service running on the other device and enable forwarding on both.

```mermaid
flowchart TB
  A["Browser on the phone"] -->|"127.0.0.1:18080"| B["Locall on the phone"]
  B <-->|Encrypted connection| C["Locall on the computer"]
  C -->|"localhost:8080"| D["Website on the computer"]
```

Locall tries the original port first. Here the phone was already using `8080`, so the user accepted `18080`. The site still runs on `8080` on the computer. If you manage another device remotely, the entry belongs to that device.

## Choose what to share

| You want to… | On the providing device | In the receiving app |
| --- | --- | --- |
| Preview a page or call an API | Choose **Service** and enter a clean URL such as `http://localhost:8080`. Publish container ports to the host first. | Tap **Open** or copy the URL. The app still controls redirects, accepted hostnames and TLS certificates. |
| Use SSH, a database or a file server | Share the service port. For SSH this is often `22`. | Copy the host or port from the entry’s **…** menu. Try `ssh -p 2222 user@127.0.0.1` if the entry uses `2222`. Check that your client accepts a custom port, especially for SMB. |
| Follow a desktop app that changes ports | Choose **Program** and select its executable. Narrow the match with arguments or a working directory if necessary. | Reuse the entry. If several TCP listeners change at once, the provider may need to match them. |
| Share whatever owns a port | Choose **Fixed port**. Changing its target requires sharing again. | Connect to the saved entry while the target is running. |
| Stream a game | On the Sunshine computer, choose **Share service → Template → Sunshine** and select an instance. | Select the host in Moonlight or use **Copy host** in Locall to add it manually. Complete Moonlight’s own PIN pairing. |
| Use a custom UDP app | Start with a UDP target. Use an adapter for a group of fixed ports, local discovery or a first-packet rule. | Connect to the displayed local address. Only configured discovery records are reproduced. |

**Service** is the default. Edit its existing targets to move ports and keep sharing. On desktop, Locall checks local listeners when you enter a port. Choose the app protocol if both TCP and UDP are present. If nothing is listening, Locall assumes TCP. Specify UDP explicitly in that case.

## Send or receive a share link

Anyone who gets the link can claim a slot. To share with a specific device, [pair it first](#pair-devices-you-use-regularly). Sharing a site opens its service port, including other paths. Keep [your application’s sign-in](../SECURITY.md) enabled and remove login tokens from the URL.

1. Under **On this device**, choose **Share → Share link** next to a service. For a new service, choose **Share service**, enter the target and select **Create and continue**.
2. Choose an **Access duration**. The **Device limit** defaults to one. Raise it to share with a group. Choose **Create link**, then send the link or show the QR code. You can leave the page once you’ve sent it. Keep forwarding and the original app running.
3. On the receiving device, open the link or use **Receive invitation** to scan a code, paste a link or paste a QR image. Check the service and provider, then follow the prompt to open the site, copy the address or view app setup. On iOS, open Locall after sharing a link into it.

By default, the link and access expire one day after you create the link. You can also choose one hour or seven days. For **Ongoing** access, recipients must claim the link within one day and can keep using the service until you revoke access.

### Manage a share link

Under **Share links** in the service details, choose a link to see who claimed it. Each device counts once. Previews don’t count. Devices that already have access keep their original permissions and expiry dates without using a slot.

- **Stop claims** blocks new claims. Devices that claimed the link can keep using the service.
- **Revoke access** removes access for one device. Its slot stays used and the device can’t claim the same link again.
- **End share** disables the link and revokes all access granted through it.

## Pair devices you use regularly

To share more services with the same device, choose **Send invite** and open the invitation on the other device within ten minutes. Compare the codes and confirm on both devices. Next time, choose **Share → Paired devices**. The recipient can choose **Connect** under **Shared with you**.

**On the same network**, open **Receive invitation** on both devices. Choose **Pair** next to the other device under **Nearby devices** and compare the codes. If the list is empty, choose **Send invite → Local network invite** on one device.

**With a public IP or DDNS name**, enable **Settings → Network → Fixed direct port** on that device. Save and apply, then open **Receive invitation**. On the other device, enter the IP or domain under **Receive invitation** and choose **Pair by address**. The default port is `13132`. Include a different external port as in `nas.example.org:4600`. You can also [use the CLI](cli.md#pair-by-address).

To add or change an address, open the other device’s details and edit **Fixed addresses**. Locall looks up the domain again when reconnecting and can still use other paths.

## Manage access

### Temporarily disable a service

Open the service on the home screen.

- **Use on this device** · Turn this off to free all local ports for a service shared with you. For a service with multiple ports, you can also pause a single entry from its **…** menu.
- **Offer this service** · Turn this off to end current sessions and stop new connections. Recipients release their local ports when they sync. The target app keeps running.

Turning the service back on keeps access grants and reuses the saved addresses. Individually paused entries stay paused. Ordinary entries listen even when idle so apps can connect at any time.

### Pick up where you left off

- **Connection pending** · Reopen the share link. If a port is taken, accept the suggested local port or enter another. Review any pending adapter script. For device pairing, resume verification from the home screen.
- **Only some devices received access** · Choose **Retry sharing** for the devices that failed. If you closed the dialog, choose **Continue** on the home screen. Review the target and devices again if the target changed.

### See who is using a service

Select a device in the sidebar or the mobile device picker to see what you share with each other. Aliases set under **Device details** are local to your device.

On the providing device, open **Devices with access** in the service. **Authorized** means a device can connect. **Idle** means a link is open with no app using it. **In use** means an app has an active connection. Expand a device to see traffic and recent access, or choose **Stop sharing** to revoke access for that device. Share with it again to restore access.

## Find the first failing step

| Symptom | What to check |
| --- | --- |
| Nearby device missing | Check forwarding, local discovery and local network permissions on both devices. Guest Wi-Fi may isolate devices. Try a regular invitation. |
| Device online, service missing | Check the device filter and the provider’s grants. Open **Link monitor → Connections** to check whether the device responds. Share a fixed port again after changing its target. |
| Service listed, no local address | Resume the entry or resolve port conflicts. A template needs its whole port group free on one local IP. Sunshine detection expects a matching executable and listeners. |
| Address exists, app fails | Open the target on the provider first. Check the protocol, port and app login, then recent access on both devices. **Connect service** and speed tests check only the link between devices. |
| Direct connection fails or stalls | Inspect the link during use. **Link history** shows latency, loss and path changes over the last 15 minutes. **Speed test** sends extra traffic in both directions. |

## Change the connection only if needed

On the receiving device, find **Service link** in the service details. On the providing device, expand the recipient under **Devices with access**. Either side can choose the path for both directions of this service between these devices. Apps such as SSH keep using their usual protocol.

### Try TCP when UDP downloads are slow

1. Open **Check other paths → Try path → TCP · Auto**. To check a particular network, pick **IPv4** or **IPv6**. The service stays on its current path during the check.
2. Check **Last TCP attempt** for the IP version, listener port or failed step. If one device can accept inbound TCP, enable **Settings → Network → Fixed direct port** there and allow that port through its firewall. Connected devices try it automatically.
3. Choose **Switch → Use this session** and compare speeds in your app. **Pin path** keeps the choice for this service. If the pinned path fails, Locall uses another allowed path until it recovers.

If TCP over IPv6 works intermittently, compare the next hop under **Check other paths → Current IPv6 route** after a successful and a failed attempt. When your system reports router advertisements, expand **Discovered routers** to see which router advertised your public prefix.

### Let Locall choose

New shares use **Latency first** (recommended), as do shares you revoke and later restore. Existing shares keep their preference, including **Direct first**.

With **Latency first**, Locall briefly tries another allowed path with your app’s traffic if data keeps backing up. It keeps a path with slightly higher latency if transfers improve noticeably.

Locall skips speed comparisons while an interactive or media channel is active on the same service. If real-time traffic starts during a trial, both devices stop comparing and stay on the current path. They can still switch if it fails.

During a trial, choose **Keep for this session** to stay on the path being tested without changing your saved preference. Or let Locall choose and check **Link history** to see why.

In the preference menu, choose **TCP first** to try direct TCP, then a relay, then direct UDP. Choose **Relay first** to favor relays or **Bandwidth first** for sustained transfers.

Changing the preference keeps manual selections. **Use preference** clears both temporary and pinned paths. When automatic selection is active, choose **Recheck paths** to compare available paths now.

The provider sets **Edit service → Connection limits**. **Auto** lets either side set a preference. **TCP only**, **UDP only** and **Relay only** restrict all connections to that service. Changing modes disconnects the service and clears pinned paths. For large transfers, try increasing the **Direct port limit**. The current link shows how many ports are in use.

## Where to change settings

| Settings tab | What it controls |
| --- | --- |
| **Device & startup** | Device name, ID and startup options. On desktop, Locall keeps running after you close the browser. On Android, forwarding can stay active with notifications off. Stop it in the app. iOS may suspend forwarding in the background. |
| **Network** | Local discovery, fixed direct port, outbound network, discovery and relays, and transport tuning. Local discovery is on by default and exposes the device ID to nearby devices. |
| **App adapters** | Import and manage adapter packages. |
| **Dashboard access** | Admin password and desktop dashboard address. Restart Locall to apply an address change. |

Locall follows system routing by default. **Prefer physical networks** can route connections outside a VPN. In this mode, Android uses mobile data by default only when both Wi-Fi and Ethernet are disconnected. **Use mobile data → Never** makes connections covered by this setting wait for Wi-Fi or Ethernet.

Choose **Save network settings**, then **Restart forwarding to apply**. All pending network changes take effect together. This interrupts active connections. If forwarding is off, changes apply at the next start. To tune a single service, open its **Transport tuning** panel. Choose **Use global settings** to return to the device defaults.

[Path controls and tests](cli.md#check-quality-and-choose-a-link) · [UDP adapter development (Chinese)](udp-adapters.md) · [Run a relay](../cloudflare/README.md)
