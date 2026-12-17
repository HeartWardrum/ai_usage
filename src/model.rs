use chrono::{DateTime, Duration, Local, Utc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderId {
    Antigravity,
    Codex,
}

impl ProviderId {
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Antigravity => "AG",
            Self::Codex => "CX",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Antigravity => "Antigravity",
            Self::Codex => "Codex (ChatGPT)",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderStatus {
    Loading,
    Ok,
    NotInstalled(String),
    AuthRequired(String),
    Error(String),
}

impl ProviderStatus {
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok)
    }

    pub fn message(&self) -> Option<&str> {
        match self {
            Self::Loading => Some("刷新中..."),
            Self::Ok => None,
            Self::NotInstalled(msg) | Self::AuthRequired(msg) | Self::Error(msg) => {
                Some(msg.as_str())
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct WindowQuota {
    pub label: String,
    /// Remaining quota in 0.0..=100.0
    pub remaining_percent: f32,
    pub reset_at: Option<DateTime<Utc>>,
}

impl WindowQuota {
    pub fn new(label: impl Into<String>, remaining_percent: f32, reset_at: Option<DateTime<Utc>>) -> Self {
        Self {
            label: label.into(),
            remaining_percent: remaining_percent.clamp(0.0, 100.0),
            reset_at,
        }
    }

    pub fn display_percent(&self, show_used: bool) -> f32 {
        if show_used {
            (100.0 - self.remaining_percent).clamp(0.0, 100.0)
        } else {
            self.remaining_percent
        }
    }

    pub fn countdown_text(&self) -> String {
        let Some(reset) = self.reset_at else {
            return String::new();
        };
        // Ignore epoch placeholders like 1970-01-01T00:00:00Z
        if reset.timestamp() <= 86_400 {
            return String::new();
        }
        let now = Utc::now();
        let diff = reset.signed_duration_since(now);
        if diff.num_seconds() <= 0 {
            return "即将刷新".to_string();
        }
        let total_mins = diff.num_minutes();
        if total_mins < 1 {
            return "<1分".to_string();
        }
        let days = total_mins / (24 * 60);
        let hours = (total_mins % (24 * 60)) / 60;
        let mins = total_mins % 60;
        if days > 0 {
            format!("{}天{}时", days, hours)
        } else if hours > 0 {
            format!("{}时{}分", hours, mins)
        } else {
            format!("{}分", mins)
        }
    }

    /// Compact local reset clock time for the taskbar bar (e.g. `14:31` or `12/20 09:24`).
    pub fn reset_clock_compact(&self) -> String {
        let Some(reset) = self.reset_at else {
            return String::new();
        };
        if reset.timestamp() <= 86_400 {
            return String::new();
        }
        let now = Utc::now();
        let diff = reset.signed_duration_since(now);
        if diff.num_seconds() <= 0 {
            return "即将".to_string();
        }
        let local: DateTime<Local> = reset.into();
        if diff.num_hours() < 24 {
            local.format("%H:%M").to_string()
        } else {
            local.format("%m/%d %H:%M").to_string()
        }
    }

    /// Local reset clock time for the detail popup (e.g. `14:31` or `12-20 09:24`).
    pub fn reset_clock_local(&self) -> String {
        let Some(reset) = self.reset_at else {
            return String::new();
        };
        if reset.timestamp() <= 86_400 {
            return String::new();
        }
        let local: DateTime<Local> = reset.into();
        let now_local = Local::now();
        if local.date_naive() == now_local.date_naive() {
            local.format("%H:%M").to_string()
        } else {
            local.format("%m-%d %H:%M").to_string()
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct SubPoolQuota {
    pub name: String,
    pub remaining_percent: f32,
    pub reset_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct ProviderQuota {
    pub id: ProviderId,
    pub status: ProviderStatus,
    pub five_hour: Option<WindowQuota>,
    pub weekly: Option<WindowQuota>,
    pub sub_pools: Vec<SubPoolQuota>,
    pub updated_at: Option<DateTime<Utc>>,
}

impl ProviderQuota {
    pub fn loading(id: ProviderId) -> Self {
        Self {
            id,
            status: ProviderStatus::Loading,
            five_hour: None,
            weekly: None,
            sub_pools: Vec::new(),
            updated_at: None,
        }
    }

    pub fn not_installed(id: ProviderId, msg: impl Into<String>) -> Self {
        Self {
            id,
            status: ProviderStatus::NotInstalled(msg.into()),
            five_hour: None,
            weekly: None,
            sub_pools: Vec::new(),
            updated_at: Some(Utc::now()),
        }
    }

    pub fn auth_required(id: ProviderId, msg: impl Into<String>) -> Self {
        Self {
            id,
            status: ProviderStatus::AuthRequired(msg.into()),
            five_hour: None,
            weekly: None,
            sub_pools: Vec::new(),
            updated_at: Some(Utc::now()),
        }
    }

    pub fn error(id: ProviderId, msg: impl Into<String>) -> Self {
        Self {
            id,
            status: ProviderStatus::Error(msg.into()),
            five_hour: None,
            weekly: None,
            sub_pools: Vec::new(),
            updated_at: Some(Utc::now()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct QuotaSnapshot {
    pub antigravity: ProviderQuota,
    pub codex: ProviderQuota,
    pub is_demo: bool,
}

impl QuotaSnapshot {
    pub fn initial() -> Self {
        Self {
            antigravity: ProviderQuota::loading(ProviderId::Antigravity),
            codex: ProviderQuota::loading(ProviderId::Codex),
            is_demo: false,
        }
    }

    pub fn demo() -> Self {
        let now = Utc::now();
        Self {
            antigravity: ProviderQuota {
                id: ProviderId::Antigravity,
                status: ProviderStatus::Ok,
                five_hour: Some(WindowQuota::new(
                    "5小时额度",
                    78.0,
                    Some(now + Duration::minutes(142)),
                )),
                weekly: Some(WindowQuota::new(
                    "每周额度",
                    64.0,
                    Some(now + Duration::hours(76)),
                )),
                sub_pools: vec![
                    SubPoolQuota {
                        name: "Gemini 4 Pool".to_string(),
                        remaining_percent: 78.0,
                        reset_at: Some(now + Duration::minutes(142)),
                    },
                    SubPoolQuota {
                        name: "Claude / 3P Pool".to_string(),
                        remaining_percent: 52.0,
                        reset_at: Some(now + Duration::minutes(198)),
                    },
                ],
                updated_at: Some(now),
            },
            codex: ProviderQuota {
                id: ProviderId::Codex,
                status: ProviderStatus::Ok,
                five_hour: Some(WindowQuota::new(
                    "5小时额度",
                    28.0,
                    Some(now + Duration::minutes(68)),
                )),
                weekly: Some(WindowQuota::new(
                    "每周额度",
                    85.0,
                    Some(now + Duration::hours(114)),
                )),
                sub_pools: Vec::new(),
                updated_at: Some(now),
            },
            is_demo: true,
        }
    }

    pub fn tray_tooltip(&self, show_used: bool, show_ag: bool, show_cx: bool) -> String {
        let fmt_provider = |p: &ProviderQuota| -> String {
            if !p.status.is_ok() {
                return format!("{}: {}", p.id.short_label(), p.status.message().unwrap_or("--"));
            }
            let fmt_win = |w: Option<&WindowQuota>| -> String {
                match w {
                    Some(q) => {
                        let clock = q.reset_clock_compact();
                        if clock.is_empty() {
                            format!("{:.0}%", q.display_percent(show_used))
                        } else {
                            format!("{:.0}% ({})", q.display_percent(show_used), clock)
                        }
                    }
                    None => "--".to_string(),
                }
            };
            let h5 = fmt_win(p.five_hour.as_ref());
            let wk = fmt_win(p.weekly.as_ref());
            format!("{}: 5时 {} | 周 {}", p.id.short_label(), h5, wk)
        };
        let suffix = if self.is_demo { " [演示]" } else { "" };
        let mut lines = vec![format!("AI 额度监控{}", suffix)];
        if show_ag || !show_cx {
            lines.push(fmt_provider(&self.antigravity));
        }
        if show_cx {
            lines.push(fmt_provider(&self.codex));
        }
        lines.join("\n")
    }

    pub fn last_updated_local_text(&self) -> String {
        let ts = self.antigravity.updated_at.or(self.codex.updated_at);
        match ts {
            Some(dt) => {
                let local: DateTime<Local> = dt.into();
                format!("更新于 {}", local.format("%H:%M:%S"))
            }
            None => "尚未更新".to_string(),
        }
    }
}
