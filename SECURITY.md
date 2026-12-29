# Security and privacy

[Locall](README.md) · [简体中文](SECURITY.zh-CN.md) · [User guide](docs/guide.md) · [Report privately](https://github.com/shengyusi-SYS/locall/security/advisories/new)

Before sharing a service, check what someone can do when connecting from the host itself. **If an admin panel trusts anyone connecting from localhost, a recipient may get those same privileges.** Keep the application’s own sign-in and access controls enabled.

## Updating from 0.2.0

- **If you open shared sites**, update Locall on the device running the dashboard. Restart Locall and reopen the dashboard from the tray or with `locall open`. Sign in again for remote management. Pairings, permissions and local ports stay in place.
- **If you share sites**, update the provider. This limits the URL shown to new recipients before they get access, even on older clients. Remove sign-in tokens from URLs before sharing. If a link already contained a secret, replace that secret in the original app.

[Browsers share cookies across ports](https://www.rfc-editor.org/rfc/rfc6265.html#section-8.5). From 0.2.1, the dashboard requires both its cookie and a separate value sent only to its own API. A forwarded website cannot manage Locall with the cookie alone. Other sites on the same host can still receive each other’s cookies. Use separate browser profiles for sites you don’t trust with each other’s data.

If you still use 0.2.0, open the dashboard in a separate browser profile. If an untrusted site was open in the same profile, disable its entry, close both pages and use `locall password` to invalidate those sessions before reopening.

## Who gets access

| Action | What it allows |
| --- | --- |
| Pair devices | Both sides check and confirm the same code. Pairing alone grants no services. The provider chooses what to share with the paired device. |
| Send a share link or QR code | Anyone with a valid link can claim the service while a slot remains. The provider won’t get another approval prompt. By default, one device gets access for 24 hours from creation. To choose the recipient, pair first and select the device. |
| Open an invitation | With forwarding on, opening a link can contact the provider before you confirm. Both sides can learn each other’s device ID and display name. A preview uses no slot. With a provider running 0.2.1, a new recipient sees the site’s origin. Access grants reveal the full starting URL. Older providers may include it in previews. Remove sign-in tokens before sharing. |
| Connect locally | Entries listen on loopback. Other programs on the same device that can reach the port can use the entry. Sharing a website gives access to its service port. The path in the URL only selects the starting page. |

In the [share link details](docs/guide.md#manage-a-share-link), **Stop claims** keeps existing access. **Revoke access** disconnects one recipient. **End share** revokes all access granted through that link. Independent grants remain valid. Disabling a service pauses access and keeps its grants for when you re-enable it.

Review recipients before editing ports, adding channels or switching adapter versions. Existing grants can follow those changes. A **Fixed port** shares whichever program listens on that port.

## What travels over the network

[iroh](https://docs.iroh.computer/deployment/security-privacy) encrypts forwarded traffic between the two Locall nodes, including over relays. The connections from the client to its local entry and from the provider to the target use the original application protocol.

| Who | What they can see |
| --- | --- |
| Nearby devices | While forwarding is on, mDNS advertises a stable device ID, local address, port and pairing window status by default. Turn off **Settings → Network → Local discovery** and apply the change. App adapters have separate discovery settings. |
| The other device | Direct connections reveal network addresses. LAN invitations include local addresses. If you enable a fixed direct port, anyone who can connect to it can learn the device ID. |
| Discovery and address probe operators | Locall uses public iroh infrastructure by default. Discovery services can see device IDs being published or looked up and published relay URLs. Address probes reveal the source IP, port and request time. |
| Relay operators | Relays can observe connection addresses, routing IDs, timing and traffic volume. They cannot read the encrypted application data. |

[Private mode](docs/cli.md#discovery-and-relays) limits the relays and remote discovery services Locall uses. The full relay URL can appear in discovery records or invitations. Use a shareable address. Locall rejects credentials, query strings and fragments in relay URLs. DNS lookups, connectivity checks and direct connections can still generate network traffic. Locall follows system routing by default. **Prefer physical networks** can route some traffic outside a VPN.

## Data on your device

- **Identity and history** are local. Desktop builds store the identity key in the data directory. Mobile builds use OS-protected credential storage. The node keeps device relationships, addresses, services, grants, claim records and settings. Revoking access can leave a claim record. Keep the data directory private, as it also contains management credentials.
- **Dashboard access** defaults to the local machine. Remote access requires explicit setup, HTTPS and the admin password. Changing the password preserves the host’s local sign-in capability. Admins can inspect service settings and program arguments available to the OS account. Check names, IDs, addresses and error messages before sending diagnostics.
- **Mobile QR scanning** uses [Google ML Kit](https://developers.google.com/ml-kit/terms). Images are processed on the device. The SDK may send device, app and performance metrics to Google.
- **Incoming shares** keep up to 32 pending invitation links. Locall extracts the link and removes it from the list after you handle it. On iOS, the share extension saves it in the device keychain until you open the app to continue.
- **Third-party adapters** can run scripts on a copy of the first packet in a UDP session. Approving a client script applies to other services from that provider using the same package version. Install or approve packages only from sources you trust.

## Check access yourself

Use two test devices for the first two checks and a third device for the group check. Pair the first two, then create services A and B on the provider using test data.

1. Share only A. Refresh **Shared with you** on the other device. Check that only A appears, connect and confirm data arrives.
2. Keep the connection open and choose **Stop sharing** for that device. The connection should close and the old entry should refuse new connections. Keep the target running and avoid cached responses if testing a website.
3. To check group access, create a link for A with two slots. After one device claims it, select **Stop claims**. A second recipient should be unable to claim it, while the first can still connect. Select **Revoke access** to disconnect the first.

[Automated checks and scope (Chinese)](docs/security-checks.md) · [Public release build](https://github.com/shengyusi-SYS/locall/actions/workflows/release.yml)

## Reporting a security issue

[Send a private report on GitHub](https://github.com/shengyusi-SYS/locall/security/advisories/new). Include the affected versions, platforms, which device provided the service, and what you expected and observed. Use test data and remove working links, QR codes, credentials and personal details. Please keep reproduction steps out of public issues.
