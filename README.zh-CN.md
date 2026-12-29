<h1 align="center">
  <img src="branding/locall.svg" width="42" height="42" align="absmiddle" alt="">
  Locall
</h1>

<p align="center"><strong>远程服务，就是本地服务。</strong><br>无需公网 IP，不占用系统 VPN。</p>

<p align="center">
  <a href="https://locall.eztools.fun/">官网</a> ·
  <a href="#安装">下载</a> ·
  <a href="docs/guide.zh-CN.md">使用指南</a> ·
  <a href="SECURITY.zh-CN.md">安全与隐私</a> ·
  <a href="README.md">English</a>
</p>

出门用手机看家里的相册，用 SSH 连回工作站，或把开发中的网页分享给同事。Locall 会在接收设备上为每个共享的 TCP 或 UDP 服务分配一个**本机地址**，用熟悉的浏览器、终端或应用就能访问。

![笔记本共享 8080 端口上的网页，手机通过 Locall 在 http://127.0.0.1:8080 打开](docs/images/locall-zh-CN.png)

- **只分享选中的服务。** 可以发送链接，也可以直接共享给已配对设备。访问时长和领取台数由你决定，随时能单独撤回某台设备的权限。
- **跨网络自动连接。** 无论直连还是经中继，Locall 都会加密两个节点之间的转发流量。无需注册账号或自建服务器。

## 安装

在**两台设备**上安装 Locall。便携包、校验值和历史版本见 [GitHub Releases](https://github.com/shengyusi-SYS/locall/releases)。

| 平台 | 最新稳定版 |
| --- | --- |
| Windows | [x64 安装程序](https://github.com/shengyusi-SYS/locall/releases/latest/download/Locall-windows-x64.exe) |
| macOS | [Apple 芯片](https://github.com/shengyusi-SYS/locall/releases/latest/download/Locall-macos-arm64.pkg) · [Intel](https://github.com/shengyusi-SYS/locall/releases/latest/download/Locall-macos-x64.pkg) |
| Debian / Ubuntu | [x64](https://github.com/shengyusi-SYS/locall/releases/latest/download/Locall-linux-x64.deb) · [arm64](https://github.com/shengyusi-SYS/locall/releases/latest/download/Locall-linux-arm64.deb) |
| 其他 Linux | [便携包](https://github.com/shengyusi-SYS/locall/releases) · [使用说明](packaging/README.txt) |
| Android | [arm64 APK](https://github.com/shengyusi-SYS/locall/releases/latest/download/Locall-android-arm64.apk) |
| iOS | [用 Xcode 构建并签名](mobile/README.zh-CN.md#ios)。系统挂起 Locall 时，转发可能暂停。 |

桌面端从应用菜单打开 Locall，或运行 `locall open`。没有桌面的服务器用 `locall start` 启动。

## 快速开始

**在手机上打开笔记本里的网页。** 先确认笔记本能打开 `http://localhost:8080`，然后在两台设备的 Locall 中开启转发。

1. 在笔记本上点 **共享服务**，输入 `http://localhost:8080`，选择 **创建并继续**。
2. 选择访问时长，点 **生成链接**。默认限一台设备领取，从生成链接时起可用 24 小时。
3. 在手机上点 **接收邀请**，扫描二维码，选择 **接入并打开**。

把 **本机入口** 显示的网址加入书签，下次直接打开。Locall 会先尝试原端口，遇到占用再推荐其他端口。

<details>
<summary>用命令行共享同一个网页</summary>

在笔记本上运行以下命令，替代前两步。

```sh
locall service add http://localhost:8080 --name Preview
locall service share Preview --link --qr
```

用手机扫码，或在另一台电脑上运行 `locall pair`，选择 **粘贴配对邀请或服务分享链接**。更多选项见[命令行指南](docs/cli.zh-CN.md)。

</details>

## 更多用法

- [配对常用设备](docs/guide.zh-CN.md#配对常用设备)，以后直接选设备共享，不用每次都发链接。
- [了解谁能访问](SECURITY.zh-CN.md#谁能访问)，[自己验证收回权限的效果](SECURITY.zh-CN.md#自己验证)。
- [按程序共享或使用模板](docs/guide.zh-CN.md#选哪种共享方式)，跟随程序的端口变化，或用 Moonlight 连接 Sunshine 串流。
- [排查速度问题](docs/guide.zh-CN.md#需要时再调链路)，查看延迟和丢包，测试带宽，尝试其他路径。
- [在 Cloudflare 自建发现和中继](cloudflare/README.zh-CN.md)，可配合公共服务使用，也可以只用自己的部署。

## 从源码运行

准备好 Git、Bun、Rust 1.98 或更高版本和本机编译工具链，在仓库根目录运行以下命令。

```sh
bun run dev
```

打开终端显示的 Vite 地址。与安装版同时运行时，先将 `LOCALL_DATA_DIR` 设为独立目录，将 `LOCALL_DEV_LISTEN` 设为空闲地址，例如 `127.0.0.1:14141`。

[开发与打包](docs/development.md) · [UDP 适配](docs/udp-adapters.md) · [现行规格](docs/spec.md)

## 许可

可选择 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)。
