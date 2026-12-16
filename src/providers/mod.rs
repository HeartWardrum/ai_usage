pub mod antigravity;
pub mod codex;

use crate::model::QuotaSnapshot;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Fetch both providers concurrently on short-lived worker threads.
pub fn fetch_all(demo_mode: bool) -> QuotaSnapshot {
    if demo_mode {
        return QuotaSnapshot::demo();
    }

    let ag_handle = std::thread::spawn(antigravity::fetch);
    let cx_handle = std::thread::spawn(codex::fetch);

    let antigravity = ag_handle
        .join()
        .unwrap_or_else(|_| crate::model::ProviderQuota::error(
            crate::model::ProviderId::Antigravity,
            "Worker panicked",
        ));
    let codex = cx_handle
        .join()
        .unwrap_or_else(|_| crate::model::ProviderQuota::error(
            crate::model::ProviderId::Codex,
            "Worker panicked",
        ));

    QuotaSnapshot {
        antigravity,
        codex,
        is_demo: false,
    }
}

/// Locate an executable in PATH or common user install locations on Windows.
pub fn find_executable(names: &[&str], extra_paths: &[PathBuf]) -> Option<PathBuf> {
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in names {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    for candidate in extra_paths {
        if candidate.is_file() {
            return Some(candidate.clone());
        }
    }
    None
}

/// Build a Windows Command with CREATE_NO_WINDOW, handling .cmd/.bat wrappers cleanly.
pub fn build_hidden_command(exe: &Path, args: &[&str]) -> Command {
    let is_batch = exe
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
        .unwrap_or(false);

    let mut cmd = if is_batch {
        let mut c = Command::new("cmd.exe");
        c.arg("/C").arg(exe);
        c
    } else {
        Command::new(exe)
    };
    cmd.args(args);
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}
