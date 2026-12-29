# OpenDive

[![GitHub](https://img.shields.io/badge/GitHub-MARYCOMPLEX%2FOpenDive-181717.svg?logo=github)](https://github.com/MARYCOMPLEX/OpenDive)
[![CI](https://github.com/MARYCOMPLEX/OpenDive/actions/workflows/ci.yml/badge.svg)](https://github.com/MARYCOMPLEX/OpenDive/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/MARYCOMPLEX/OpenDive?label=Release&color=0284c7)](https://github.com/MARYCOMPLEX/OpenDive/releases/latest)
[![Rust](https://img.shields.io/badge/Rust-2021-orange.svg)](https://www.rust-lang.org/)
[![Platform: Windows x64 only](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64%20Only-0078D6.svg)](https://www.microsoft.com/windows)
[![License: MIT](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)
[![Linux DO](https://img.shields.io/badge/Community-Linux%20DO-2563EB.svg)](https://linux.do/)

[English](README.md) | **简体中文**

**OpenDive**（二进制名 `opendive.exe`）是一款用纯 Rust 编写的高性能 **Windows 桌面**替代客户端，面向 OpenAI Skydive 实时屏幕视觉与语音计算机操控（Computer-Use）协议。现已完整对齐官方 `Skydive.exe` 全量工具与原生弹窗体系 —— 内置**三层高危操作审核弹窗**（`confirm` 确认门 + 屏幕目标瞄准环、Guardian 安全审查卡片、本地高危守卫）、**全屏透明 `DrawingScene` / `RasterInk` 标注层**、**交互式 `.skydivecanvas` 画布窗**、**本地沙箱 VFS 与 `TaskNotes` / `Feedback` 原生弹窗**、**内嵌开源类苹果字体**（**Inter v4.1** + **Noto Sans SC** + **JetBrains Mono**），以及 **CPA 兼容多账号池与 Skydive Flight Deck 控制中心**。

---

## 界面预览（Screenshots）

### Skydive Flight Deck 本地控制中心
<p align="center">
  <img src="docs/screenshots/panel-dark-audit.png" alt="OpenDive Skydive Flight Deck 控制中心" width="96%" />
</p>

### 原生高危操作安全审核弹窗（暗夜黑曜石 & 浅瓷柔雾双主题）
<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/screenshots/audit-modal-dark.png" alt="高危操作审核弹窗（暗色）" width="100%" /><br/>
      <sub><b>暗夜黑曜石玻璃（Dark）</b> — Tab 放行 · Esc 拦截取消</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/screenshots/audit-modal-light.png" alt="高危操作审核弹窗（浅色）" width="100%" /><br/>
      <sub><b>浅瓷柔雾玻璃（Light）</b> — 联动屏幕坐标脉冲瞄准环</sub>
    </td>
  </tr>
</table>

### 原生置顶悬浮胶囊、`TaskPill` 与 Guardian 安全拦截 `NoticePill`
<table>
  <tr>
    <td width="33%" align="center">
      <img src="docs/screenshots/capsule-dark-live.png" alt="悬浮胶囊运行态与 TaskPill" width="100%" /><br/>
      <sub><b>运行态 TaskPill</b> · 底部流光条 + 笔记入口</sub>
    </td>
    <td width="33%" align="center">
      <img src="docs/screenshots/capsule-dark-safety.png" alt="Guardian 安全拦截 NoticePill" width="100%" /><br/>
      <sub><b>安全拦截 NoticePill</b> · 红标已拦截 + 一键审核</sub>
    </td>
    <td width="33%" align="center">
      <img src="docs/screenshots/capsule-light-idle.png" alt="浅色主题悬浮胶囊" width="100%" /><br/>
      <sub><b>浅瓷主题胶囊</b> · Inter + 思源黑体混排</sub>
    </td>
  </tr>
</table>

> **平台支持说明（Platform Support）**  
> **OpenDive 目前仅支持 Windows（Windows 10 / 11 x64）平台**，暂不支持 macOS 与 Linux 客户端。原因在于桌面采集、键鼠输入执行、置顶悬浮窗渲染直接基于原生 Win32 API（GDI / `PrintWindow` / `WaveIn` / `SendInput` / `UpdateLayeredWindow`），且 WebRTC 媒体层依赖 Windows 版 `SkydiveRTC.dll`。核心 Rust 协议模块（多账号池、信令层、`computer.commands` 聚合器与本地 Web 面板）已保持平台解耦设计，便于未来扩展跨平台后端。

> **为什么需要 OpenDive？**  
> 官方 Windows 版 `Skydive.exe` 存在若干已知网络层问题（启动时剥离代理环境变量、底层 `FoundationNetworking` + Windows Schannel 忽略系统代理并容易在代理/TUN 环境下触发 TLS 重协商失败、无重试且吞掉全部报错仅显示 `Couldn't connect to Skydive`、无本地诊断日志）。OpenDive 使用 `rustls` + `HTTP/2` 重写了信令层与全套交互客户端，让 Codex 可用的网络环境同样能够稳定、低延迟地连接并运行 Skydive。

---

## 核心特性

- **三层高危操作安全审核弹窗与防误操作门控**
  - **服务端 `computer.confirm`（ClickPause 确认门）**：在屏幕目标 `(X, Y)` 渲染脉冲倒计时瞄准环并弹出磨砂玻璃审核卡片；支持 `Tab` 立即放行（`continued`）、倒计时自动继续（`elapsed`）或严格显式审核模式（`confirm_explicit`）、`Esc` / `confirm.cancel` 秒级拦截（`cancelled`）。
  - **服务端 `computer.safety.started` / `finished`（Guardian 安全审查）**：彻底替代简陋系统弹窗，审核中显示蓝盾 `NoticePill`，拦截时展示暗炭底红标 `已拦截` 胶囊并弹出定制审核卡片（支持一键采纳安全替代方案）。
  - **可配置本地高危守卫（`high_risk` / `strict` / `server_only`）**：自动识别 `Shift+Delete`、`Alt+F4`、`Ctrl+Shift+Delete`、`Win+R`、危险终端命令（`rm -rf` / `format` / `diskpart` / `reg delete` 等）及支付/卸载敏感上下文，提供「放行继续」「拦截取消」「本轮信任」，与 Web 控制台实时双向联动并持久化审计日志。
- **完整对齐官方 Skydive 工具链与原生弹窗体系**
  - **全屏透明标注层（`DrawingScene` & `RasterInk`）**：支持 `box` / `fill` / `rect` / `line` / `platter` / `circle` / `arc` / `polyline` / `label` / `ink`（`pen..pen7` / `bg` / `text1` / `eraser` 与流式预览）/ `annotations.clear` / `angle` / 点击波纹，默认入画（`WDA_NONE`）供模型视觉自检。
  - **交互式 `.skydivecanvas` 画布窗**：完整对齐 `canvas` 与 `canvas.list`，支持手绘批注、清空及 `.skydivecanvas` + PNG 导出。
  - **本地沙箱 VFS、`VFSPatch` 与原生工具弹窗**：支持 `preferences.md` / `memory.md` / `task<N>/notes.md` 沙箱存储与原子 `*** Begin Patch` 补丁、`task.activate` / `task.dismiss` / `task.finish`、`computer.label.updated`、`tool.call` → `tool.result.submit`，内置原生置顶 **TaskNotes** 编辑器弹窗、**Feedback** 诊断反馈弹窗、右键快捷菜单、系统托盘、全局呼出热键（默认 `Ctrl+Alt+Space`）与合成提示音。
- **双主题磨砂玻璃 UI 与内嵌开源类苹果字体**
  - 纯 Rust 2D SDF 预乘 ARGB 渲染（`UpdateLayeredWindow`），支持 **Midnight Obsidian（暗夜黑曜石）** 与 **Porcelain Mist（浅瓷柔雾）** 双主题，自绘 6 瓣 Blossom 旋转光球、底部 `SubmissionGlow` 流光、内联推理档位芯片（`Low`/`Med`/`High`/`XHi`）与 4 柱动态语音波形，自动 `WDA_EXCLUDEFROMCAPTURE` 截屏隐身。
  - 直接内嵌 SIL OFL 1.1 开源字体 **Inter v4.1**（对标 Apple SF Pro）与 **JetBrains Mono**（对标 SF Mono），Win32 通过 `AddFontMemResourceEx` 内存加载并结合基线对齐双字体引擎配对开源 **Noto Sans SC（思源黑体）**，Web 端离线提供 `/assets/fonts/`，100% 无外网依赖。
- **内置 6 标签 Web 控制中心（Skydive Flight Deck & CPA 多账号池）**
  - 默认监听 `http://127.0.0.1:17891`，集成「总览与高危审核 / 订阅账号池 / 任务笔记与 VFS / 画布与屏幕标注 / 安全策略与设置 / 反馈与诊断日志」六大面板。
  - 支持 CPA（`CLIProxyAPI`）平铺 `codex-*.json`、Codex CLI `~/.codex/auth.json`、`agent_identity`、JSON 数组/NDJSON、拖拽上传与一键扫描，按 `account_id` 多工作空间隔离、实时 **5h / 7d** 额度进度条、OAuth 自动续期与 `failover` / `round_robin` / `pinned` 调度。
- **高可靠 `rustls` HTTP/2 信令与低延迟音视频流**
  - 自动读取环境变量及 Windows WinINet 系统代理，支持 IPv4 强制直连、150 ms 代理探测、3.5 s 快速故障切换与 `Bearer` 令牌自动脱敏。
  - 原生 Win32 GDI / `PrintWindow` 采集 → 低延迟 H.264 与 48 kHz 单声道 PCM16 FIFO 音频推流 → `SkydiveRTC.dll` / 原生 Rust WebRTC 传输，完整支持 RTCP PLI、`inspect` 帧栅栏与流式 `computer.commands` 执行。

---

## 多账号池、额度监控与自动轮换（Local Web Panel & Multi-Account Pool）

OpenDive 内置了单文件自包含的本地 Web 管理面板，默认地址为 `http://127.0.0.1:17891`。可通过以下任一方式打开或运行：

- **浮窗入口**：点击置顶胶囊浮窗右侧的**滑块设置图标**，或在浮窗空白区域**单击鼠标右键**，即可自动拉起默认浏览器打开面板。
- **命令行入口**：
  - `opendive.exe --panel`：启动浮窗的同时自动在浏览器打开管理面板。
  - `opendive.exe --panel-only`：仅运行本地 Web 管理面板（不启动浮窗），可配合 `--panel` 自动打开浏览器。
  - `opendive.exe --panel-port <PORT>`：自定义本机监听端口（默认 `17891`；若端口被占用则自动回退到可用回环端口）。

### 1. 支持的导入来源与凭证格式（Import Sources & Formats）

首次启动且本地账号池为空时，OpenDive 会静默检测并自动从 `~/.codex/auth.json` 初始化默认账号。此后可通过面板随时批量导入以下格式：

| 导入格式 / 来源 | 结构特征与说明 |
| --- | --- |
| **CLIProxyAPI（CPA）平铺格式** | `codex-*.json`，包含 `type: "codex"`（及 `openai` / `chatgpt` / `skydive`）以及顶层 `access_token`、`refresh_token`、`account_id`、`email` 等字段 |
| **官方 Codex CLI 嵌套格式** | `~/.codex/auth.json`，`tokens` 对象内嵌 `access_token`、`refresh_token`、`id_token`、`account_id` |
| **CPA `agent_identity` 嵌套格式** | 包含 `agent_identity` 与 `tokens` 字段的嵌套结构 |
| **批量集合格式** | JSON 数组（`[...]`）、包装对象（`{"accounts": [...]}` / `{"items": [...]}`）以及 **NDJSON**（每行一条独立 JSON） |
| **多文件拖拽 / 多选上传** | 直接将多个 `.json` 凭证文件拖入面板上传区或点击多选导入，同时支持文本框直接粘贴 |
| **一键本机扫描** | 一键扫描 `~/.codex/auth.json` 与 `~/.cli-proxy-api/*.json`，也支持在面板中输入自定义目录或单文件路径扫描（自动过滤非 Codex 通道如 `claude` / `gemini`） |

### 2. 同邮箱多工作空间隔离（Multi-Workspace Isolation）

- 账号池以 **`account_id`**（及 `chatgpt_account_id` / JWT Claims 中的账号 ID）作为主去重键：当同一邮箱对应多个不同的 Team / Workspace 账号时，只要各自的 `account_id` 不同，导入后会自动隔离为多条独立记录，互不覆盖。
- 仅当新旧凭证任意一方缺少 `account_id` 时，才会回退按 `email`（忽略大小写）或相同的 `access_token` 进行合并更新。

### 3. 实时 5 小时 / 7 天额度监控与 OAuth 自动续期

- **实时额度查询（`wham/usage`）**：支持在面板中对单个账号或一键对全部启用账号调用 `GET https://chatgpt.com/backend-api/wham/usage`，实时展示 **5 小时窗口（Primary）与 7 天窗口（Secondary）的使用率进度条、重置倒计时、套餐类型及是否触及限额（`limit_reached` / `allowed`）**。
- **自动 OAuth Token 续期（支持 `refresh_token` 轮换）**：当开启自动续期且账号包含 `refresh_token` 时，客户端会通过 `https://auth.openai.com/oauth/token` 自动换取新的 `access_token`、轮换保存新 `refresh_token` 与 `id_token` 并刷新 JWT 过期时间：
  - **会话前主动续期**：检测到待使用账号的 `access_token` 为空或已过期（距过期不足 30 秒）时先自动续期。
  - **401 响应式续期**：在信令握手或额度查询返回 `HTTP 401` 时自动刷新凭证并立即重试一次。

### 4. 多账号路由与自动轮换策略（Routing & Rotation Modes）

可在管理面板的「会话与网络参数」中热切换以下三种调度模式（实时持久化到 `%APPDATA%\OpenDive\settings.json`，新会话立即生效）：

| 策略模式 | 调度与故障切换行为 |
| --- | --- |
| **`failover`（默认，故障切换）** | 优先使用当前设为默认的账号，其余健康启用账号按池内顺序作为备选。若某账号在信令阶段遭遇 **`HTTP 429` 限流**，会自动将其置入 **15 分钟冷却（Cooldown）** 并无缝切换至下一个健康账号；遭遇 **`HTTP 401`** 则先自动 OAuth 续期重试，若仍失败则继续故障切换。 |
| **`round_robin`（多账号轮询）** | 维护持久化轮询游标（`rr_cursor`），在所有已启用且健康（未冷却、未触及额度上限）的账号间按顺序轮流发起每次会话，同样保留 429 自动冷却与 401 续期/容错切换能力。 |
| **`pinned`（锁定单账号）** | 严格固定使用选定的默认账号（仅当默认账号存在且处于启用状态时），不自动切换至账号池中的其他账号（仍支持自动 OAuth 续期）。 |

> 当账号池中所有启用账号均处于冷却或限额状态时，调度器会自动回退到全部启用账号列表尝试连接，避免彻底阻断。

### 5. 本地安全与持久化设计（Local Security & Persistence）

- **仅限回环监听**：管理服务严格绑定 `127.0.0.1`，绝不监听 `0.0.0.0` 或对外暴露端口。
- **防 DNS Rebinding 与跨站保护**：后端强制校验 HTTP `Host` 请求头（仅放行 `127.0.0.1[:port]` / `localhost[:port]`）与 `Origin` 请求头，任何外部站点发起的跨源或重绑定请求一律返回 `HTTP 403`；同时统一附带 `Cache-Control: no-store`、`X-Content-Type-Options: nosniff`、`X-Frame-Options: DENY` 安全响应头。
- **前端永不回显明文 Token**：所有 Web API 响应（`PublicAccountView`）仅输出脱敏预览 `token_preview`（前 6 位 + `…` + 后 4 位）与 `has_refresh_token` 布尔状态，绝不向浏览器或日志泄漏明文 `access_token`、`refresh_token` 或 `id_token`。
- **本地存储路径**：账号池与热生效配置默认保存在 `%APPDATA%\OpenDive\`（`accounts.json`、`settings.json`，可通过 `OPENDIVE_HOME` 环境变量自定义目录）；从面板删除账号仅移除 OpenDive 本地池记录，不会删除 `~/.codex/auth.json` 或 CPA 原始文件。

---

## 目录结构

```text
opendive/
├── Cargo.toml
├── LICENSE
├── README.md                  # 英文说明文档（默认）
├── README.zh-CN.md            # 简体中文说明文档
├── assets/
│   └── fonts/                 # 内嵌 SIL OFL 1.1 Inter v4.1 与 JetBrains Mono 开源字体
├── crates/                    # 本地媒体传输与 H.264 编解码辅助 crate
├── docs/
│   └── screenshots/           # 界面与高危审核弹窗预览截图
├── scripts/
│   └── e2e_workbench.py       # 原生 Win32 端到端闭环验证工作台
└── src/
    ├── main.rs                # CLI 参数解析、界面预览参数与 GUI / Headless / Panel-Only 入口
    ├── core/
    │   ├── accounts.rs        # CPA/Codex 多账号池、OAuth 续期、实时额度与 AppSettings
    │   ├── auth.rs            # ~/.codex/auth.json 加载与 JWT Claims 解析
    │   ├── logx.rs            # 自动脱敏（Bearer Redaction）的 UTF-8 日志器
    │   ├── proxy.rs           # 环境变量与 Windows WinINet 注册表代理探测
    │   ├── recorder.rs        # Debug 全生命周期异步录制器（H.264 / WAV / JSONL）
    │   ├── safety.rs          # 三层高危操作审核引擎与 ReviewBroker 跨线程协调器
    │   ├── session.rs         # 异步会话编排（WebRTC / 音视频 / 指令 / 安全审查 / 工具回传）
    │   └── vfs.rs             # 本地沙箱 VFS、原子 VFSPatch 补丁引擎、任务与反馈归档
    ├── net/
    │   ├── lora.rs            # 可选自定义网关健康检查与桥接支持
    │   ├── rtc.rs             # 官方 SkydiveRTC.dll 与原生 Rust WebRTC 封装
    │   └── signaling.rs       # rustls HTTP/2 信令客户端、快速故障切换与完整扩展能力声明
    ├── media/
    │   ├── audio.rs           # 48 kHz 单声道 PCM16 FIFO 麦克风实时推流
    │   ├── capture.rs         # 桌面/窗口采集 + H.264 管道 + PNG 导出
    │   ├── frame_authority.rs # 精确帧栅栏与 inspect 观测同步
    │   └── source_roi.rs      # ROI 与画面裁剪坐标映射
    ├── input/
    │   ├── protocol.rs        # computer.commands 流式聚合器与 NTP 结果构造
    │   ├── keymap.rs          # Windows 虚拟键映射与 SendInput / 子窗口命中
    │   ├── pointer_guard.rs   # 指针安全与焦点保护守卫
    │   └── executor.rs        # 全量 Skydive 指令执行引擎（键鼠/确认门/标注/墨迹/画布/VFS）
    ├── platform/
    │   └── win32.rs           # 零冗余 Win32 FFI 声明（菜单/热键/托盘/内存字体/GDI）
    ├── ui/
    │   ├── mod.rs             # 双主题磨砂悬浮胶囊、NoticePill/TaskPill、右键菜单与托盘
    │   ├── render.rs          # 纯 Rust 2D SDF 光栅化与 Inter + 思源黑体双字体混排引擎
    │   ├── review_modal.rs    # 自绘磨砂玻璃高危操作审核与 ClickPause 确认弹窗
    │   ├── overlay.rs         # 全屏透明 DrawingScene / RasterInk 标注层与目标瞄准环
    │   ├── canvas.rs          # 交互式 .skydivecanvas 浮动协作画布窗
    │   └── popups.rs          # 原生 Win32 TaskNotes（VFS 记忆编辑）与 Feedback 反馈弹窗
    └── web/
        ├── mod.rs             # 127.0.0.1 HTTP/1.1 控制中心后端与离线字体静态路由
        └── panel.html         # 6 标签「Skydive Flight Deck」单页 Web 控制中心
```

---

## 平台支持与运行环境（Platform Support & Requirements）

### 平台支持（Platform Support）

- **当前支持**：**仅支持 Windows（Windows 10 / 11 x64）**。
- **暂不支持**：**macOS 与 Linux 客户端尚未支持**。当前桌面采集、音频输入、键鼠注入、透明置顶浮窗均直接调用 Win32 API，且 WebRTC 运行时依赖 Windows 平台的 `SkydiveRTC.dll`；核心 Rust 业务逻辑与 Skydive 协议层已按模块清晰解耦，保留了未来接入跨平台媒体/输入后端的扩展空间。

### 运行环境要求（Requirements）

1. **操作系统**：Windows 10 / 11（64 位 x64）。
2. **账号凭证（二选一或组合使用）**：
   - 本地已登录 Codex CLI 或 Codex 桌面版，存在 `%USERPROFILE%\.codex\auth.json`（或通过 `CODEX_HOME` 环境变量指定目录）；
   - 或直接启动 OpenDive 本地 Web 管理面板导入 **CLIProxyAPI（CPA）** `codex-*.json` / Codex `auth.json` 账号凭证。
3. **WebRTC 运行时**：已安装 OpenAI Codex 桌面版（程序会自动通过 `Get-AppxPackage OpenAI.Codex` 定位 `SkydiveRTC.dll`，也可手动设置 `SKYDIVE_RTC_DIR` 或将相关 DLL 放在可执行文件同目录）。
4. **FFmpeg**：系统 `PATH` 中包含 `ffmpeg.exe`，或将其放在可执行文件同目录，或通过 `FFMPEG_PATH` 环境变量指定路径。

---

## 下载预编译发行版（推荐）

无需安装 Rust 工具链，直接前往 **[GitHub Releases](https://github.com/MARYCOMPLEX/OpenDive/releases/latest)** 下载 CI 自动编译发布的 Windows x64 绿色发行版：

1. 下载 **`opendive-<version>-windows-x64.zip`**（便携压缩包）或 **`opendive-windows-x64.exe`**（单文件免安装版）。
2. 双击 `opendive.exe` 即可启动置顶磨砂悬浮胶囊（点击右侧滑块图标或右键浮窗打开本地 Skydive Flight Deck 控制中心）。
3. 可选使用同页面附带的 `SHA256SUMS.txt` 校验文件完整性。

> 每次推送 `v*` 标签（或在 Actions 中手动触发）时，GitHub Actions（[`.github/workflows/release.yml`](.github/workflows/release.yml)）会自动在 `windows-latest` 上完成单元测试、Release 编译、打包与发布。

---

## 从源码编译与测试

已在 Rust `stable-x86_64-pc-windows-gnu`（MinGW-w64）工具链下完成验证（同样支持 MSVC 工具链）：

```powershell
# 代码格式与静态检查（零警告）
cargo fmt --check
cargo clippy --all-targets -- -D warnings

# 运行单元测试
cargo test

# 编译优化后的单文件发布版（内置离线开源字体）
cargo build --release
```

编译产物位于 `target\release\opendive.exe`。

---

## 桌面应用（macOS 与 Windows）

[`desktop/`](desktop/README.md) 是面向 CoveOne 的轻量 Tauri v2 应用：一个悬浮胶囊，只需填写 Endpoint 与 API Key，无需导入账号。

```sh
cd desktop && npm install && npm run build
```

---

## 使用说明

### 1. 浮窗交互模式（默认）

直接双击运行 `target\release\opendive.exe`：

| 操作 | 功能 |
| --- | --- |
| 输入任务后按 **Enter** 或点击深色圆形按钮 | 启动实时屏幕 + 语音会话 |
| 会话运行中继续输入文字并按 **Enter** | 发送实时纠偏指令（`input.text.append`） |
| 点击麦克风按钮 | 随时切换开麦 / 静音（实时音量脉冲反馈） |
| 点击滑块图标或右键浮窗 | 在浏览器打开内置本地 Web 管理面板（默认 `http://127.0.0.1:17891`） |
| 按 **Esc** | 清空输入框；输入框为空时停止当前会话 |
| 拖动胶囊空白区域 | 自由移动置顶浮窗位置 |
| 点击 `Retry` 按钮 | 使用原任务重试连接 |
| **双击底部状态栏** | 用记事本打开完整运行日志 `opendive.log` |
| 点击右上角 `×` | 停止会话并退出程序 |

### 2. 独立管理面板与无头命令行模式（Panel-Only & Headless CLI）

```powershell
# 仅启动本地 Web 管理面板并在浏览器打开（不启动浮窗）
.\target\release\opendive.exe --panel-only --panel --panel-port 17891

# 无头自动化执行任务
.\target\release\opendive.exe --headless --prompt "打开记事本并输入 Hello" --timeout 30
```

常用参数：

```text
--panel                    启动时自动在浏览器打开内置 Web 管理面板
--panel-only               仅运行本地 Web 管理面板（不启动浮窗）
--panel-port <PORT>        指定管理面板本机端口（默认: 17891）
--headless                 无浮窗模式运行并在结束时输出 JSON 统计摘要
--prompt <TEXT>            初始任务指令
--model <MODEL>            覆盖模型名称（默认读取面板配置: sd-fast）
--reasoning <LEVEL>        推理强度 low | medium | high（默认: low）
--fps <N>                  推流帧率 1..30（默认: 10）
--width <PX>               推流宽度，最大 1920（默认: 按画面比例自动适配）
--height <PX>              推流高度，最大 1080（只指定一边时保持原比例）
--window-title <TITLE>     绑定指定 Win32 窗口（PrintWindow 模式）
--proof-file <PATH>        监测到 JSON 中 verified=true 时自动收尾
--save-frame <PATH.png>    保存结束时的最后一帧截图
--timeout <SECS>           无头模式或 panel-only 模式最大运行时长（秒）
--no-mic                   禁用麦克风采集
--debug                    开启 Debug 全生命周期录制（保存 H.264 推流视频、48 kHz WAV 音频与完整 JSONL 交互）
--debug-dir <DIR>          自定义 Debug 录制保存目录（自动开启 --debug）
--log <PATH>               自定义日志文件路径
-h, --help                 显示命令行帮助信息
```

### 3. Debug 全生命周期录制模式（Debug Recording Mode）

支持通过命令行参数 `--debug` / `--debug-dir <DIR>`，或在内置 Web 管理面板「会话与网络参数」中勾选 **开启 Debug 全生命周期录制** 启用。录制完全在独立后台线程异步落盘，零阻塞实时推流与键鼠执行，单次会话自动生成独立目录 `session_<YYYYMMDD_HHMMSS>_<id>/`：

| 文件 | 说明 |
| --- | --- |
| `manifest.json` | 会话元数据（模型、FPS、视频帧与物理屏几何尺寸、起止时间戳、媒体统计与结束摘要，**绝不包含 Token 凭证**） |
| `events.jsonl` | 按单调毫秒 `t_ms`、NTP 时间戳与 `video_frame_idx` 对齐的完整事件流（信令摘要、全量原始 `rtc.recv`/`rtc.send` JSON、每条 `cmd.exec` 前后光标与结果、`audio.sync`、定期 RTT 统计） |
| `video.h264` | 实际推送至 WebRTC 的原始 Annex-B H.264 码流（零重复编码，体积小且与远端所见完全一致） |
| `video_frames.jsonl` | 逐帧精确时间戳与字节偏移索引（`frame_idx`、`t_ms`、`ntp_ms`、`byte_offset`、`is_idr`、`pli_replay`） |
| `audio.wav` | 与会话时间轴严格对齐的标准 48 kHz 单声道 16-bit PCM WAV 录音（静音时段自动填零，可直接播放或供音频模型加载） |

```powershell
# 命令行开启 Debug 录制
.\target\release\opendive.exe --debug --debug-dir D:\opendive_recordings

# 使用 FFmpeg 将录制结果无损封装为可直接播放的 MP4（含音轨）
ffmpeg -r 8 -i video.h264 -i audio.wav -c:v copy -c:a aac -shortest session.mp4
```

### 4. 端到端闭环测试工作台

仓库自带原生 Win32 交互式验证工作台 [scripts/e2e_workbench.py](scripts/e2e_workbench.py)，可自动验证「点击生成随机码 → 识别屏幕动态文本 → 逐字符键入 → 点击提交校验」完整闭环：

```powershell
# 终端 1：启动验证工作台
python scripts\e2e_workbench.py

# 终端 2：运行 OpenDive 自动完成校验
.\target\release\opendive.exe --headless --no-mic `
  --window-title "Skydive E2E Verification Workbench" `
  --proof-file scripts\skydive_e2e_proof.json `
  --timeout 55 `
  --prompt "Click [1] GENERATE CODE, read the generated SKY-XXXX code, type it into the white input box, click [2] SUBMIT, and stop once VERIFIED PASSED appears."
```

---

## 常见问题排查

- **提示找不到 `SkydiveRTC.dll`**：请确认已安装 OpenAI Codex 桌面版，或设置环境变量 `SKYDIVE_RTC_DIR` 指向包含 `SkydiveRTC.dll` 的目录。
- **提示找不到 `ffmpeg.exe`**：安装 FFmpeg（如 `winget install Gyan.FFmpeg`）并确保其在 `PATH` 中，或设置 `FFMPEG_PATH`。
- **提示认证失败（HTTP 401）或限流（HTTP 429）**：可在本地 Web 管理面板中点击对应账号的**刷新 Token**、开启自动续期，或导入多个 Codex / CPA 账号并启用 `failover` / `round_robin` 自动切换；若账号缺少有效 `refresh_token`，请重新登录 Codex 客户端或重新导出 CPA 凭证。
- **查看详细网络与指令日志**：直接双击浮窗底部状态栏、在管理面板底部展开「本地脱敏诊断日志」，或查看可执行文件同目录的 `opendive.log`（所有 `Bearer` 令牌已自动脱敏）。

---

## 社区致谢

本项目在网络排障思路、客户端协议分析与分享实践上获得了 **[Linux DO 社区](https://linux.do/)** 的启发与支持。诚挚认可并推荐真诚、友善、团结、专业的技术交流社区 —— **[Linux DO](https://linux.do/)**。

---

## 免责声明与许可

- 本项目为社区独立开发的第三方实验性客户端，与 OpenAI 无任何官方关联；请仅在本人合法授权的账号与设备上使用，并遵守 OpenAI 服务条款。
- 本项目基于 [MIT License](LICENSE) 开源；内嵌的开源字体（**Inter v4.1** 与 **JetBrains Mono**）遵循 **SIL Open Font License 1.1**（见 [assets/fonts/OFL-Inter.txt](assets/fonts/OFL-Inter.txt)）。
