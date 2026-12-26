# Locall 图标

[locall.svg](locall.svg) 是正式标志。保留 100 × 100 画板、圆角渐变底和三条圆头路径。白色 L 与浅青色 A 共用斜向节奏。单色版保留三条笔画，背景透明。

在仓库根目录安装依赖后执行 `bun run generate icons`，提交母版与生成的文件。修改路径结构时同步调整 [生成脚本](../scripts/icons.ts)。运行 `bun test scripts/icons.test.ts` 检查平台资源。

| 入口 | 使用的资源 |
| --- | --- |
| 网页、桌面快捷方式 | 浏览器标签使用 SVG 和 ICO。网页清单提供 192、512 px 图标和可裁切版本。Apple 主屏幕使用 180 px PNG |
| Windows | 两个可执行文件与安装程序使用 `packaging/windows/locall.ico`，含 16 至 256 px 的九档图像。快捷方式和协议入口引用 EXE 内的图标 |
| Linux | DEB 和便携包安装 `fun.eztools.Locall.svg` 到 hicolor 图标主题。Linux 和 Windows 托盘使用 32 px RGBA 图 |
| macOS | 启动器和 PKG 使用 `Locall.icns`。打包时移除 `osacompile` 生成的默认图标声明。菜单栏使用透明底模板 |
| Android | 旧版桌面使用圆角或圆形 PNG。自适应图标分成背景和带安全边距的前景。Android 13 及以上主题图标和前台通知复用单色矢量资源 |
| iOS | 系统裁切无透明通道的 1024 px 方形图标。启动页使用居中显示的 96 pt 标志，适配三档像素密度 |

在 macOS 上运行图标测试时，还会调用 `osacompile` 生成临时启动器，检查访达读取的图标配置。
