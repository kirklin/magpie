<p align="center">
  <img src=".github/assets/banner.png" alt="Magpie Banner" />
</p>

<h1 align="center">Magpie</h1>

<p align="center">
  快速的剪贴板管理器，支持 macOS、Windows 和 Linux，用 Rust 和 <a href="https://gpui.rs">GPUI</a> 编写。
</p>

<p align="center">
  <a href="./README.md">English</a> | <a href="./README.zh-CN.md">简体中文</a>
</p>

## 功能

- **留住复制过的内容：** 带格式的文本、代码、链接、颜色、图片和文件。密码管理器标记为机密的内容不会记录，你排除的应用也不会记录。
- **快速找回：** 最相关的排在最前。关键词不分先后，支持拼音和首字母，也可以按标识符各单词的首字母、应用或类型查找。
- **预览清楚：** 代码高亮、JSON 格式化、Markdown 渲染、表格、链接参数和二维码、文件夹、文本文件。在 macOS 上还能预览 Quick Look 支持的所有文件，例如 PDF、视频和字体。
- **粘贴回原处：** 按 <kbd>↵</kbd> 直接粘贴到刚才的应用，可以带格式，也可以不带。其他操作都在 <kbd>⌘</kbd><kbd>K</kbd> 或 <kbd>Ctrl</kbd><kbd>K</kbd> 里。

## 安装

### Homebrew（macOS）

```bash
brew install --cask kirklin/tap/magpie
```

这会自动添加 [`kirklin/tap`](https://github.com/kirklin/homebrew-tap) 并安装最新版本（同时支持 Apple Silicon 与 Intel）。之后升级：

```bash
brew upgrade --cask magpie
```

> Magpie 目前为 ad-hoc 签名、尚未做 Apple 公证。cask 会在安装时自动移除隔离标记，所以上面的命令可直接使用。若 macOS 仍提示应用"已损坏"，用 `brew reinstall --cask --no-quarantine magpie` 重新安装即可。

### 手动下载

从 [最新 release](https://github.com/kirklin/magpie/releases/latest) 下载对应系统的文件：

| 系统                       | 文件                                                                |
| -------------------------- | ------------------------------------------------------------------- |
| macOS 13+，Apple Silicon   | `Magpie_<版本>_aarch64.dmg`                                         |
| macOS 13+，Intel           | `Magpie_<版本>_x64.dmg`                                             |
| Windows，x64               | `magpie_<版本>_x64-setup.exe` 或 `magpie_<版本>_x64_en-US.msi`      |
| Windows，ARM64             | `magpie_<版本>_arm64-setup.exe`                                  |
| Debian、Ubuntu             | `magpie_<版本>_amd64.deb` 或 `magpie_<版本>_arm64.deb`              |
| Fedora 等使用 RPM 的发行版 | `magpie-<版本>-1.x86_64.rpm` 或 `magpie-<版本>-1.aarch64.rpm`       |
| 任意 Linux 发行版          | `magpie_<版本>_x86_64.AppImage` 或 `magpie_<版本>_aarch64.AppImage` |

> Windows 安装包暂时没有代码签名，第一次运行时 SmartScreen 可能会拦截，点"更多信息"，再点"仍要运行"即可。Linux 版用 Vulkan 绘制界面，需要显卡驱动支持，并要求 glibc 2.39 或更新，例如 Ubuntu 24.04、Debian 13、Fedora 40。

## 更新

Magpie 每天在 GitHub 上检查一次新版本，在后台下载，并在下次启动时安装。想立即更新，或者关闭自动更新，可以在「设置 > 关于」中操作。Magpie 只安装带有自己签名的安装包。

用 `.msi`、`.deb` 或 `.rpm` 安装的 Magpie 只提醒有新版本，需要自己下载安装。

## 打开 Magpie

默认快捷键在 macOS 上是 <kbd>⌘</kbd><kbd>⇧</kbd><kbd>V</kbd>，在 Windows 上是 <kbd>Ctrl</kbd><kbd>Shift</kbd><kbd>V</kbd>，在 Linux 上是 <kbd>Ctrl</kbd><kbd>Alt</kbd><kbd>V</kbd>，因为 Linux 的终端已经用 <kbd>Ctrl</kbd><kbd>Shift</kbd><kbd>V</kbd> 粘贴。也可以从托盘图标打开。

## 在 macOS 上粘贴

Magpie 通过替你按下 <kbd>⌘</kbd><kbd>V</kbd> 来粘贴，macOS 要求先获得你的允许。没有允许时，内容仍会复制，需要你自己粘贴。缺少权限时 Magpie 会提示，并能直接打开对应的系统设置页面。

- **macOS 27.3 及更新版本**：在「隐私与安全 > 系统与App保护覆盖」中点击 <kbd>+</kbd> 添加 Magpie，再点击「选取App」，选择它可以粘贴到哪些应用。每个应用都设为「始终」，否则 macOS 会反复询问。想粘贴到所有应用，可以改选「覆盖系统保护」；这会允许 Magpie 控制整台 Mac，所以 macOS 会先给出警告。
- **更早的版本**：在「隐私与安全性 > 辅助功能」中打开 Magpie。

macOS 27 不允许应用读取其他应用的文件。要预览和粘贴从微信等应用复制的文件，需在「隐私与安全 > 文件与文件夹」中允许 Magpie 读取。

## Linux 桌面环境

Magpie 支持 X11 和 Wayland。Wayland 把全局快捷键和向其他应用输入按键的能力交给各个桌面环境自己决定，所以这两项在不同桌面上的表现不同：

| 桌面环境                                     | 快捷键                                                                                                   | 粘贴回原来的应用                              |
| -------------------------------------------- | -------------------------------------------------------------------------------------------------------- | --------------------------------------------- |
| X11 下的任意桌面                             | 在 Magpie 设置里修改                                                                                     | 直接可用                                      |
| Wayland 下的 KDE Plasma 6                    | Plasma 首次会询问是否允许，之后可以从 Magpie 设置里修改                                                  | Plasma 首次会询问是否允许 Magpie 控制输入设备 |
| Wayland 下的 GNOME 48 及更新版本             | GNOME 首次会询问是否允许，之后在 GNOME 设置里 Magpie 的应用页面修改                                      | GNOME 首次会询问是否允许远程交互              |
| Wayland 下的 GNOME 47 及更早版本             | 在 GNOME 设置里添加一个自定义快捷键，命令填写 Magpie 设置里显示的命令                                    | GNOME 首次会询问是否允许远程交互              |
| Sway、Hyprland、niri 等基于 wlroots 的合成器 | 在合成器配置里给 Magpie 设置里显示的命令绑定按键，例如 Sway 写 `bindsym Ctrl+Alt+v exec magpie --toggle` | 直接可用                                      |

如果某个桌面完全没有提供向其他应用粘贴的途径，Magpie 会把选中的记录放到剪贴板上，由你自己按 <kbd>Ctrl</kbd><kbd>V</kbd> 粘贴。

Wayland 下的 KDE 和 GNOME 不告诉应用窗口属于谁，所以在这两个桌面上记录不带来源应用，也不能按应用排除。密码管理器标记为机密的内容仍然不会记录。

托盘图标需要桌面带有系统托盘。GNOME 只有装了 AppIndicator 扩展才会显示托盘图标，Ubuntu 已经自带这个扩展；其他 GNOME 发行版上请用快捷键打开 Magpie。

平铺式合成器会像对待其他窗口一样平铺 Magpie 的窗口。想让它保持浮动，给应用标识 `com.magpie.clipboard` 加一条规则，例如 Sway 写 `for_window [app_id="com.magpie.clipboard"] floating enable`。

## 开发

需要稳定版 Rust 工具链，Linux 上还需要 [ci.yml](./.github/workflows/ci.yml) 里列出的软件包。

```bash
cargo run
cargo test
```

把 `MAGPIE_DATA` 设为一个文件夹，开发版就不会动到你自己的历史记录。应用和安装包用 [`cargo-packager`](https://github.com/crabnebula-dev/cargo-packager) 构建，输出到 `target/packages`：

```bash
cargo packager --release
```

## 许可证

基于 [AGPL-3.0](./LICENSE) 许可证开源 · © 2026 [Kirk Lin](https://github.com/kirklin)
