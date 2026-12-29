# Locall from the terminal

[Locall](../README.md) · [简体中文](cli.zh-CN.md) · [App guide](guide.md) · [Network specification (Chinese)](connectivity.md)

Run `locall start` on your desktop to manage services from a terminal. Run `locall` for a quick guide or add `--help` to any command.

| Everyday task | Command |
| --- | --- |
| Choose what to share and with whom, or save it for later | `locall service add` |
| Paste a share link, pair a device or resume verification | `locall pair` |
| Use a service you have access to | `locall entry use` |
| Find a local URL, address or Moonlight host | `locall entry list` |
| Check or switch paths for an active service | `locall links --choose` |

## Share across two devices

Suppose **Workstation** runs a website on port 8080. Create a service named **Docs**, then send the link or show the QR code.

```sh
locall service add http://localhost:8080 --name Docs
locall service share Docs --link --qr
```

On **Laptop**, run `locall pair` and choose **Paste an invitation or service link** to keep the link out of shell history. Scripts can pipe the link into `locall share accept -`. Add `--preview` to [preview the service](../SECURITY.md#who-gets-access). This contacts the provider without using a slot.

Open the local URL shown in the terminal. If the port is busy, accept the suggestion or run the printed `locall entry use` command. Change `--port ENDPOINT=PORT` to choose another local port. Workstation keeps using 8080. Opening the link again reuses your local address.

- For a group, use `locall service share Docs --link --limit 5`. The default limit is one device. Each device counts once.
- Set `--duration` to `1h`, `1d` (default), `7d` or `permanent`. Temporary access starts when you create the link. Claim permanent access within one day.
- On the same network, you can add `--lan`. If the QR code won’t fit in your SSH window, run `ssh Workstation 'locall service share Docs --link --qr-file -' > share.png` locally.
- For paired devices, run `locall service share Docs Laptop` on Workstation and `locall entry use Workstation Docs` on Laptop. Omit the device name to choose how to share.

## Pair devices you use regularly

Run `locall pair invite --qr` to create a pairing invitation. On the other device, run `locall pair` to accept it within ten minutes. Compare the codes and confirm on both devices.

### Pair nearby

Run `locall pair open` on one device and `locall pair nearby` on the other to choose a device. In a script, use `locall pair nearby --json` to list devices and `locall pair nearby --peer NODE_ID` to select one. If multicast is blocked, use `locall pair invite --lan --qr` instead.

### Pair by address

On the device with a public IP or DDNS name, enable a fixed direct port and open pairing. TCP and UDP share port `13132` by default. The other device needs TCP access to that port for initial pairing.

```sh
locall settings set --direct-port
locall forwarding restart
locall pair open
```

On the other device, run `locall pair connect nas.example.org`. If your router maps external port `4600`, use `nas.example.org:4600`. Compare and confirm the codes on both devices. The device that initiated the connection saves the address.

## Manage access

Substitute your names and IDs in the examples. Most service and device selectors accept a unique name, device alias or ID prefix of at least eight characters. Both `share close` and `share revoke` also accept the original link.

| On the provider | Command |
| --- | --- |
| List local services and recipients | `locall service list` |
| See share links for Docs and who claimed them | `locall share list --service Docs` |
| Stop new claims and keep existing access | `locall share close ID` |
| Revoke access for Laptop only, without freeing its slot | `locall share revoke ID Laptop` |
| End a share and revoke all access granted through it | `locall share revoke ID` |
| See who has access, who is connected and who is using the service | `locall service grants Docs` |
| Inspect device IDs, traffic and recent access | `locall service grants Docs --details` |
| Disable or enable a service for all recipients, keeping grants | `locall service update Docs --enabled false` or `--enabled true` |
| Change a regular service’s port and keep sharing | `locall service update Docs --target http://localhost:8081` |
| Share a fixed SSH port | `locall service add 22 --fixed --name SSH`, then `locall service share SSH` |
| Preview who would lose access after a fixed port change | `locall service update SSH --target 2222 --preview` |
| Follow a desktop program’s TCP ports | Use `locall programs` to find the executable path, set `PROGRAM` to that path, then run `locall service add --program "$PROGRAM" --name Editor` |
| Group several ports in one service | `locall service add --name Tools --endpoint Web=8080 --endpoint OSC=udp://57110` |
| Find and use a Sunshine instance | `locall adapter instances sunshine`, then `locall service add --adapter sunshine --base-port 47989 --name Games` |
| Stop sharing Docs with Laptop only | `locall service unshare Docs Laptop` |

When both TCP and UDP listeners use the same port, Locall asks which app protocol to share. Scripts can specify `tcp://8080` or `udp://8080`. A port with no matching listener defaults to TCP.

Changing a fixed port requires sharing again. Review the preview and repeat without `--preview`. Changes that remove grants or adopt another adapter revision require confirmation. For scripts, pass `--yes` after review.

| On the receiver | Command |
| --- | --- |
| Refresh shares from one device | `locall service remote Workstation --refresh` |
| Inspect entry IDs, channel addresses and connection details | `locall entry list --details` |
| Watch the current path and live traffic for Docs | `locall entry list --service Docs --watch` |
| Free or restore all local ports for a service using any of its entry IDs | `locall entry update ID --service-enabled false` or `--service-enabled true` |
| Pause or resume just one entry | `locall entry update ID --enabled false` or `--enabled true` |
| Change an independent entry’s local port | `locall entry update ID --port 18080` |
| Remove a local entry and keep the provider’s grant | `locall entry remove ID` |

For a ready entry named SSH, `--details` includes a command with the actual local port. For SMB on a custom port, check that your client lets you enter a port.

For an application template, pause, resume and remove apply to the entire group. To add a Moonlight host, enter just the host for the default port. For a custom port, copy the full address shown.

If an entry needs a client script, add `--review-script` to `locall entry use`. Read the source, then repeat the command with `--approve-script` and the `approval` value from that review.

## Check quality and choose a link

Use the service once, then run `locall links --choose`. Choose the service and peer to see the current path and why Locall chose it. **Check paths without switching** measures latency. If an alternative works, keep the current path, switch for this session or pin the alternative.

| What to check | Command |
| --- | --- |
| Who is using Docs and how much traffic is flowing | `locall service grants Docs --watch` |
| Current paths, selection reasons, per-port latency, TCP retransmissions and write delays | `locall links --paths` |
| Device control requests, current IPv6 route and path changes | `locall links --history Laptop` |
| Latest TCP attempt and reasons for path changes in the last 15 minutes | `locall links --history Laptop --service-id ID --direction incoming` |
| Peer reachability and access to its service directory | `locall links --check Laptop` |
| Listeners, address mappings and relay status | `locall links` |
| Latency to a relay after login with this node’s identity | `locall links --probe-relay HOST` |
| Retry pending connections after a network change | `locall links --reprobe` |

For history, use the **full service ID**. On the provider, get `id` from `locall service list --json` and use `incoming`. On the receiver, get the service ID from `locall entry list --details` and use `outgoing`. Omit both service options to inspect the device control connection.

`--history` shows the last TCP attempt and the latest six path changes. Include `--service-id` and `--direction` for that service’s result. A successful connection to a fixed listener shows which device accepted it and on which port. The **receive gap** spans the last service data received before a path loss and the first data received afterwards. It can include app idle time. **Time on relay** measures how long the connection used a relay. Add `--json` for all samples.

**Current IPv6 route** shows the next hop and the routers advertising your public prefix. In `--json`, `ipv6_route.prefix.next_hop_advertises` is `false` when only other routers advertised the prefix. A missing value means there is too little information to tell.

Use `--paths` to see the active path, port pairs and any pending retry on the initiating device. A service may still use a relay when the device’s TCP connection is ready.

### Choose a service path

**The provider sets the limits.** The default, `--link auto`, allows direct UDP, direct TCP and relays. Use `locall service update Docs --link tcp` to require direct TCP. Use `udp` or `relay` to require direct UDP or a relay. Changing this limit disconnects this service’s active sessions and clears its pins.

**Either device can choose an allowed path.** The choice applies to both directions of this service between these two devices. Copy the full path ID `SESSION.PATH` from `locall links --paths`. The part before the dot is the connection ID `SESSION`. Get fresh IDs after reconnecting.

| Command | Effect |
| --- | --- |
| `locall links --probe SESSION.PATH` | Measure round-trip time to the peer over an open path |
| `locall links --try tcp SESSION` | Check direct TCP. Use `tcp6`, `tcp4`, `udp6` or `udp4` to specify the transport and IP version |
| `locall links --try relay SESSION` | Check the full service path to the peer through a relay |
| `locall links --try udp-new SESSION` | Check a new client source port while using direct UDP |
| `locall links --select SESSION.PATH` | Switch until the path closes or the connection ends |
| `locall links --pin SESSION.PATH` | Pin the transport and IP version, or the relay. Use an allowed fallback until the pinned path recovers |
| `locall links --prefer SESSION tcp` | Save TCP first. Try direct TCP, then a relay, then direct UDP |
| `locall links --optimize SESSION` | Reevaluate paths using the saved preference while keeping manual choices |
| `locall links --auto SESSION` | Clear temporary choices and pins. Keep the saved preference and provider limits |

`--probe` and `--try` leave traffic on its current path. For example, try `tcp6` on one service while another uses TCP over IPv4. Use the returned path ID with `--select` to switch just that service. A temporary choice takes priority over a pin, and a pin takes priority over a preference.

With `--link auto`, new shares default to `latency`, including after you revoke and restore access. Existing shares keep their preference, including `direct`. Run `locall links --prefer SESSION latency` to use the recommended setting. Changing the preference preserves manual choices.

With `latency`, Locall compares paths with live traffic only if data keeps backing up. With `bandwidth`, it also compares speeds during sustained transfers. You can also choose `direct`, `tcp` or `relay`. Locall skips speed comparisons while interactive or media channels are active.

During a trial, choose **Keep for this session** in `locall links --choose` or run the `--select` command shown by `locall links --paths`. You can also select a different path. Either choice ends the comparison for this service.

`--paths` and `--history` show the outcome. If real-time traffic starts, Locall stops comparing and stays on the current path. It returns to the previous path if the speed gain is unclear or sampling failed. Without a comparable result, it can try again if data keeps backing up.

### Measure throughput

Start a test on either device. Run `locall service measure Docs Laptop` on the provider or `locall entry measure` on the receiver to choose a service.

The result reports latency, available port count and throughput in both directions from the initiator’s perspective. Use `--sustained` for up to eight seconds per direction. Each node can participate in one test at a time. Test traffic uses the service connection without calling the app.

### Combine direct ports

On the provider, run `locall service update Docs --parallel 2` to try two direct port pairs for one transfer. Use `4` for up to four or `1` to return to the default. This reconnects only this service. Locall favors faster delivery and can leave a slow port idle. Real-time datagrams stay on the primary path. A relay uses one path.

### Optional tuning

Save and review changes first. Restarting forwarding applies all pending network settings and interrupts active transfers. If forwarding is stopped, the next start applies them.

```sh
locall settings set --congestion bbr3 --tcp-congestion cubic --relay-congestion auto
locall settings show
locall forwarding restart
```

`--congestion` sets the local QUIC sender default. Direct TCP and relay paths each accept `auto`, `bbr3` or `cubic`. Auto follows the default, using CUBIC when the default is Brutal. The OS manages the underlying TCP congestion control.

Each service can override local defaults. To target 20 Mbps over direct UDP and use BBR3 over direct TCP from Workstation to Laptop, run the first command on Workstation and the second on Laptop.

```sh
locall service tune Docs --congestion brutal --upload 20Mbps --tcp-congestion bbr3
locall service tune Docs --device Workstation --congestion brutal --download 20Mbps
```

On Workstation, use `locall service tune Docs` to see settings and which values are inherited. Add `--inherit tcp-congestion` to restore only the TCP setting or `--reset` to restore all local defaults for this service. Changing the effective settings can reconnect this service.

## Run and administer a node

- `locall open` starts or reuses the desktop node and opens its dashboard. `locall run` runs in the foreground.
- `locall status` shows the running node’s version and state. `locall --version` shows the installed CLI version. Restart the node after an upgrade.
- `locall forwarding stop` keeps management available. `locall forwarding start` resumes. `locall stop` exits the process.
- `locall settings set --start-on-boot true` starts Locall at login. `locall settings show --json` reports the system registration in `start_on_boot`, or `null` if the check fails.
- `locall settings set --listen 127.0.0.1:14141` changes the dashboard address. Apply it with `locall restart`. The default port is 13131.
- `locall password` sets or changes the admin password. Use `locall recover-password` locally with the node stopped for recovery. [Desktop hosting](../packaging/README.txt) covers startup and services.
- To manage another node, configure HTTPS on it with `run --allow-lan --listen <IP:port> --tls-cert <cert.pem> --tls-key <key.pem>`. Run `locall --url https://host.example.org:13131 device list` and enter the admin password. Use `--ca-cert` for your own CA. Entries belong to the managed node.
- `locall diagnostics -o report.json` exports a snapshot. Review device names, IDs, service labels, addresses and errors before sharing it.

## Connectivity and private infrastructure

### Local network and fixed addresses

Run `locall settings interfaces --json` to see which outbound networks this node supports. Save changes together and run `locall forwarding restart` once to apply them to a running node.

| Task | Command |
| --- | --- |
| Prefer a physical network or follow system routing | `locall settings set --egress prefer-physical` or `--egress system` |
| Keep Android forwarding off mobile data | `locall settings set --egress prefer-physical --cellular never` |
| Use one interface | `locall settings set --egress-interface ID` |
| Stop LAN discovery, enabled by default | `locall settings set --lan-discovery false` |
| Set a custom direct port | `locall settings set --direct-port 4600`. Use `0` to turn it off. |

With `--egress prefer-physical` on Android, `--cellular fallback` (the default) uses mobile data only when both Wi-Fi and Ethernet are disconnected. Choose `auto` to follow Android’s recommendation or `never` to wait for Wi-Fi or Ethernet. Run `locall status` to see the forwarding state and selected network.

For a paired device, run `locall device addresses Workstation --set nas.example.org --set 192.168.1.20` to replace the addresses saved here. Omit the options to view the list or use `--clear` to clear it. For IPv6, use `2001:db8::20` or `'[2001:db8::20]:4600'` with a custom port.

### Discovery and relays

Default mode uses public iroh services. To add your own [relay and discovery service](../cloudflare/README.md), use the following on each node. Hybrid publishes the device ID and relay URL to both sets of services.

```sh
locall settings set --infrastructure hybrid \
  --relay https://relay.example.org --discovery https://relay.example.org/pkarr
locall forwarding restart
```

Repeat `--relay` or `--discovery` to replace a list. Omitted settings are retained. Other devices may receive the full relay URL. Omit credentials, query strings and fragments. This example uses a private relay and disables remote discovery, QAD and STUN. [DNS and other network checks](../SECURITY.md#what-travels-over-the-network) may still run. Save it as `network.json`, run `locall settings set --file network.json`, then `locall forwarding restart`. Allow all participating devices on the relay.

```json
{
  "infrastructure_mode": "private",
  "relay_urls": ["https://relay.example.org"],
  "discovery_urls": [],
  "address_probes": { "mode": "disabled" },
  "proxy_url": ""
}
```

### UDP address discovery and proxies

- Choose `--probe auto` for automatic address discovery or `--probe disabled` to disable both QAD and STUN. Set `--probe quic://qad.example.org:7842 --probe stun://stun.example.org:3478` to use your own servers. Probes use the direct UDP socket and carry no service traffic.
- `--proxy http://127.0.0.1:8080` sets an HTTP(S) proxy for Pkarr and relay connections. The proxy must support CONNECT and WebSockets for the relay. DNS, UDP probes and direct connections bypass this setting. Leave out credentials and paths.
- To restore defaults, run `locall settings set --infrastructure default --probe auto --clear-proxy` followed by `locall forwarding restart`. Your custom relay and discovery lists stay saved.

## Automation

In scripts, use `locall pair list --json` to check pending tasks, then run `locall pair confirm PAIRING_ID` on both sides once you have verified the codes. For port conflicts, the receiver can add `--port ENDPOINT=PORT` to choose a local port.

`--json` writes results to stdout. Command failures produce `code` and `message` on stderr. With `--watch --json`, read one snapshot per line. Use `code` for decisions and keep IDs intact. `locall completion bash` generates Bash completions. See `locall completion --help` for other shells.

Language precedence is `--lang`, `LOCALL_LANG`, the saved user preference, then the system language. `locall lang en` and `locall lang zh-CN` persist a choice. `locall lang auto` clears it. `locall lang --json` reports the preference, effective language and source.
