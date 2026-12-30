# OpenDive

[![Release](https://img.shields.io/github/v/release/CoveOne-Labs/OpenDive?label=Release&color=0284c7)](https://github.com/CoveOne-Labs/OpenDive/releases/latest)
[![Platform: macOS arm64 | Windows x64](https://img.shields.io/badge/Platform-macOS%20arm64%20%7C%20Windows%20x64-0078D6.svg)](#下载)
[![Rust](https://img.shields.io/badge/Rust-2021-orange.svg)](https://www.rust-lang.org/)
[![License: MIT](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)
[![Linux DO](https://img.shields.io/badge/Community-Linux%20DO-2563EB.svg)](https://linux.do/)

[English](README.md) | **简体中文**

**OpenDive** 是一款轻量的 Skydive 实时电脑操控桌面客户端。在悬浮胶囊里输入或说出需求，助手就能看到你的屏幕，并使用鼠标和键盘完成操作。支持 **macOS（Apple Silicon）** 与 **Windows（x64）**，只需一个 CoveOne API Key。

本文档对应 **v0.1.1**。

[下载](#下载) · [快速开始](#快速开始) · [使用胶囊](#使用胶囊) · [设置](#设置) · [计费](#计费) · [常见问题](#常见问题) · [从源码构建](#从源码构建)

---

## 下载

**[下载最新版本](https://github.com/CoveOne-Labs/OpenDive/releases/latest)**

| 平台 | 文件 | 要求 |
| --- | --- | --- |
| **macOS（Apple Silicon）** | `OpenDive_<version>_aarch64.dmg` | macOS 11 或更高版本，`arm64`；不支持 Intel Mac |
| **Windows x64 完整包**（推荐） | `OpenDive-Windows-x64-Standalone.zip` | Windows 10 / 11 x64；附带 WebView2 安装器，缺失时可自动安装 |
| **Windows x64 单文件** | `opendive-desktop-windows-x64.exe` | Windows 10 / 11 x64，且系统已安装 WebView2 Runtime |

同一页面的 `SHA256SUMS.txt` 提供校验值。

### 在 macOS 上安装

1. 打开 `.dmg`，将 **OpenDive** 拖入 **Applications（应用程序）**。
2. 打开 OpenDive。如果首次启动被 macOS 拦截，请在 **系统设置 → 隐私与安全性** 中选择 **仍要打开**。
3. 按 OpenDive 设置页的提示授予[权限](#macos-权限)。

### 在 Windows 上安装

- **`.zip`**：完整解压后运行 `Install-And-Run.bat`。它会按需安装 WebView2、创建桌面快捷方式并启动 OpenDive，无需管理员权限。
- **`.exe`**：双击即可运行。

两者默认使用 **Built-in** 媒体引擎，无需安装 Codex 桌面版或 ffmpeg。也可在[设置](#windows-媒体引擎)中切换为 **SkydiveRTC.dll + ffmpeg**。

---

## 快速开始

1. 在 **[dashboard.coveone.dev](https://dashboard.coveone.dev)** 创建 API Key，并绑定到[支持的分组](#支持的分组)。
2. 打开 OpenDive，首次启动会自动打开设置页。
3. **Endpoint** 保持默认的 `https://api.coveone.dev/v1`。如需手动填写，请保留 `/v1`。
4. 将 Key 粘贴到 **API Key**，点击 **Test Connection**。
5. macOS 用户请允许 **Screen Recording** 与 **Accessibility**，然后点击 **Reopen OpenDive**。
6. 在胶囊中输入任务并按 **Enter**；也可以留空，点击 **Start session** 后直接说话。

### 支持的分组

| 分组 | Skydive |
| --- | --- |
| `0.15x \| GPT 混合池` | ✅ 支持 |
| `0.3x \| GPT Pro稳定` | ✅ 支持 |
| `GPT 订阅分组` | ✅ 支持 |
| `0.088x \| 迁移期福利分组` | ❌ **不支持** |

> [!WARNING]
> 使用绑定 `0.088x | 迁移期福利分组` 的 Key 发起 Skydive 请求会被拒绝，请换用支持分组的 Key。

---

## 使用胶囊

| 操作 | 效果 |
| --- | --- |
| 输入任务并按 **Enter** | 开始会话 |
| 输入框留空，点击 **Start session** | 开始会话，等待语音或文字指令 |
| 会话中输入文字并按 **Enter** | 向当前会话发送新指令 |
| 点击麦克风 | 静音或取消静音 |
| 点击 **Stop session**，或快速按两次 **Esc** | 结束会话 |
| 点击齿轮 | 打开设置 |
| 右键点击胶囊 | 显示 **Settings…** 与 **Quit OpenDive** |
| 拖动胶囊 | 移动位置 |

**胶囊显示的信息**

- **状态**：`Idle`、`Connecting`、`Live` 或 `Error`，下方显示当前步骤。
- **会话计时**：`Live` 旁实时显示已用时长，格式为 `MM:SS` 或 `H:MM:SS`。
- **麦克风**：绿色光圈随音量变化；静音时显示红色划线图标。
- **通知**：显示消息与错误；macOS 拒绝麦克风权限时也会在此警告。

如果在静音状态下开始会话，OpenDive 不会打开麦克风；此时取消静音，将从下一次会话开始生效。

---

## 设置

更改会自动保存，并在下一次会话生效。

| 设置项 | 选项 | 默认值 |
| --- | --- | --- |
| **Endpoint** | `https://` 地址 | `https://api.coveone.dev/v1` |
| **API Key** | CoveOne Key，保存在本机 | – |
| **Test Connection** | 检查 Endpoint、Key 与代理 | – |
| **Model** | 模型名称 | `sd-fast` |
| **Reasoning Effort** | `Low` / `Medium` / `High` | `Low` |
| **Confirm Risky Actions** | 开 / 关 | 开 |
| **Proxy** | `Auto` / `Custom` / `Direct` | `Auto` |
| **Media Engine → Backend**（Windows） | `Built-in` / `SkydiveRTC.dll + ffmpeg` | `Built-in` |
| **Permissions**（macOS） | Screen Recording、Accessibility、Microphone | – |

- **Confirm Risky Actions** 会在删除文件、运行危险命令等操作前询问你。即使关闭，服务端要求的确认仍会显示。
- **Test Connection** 不会开始会话，因此不检查余额，也不检查分组是否支持 Skydive。

### 代理

| 模式 | 行为 |
| --- | --- |
| **Auto** | 环境变量或系统设置中的代理可用时，自动使用该代理 |
| **Custom** | 使用你填写的 **Proxy URL**，例如 `http://127.0.0.1:7890`（支持 `http://` 或 `https://`） |
| **Direct** | 忽略代理设置，直接连接 |

### Windows 媒体引擎

| Backend | 要求 |
| --- | --- |
| **Built-in**（默认） | 无需额外下载；Windows N / KN 版需安装微软 Media Feature Pack |
| **SkydiveRTC.dll + ffmpeg** | `SkydiveRTC.dll`（来自 Codex 桌面版、程序目录或 `SKYDIVE_RTC_DIR`）与 `ffmpeg.exe`（来自程序目录、`PATH` 或 `FFMPEG_PATH`） |

选择第二项后，设置页会显示每个文件是 `Found` 还是 `Not found`。安装缺失文件后，点击 **Recheck** 重新检测。

---

## 计费

会话以 **Credits** 计费：启动 **50 Credits**，之后每分钟 **100 Credits**，两者均乘以分组倍率。

| 分组 | 会话启动 | 每分钟 |
| --- | --- | --- |
| `0.15x \| GPT 混合池` | 7.5 Credits | 15 Credits |
| `0.3x \| GPT Pro稳定` | 15 Credits | 30 Credits |
| `GPT 订阅分组`（1.00x） | 50 Credits | 100 Credits |

`GPT 订阅分组` 的用量从订阅额度中扣除。

### 新年限时福利：每天免费 5 分钟

- **适用用户**：付费用户，包括已迁移的付费用户。
- **活动时间**：截至 **2027-01-03 23:59（UTC+8）**，每天 **00:00（UTC+8）** 重置。
- **无需余额**：即使按量余额为 0，符合条件的用户也可使用免费时长。
- **超过 5 分钟后**：会话不会中断，按所选分组的正常费率继续计费，直到余额或额度用尽。

---

## 常见问题

### macOS 权限

| 权限 | 用途 |
| --- | --- |
| **Screen Recording（屏幕录制）** | 查看屏幕（必需） |
| **Accessibility（辅助功能）** | 使用鼠标和键盘（必需） |
| **Microphone（麦克风）** | 语音输入（可选） |

可从 **OpenDive 设置 → Permissions** 逐项打开。允许屏幕录制或麦克风后，请重新打开 OpenDive。

**辅助功能开关已打开，但仍显示 `Not Allowed`**：更新应用后可能出现这种情况，请按以下步骤处理：

1. 打开 **系统设置 → 隐私与安全性 → 辅助功能**。
2. 选中 **OpenDive**，点击 **−** 将其移除。仅关闭再打开开关并不够。
3. 点击 **+** 重新添加 OpenDive，并打开开关。
4. 退出并重新打开 OpenDive。

### Windows 音频与媒体引擎

- **没有语音输入**：确认胶囊未静音，并在 Windows 声音设置中将正确的麦克风设为默认录音设备。OpenDive 通过 WASAPI 使用该设备。
- **切换麦克风**：v0.1.1 及更高版本会在当前设备拔出或停止响应时，自动重新连接默认设备。如果更改默认设备时旧设备仍保持连接，请重新开始会话。
- **找不到 `SkydiveRTC.dll` 或 `ffmpeg.exe`**：将 **Media Engine → Backend** 设为 **Built-in**，或安装缺失文件后点击 **Recheck**。
- **窗口无法打开**：运行 `.zip` 中的 `Install-And-Run.bat`，安装 WebView2 Runtime。

### 连接与计费错误

请先运行 **Test Connection**，再对照下表处理。

| 现象 | 处理方法 |
| --- | --- |
| 无法连接 Endpoint，或响应超时 | 换用其他 **Proxy** 模式。使用 **Custom** 时，请确认代理正在运行且端口正确。 |
| `HTTP 401`，或提示 API Key 被拒绝 | 从[控制台](https://dashboard.coveone.dev)重新复制 Key。 |
| `HTTP 402`、`Insufficient balance` 或 `Balance exhausted` | 余额或订阅额度已用尽。请充值，或换用其他支持分组的 Key。 |
| `HTTP 403`，或提示分组不支持 | 检查 Key 所属分组。`0.088x \| 迁移期福利分组` 不支持 Skydive，请换用[支持的分组](#支持的分组)。 |
| `HTTP 404` | 确认 **Endpoint** 为 `https://api.coveone.dev/v1`，且包含 `/v1`。 |
| **Test Connection** 通过，但无法开始会话 | 检查余额和 Key 所属分组，连接测试不包含这两项。 |

### 画面模糊或点击不准

请升级到 **v0.1.1 或更高版本**。该版本修复了非 16:9 屏幕的画面拉伸问题，并改进了拖动轨迹。

### 日志

反馈问题时请附上日志，并先检查其中是否包含隐私信息。

- **macOS**：`~/Library/Application Support/OpenDive/desktop/opendive-desktop.log`
- **Windows**：`%APPDATA%\OpenDive\desktop\opendive-desktop.log`

---

## 从源码构建

需要稳定版 Rust 与 Node.js；Windows 还需要 MSVC 构建工具。

```sh
cd desktop
npm install
npm run dev      # 开发模式运行
npm run build    # 构建当前系统的安装包
```

输出路径与启动参数见 [`desktop/README.md`](desktop/README.md)。

仓库根目录还包含用于开发的 `opendive` 命令行客户端，发行版下载中不包含它：

```sh
cargo test
cargo build --release
./target/release/opendive --help
```

| 路径 | 内容 |
| --- | --- |
| [`desktop/`](desktop) | 桌面应用：胶囊、设置与操作确认窗口 |
| [`src/`](src) | 共用引擎与命令行客户端 |
| [`crates/`](crates) | 媒体传输与视频编码 |
| [`scripts/`](scripts) | Windows 端到端测试工作台 |

---

## 致谢

OpenDive 基于 [MARYCOMPLEX/OpenDive](https://github.com/MARYCOMPLEX/OpenDive) 开发，并感谢 [Linux DO 社区](https://linux.do/)的支持。

## 免责声明与许可

OpenDive 是独立的实验性第三方客户端，与 OpenAI 无关联。请仅在你有权使用的账号和设备上使用，并遵守适用的服务条款。

本项目采用 [MIT License](LICENSE)。内置的 Inter 与 JetBrains Mono 字体采用 [SIL Open Font License 1.1](assets/fonts/OFL-Inter.txt)。
