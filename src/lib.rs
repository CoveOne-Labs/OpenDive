//! OpenDive (`opendive`): High-performance Rust Windows & macOS alternative client for OpenAI Skydive.
//!
//! The `opendive` binary and the desktop app in `desktop/` both run on this library.
//!
//! Architecture:
//! - `core/`     : CPA/Codex multi-account pool, OAuth refresh, live quota check, logging, proxy detection, session orchestrator
//! - `net/`      : `rustls` HTTP/2 signaling with fast IPv4/proxy failover + safe `SkydiveRTC.dll` WebRTC wrapper
//! - `media/`    : Desktop/PrintWindow H.264 video capture pipeline + 48 kHz mono PCM16 FIFO microphone streamer
//! - `input/`    : Streaming `computer.commands` accumulator + Win32 `SendInput`/`PostMessageW` executor
//! - `platform/` : Minimal zero-bloat Win32 / macOS framework FFI bindings
//! - `ui/`       : Always-on-top SDF anti-aliased floating pill UI with native Win32 `EDIT` IME (Web panel + system alerts on macOS)
//! - `web/`      : Zero-dependency embedded local Web Management Panel (`127.0.0.1`, CPA-compatible JSON import)

pub mod core;
mod input;
mod media;
pub mod net;
#[cfg(target_os = "windows")]
pub use media::capture::find_ffmpeg;
pub mod platform;
#[cfg(target_os = "windows")]
pub mod ui;
#[cfg(target_os = "macos")]
#[path = "ui/macos.rs"]
pub mod ui;
pub mod web;
