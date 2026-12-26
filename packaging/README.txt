Locall desktop
==============
English / 简体中文见下方

Open Locall from the app menu or run locall open. On a headless machine
run locall start. The installer adds locall to PATH. On Windows open a
new terminal after installation. Use locall lang to choose a CLI language.

Portable archives
-----------------
Keep the extracted files together. Run ./start.sh on Linux or macOS.
On Windows use windows\locall-launch.exe, or run .\windows\start.ps1 in
PowerShell to register the Start menu shortcut and locall:// links too.
Use ./locall or .\locall.exe for commands in the extracted directory.

Share a website
---------------
With a site running on this computer, create a share link.

  locall service add http://localhost:8080 --name Docs
  locall service share Docs --link --qr

On the other device, scan the code with Locall or run locall share accept LINK.
Choose Connect and open, or use the local URL printed in the terminal.
Access lasts one day by default. Use locall share list to see who has access.

Run in the background
---------------------
Closing the browser leaves Locall running. Use the tray or these commands.
  locall forwarding stop              Pause forwarding, keep management
  locall forwarding start             Resume forwarding
  locall stop                         Quit Locall
  locall run                          Run in the foreground

Settings controls whether Locall starts at sign-in and whether forwarding
starts with it. Windows uses a scheduled task that can restart Locall on
failure even with sign-in startup off. See launcher.log in the node data
directory. The Linux tray requires a StatusNotifierItem host.

Optional system hosting
-----------------------
Use one host per data directory. Stop Locall before switching hosts or
upgrading a portable copy. Keep the same OS account and data directory.
Remove a manually installed service before moving its files.

Linux    DEB users can run systemctl --user enable --now locall.service.
         For an archive run ./linux/service.sh install then
         ./linux/service.sh enable. The install step alone leaves it stopped.
         Use start, stop, status, disable and uninstall with the same script.
         The DEB also provides /usr/share/locall/service.sh.

macOS    ./macos/service.sh install starts a user LaunchAgent and enables
         login startup. Use start, stop, status or uninstall with the script.
         Logs are in ~/Library/Logs/fun.eztools.locall/.
         For direct LAN connections, allow Locall in System Settings >
         Privacy & Security > Local Network when prompted.

Both Unix install scripts accept optional positional arguments in order
for the binary, web directory, JSON config and data directory.

Windows  For an SCM service, run the commands below from the archive in
         elevated PowerShell. Use the account that initialized the node.
         It needs the "Log on as a service" right. Install registers a
         stopped service. Start runs it now. Enable starts it at boot.
         Other actions include Status, Stop, Disable and Uninstall.
         Logs are in service.log under the selected directory.

  $data = Join-Path $env:LOCALAPPDATA 'LocallService'
  $account = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name
  .\locall.exe --data-dir $data init
  .\windows\service.ps1 Install -DataDir $data -Account $account
  .\windows\service.ps1 Start

Locall 桌面版
=============
安装后从应用菜单打开 Locall，或运行 locall open。无桌面主机用 locall start。
Windows 安装后重新打开终端即可使用 locall 命令。

便携版需保留完整解压目录。Linux 和 macOS 运行 ./start.sh。Windows 双击
windows\locall-launch.exe，或在 PowerShell 运行 .\windows\start.ps1
同时注册开始菜单快捷方式和邀请链接。在当前目录用 ./locall 或 .\locall.exe
运行命令。

运行 locall lang 选择命令行语言。按上方 Share a website 中的命令共享本机
8080 端口上的网页。在另一台设备用 Locall 扫码，选“接入并打开”，或运行
locall share accept LINK。访问权限默认持续一天，用 locall share list 查看领取情况。
接收方用 locall entry list 查看本地地址。

关闭浏览器后 Locall 继续运行。locall forwarding stop 只暂停转发，
locall forwarding start 恢复转发，locall stop 退出进程。设置中可分别
控制登录时启动 Locall 和启动后开启转发。Windows 计划任务可在异常退出后
重启 Locall，与登录自启开关独立。macOS 提示访问本地网络时，允许
Locall 访问即可在局域网内直连。可在“系统设置 > 隐私与安全性 > 本地网络”
中更改授权。

如需手动注册系统服务，先停止原进程，再使用上方对应平台的命令。Linux
脚本的 install 只注册服务，enable 立即启动并启用登录自启。macOS 的
install 同时注册、启动并启用登录自启。Windows SCM 示例会初始化独立节点，
需在管理员 PowerShell 下运行，当前账户需具备“作为服务登录”权限。Start
立即启动，Enable 启用开机自启。移动或删除便携目录前先卸载手动注册的服务。
