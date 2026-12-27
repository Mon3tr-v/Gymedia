//! 运行版本/构建信息：供前端确认当前容器镜像是否为最新构建。
//! `GYMEDIA_GIT_SHA` / `GYMEDIA_BUILD_TIME` 由 Docker 构建参数传入；
//! 本地开发未注入时回退为 `unknown`，不影响编译与运行。

use std::sync::OnceLock;

use chrono::{DateTime, Utc};
use serde_json::{json, Value};

static STARTED_AT: OnceLock<DateTime<Utc>> = OnceLock::new();

/// 记录进程启动时间（main 尽早调用；未调用则首次查询时补记）。
pub fn mark_started() {
    let _ = STARTED_AT.get_or_init(Utc::now);
}

fn started_at() -> DateTime<Utc> {
    *STARTED_AT.get_or_init(Utc::now)
}

fn env_or_unknown(value: Option<&'static str>) -> &'static str {
    match value.map(str::trim) {
        Some(v) if !v.is_empty() => v,
        _ => "unknown",
    }
}

pub fn git_sha() -> &'static str {
    env_or_unknown(option_env!("GYMEDIA_GIT_SHA"))
}

pub fn build_time() -> &'static str {
    env_or_unknown(option_env!("GYMEDIA_BUILD_TIME"))
}

/// Git 提交缩写（前 7 位）；未知时返回 `unknown`。
pub fn short_sha(sha: &str) -> String {
    let trimmed = sha.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("unknown") {
        return "unknown".to_string();
    }
    trimmed.chars().take(7).collect()
}

pub fn info() -> Value {
    let started = started_at();
    let uptime = (Utc::now() - started).num_seconds().max(0);
    json!({
        "name": "gymedia",
        "version": env!("CARGO_PKG_VERSION"),
        "gitSha": git_sha(),
        "gitShaShort": short_sha(git_sha()),
        "buildTime": build_time(),
        "startedAt": started.to_rfc3339(),
        "uptimeSeconds": uptime,
        "arch": std::env::consts::ARCH,
        "os": std::env::consts::OS,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_sha_truncates_and_handles_unknown() {
        assert_eq!(short_sha("231b084abc1234567890"), "231b084");
        assert_eq!(short_sha("  f865d2c5d433afa6  "), "f865d2c");
        assert_eq!(short_sha(""), "unknown");
        assert_eq!(short_sha("unknown"), "unknown");
        assert_eq!(short_sha("UNKNOWN"), "unknown");
    }

    #[test]
    fn info_contains_required_fields_and_nonnegative_uptime() {
        mark_started();
        let v = info();
        for key in [
            "version",
            "gitSha",
            "gitShaShort",
            "buildTime",
            "startedAt",
            "uptimeSeconds",
            "arch",
            "os",
        ] {
            assert!(v.get(key).is_some(), "missing key {key}");
        }
        assert!(v["uptimeSeconds"].as_i64().unwrap() >= 0);
        assert!(!v["version"].as_str().unwrap().is_empty());
        assert_eq!(v["gitShaShort"].as_str().unwrap(), short_sha(git_sha()));
    }
}
