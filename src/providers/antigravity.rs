use crate::model::{ProviderId, ProviderQuota, ProviderStatus, SubPoolQuota, WindowQuota};
use crate::providers::{find_executable, http, run_isolated_single_process};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;
use windows::core::PCWSTR;
use windows::Win32::Security::Credentials::{
    CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC,
};

const CLI_TIMEOUT: Duration = Duration::from_secs(12);
const HTTP_TIMEOUT_MS: i32 = 10_000;
const CRED_TARGET: &str = "gemini:antigravity";
const USER_AGENT: &str = "antigravity/1.6.0 windows/amd64";
const LOAD_CODE_ASSIST_URL: &str =
    "https://daily-cloudcode-pa.googleapis.com/v1internal:loadCodeAssist";
const FETCH_MODELS_URL: &str =
    "https://daily-cloudcode-pa.googleapis.com/v1internal:fetchAvailableModels";
const QUOTA_SUMMARY_URL: &str =
    "https://daily-cloudcode-pa.googleapis.com/v1internal:retrieveUserQuotaSummary";

static CACHED_PROJECT: Mutex<Option<String>> = Mutex::new(None);

pub fn has_antigravity_auth() -> bool {
    read_keyring_access_token().is_some()
}

pub fn fetch() -> ProviderQuota {
    // 1. Primary path: run official `agy.exe usage --json` inside a kernel-enforced
    //    ActiveProcessLimit=1 Job Object so it returns BOTH Gemini 5h and Gemini Weekly
    //    quotas + reset times, while physically blocking `agy`'s auto_updater from ever
    //    spawning a detached child / flashing Windows Terminal.
    if let Some(exe) = find_agy_executable() {
        let is_exe = exe
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("exe"))
            .unwrap_or(false);
        if is_exe {
            match run_agy_isolated(&exe, &["usage", "--json"])
                .or_else(|_| run_agy_isolated(&exe, &["usage", "--output-format", "json"]))
            {
                Ok(stdout) => {
                    let parsed = parse_agy_json(&stdout);
                    if parsed.status.is_ok() {
                        return parsed;
                    }
                }
                Err(err) => {
                    let lower = err.to_lowercase();
                    if lower.contains("sign in")
                        || lower.contains("login")
                        || lower.contains("auth")
                        || lower.contains("unauthenticated")
                        || lower.contains("unauthorized")
                    {
                        return ProviderQuota::auth_required(
                            ProviderId::Antigravity,
                            "请在终端运行 agy 完成登录",
                        );
                    }
                    // Fall through to pure HTTP path as backup
                }
            }
        }
    }

    // 2. Fallback path: pure direct WinHTTP using Windows Credential Manager token
    //    (works even when `agy.exe` is not installed).
    let Some(token) = read_keyring_access_token() else {
        if find_agy_executable().is_none() {
            return ProviderQuota::not_installed(
                ProviderId::Antigravity,
                "请先安装 Antigravity CLI (agy) 并运行 agy 登录",
            );
        }
        return ProviderQuota::auth_required(
            ProviderId::Antigravity,
            "请先登录 Antigravity App 或在终端运行 agy 登录",
        );
    };

    match fetch_via_http(&token) {
        Ok(quota) => quota,
        Err(HttpErr::AuthExpired) => ProviderQuota::auth_required(
            ProviderId::Antigravity,
            "登录令牌已过期，请打开 Antigravity 或运行 agy 刷新",
        ),
        Err(HttpErr::Other(err)) => ProviderQuota::error(ProviderId::Antigravity, err),
    }
}

fn run_agy_isolated(exe: &PathBuf, args: &[&str]) -> Result<String, String> {
    let (code, stdout, stderr) = run_isolated_single_process(exe, args, CLI_TIMEOUT)?;
    if code != 0 {
        let msg = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("`agy usage` exited with code {}", code)
        };
        return Err(msg);
    }
    if stdout.is_empty() {
        return Err("`agy usage` returned empty output".to_string());
    }
    Ok(stdout)
}

enum HttpErr {
    AuthExpired,
    Other(String),
}

fn fetch_via_http(access_token: &str) -> Result<ProviderQuota, HttpErr> {
    let bearer = format!("Bearer {}", access_token);
    let headers = [
        ("Authorization", bearer.as_str()),
        ("Content-Type", "application/json"),
        ("User-Agent", USER_AGENT),
    ];

    let project = get_or_fetch_project(&headers)?;
    let body = match project {
        Some(ref proj) => serde_json::json!({ "project": proj }).to_string(),
        None => "{}".to_string(),
    };

    // 1. Try retrieveUserQuotaSummary (gives 5h + weekly buckets when Gemini group is returned).
    let mut five_hour: Option<WindowQuota> = None;
    let mut weekly: Option<WindowQuota> = None;
    let mut sub_pools: Vec<SubPoolQuota> = Vec::new();

    if let Ok(summary_resp) = http::request(
        "POST",
        QUOTA_SUMMARY_URL,
        &headers,
        Some(&body),
        HTTP_TIMEOUT_MS,
    ) {
        if summary_resp.status == 401 || summary_resp.status == 403 {
            return Err(HttpErr::AuthExpired);
        }
        if (200..300).contains(&summary_resp.status) {
            if let Ok(root) = serde_json::from_str::<Value>(&summary_resp.body) {
                if let Some(groups) = root.get("groups").and_then(|v| v.as_array()) {
                    extract_google_groups(groups, &mut five_hour, &mut weekly, &mut sub_pools);
                }
            }
        }
    }

    // 2. If Gemini 5h wasn't present in retrieveUserQuotaSummary, fetch from fetchAvailableModels.
    if five_hour.is_none() {
        let models_resp = http::request(
            "POST",
            FETCH_MODELS_URL,
            &headers,
            Some(&body),
            HTTP_TIMEOUT_MS,
        )
        .map_err(HttpErr::Other)?;

        if models_resp.status == 401 || models_resp.status == 403 {
            return Err(HttpErr::AuthExpired);
        }
        if !(200..300).contains(&models_resp.status) {
            return Err(HttpErr::Other(format!(
                "Antigravity 接口返回 HTTP {}",
                models_resp.status
            )));
        }

        let root: Value = serde_json::from_str(&models_resp.body)
            .map_err(|e| HttpErr::Other(format!("Antigravity 响应解析失败: {}", e)))?;

        if let Some(win) = parse_gemini_5h_from_models(&root) {
            five_hour = Some(win);
        }
    }

    if five_hour.is_none() && weekly.is_none() {
        return Err(HttpErr::Other("未从 Antigravity 接口获取到有效额度".to_string()));
    }

    Ok(ProviderQuota {
        id: ProviderId::Antigravity,
        status: ProviderStatus::Ok,
        five_hour,
        weekly,
        sub_pools,
        updated_at: Some(Utc::now()),
    })
}

fn get_or_fetch_project(headers: &[(&str, &str)]) -> Result<Option<String>, HttpErr> {
    if let Ok(guard) = CACHED_PROJECT.lock() {
        if let Some(ref proj) = *guard {
            return Ok(Some(proj.clone()));
        }
    }

    let resp = http::request(
        "POST",
        LOAD_CODE_ASSIST_URL,
        headers,
        Some(r#"{"metadata":{"ideType":"ANTIGRAVITY"}}"#),
        HTTP_TIMEOUT_MS,
    )
    .map_err(HttpErr::Other)?;

    if resp.status == 401 || resp.status == 403 {
        return Err(HttpErr::AuthExpired);
    }
    if !(200..300).contains(&resp.status) {
        return Ok(None);
    }

    if let Ok(root) = serde_json::from_str::<Value>(&resp.body) {
        if let Some(proj) = root
            .get("cloudaicompanionProject")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            if let Ok(mut guard) = CACHED_PROJECT.lock() {
                *guard = Some(proj.to_string());
            }
            return Ok(Some(proj.to_string()));
        }
    }

    Ok(None)
}

/// Read the Antigravity OAuth access token from Windows Credential Manager (`gemini:antigravity`).
fn read_keyring_access_token() -> Option<String> {
    let target: Vec<u16> = CRED_TARGET
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut cred_ptr: *mut CREDENTIALW = std::ptr::null_mut();

    unsafe {
        if CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, 0, &mut cred_ptr).is_err()
            || cred_ptr.is_null()
        {
            return None;
        }
        let cred = &*cred_ptr;
        let blob = if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
            None
        } else {
            let bytes =
                std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize);
            let text = if bytes.len() >= 2 && bytes[1] == 0 {
                let u16s: Vec<u16> = bytes
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                String::from_utf16_lossy(&u16s)
            } else {
                String::from_utf8_lossy(bytes).to_string()
            };
            Some(text.trim_matches('\0').trim().to_string())
        };
        CredFree(cred_ptr as *const std::ffi::c_void);

        let raw = blob?;
        let root: Value = serde_json::from_str(&raw).ok()?;
        let tok = root
            .pointer("/token/access_token")
            .or_else(|| root.get("access_token"))
            .or_else(|| root.get("accessToken"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())?
            .to_string();
        Some(tok)
    }
}

pub fn find_agy_executable() -> Option<PathBuf> {
    let mut extras = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        extras.push(local.join("agy").join("bin").join("agy.exe"));
        extras.push(local.join("agy").join("agy.exe"));
        extras.push(local.join("Programs").join("antigravity").join("agy.exe"));
        extras.push(
            local
                .join("Programs")
                .join("antigravity")
                .join("bin")
                .join("agy.exe"),
        );
        extras.push(local.join("antigravity").join("bin").join("agy.exe"));
        extras.push(local.join("antigravity-cli").join("agy.exe"));
    }
    if let Some(profile) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        extras.push(profile.join(".local").join("bin").join("agy.exe"));
        extras.push(profile.join(".antigravity").join("bin").join("agy.exe"));
    }
    find_executable(&["agy.exe", "agy.cmd"], &extras)
}

pub fn parse_gemini_5h_from_models(root: &Value) -> Option<WindowQuota> {
    let models = root.get("models")?.as_object()?;
    let mut lowest: Option<(f32, Option<DateTime<Utc>>)> = None;

    for (model_id, info) in models {
        let lower = model_id.to_lowercase();
        if !lower.starts_with("gemini-") {
            continue;
        }
        let Some(quota_info) = info.get("quotaInfo") else {
            continue;
        };
        let Some(pct) = extract_remaining_percent(quota_info) else {
            continue;
        };
        let reset_at = quota_info
            .get("resetTime")
            .or_else(|| quota_info.get("reset_time"))
            .and_then(parse_timestamp);

        match lowest {
            Some((prev, _)) if pct >= prev => {}
            _ => lowest = Some((pct, reset_at)),
        }
    }

    lowest.map(|(pct, reset_at)| WindowQuota::new("5小时额度", pct, reset_at))
}

#[allow(dead_code)]
pub fn parse_agy_json(raw: &str) -> ProviderQuota {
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

    let groups = root
        .pointer("/command/data/groups")
        .or_else(|| root.pointer("/result/data/groups"))
        .or_else(|| root.pointer("/result/groups"))
        .or_else(|| root.pointer("/data/groups"))
        .or_else(|| root.pointer("/response/groups"))
        .or_else(|| root.get("groups"))
        .and_then(|v| v.as_array());

    let Some(groups) = groups else {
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
    extract_google_groups(groups, &mut five_hour, &mut weekly, &mut sub_pools);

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

fn extract_google_groups(
    groups: &[Value],
    five_hour: &mut Option<WindowQuota>,
    weekly: &mut Option<WindowQuota>,
    sub_pools: &mut Vec<SubPoolQuota>,
) {
    // Only extract Google's own Gemini model group (exclude third-party Claude/GPT pools).
    for group in groups.iter().filter(|g| is_google_model_group(g)) {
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
            let Some(remaining_pct) = extract_remaining_percent(bucket) else {
                continue;
            };
            let reset_at = bucket
                .get("reset_time")
                .or_else(|| bucket.get("resetTime"))
                .and_then(parse_timestamp);

            let window_hint = bucket
                .get("window")
                .or_else(|| bucket.get("id"))
                .or_else(|| bucket.get("bucketId"))
                .or_else(|| bucket.get("description"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_lowercase();

            if classify_is_weekly(&window_hint, reset_at) {
                update_min_window(weekly, "每周额度", remaining_pct, reset_at);
            } else {
                update_min_window(five_hour, "5小时额度", remaining_pct, reset_at);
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
    if let Some(buckets) = group.get("buckets").and_then(|v| v.as_array()) {
        return buckets.iter().any(|b| {
            b.get("id")
                .or_else(|| b.get("bucketId"))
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
        .or_else(|| bucket.get("bucketId"))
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

    #[test]
    fn parses_gemini_5h_from_fetch_available_models() {
        let sample: Value = serde_json::json!({
            "models": {
                "claude-opus-5-5-high": {
                    "quotaInfo": { "remainingFraction": 1.0, "resetTime": "2026-12-18T11:40:33Z" }
                },
                "gemini-4-hydrogen-sonar": {
                    "quotaInfo": { "remainingFraction": 0.963, "resetTime": "2026-12-18T11:28:06Z" }
                }
            }
        });

        let win = parse_gemini_5h_from_models(&sample).unwrap();
        assert!((win.remaining_percent - 96.3).abs() < 0.1);
        assert!(win.reset_at.is_some());
    }
}
