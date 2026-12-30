# OpenDive

[![Release](https://img.shields.io/github/v/release/CoveOne-Labs/OpenDive?label=Release&color=0284c7)](https://github.com/CoveOne-Labs/OpenDive/releases/latest)
[![Platform: macOS arm64 | Windows x64](https://img.shields.io/badge/Platform-macOS%20arm64%20%7C%20Windows%20x64-0078D6.svg)](#download)
[![Rust](https://img.shields.io/badge/Rust-2021-orange.svg)](https://www.rust-lang.org/)
[![License: MIT](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)
[![Linux DO](https://img.shields.io/badge/Community-Linux%20DO-2563EB.svg)](https://linux.do/)

**English** | [简体中文](README.zh-CN.md)

**OpenDive** is a lightweight desktop client for Skydive real-time computer use. Type or say what you want from a small floating pill, and the assistant sees your screen and works with your mouse and keyboard. It runs on **macOS (Apple Silicon)** and **Windows (x64)**, and needs only a CoveOne API key.

This document describes **v0.1.1**.

[Download](#download) · [Quickstart](#quickstart) · [Using the pill](#using-the-pill) · [Settings](#settings) · [Pricing](#pricing) · [Troubleshooting](#troubleshooting) · [Build from source](#build-from-source)

---

## Download

**[Get the latest release](https://github.com/CoveOne-Labs/OpenDive/releases/latest)**

| Platform | File | Requirements |
| --- | --- | --- |
| **macOS (Apple Silicon)** | `OpenDive_<version>_aarch64.dmg` | macOS 11 or later, `arm64`. Intel Macs are not supported. |
| **Windows x64, full package** (recommended) | `OpenDive-Windows-x64-Standalone.zip` | Windows 10 / 11 x64. Includes a WebView2 installer in case it is missing. |
| **Windows x64, single file** | `opendive-desktop-windows-x64.exe` | Windows 10 / 11 x64 with the WebView2 Runtime already installed. |

`SHA256SUMS.txt` on the same page lists the checksums.

### Install on macOS

1. Open the `.dmg` and drag **OpenDive** to **Applications**.
2. Open OpenDive. If macOS blocks the first launch, choose **Open Anyway** in **System Settings → Privacy & Security**.
3. Allow the [permissions](#macos-permissions) listed in OpenDive Settings.

### Install on Windows

- **`.zip`**: extract everything, then run `Install-And-Run.bat`. It installs WebView2 if needed, adds a desktop shortcut and starts OpenDive. Administrator rights are not required.
- **`.exe`**: double-click to run.

Both use the **Built-in** media engine by default, so Codex Desktop and ffmpeg are not needed. You can switch to **SkydiveRTC.dll + ffmpeg** in [Settings](#windows-media-engine).

---

## Quickstart

1. Create an API key at **[dashboard.coveone.dev](https://dashboard.coveone.dev)** and bind it to an [eligible group](#eligible-groups).
2. Open OpenDive. Settings opens automatically on the first launch.
3. Leave **Endpoint** at its default, `https://api.coveone.dev/v1`. If you type it yourself, keep the `/v1`.
4. Paste your key into **API Key** and click **Test Connection**.
5. On macOS, allow **Screen Recording** and **Accessibility**, then click **Reopen OpenDive**.
6. Type a task in the pill and press **Enter**, or click **Start session** with an empty field and speak.

### Eligible groups

| Group | Skydive |
| --- | --- |
| `0.15x \| GPT 混合池` | ✅ Supported |
| `0.3x \| GPT Pro稳定` | ✅ Supported |
| `GPT 订阅分组` | ✅ Supported |
| `0.088x \| 迁移期福利分组` | ❌ **Not supported** |

> [!WARNING]
> Skydive requests made with a key bound to `0.088x | 迁移期福利分组` are rejected. Use a key from an eligible group instead.

---

## Using the pill

| Action | Result |
| --- | --- |
| Type a task and press **Enter** | Starts a session |
| Click **Start session** with an empty field | Starts a session and waits for your voice or text |
| Type and press **Enter** during a session | Sends a new instruction to the running session |
| Click the microphone | Mutes or unmutes |
| Click **Stop session**, or press **Esc** twice quickly | Ends the session |
| Click the gear | Opens Settings |
| Right-click the pill | **Settings…** and **Quit OpenDive** |
| Drag the pill | Moves it |

**What the pill shows**

- **Status**: `Idle`, `Connecting`, `Live` or `Error`, with the current step below it.
- **Session timer**: live elapsed time next to `Live`, as `MM:SS` or `H:MM:SS`.
- **Microphone**: a green ring that follows your voice level, or a red crossed-out icon when muted.
- **Notices**: messages and errors, including a warning when macOS denies microphone access.

If you start a session muted, the microphone is not opened. Unmuting then takes effect in the next session.

---

## Settings

Changes are saved automatically and apply to the next session.

| Setting | Options | Default |
| --- | --- | --- |
| **Endpoint** | An `https://` URL | `https://api.coveone.dev/v1` |
| **API Key** | Your CoveOne key, stored on this computer | – |
| **Test Connection** | Checks the endpoint, key and proxy | – |
| **Model** | Model name | `sd-fast` |
| **Reasoning Effort** | `Low` / `Medium` / `High` | `Low` |
| **Confirm Risky Actions** | On / Off | On |
| **Proxy** | `Auto` / `Custom` / `Direct` | `Auto` |
| **Media Engine → Backend** (Windows) | `Built-in` / `SkydiveRTC.dll + ffmpeg` | `Built-in` |
| **Permissions** (macOS) | Screen Recording, Accessibility, Microphone | – |

- **Confirm Risky Actions** asks before actions such as deleting files or running dangerous commands. Confirmations requested by the server appear even when this is off.
- **Test Connection** does not start a session, so it does not check your balance or whether your group supports Skydive.

### Proxy

| Mode | Behavior |
| --- | --- |
| **Auto** | Uses the proxy from your environment variables or system settings when it is reachable |
| **Custom** | Uses the **Proxy URL** you enter, such as `http://127.0.0.1:7890` (`http://` or `https://`) |
| **Direct** | Ignores proxy settings |

### Windows media engine

| Backend | Requirements |
| --- | --- |
| **Built-in** (default) | No extra downloads. Windows N / KN editions need Microsoft's Media Feature Pack. |
| **SkydiveRTC.dll + ffmpeg** | `SkydiveRTC.dll` from Codex Desktop, the app folder or `SKYDIVE_RTC_DIR`, and `ffmpeg.exe` from the app folder, `PATH` or `FFMPEG_PATH` |

With the second option selected, Settings shows whether each file is `Found` or `Not found`. Click **Recheck** after installing one.

---

## Pricing

Sessions are billed in **Credits**: **50 Credits** to start plus **100 Credits per minute**, multiplied by your group's rate.

| Group | Session start | Per minute |
| --- | --- | --- |
| `0.15x \| GPT 混合池` | 7.5 Credits | 15 Credits |
| `0.3x \| GPT Pro稳定` | 15 Credits | 30 Credits |
| `GPT 订阅分组` (1.00x) | 50 Credits | 100 Credits |

`GPT 订阅分组` usage is deducted from your subscription quota.

### New Year offer: 5 free minutes a day

- **Who**: paid users, including migrated paid users.
- **When**: through **2027-01-03 23:59 (UTC+8)**. The allowance resets daily at **00:00 (UTC+8)**.
- **No balance needed**: eligible users can use the free minutes even with a pay-as-you-go balance of 0.
- **After 5 minutes**: the session continues without disconnecting, at your group's normal rate, until your balance or quota runs out.

---

## Troubleshooting

### macOS permissions

| Permission | Needed for |
| --- | --- |
| **Screen Recording** | Seeing the screen (required) |
| **Accessibility** | Using the mouse and keyboard (required) |
| **Microphone** | Voice input (optional) |

Open each one from **OpenDive Settings → Permissions**. Reopen OpenDive after allowing Screen Recording or Microphone.

**Accessibility shows `Not Allowed` although the switch is on.** This can happen after an update:

1. Open **System Settings → Privacy & Security → Accessibility**.
2. Select **OpenDive** and remove it with **−**. Turning the switch off and on is not enough.
3. Add OpenDive again with **+** and turn it on.
4. Quit and reopen OpenDive.

### Windows audio and media engine

- **No voice input**: check that the pill is not muted and that the right microphone is the default recording device in Windows sound settings. OpenDive records from that device through WASAPI.
- **Switching microphones**: v0.1.1 and later reconnect to the default device when the current one is unplugged or stops responding. If you changed the default while the old one is still connected, start a new session.
- **`SkydiveRTC.dll` or `ffmpeg.exe` not found**: set **Media Engine → Backend** to **Built-in**, or install the missing file and click **Recheck**.
- **The window does not open**: install the WebView2 Runtime by running `Install-And-Run.bat` from the `.zip`.

### Connection and billing errors

Run **Test Connection** first, then find your message below.

| Symptom | What to do |
| --- | --- |
| Can't reach the endpoint, or it didn't answer in time | Try another **Proxy** mode. With **Custom**, check that the proxy is running and the port is correct. |
| `HTTP 401`, or the API key was rejected | Copy the key again from the [dashboard](https://dashboard.coveone.dev). |
| `HTTP 402`, `Insufficient balance` or `Balance exhausted` | Your balance or subscription quota has run out. Top up, or use a key from another eligible group. |
| `HTTP 403`, or the group is not supported | Check the key's group. `0.088x \| 迁移期福利分组` does not support Skydive, so use an [eligible group](#eligible-groups). |
| `HTTP 404` | Check that **Endpoint** is `https://api.coveone.dev/v1`, including `/v1`. |
| **Test Connection** passes but a session won't start | Check your balance and the key's group. The test covers neither. |

### Blurry picture or imprecise clicks

Update to **v0.1.1 or later**. It fixes stretched images on displays that are not 16:9 and makes drags follow the intended path.

### Logs

Include the log when you report a problem, after checking it for private information.

- **macOS**: `~/Library/Application Support/OpenDive/desktop/opendive-desktop.log`
- **Windows**: `%APPDATA%\OpenDive\desktop\opendive-desktop.log`

---

## Build from source

You need stable Rust, Node.js and, on Windows, the MSVC build tools.

```sh
cd desktop
npm install
npm run dev      # run in development
npm run build    # build the installers for this system
```

See [`desktop/README.md`](desktop/README.md) for output paths and launch arguments.

The repository root also contains the `opendive` command-line client, which is meant for development and is not part of the release downloads:

```sh
cargo test
cargo build --release
./target/release/opendive --help
```

| Path | Contents |
| --- | --- |
| [`desktop/`](desktop) | Desktop app: pill, Settings and review window |
| [`src/`](src) | Shared engine and command-line client |
| [`crates/`](crates) | Media transport and video encoding |
| [`scripts/`](scripts) | End-to-end test workbench for Windows |

---

## Acknowledgements

OpenDive builds on [MARYCOMPLEX/OpenDive](https://github.com/MARYCOMPLEX/OpenDive), with thanks to the [Linux DO community](https://linux.do/).

## Disclaimer & License

OpenDive is an independent, experimental third-party client and is not affiliated with OpenAI. Use it only with accounts and devices you are authorized to access, and follow the applicable terms of service.

Released under the [MIT License](LICENSE). The bundled Inter and JetBrains Mono fonts use the [SIL Open Font License 1.1](assets/fonts/OFL-Inter.txt).
