use crate::model::{ProviderId, ProviderQuota, ProviderStatus, WindowQuota};
use crate::providers::{build_hidden_command, find_executable};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::Duration;

const RPC_TIMEOUT: Duration = Duration::from_secs(12);

pub fn fetch() -> ProviderQuota {
    let Some(exe) = find_codex_executable() else {
        return ProviderQuota::not_installed(
            ProviderId::Codex,
            "请先安装 Codex CLI 并运行 codex login 登录",
        );
    };

    match query_codex_rate_limits(&exe) {
        Ok(value) => parse_codex_response(&value),
        Err(err) => {
            let lower = err.to_lowercase();
            if lower.contains("auth")
                || lower.contains("login")
                || lower.contains("unauthorized")
                || lower.contains("sign in")
                || lower.contains("not logged")
            {
                ProviderQuota::auth_required(
                    ProviderId::Codex,
                    "请在终端运行 codex login 完成登录",
                )
            } else {
                ProviderQuota::error(ProviderId::Codex, err)
            }
        }
    }
}

pub fn find_codex_executable() -> Option<PathBuf> {
    let mut extras = Vec::new();
    if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) {
        extras.push(appdata.join("npm").join("codex.cmd"));
        extras.push(appdata.join("npm").join("codex.exe"));
    }
    if let Some(profile) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        extras.push(profile.join(".cargo").join("bin").join("codex.exe"));
        extras.push(profile.join(".local").join("bin").join("codex.exe"));
    }
    let found = find_executable(&["codex.exe", "codex.cmd"], &extras)?;
    Some(resolve_native_codex_exe(&found).unwrap_or(found))
}

/// If `exe` is an npm `.cmd`/`.bat` wrapper (e.g. `codex.cmd`), resolve it to the
/// underlying native `codex.exe` binary. Running the native binary directly avoids
/// spawning `cmd.exe -> node.exe -> codex.exe`, where `codex.js` spawns `codex.exe`
/// without `windowsHide: true` and flashes a visible console window on Windows.
fn resolve_native_codex_exe(exe: &Path) -> Option<PathBuf> {
    let is_batch = exe
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
        .unwrap_or(false);
    if !is_batch {
        return None;
    }

    let base_dir = exe.parent()?;
    let node_modules = base_dir.join("node_modules");

    let targets: &[(&str, &str)] = if cfg!(target_arch = "aarch64") {
        &[
            ("codex-win32-arm64", "aarch64-pc-windows-msvc"),
            ("codex-win32-x64", "x86_64-pc-windows-msvc"),
        ]
    } else {
        &[
            ("codex-win32-x64", "x86_64-pc-windows-msvc"),
            ("codex-win32-arm64", "aarch64-pc-windows-msvc"),
        ]
    };

    for (pkg, triple) in targets {
        let candidates = [
            // Nested optionalDependency under @openai/codex
            node_modules
                .join("@openai")
                .join("codex")
                .join("node_modules")
                .join("@openai")
                .join(pkg)
                .join("vendor")
                .join(triple)
                .join("bin")
                .join("codex.exe"),
            // Hoisted optionalDependency under top-level node_modules/@openai
            node_modules
                .join("@openai")
                .join(pkg)
                .join("vendor")
                .join(triple)
                .join("bin")
                .join("codex.exe"),
            // Legacy vendor layout directly inside @openai/codex
            node_modules
                .join("@openai")
                .join("codex")
                .join("vendor")
                .join(triple)
                .join("bin")
                .join("codex.exe"),
        ];
        for candidate in candidates {
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    None
}

fn query_codex_rate_limits(exe: &PathBuf) -> Result<Value, String> {
    let mut child = build_hidden_command(exe, &["app-server"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed to start `codex app-server`: {}", e))?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "Failed to open codex stdin".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Failed to open codex stdout".to_string())?;

    let (tx, rx) = mpsc::channel::<Value>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() || !trimmed.starts_with('{') {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                if tx.send(val).is_err() {
                    break;
                }
            }
        }
    });

    let result = (|| -> Result<Value, String> {
        // 1. JSON-RPC initialize handshake
        let init_req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "clientInfo": {
                    "name": "ai-usage-bar",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }
        });
        writeln!(stdin, "{}", init_req).map_err(|e| format!("Write init failed: {}", e))?;
        stdin.flush().map_err(|e| format!("Flush init failed: {}", e))?;

        wait_for_id(&rx, 1)?;

        // 2. initialized notification
        let initialized_notif = serde_json::json!({
            "jsonrpc": "2.0",
            "method": "initialized"
        });
        writeln!(stdin, "{}", initialized_notif)
            .map_err(|e| format!("Write initialized failed: {}", e))?;
        stdin.flush().map_err(|e| format!("Flush initialized failed: {}", e))?;

        // 3. Query account/rateLimits/read
        let read_req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "account/rateLimits/read",
            "params": {}
        });
        writeln!(stdin, "{}", read_req).map_err(|e| format!("Write read failed: {}", e))?;
        stdin.flush().map_err(|e| format!("Flush read failed: {}", e))?;

        wait_for_id(&rx, 2)
    })();

    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();

    result
}

fn wait_for_id(rx: &mpsc::Receiver<Value>, target_id: i64) -> Result<Value, String> {
    let deadline = std::time::Instant::now() + RPC_TIMEOUT;
    loop {
        let now = std::time::Instant::now();
        if now >= deadline {
            return Err("Timed out waiting for `codex app-server` response".to_string());
        }
        let msg = rx
            .recv_timeout(deadline - now)
            .map_err(|_| "Timed out waiting for `codex app-server`".to_string())?;

        if msg.get("id").and_then(|v| v.as_i64()) == Some(target_id) {
            if let Some(err) = msg.get("error") {
                let err_msg = err
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("codex RPC returned an error");
                return Err(err_msg.to_string());
            }
            return Ok(msg);
        }
    }
}

pub fn parse_codex_response(msg: &Value) -> ProviderQuota {
    let rate_limits = msg
        .pointer("/result/rateLimits")
        .or_else(|| msg.pointer("/result/rate_limits"))
        .or_else(|| {
            msg.pointer("/result/rateLimitsByLimitId")
                .and_then(|v| v.as_object())
                .and_then(|map| map.values().next())
        })
        .or_else(|| msg.get("result"));

    let Some(rl) = rate_limits else {
        return ProviderQuota::error(
            ProviderId::Codex,
            "Missing rateLimits in Codex response",
        );
    };

    let five_hour = rl.get("primary").and_then(|b| parse_bucket(b, "5小时额度"));
    let weekly = rl.get("secondary").and_then(|b| parse_bucket(b, "每周额度"));

    if five_hour.is_none() && weekly.is_none() {
        return ProviderQuota::auth_required(
            ProviderId::Codex,
            "未获取到 Codex 额度，请检查 codex login 登录状态",
        );
    }

    ProviderQuota {
        id: ProviderId::Codex,
        status: ProviderStatus::Ok,
        five_hour,
        weekly,
        sub_pools: Vec::new(),
        updated_at: Some(Utc::now()),
    }
}

fn parse_bucket(bucket: &Value, default_label: &str) -> Option<WindowQuota> {
    if bucket.is_null() {
        return None;
    }

    let remaining = if let Some(used) = bucket
        .get("usedPercent")
        .or_else(|| bucket.get("used_percent"))
        .and_then(|v| v.as_f64())
    {
        (100.0 - used).clamp(0.0, 100.0) as f32
    } else if let Some(rem) = bucket
        .get("remainingPercent")
        .or_else(|| bucket.get("remaining_percent"))
        .and_then(|v| v.as_f64())
    {
        rem.clamp(0.0, 100.0) as f32
    } else {
        return None;
    };

    let reset_at = bucket
        .get("resetsAt")
        .or_else(|| bucket.get("resets_at"))
        .or_else(|| bucket.get("resetAt"))
        .and_then(|v| {
            if let Some(secs) = v.as_i64() {
                DateTime::from_timestamp(secs, 0)
            } else if let Some(s) = v.as_str() {
                DateTime::parse_from_rfc3339(s)
                    .ok()
                    .map(|dt| dt.with_timezone(&Utc))
            } else {
                None
            }
        });

    let label = bucket
        .get("windowDurationMins")
        .or_else(|| bucket.get("window_duration_mins"))
        .and_then(|v| v.as_i64())
        .map(|mins| {
            if mins >= 60 * 24 {
                format!("{}天额度", mins / (60 * 24))
            } else if mins >= 60 {
                format!("{}小时额度", mins / 60)
            } else {
                default_label.to_string()
            }
        })
        .unwrap_or_else(|| default_label.to_string());

    Some(WindowQuota::new(label, remaining, reset_at))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_codex_rate_limits() {
        let sample: Value = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": {
                "rateLimits": {
                    "primary": {
                        "usedPercent": 72.0,
                        "windowDurationMins": 300,
                        "resetsAt": 1797430000
                    },
                    "secondary": {
                        "usedPercent": 15.0,
                        "windowDurationMins": 10080,
                        "resetsAt": 1797900000
                    }
                }
            }
        });

        let parsed = parse_codex_response(&sample);
        assert!(parsed.status.is_ok());
        assert_eq!(parsed.five_hour.as_ref().unwrap().remaining_percent, 28.0);
        assert_eq!(parsed.weekly.as_ref().unwrap().remaining_percent, 85.0);
    }

    #[test]
    fn resolves_native_codex_exe_from_npm_cmd() {
        let tmp = std::env::temp_dir().join(format!(
            "ai_usage_codex_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);

        let cmd_path = tmp.join("codex.cmd");
        let native_exe = tmp
            .join("node_modules")
            .join("@openai")
            .join("codex")
            .join("node_modules")
            .join("@openai")
            .join("codex-win32-x64")
            .join("vendor")
            .join("x86_64-pc-windows-msvc")
            .join("bin")
            .join("codex.exe");

        std::fs::create_dir_all(native_exe.parent().unwrap()).unwrap();
        std::fs::write(&cmd_path, "@echo off").unwrap();
        std::fs::write(&native_exe, "").unwrap();

        assert_eq!(resolve_native_codex_exe(&cmd_path), Some(native_exe.clone()));
        assert_eq!(resolve_native_codex_exe(&native_exe), None);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
