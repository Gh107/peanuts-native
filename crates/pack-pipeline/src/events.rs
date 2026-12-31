// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Structured build event stream (`jsonl`) and legacy `pnb-build` text formatting (`legacy`).

use std::io::Write;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventFormat {
    Jsonl,
    Legacy,
}

impl EventFormat {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "jsonl" | "json" => Some(Self::Jsonl),
            "legacy" | "text" => Some(Self::Legacy),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildEvent {
    pub phase: String,
    pub step: String,
    pub done: u64,
    pub total: u64,
    pub elapsed_ms: u64,
    pub rss_mib: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_id: Option<String>,
}

impl BuildEvent {
    pub fn new(phase: impl Into<String>, step: impl Into<String>, elapsed_ms: u64) -> Self {
        Self {
            phase: phase.into(),
            step: step.into(),
            done: 0,
            total: 0,
            elapsed_ms,
            rss_mib: current_rss_mib(),
            error_code: None,
            message: None,
            pack_path: None,
            title_id: None,
        }
    }

    pub fn with_progress(mut self, done: u64, total: u64) -> Self {
        self.done = done;
        self.total = total;
        self
    }

    pub fn with_message(mut self, msg: impl Into<String>) -> Self {
        self.message = Some(msg.into());
        self
    }

    pub fn with_error(mut self, code: impl Into<String>, msg: impl Into<String>) -> Self {
        self.error_code = Some(code.into());
        self.message = Some(msg.into());
        self
    }

    pub fn with_pack(mut self, title_id: impl Into<String>, pack_path: impl Into<String>) -> Self {
        self.title_id = Some(title_id.into());
        self.pack_path = Some(pack_path.into());
        self
    }

    /// Formats the event as a single legacy `pnb-build`-compatible line.
    pub fn to_legacy_line(&self) -> String {
        if let Some(ref code) = self.error_code {
            let msg = self.message.as_deref().unwrap_or(code.as_str());
            return format!("[RED] {msg}");
        }
        match self.phase.as_str() {
            "game" => {
                let tid = self.title_id.as_deref().unwrap_or("");
                let msg = self.message.as_deref().unwrap_or(tid);
                format!("game: {msg}")
            }
            "pack" => {
                let p = self.pack_path.as_deref().unwrap_or("");
                format!("pack: {p}")
            }
            "done" => {
                let p = self
                    .pack_path
                    .as_deref()
                    .or(self.message.as_deref())
                    .unwrap_or("ok");
                format!("done: {p}")
            }
            "shader_split" => {
                if self.total > 0 {
                    format!("shaders: splitting\nprogress: {}/{}", self.done, self.total)
                } else {
                    "shaders: splitting".to_string()
                }
            }
            "shader_build" => {
                if self.total > 0 {
                    format!("shaders: building\nprogress: {}/{}", self.done, self.total)
                } else {
                    "shaders: building".to_string()
                }
            }
            _ => {
                if self.total > 0 {
                    format!("progress: {}/{}", self.done, self.total)
                } else if let Some(ref msg) = self.message {
                    msg.clone()
                } else {
                    format!("{}: {}", self.phase, self.step)
                }
            }
        }
    }
}

pub trait EventSink: Send + Sync {
    fn emit(&self, event: &BuildEvent);
}

/// Writes one JSON object per line to the underlying writer.
pub struct JsonlEventSink<W: Write + Send> {
    writer: Mutex<W>,
}

impl<W: Write + Send> JsonlEventSink<W> {
    pub fn new(writer: W) -> Self {
        Self {
            writer: Mutex::new(writer),
        }
    }

    pub fn into_inner(self) -> W {
        self.writer.into_inner().unwrap_or_else(|e| e.into_inner())
    }
}

impl<W: Write + Send> EventSink for JsonlEventSink<W> {
    fn emit(&self, event: &BuildEvent) {
        if let Ok(line) = serde_json::to_string(event) {
            let mut w = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            let _ = writeln!(w, "{line}");
            let _ = w.flush();
        }
    }
}

/// Writes legacy `pnb-build`-compatible text lines.
pub struct LegacyTextSink<W: Write + Send> {
    writer: Mutex<W>,
}

impl<W: Write + Send> LegacyTextSink<W> {
    pub fn new(writer: W) -> Self {
        Self {
            writer: Mutex::new(writer),
        }
    }

    pub fn into_inner(self) -> W {
        self.writer.into_inner().unwrap_or_else(|e| e.into_inner())
    }
}

impl<W: Write + Send> EventSink for LegacyTextSink<W> {
    fn emit(&self, event: &BuildEvent) {
        let line = event.to_legacy_line();
        let mut w = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        let _ = writeln!(w, "{line}");
        let _ = w.flush();
    }
}

/// No-op sink for silent runs and tests.
pub struct NullEventSink;

impl EventSink for NullEventSink {
    fn emit(&self, _event: &BuildEvent) {}
}

/// Best-effort current process RSS in MiB (`/proc/self/statm` on Linux/Android using
/// `sysconf(_SC_PAGESIZE)` with a 4 KiB fallback, `0` elsewhere).
pub fn current_rss_mib() -> u64 {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let page_size = linux_page_size().unwrap_or(4096);
        if let Ok(text) = std::fs::read_to_string("/proc/self/statm")
            && let Some(rss_pages) = text
                .split_whitespace()
                .nth(1)
                .and_then(|s| s.parse::<u64>().ok())
        {
            return (rss_pages.saturating_mul(page_size)) / (1024 * 1024);
        }
        0
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        0
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn linux_page_size() -> Option<u64> {
    unsafe extern "C" {
        fn sysconf(name: i32) -> isize;
    }
    // _SC_PAGESIZE is 30 on Linux glibc/musl and 39 on Android bionic.
    #[cfg(target_os = "android")]
    const SC_PAGESIZE: i32 = 39;
    #[cfg(not(target_os = "android"))]
    const SC_PAGESIZE: i32 = 30;
    let ps = unsafe { sysconf(SC_PAGESIZE) };
    (ps > 0).then_some(ps as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jsonl_sink_emits_valid_json_lines() {
        let sink = JsonlEventSink::new(Vec::<u8>::new());
        sink.emit(
            &BuildEvent::new("rewrite", "main", 42)
                .with_progress(1, 3)
                .with_pack("0100000000000000", "/tmp/pack"),
        );
        let bytes = sink.into_inner();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.ends_with('\n'));
        let parsed: BuildEvent = serde_json::from_str(text.trim()).unwrap();
        assert_eq!(parsed.phase, "rewrite");
        assert_eq!(parsed.step, "main");
        assert_eq!(parsed.done, 1);
        assert_eq!(parsed.total, 3);
        assert_eq!(parsed.elapsed_ms, 42);
        assert_eq!(parsed.pack_path.as_deref(), Some("/tmp/pack"));
    }

    #[test]
    fn legacy_sink_matches_pnb_build_prefixes() {
        assert_eq!(
            BuildEvent::new("game", "select", 0)
                .with_pack("0100000000000000", "/p")
                .with_message("0100000000000000 Sample")
                .to_legacy_line(),
            "game: 0100000000000000 Sample"
        );
        assert_eq!(
            BuildEvent::new("pack", "out", 0)
                .with_pack("0100000000000000", "/out/pack")
                .to_legacy_line(),
            "pack: /out/pack"
        );
        assert_eq!(
            BuildEvent::new("shader_split", "scan", 0)
                .with_progress(5, 10)
                .to_legacy_line(),
            "shaders: splitting\nprogress: 5/10"
        );
        assert_eq!(
            BuildEvent::new("shader_build", "vk", 0)
                .with_progress(2, 4)
                .to_legacy_line(),
            "shaders: building\nprogress: 2/4"
        );
        assert_eq!(
            BuildEvent::new("done", "finish", 100)
                .with_pack("0100000000000000", "/out/pack")
                .to_legacy_line(),
            "done: /out/pack"
        );
        assert_eq!(
            BuildEvent::new("error", "fail", 100)
                .with_error("bad_keys", "missing header_key")
                .to_legacy_line(),
            "[RED] missing header_key"
        );
    }
}
