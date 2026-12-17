use crate::model::{ProviderId, ProviderQuota, ProviderStatus, SubPoolQuota, WindowQuota};
use crate::providers::{build_hidden_command, find_executable};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

const CLI_TIMEOUT: Duration = Duration::from_secs(12);

pub fn fetch() -> ProviderQuota {
    let Some(exe) = find_agy_executable() else {
        return ProviderQuota::not_installed(
            ProviderId::Antigravity,
            "请先安装 Antigravity CLI (agy) 并运行 agy 登录",
        );
    };

    match run_agy_usage(&exe, &["usage", "--json"])
        .or_else(|_| run_agy_usage(&exe, &["usage", "--output-format", "json"]))
    {
        Ok(stdout) => parse_agy_json(&stdout),
        Err(err) => {
            let lower = err.to_lowercase();
            if lower.contains("sign in")
                || lower.contains("login")
                || lower.contains("auth")
                || lower.contains("unauthenticated")
                || lower.contains("unauthorized")
            {
                ProviderQuota::auth_required(
                    ProviderId::Antigravity,
                    "请在终端运行 agy 完成登录",
                )
            } else {
                ProviderQuota::error(ProviderId::Antigravity, err)
            }
        }
    }
}

pub fn find_agy_executable() -> Option<PathBuf> {
    let mut extras = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        extras.push(local.join("agy").join("bin").join("agy.exe"));
        extras.push(local.join("agy").join("agy.exe"));
        extras.push(local.join("Programs").join("antigravity").join("agy.exe"));
        extras.push(local.join("Programs").join("antigravity").join("bin").join("agy.exe"));
        extras.push(local.join("antigravity").join("bin").join("agy.exe"));
        extras.push(local.join("antigravity-cli").join("agy.exe"));
    }
    if let Some(profile) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        extras.push(profile.join(".local").join("bin").join("agy.exe"));
        extras.push(profile.join(".antigravity").join("bin").join("agy.exe"));
    }
    find_executable(&["agy.exe", "agy.cmd"], &extras)
}

fn run_agy_usage(exe: &PathBuf, args: &[&str]) -> Result<String, String> {
    let mut child = build_hidden_command(exe, args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to start `agy`: {}", e))?;

    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if start.elapsed() >= CLI_TIMEOUT {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("`agy usage` timed out".to_string());
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(e) => return Err(format!("Failed waiting for `agy`: {}", e)),
        }
    }

    let output = child
        .wait_with_output()
        .map_err(|e| format!("Failed reading `agy` output: {}", e))?;

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();

    if !output.status.success() {
        let msg = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("`agy usage` exited with {}", output.status)
        };
        return Err(msg);
    }

    if stdout.is_empty() {
        return Err("`agy usage` returned empty output".to_string());
    }

    Ok(stdout)
}

pub fn parse_agy_json(raw: &str) -> ProviderQuota {
    // Some CLIs print warnings before JSON; locate the first '{'.
    let json_slice = match raw.find('{') {
        Some(idx) => &raw[idx..],
        None => {
            return ProviderQuota::error(
                ProviderId::Antigravity,
                "Unexpected non-JSON output from `agy usage`",
            );
        }
    };

    let root: Value = match serde_json::from_str(json_slice) {
        Ok(v) => v,
        Err(e) => {
            return ProviderQuota::error(
                ProviderId::Antigravity,
                format!("Invalid JSON from `agy`: {}", e),
            );
        }
    };

    // Support multiple envelope layouts:
    // 1. { command: { data: { groups: [...] } } }
    // 2. { data: { groups: [...] } }
    // 3. { response: { groups: [...] } }
    // 4. { groups: [...] }
    let groups = root
        .pointer("/command/data/groups")
        .or_else(|| root.pointer("/result/data/groups"))
        .or_else(|| root.pointer("/result/groups"))
        .or_else(|| root.pointer("/data/groups"))
        .or_else(|| root.pointer("/response/groups"))
        .or_else(|| root.get("groups"))
        .and_then(|v| v.as_array());

    let Some(groups) = groups else {
        // Check for an explicit error message in the JSON payload.
        if let Some(err_msg) = root
            .pointer("/error/message")
            .or_else(|| root.get("error"))
            .or_else(|| root.get("message"))
            .and_then(|v| v.as_str())
        {
            return ProviderQuota::error(ProviderId::Antigravity, err_msg.to_string());
        }
        return ProviderQuota::error(
            ProviderId::Antigravity,
            "No quota groups found in `agy usage` output",
        );
    };

    let mut five_hour: Option<WindowQuota> = None;
    let mut weekly: Option<WindowQuota> = None;
    let mut sub_pools: Vec<SubPoolQuota> = Vec::new();

    // Filter to Google's own Gemini model group only (exclude third-party Claude/GPT pools).
    let google_groups: Vec<&Value> = groups
        .iter()
        .filter(|g| is_google_model_group(g))
        .collect();
    let target_groups: Vec<&Value> = if !google_groups.is_empty() {
        google_groups
    } else {
        groups.iter().take(1).collect()
    };

    for group in target_groups {
        let group_name = group
            .get("displayName")
            .or_else(|| group.get("display_name"))
            .or_else(|| group.get("name"))
            .or_else(|| group.get("description"))
            .and_then(|v| v.as_str())
            .unwrap_or("Gemini Models")
            .to_string();

        let Some(buckets) = group.get("buckets").and_then(|v| v.as_array()) else {
            continue;
        };

        let mut group_lowest_5h: Option<(f32, Option<DateTime<Utc>>)> = None;

        for bucket in buckets {
            if bucket
                .get("disabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                continue;
            }

            if is_third_party_bucket(bucket) {
                continue;
            }

            let remaining_pct = extract_remaining_percent(bucket);
            let Some(remaining_pct) = remaining_pct else {
                continue;
            };

            let reset_at = bucket
                .get("reset_time")
                .or_else(|| bucket.get("resetTime"))
                .and_then(parse_timestamp);

            let window_hint = bucket
                .get("window")
                .or_else(|| bucket.get("id"))
                .or_else(|| bucket.get("description"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_lowercase();

            let is_weekly = classify_is_weekly(&window_hint, reset_at);

            if is_weekly {
                update_min_window(&mut weekly, "每周额度", remaining_pct, reset_at);
            } else {
                update_min_window(&mut five_hour, "5小时额度", remaining_pct, reset_at);
                match group_lowest_5h {
                    Some((prev, _)) if remaining_pct >= prev => {}
                    _ => group_lowest_5h = Some((remaining_pct, reset_at)),
                }
            }
        }

        if let Some((pct, reset_at)) = group_lowest_5h {
            sub_pools.push(SubPoolQuota {
                name: group_name,
                remaining_percent: pct,
                reset_at,
            });
        }
    }

    if five_hour.is_none() && weekly.is_none() {
        return ProviderQuota::error(
            ProviderId::Antigravity,
            "No active quota buckets reported by `agy`",
        );
    }

    ProviderQuota {
        id: ProviderId::Antigravity,
        status: ProviderStatus::Ok,
        five_hour,
        weekly,
        sub_pools,
        updated_at: Some(Utc::now()),
    }
}

fn extract_remaining_percent(bucket: &Value) -> Option<f32> {
    if let Some(frac) = bucket
        .get("remaining_fraction")
        .or_else(|| bucket.get("remainingFraction"))
        .and_then(|v| v.as_f64())
    {
        return Some((frac * 100.0).clamp(0.0, 100.0) as f32);
    }
    if let Some(pct) = bucket
        .get("remaining_percent")
        .or_else(|| bucket.get("remainingPercent"))
        .and_then(|v| v.as_f64())
    {
        return Some(pct.clamp(0.0, 100.0) as f32);
    }
    if let Some(used) = bucket
        .get("used_percent")
        .or_else(|| bucket.get("usedPercent"))
        .and_then(|v| v.as_f64())
    {
        return Some((100.0 - used).clamp(0.0, 100.0) as f32);
    }
    None
}

fn parse_timestamp(val: &Value) -> Option<DateTime<Utc>> {
    if let Some(s) = val.as_str() {
        if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
            return Some(dt.with_timezone(&Utc));
        }
    } else if let Some(secs) = val.as_i64() {
        return DateTime::from_timestamp(secs, 0);
    }
    None
}

fn classify_is_weekly(hint: &str, reset_at: Option<DateTime<Utc>>) -> bool {
    if hint.contains("week") || hint.contains("7d") || hint.contains("secondary") {
        return true;
    }
    if hint.contains("5h")
        || hint.contains("hour")
        || hint.contains("primary")
        || hint.contains("session")
    {
        return false;
    }
    if let Some(reset) = reset_at {
        let diff_hours = reset.signed_duration_since(Utc::now()).num_hours();
        if diff_hours > 12 {
            return true;
        }
    }
    false
}

fn is_google_model_group(group: &Value) -> bool {
    let name = group
        .get("name")
        .or_else(|| group.get("displayName"))
        .or_else(|| group.get("display_name"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_lowercase();
    if name.contains("claude") || name.contains("gpt") || name.contains("3p") {
        return false;
    }
    if name.contains("gemini") || name.contains("google") {
        return true;
    }
    // Fallback: check bucket ids (e.g. "gemini-weekly", "gemini-5h")
    if let Some(buckets) = group.get("buckets").and_then(|v| v.as_array()) {
        return buckets.iter().any(|b| {
            b.get("id")
                .and_then(|v| v.as_str())
                .map(|id| id.to_lowercase().starts_with("gemini"))
                .unwrap_or(false)
        });
    }
    false
}

fn is_third_party_bucket(bucket: &Value) -> bool {
    let id = bucket
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_lowercase();
    id.starts_with("3p") || id.contains("claude") || id.contains("gpt")
}

fn update_min_window(
    slot: &mut Option<WindowQuota>,
    label: &str,
    remaining_pct: f32,
    reset_at: Option<DateTime<Utc>>,
) {
    match slot {
        Some(existing) if remaining_pct >= existing.remaining_percent => {}
        _ => {
            *slot = Some(WindowQuota::new(label, remaining_pct, reset_at));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_agy_command_envelope_google_only() {
        let sample = r#"{
          "command": {
            "data": {
              "groups": [
                {
                  "name": "Gemini Models",
                  "buckets": [
                    {
                      "id": "gemini-weekly",
                      "window": "weekly",
                      "remaining_fraction": 0.734,
                      "reset_time": "2026-12-20T01:24:38Z"
                    },
                    {
                      "id": "gemini-5h",
                      "window": "5h",
                      "remaining_fraction": 0.863,
                      "reset_time": "2026-12-16T12:51:18Z"
                    }
                  ]
                },
                {
                  "name": "Claude and GPT models",
                  "buckets": [
                    {
                      "id": "3p-weekly",
                      "window": "weekly",
                      "remaining_fraction": 0.591,
                      "reset_time": "2026-12-20T11:45:31Z"
                    },
                    {
                      "id": "3p-5h",
                      "window": "5h",
                      "remaining_fraction": 1.0
                    }
                  ]
                }
              ]
            }
          }
        }"#;

        let parsed = parse_agy_json(sample);
        assert!(parsed.status.is_ok());
        assert!((parsed.five_hour.as_ref().unwrap().remaining_percent - 86.3).abs() < 0.1);
        assert!((parsed.weekly.as_ref().unwrap().remaining_percent - 73.4).abs() < 0.1);
        assert_eq!(parsed.sub_pools.len(), 1);
    }
}
