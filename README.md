<h1 align="center">
  <img src="branding/locall.svg" width="42" height="42" align="absmiddle" alt="">
  Locall
</h1>

<p align="center"><strong>Remote services, local access.</strong><br>No public IP or VPN required.</p>

<p align="center">
  <a href="https://locall.eztools.fun/en/">Website</a> ·
  <a href="#install">Download</a> ·
  <a href="docs/guide.md">Guide</a> ·
  <a href="SECURITY.md">Security &amp; privacy</a> ·
  <a href="README.zh-CN.md">简体中文</a>
</p>

Browse your home photo library on the go, SSH into your workstation, or share a preview site with a teammate. Locall gives each shared TCP or UDP service a **local address** you can use in your usual browser, terminal, or app.

![A laptop sharing a site on port 8080 and a phone opening it at http://127.0.0.1:8080 through Locall](docs/images/locall-en.png)

- **Choose who gets access.** Share a link or pair your devices. Set a time limit, cap the number of devices, and revoke access individually.
- **Keep your VPN connected.** Locall encrypts traffic between devices, whether the connection is direct or relayed. No account or server setup required.

## Install

Install Locall on **both devices**. For portable builds, checksums, and earlier versions, see [GitHub Releases](https://github.com/shengyusi-SYS/locall/releases).

| Platform | Latest stable release |
| --- | --- |
| Windows | [x64 installer](https://github.com/shengyusi-SYS/locall/releases/latest/download/Locall-windows-x64.exe) |
| macOS | [Apple silicon](https://github.com/shengyusi-SYS/locall/releases/latest/download/Locall-macos-arm64.pkg) · [Intel](https://github.com/shengyusi-SYS/locall/releases/latest/download/Locall-macos-x64.pkg) |
| Debian / Ubuntu | [x64](https://github.com/shengyusi-SYS/locall/releases/latest/download/Locall-linux-x64.deb) · [arm64](https://github.com/shengyusi-SYS/locall/releases/latest/download/Locall-linux-arm64.deb) |
| Other Linux | [Portable archives](https://github.com/shengyusi-SYS/locall/releases) · [Setup](packaging/README.txt) |
| Android | [arm64 APK](https://github.com/shengyusi-SYS/locall/releases/latest/download/Locall-android-arm64.apk) |
| iOS | [Build and sign with Xcode](mobile/README.md#ios). Forwarding can pause when iOS suspends Locall. |

Open Locall from the app menu or run `locall open`. On a headless server, run `locall start`.

## Quick start

To open a site on your phone, first check that `http://localhost:8080` works on your laptop. Enable forwarding in Locall on both devices.

1. On your laptop, select **Share service**, enter `http://localhost:8080`, and choose **Create and continue**.
2. Choose how long to grant access and select **Create link**. By default, one device gets 24 hours of access from the moment you create the link.
3. On your phone, choose **Receive invitation**, scan the QR code, and tap **Connect and open**.

Bookmark the URL under **Local entry**. Locall tries the original port first and suggests another if it’s busy.

<details>
<summary>Share the same site from the terminal</summary>

On the laptop, run these commands instead of steps 1 and 2.

```sh
locall service add http://localhost:8080 --name Preview
locall service share Preview --link --qr
```

Scan the QR code on your phone, or run `locall pair` on another computer and choose **Paste an invitation or service link**. See the [CLI guide](docs/cli.md) for more options.

</details>

## More ways to use Locall

- [Pair devices you use regularly](docs/guide.md#pair-devices-you-use-regularly) to share more services without sending a link each time.
- [Check who gets access](SECURITY.md#who-gets-access) and [try revoking it](SECURITY.md#check-access-yourself).
- [Share a program or use a template](docs/guide.md#choose-what-to-share) to follow a changing port or connect Moonlight to Sunshine.
- [Check a slow connection](docs/guide.md#change-the-connection-only-if-needed) to see latency and loss, test throughput, or try another path.
- [Host your own discovery and relay](cloudflare/README.md) on Cloudflare, alongside the public infrastructure or on its own.

## Run from source

Install Git, Bun, Rust 1.98+ and a native build toolchain. From the repository root, run the following command.

```sh
bun run dev
```

Open the Vite URL printed in the terminal. To run alongside an installed copy, set `LOCALL_DATA_DIR` to a separate directory and `LOCALL_DEV_LISTEN` to a free address such as `127.0.0.1:14141`.

Developer docs in Chinese · [Build and packaging](docs/development.md) · [UDP adapters](docs/udp-adapters.md) · [Specification](docs/spec.md)

## License

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
