<p align="center">
  <img src=".github/assets/banner.png" alt="Magpie Banner" />
</p>

<h1 align="center">Magpie</h1>

<p align="center">
  A fast clipboard manager for macOS, Windows and Linux, written in Rust with <a href="https://gpui.rs">GPUI</a>.
</p>

<p align="center">
  <a href="./README.md">English</a> | <a href="./README.zh-CN.md">简体中文</a>
</p>

## What it does

- **Keeps what you copy:** text with its formatting, code, links, colors, images and files. What password managers mark as confidential is never recorded, and neither is anything from the apps you exclude.
- **Finds it again:** the best matches first, by words in any order, by pinyin and its initials, by the first letters of identifiers, by app or by kind.
- **Shows it properly:** highlighted code, formatted JSON, rendered Markdown, tables, link parameters and QR codes, folders, text files, and on macOS everything Quick Look can open, such as PDFs, videos and fonts.
- **Puts it where you were:** <kbd>↵</kbd> pastes into the app you came from, with or without formatting. <kbd>⌘</kbd><kbd>K</kbd> or <kbd>Ctrl</kbd><kbd>K</kbd> shows everything else.

## Installation

### Homebrew (macOS)

```bash
brew install --cask kirklin/tap/magpie
```

This adds the [`kirklin/tap`](https://github.com/kirklin/homebrew-tap) tap and installs the latest build (Apple Silicon & Intel). To upgrade later:

```bash
brew upgrade --cask magpie
```

> Magpie is ad-hoc signed but not yet Apple-notarized. The cask automatically strips the quarantine flag on install, so the command above works as-is. If macOS still reports the app as "damaged", reinstall with `brew reinstall --cask --no-quarantine magpie`.

### Manual download

Grab the file for your system from the [latest release](https://github.com/kirklin/magpie/releases/latest):

| System                                   | File                                                                      |
| ---------------------------------------- | ------------------------------------------------------------------------- |
| macOS 13 or later, Apple Silicon         | `Magpie_<version>_aarch64.dmg`                                            |
| macOS 13 or later, Intel                 | `Magpie_<version>_x64.dmg`                                                |
| Windows, x64                             | `magpie_<version>_x64-setup.exe` or `magpie_<version>_x64_en-US.msi`      |
| Windows, ARM64                           | `magpie_<version>_arm64-setup.exe`                                        |
| Debian, Ubuntu                           | `magpie_<version>_amd64.deb` or `magpie_<version>_arm64.deb`              |
| Fedora and other RPM-based distributions | `magpie-<version>-1.x86_64.rpm` or `magpie-<version>-1.aarch64.rpm`       |
| Any Linux distribution                   | `magpie_<version>_x86_64.AppImage` or `magpie_<version>_aarch64.AppImage` |

> The Windows installers aren't code-signed yet, so SmartScreen may block the first launch: choose "More info", then "Run anyway". On Linux, Magpie draws with Vulkan, so the driver of your graphics card has to support it, and it needs glibc 2.39 or newer, as in Ubuntu 24.04, Debian 13 and Fedora 40.

## Updates

Once a day, Magpie looks for a new version on GitHub, downloads it in the background and installs it the next time it starts. To have it right away, or to turn this off, go to **Settings > About**. Magpie installs only packages that carry its own signature.

If you installed the `.msi`, `.deb` or `.rpm`, Magpie tells you about new versions and you install them yourself.

## Opening Magpie

The default shortcut is <kbd>⌘</kbd><kbd>⇧</kbd><kbd>V</kbd> on macOS, <kbd>Ctrl</kbd><kbd>Shift</kbd><kbd>V</kbd> on Windows and <kbd>Ctrl</kbd><kbd>Alt</kbd><kbd>V</kbd> on Linux, where terminals already use <kbd>Ctrl</kbd><kbd>Shift</kbd><kbd>V</kbd> to paste. The tray icon opens it too.

## Pasting on macOS

Magpie pastes by pressing <kbd>⌘</kbd><kbd>V</kbd> for you, which macOS allows only with your permission. Without it, entries are still copied and you paste them yourself. Magpie tells you when it is missing and opens the right page of System Settings.

- **macOS 27.3 and later:** in Privacy & Security > System & App Protection Override, click <kbd>+</kbd>, add Magpie, then click "Choose Apps" and pick the apps it may paste into. Set each to "Always", or macOS keeps asking. To paste into every app, pick "Override System Protections" instead; that lets Magpie control your whole Mac, so macOS warns you first.
- **Earlier versions:** turn Magpie on in Privacy & Security > Accessibility.

macOS 27 keeps apps out of each other's files. To preview and paste files copied in apps such as WeChat, allow Magpie to read them under **Privacy & Security > Files & Folders**.

## Linux desktops

Magpie runs on X11 and Wayland. Wayland leaves global shortcuts and typing into other apps to each desktop, so those two work differently from desktop to desktop:

| Desktop                                                  | Shortcut                                                                                                            | Pasting into the app you came from                   |
| -------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------- |
| Any desktop on X11                                       | Set in Magpie's settings                                                                                            | Works right away                                     |
| KDE Plasma 6 on Wayland                                  | Plasma asks once to allow it; change it from Magpie's settings                                                      | Plasma asks once to let Magpie control input devices |
| GNOME 48 and later on Wayland                            | GNOME asks once to allow it; change it on Magpie's page in GNOME Settings                                           | GNOME asks once to allow remote interaction          |
| GNOME 47 and earlier on Wayland                          | Add a custom shortcut in GNOME Settings that runs the command shown in Magpie's settings                            | GNOME asks once to allow remote interaction          |
| Sway, Hyprland, niri and other wlroots-based compositors | Bind a key to the command shown in Magpie's settings, for example `bindsym Ctrl+Alt+v exec magpie --toggle` in Sway | Works right away                                     |

Where a desktop offers no way to paste into other apps, Magpie puts the entry on the clipboard and you paste it with <kbd>Ctrl</kbd><kbd>V</kbd>.

On Wayland, KDE and GNOME don't tell applications whose window is in front. Entries there come without the app they were copied from, and apps can't be ignored. Content that password managers mark as confidential is still never recorded.

The tray icon needs a desktop with a system tray. GNOME shows it only with the AppIndicator extension, which Ubuntu includes; elsewhere on GNOME, open Magpie with the shortcut.

Tiling compositors tile Magpie's window like any other. To keep it floating, add a rule for the app id `com.magpie.clipboard`, for example `for_window [app_id="com.magpie.clipboard"] floating enable` in Sway.

## Development

Magpie needs a stable Rust toolchain, and on Linux the packages listed in [ci.yml](./.github/workflows/ci.yml).

```bash
cargo run
cargo test
```

Set `MAGPIE_DATA` to a folder to keep a development build away from your own history. [`cargo-packager`](https://github.com/crabnebula-dev/cargo-packager) builds the app and the installers into `target/packages`:

```bash
cargo packager --release
```

## License

Licensed under the [AGPL-3.0](./LICENSE) license · © 2026 [Kirk Lin](https://github.com/kirklin)
