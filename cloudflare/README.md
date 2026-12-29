# Locall Relay

[简体中文](README.zh-CN.md)

Run a WebSocket relay and signed Pkarr discovery on one Cloudflare Worker. Deploy once for all participating devices. **Hybrid** adds your services alongside public iroh services. **Private only** restricts relays and remote discovery to the configured sites. DNS and connectivity checks can still make other network requests.

[![Deploy to Cloudflare](https://deploy.workers.cloudflare.com/button)](https://deploy.workers.cloudflare.com/?url=https://github.com/shengyusi-SYS/locall-relay)

## Deploy

1. Open **Settings → Network → Cloudflare relay** in Locall. Select the paired devices and choose **Copy allowlist**. This device is included. To add an unpaired device, copy its full ID from **Settings → Device & startup → Device ID** or `node.device_id` in `locall --json status`.
2. Click **Deploy to Cloudflare**, sign in, connect a Git provider and choose a new Worker name. If the repository name already exists, choose another name.
3. Paste the list into the **`RELAY_ALLOWLIST` secret**. Use comma-separated device IDs, each exactly 64 lowercase hexadecimal characters. Include both ends of every connection. Never enter private keys, invitations or login tokens. Confirm deployment. [Cloudflare provisions the Durable Objects](https://developers.cloudflare.com/workers/platform/deploy-buttons/).
4. On each device, paste the `https://…workers.dev` address into **Cloudflare relay** and choose **Fill network settings**. This adds the Worker root for relay access and `/pkarr` for discovery. If you were using public services, Locall selects **Hybrid**.
5. Choose **Save network settings**. To apply all pending changes now, choose **Restart forwarding to apply**. This interrupts active connections. If forwarding is off, the changes take effect the next time you start it.

## Manage access

To add or remove a device, replace `RELAY_ALLOWLIST` with the complete updated list in the Worker's **Settings → Variables and Secrets**. Use the **Secret** type. Do not commit IDs to Git. A missing or malformed list disables relay and discovery with HTTP 503. The Worker also refuses a conflicting `RELAY_AUTH_TOKENS` binding.

Only allowlisted devices can establish relay sessions or publish records signed with their own key. Anyone who knows a device ID can read its discovery record, which may include network addresses. Records older than 15 minutes are no longer served. Changing the Worker allowlist does not change Locall pairing or service permissions.

## Configure Locall from the CLI

Open the Worker root to inspect a configuration without device IDs. Download `/network.json` from your own Worker, review it and run these commands on each device.

```sh
locall settings set --file network.json
locall forwarding restart
```

The file selects `hybrid` and replaces the relay and discovery lists. For private mode, change `infrastructure_mode` to `private` and review existing probe and proxy settings. Restarting forwarding interrupts active connections.

The Worker handles HTTPS and WebSocket traffic. It does not provide UDP, STUN or QAD. Relay connections can keep Durable Objects active. Check your [Cloudflare usage and pricing](https://developers.cloudflare.com/durable-objects/platform/pricing/) before deployment.

## Check the connection

1. On each device, open **Link monitor → Stations** or run `locall links`. Check relay login and discovery separately. If login fails, verify both IDs in the allowlist. Use `locall links --probe-relay HOST` with the Worker hostname to measure latency from this device to the Worker.
2. To check the path between devices, open an active [service link](../docs/guide.md#change-the-connection-only-if-needed) and choose **Check other paths → Try path → Relay**. Check the relay hostname in the path list. In **Hybrid** mode, Locall may find another relay.

## Development and licensing

Use Node.js 26 and `npm ci`. Put a local allowlist in an ignored `.dev.vars` file using `.dev.vars.example` as the format. Run `npx wrangler dev --local` for local testing or `npx wrangler deploy --dry-run` to bundle.

[MIT](LICENSE). The WebSocket v2 relay comes from [thibmeu/iroh-relay](https://github.com/thibmeu/iroh-relay/tree/e4ae5e561b49d5fa461e766e984025968be8f5a5) under its [MIT license](NOTICE.txt), also served at `/license`.
