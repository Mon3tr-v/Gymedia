use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::sync::{Mutex, RwLock};

use crate::crypto::CryptoKeys;
use crate::error::{AppError, AppResult};
use crate::settings::{self, GuangyaSession};

pub const ACCOUNT_BASE: &str = "https://account.guangyapan.com";
pub const API_BASE: &str = "https://api.guangyapan.com";
pub const CLIENT_ID: &str = "aMe-8VSlkrbQXpUR";
const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/147.0.0.0 Safari/537.36";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudFile {
    pub file_id: String,
    pub parent_id: String,
    pub file_name: String,
    pub file_size: i64,
    pub gcid: String,
    pub res_type: i64,
    pub is_dir: bool,
    pub ctime: i64,
    pub utime: i64,
}

fn vstr(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn vnum(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

fn parse_cloud_file(v: &Value) -> Option<CloudFile> {
    let file_id = vstr(&v["fileId"]);
    if file_id.is_empty() {
        return None;
    }
    let res_type = vnum(&v["resType"]);
    Some(CloudFile {
        file_id,
        parent_id: vstr(&v["parentId"]),
        file_name: vstr(&v["fileName"]),
        file_size: vnum(&v["fileSize"]),
        gcid: vstr(&v["gcid"]).to_ascii_uppercase(),
        res_type,
        is_dir: res_type == 2,
        ctime: vnum(&v["ctime"]),
        utime: vnum(&v["utime"]),
    })
}

fn snippet(s: &str) -> String {
    let t: String = s.chars().take(300).collect();
    t
}

fn header_map(pairs: &[(&'static str, String)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (k, v) in pairs {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            map.insert(name, value);
        }
    }
    map
}

fn traceparent() -> String {
    let trace = format!("{:032x}", rand::random::<u128>());
    let parent = format!("{:016x}", rand::random::<u64>());
    format!("00-{trace}-{parent}-01")
}

fn api_message(v: &Value) -> String {
    for key in ["error_description", "msg", "error", "message"] {
        let s = vstr(&v[key]);
        if !s.is_empty() {
            return s;
        }
    }
    snippet(&v.to_string())
}

/// 解析上游错误文本末尾的结构化 `(code N)`。
/// 业务码分类优先走这里，中文文案仅作为无 code 时的兜底，降低对易变文案的依赖。
pub fn upstream_error_code(msg: &str) -> Option<i64> {
    let start = msg.rfind("(code ")?;
    let rest = &msg[start + 6..];
    let end = rest.find(')')?;
    rest[..end].trim().parse().ok()
}

/// 光鸭「限流/请求过于频繁」业务码。
pub fn is_rate_limit_code(code: i64) -> bool {
    matches!(code, 127 | 429)
}

/// 光鸭「文件不存在/已删除」业务码。
pub fn is_not_found_code(code: i64) -> bool {
    matches!(code, 143 | 149)
}

/// 接口返回是否算成功：仅 code 0/200 或显式 success 文案算成功；
/// 非 0 code 即使 msg 为空也必须判为失败（避免把未知错误当成功）。
pub(crate) fn api_response_ok(code: i64, msg: &str) -> bool {
    let low = msg.to_lowercase();
    if is_rate_limit_code(code)
        || msg.contains("频繁")
        || msg.contains("稍后重试")
        || low.contains("too many requests")
        || low.contains("rate limit")
    {
        return false;
    }
    code == 0 || code == 200 || msg.eq_ignore_ascii_case("success")
}

/// 判断上游错误是否值得重试（限流、网络抖动、临时 5xx）。
fn is_retryable_upstream(err: &AppError) -> bool {
    let AppError::Upstream(msg) = err else {
        return false;
    };
    if upstream_error_code(msg).map(is_rate_limit_code).unwrap_or(false) {
        return true;
    }
    let lower = msg.to_lowercase();
    lower.contains("频繁")
        || lower.contains("稍后重试")
        || lower.contains("too many requests")
        || lower.contains("rate limit")
        || lower.contains("http 429")
        || lower.contains("请求失败")
        || lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("connection")
        || lower.contains("http 5")
        || lower.contains("bad gateway")
        || lower.contains("service unavailable")
        || lower.contains("gateway timeout")
}

/// 全局限速 + 限流联合冷却：所有 GuangyaManager 请求共用，按最小启动间隔排队，
/// 命中 127/429 时额外全局暂停一段时间，避免多任务并发同时撞上限流阈值。
struct ApiRateLimiter {
    min_interval: Duration,
    next_at: Mutex<Instant>,
}

impl ApiRateLimiter {
    fn new(min_interval: Duration) -> Self {
        Self {
            min_interval,
            next_at: Mutex::new(Instant::now()),
        }
    }

    async fn acquire(&self) {
        if self.min_interval.is_zero() {
            return;
        }
        let wait = {
            let mut next = self.next_at.lock().await;
            let now = Instant::now();
            let slot = if *next > now { *next } else { now };
            *next = slot + self.min_interval;
            slot.saturating_duration_since(now)
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }

    /// 收到限流响应时，把下一次允许请求的时间整体推后（并发任务同样受影响）。
    async fn penalize(&self, cooldown: Duration) {
        let mut next = self.next_at.lock().await;
        let until = Instant::now() + cooldown;
        if *next < until {
            *next = until;
        }
    }
}

fn env_min_interval_ms() -> u64 {
    std::env::var("GUANGYA_MIN_INTERVAL_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|v| v.min(5_000))
        .unwrap_or(60)
}

fn is_rate_limit_response(status: reqwest::StatusCode, val: &Value) -> bool {
    if status.as_u16() == 429 {
        return true;
    }
    let code = vnum(&val["code"]);
    if is_rate_limit_code(code) {
        return true;
    }
    let msg = api_message(val).to_lowercase();
    msg.contains("频繁")
        || msg.contains("稍后重试")
        || msg.contains("too many requests")
        || msg.contains("rate limit")
}

fn api_is_auth_invalid(v: &Value) -> bool {
    let code = vnum(&v["code"]);
    if code == 401 || code == 403 {
        return true;
    }
    let msg = format!("{} {} {}", vstr(&v["msg"]), vstr(&v["error"]), vstr(&v["message"])).to_lowercase();
    msg.contains("unauthenticated") || msg.contains("无效token") || msg.contains("authorize failed")
}

/// 通用瞬态错误重试器（供 GuangyaManager 各 API 及单元测试使用）。
async fn retry_transient<T, F, Fut>(
    label: &str,
    max_attempts: usize,
    base_delay: Duration,
    max_delay: Duration,
    mut op: F,
) -> AppResult<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = AppResult<T>>,
{
    let attempts = max_attempts.max(1);
    let mut delay = base_delay.min(max_delay);
    for attempt in 1..attempts {
        match op().await {
            Ok(v) => return Ok(v),
            Err(e) if is_retryable_upstream(&e) => {
                let jitter = Duration::from_millis(rand::random::<u64>() % 120);
                let sleep_for = delay + jitter;
                tracing::warn!(
                    "光鸭接口 {label} 第 {attempt} 次失败，{}ms 后重试：{e}",
                    sleep_for.as_millis()
                );
                tokio::time::sleep(sleep_for).await;
                delay = (delay * 2).min(max_delay);
            }
            Err(e) => return Err(e),
        }
    }
    op().await
}

pub struct GuangyaManager {
    http: reqwest::Client,
    download_http: reqwest::Client,
    pool: PgPool,
    keys: CryptoKeys,
    pub device_id: String,
    session: RwLock<GuangyaSession>,
    refresh_lock: Mutex<()>,
    limiter: ApiRateLimiter,
    /// 云盘容量短期缓存（TTL 60s），避免 dashboard 高频请求反复打光鸭 assets 接口。
    assets_cache: RwLock<Option<(Instant, Value)>>,
}

impl GuangyaManager {
    pub async fn new(pool: PgPool, keys: CryptoKeys, device_id: String) -> AppResult<Arc<Self>> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(40))
            .connect_timeout(Duration::from_secs(15))
            .user_agent(USER_AGENT)
            .build()
            .map_err(|e| AppError::internal(format!("build http client failed: {e}")))?;
        // 下载/流式中继客户端：连接超时 + 读空闲超时（每次读重置，不限制活跃长视频流的总时长），
        // 避免 CDN 卡死时连接永久占用；探测/字幕下载等有限下载在各调用点再设置整体 timeout。
        let download_http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(60))
            .user_agent(USER_AGENT)
            .build()
            .map_err(|e| AppError::internal(format!("build download client failed: {e}")))?;
        let session = settings::load_session(&pool, &keys).await?;
        Ok(Arc::new(Self {
            http,
            download_http,
            pool,
            keys,
            device_id,
            session: RwLock::new(session),
            refresh_lock: Mutex::new(()),
            limiter: ApiRateLimiter::new(Duration::from_millis(env_min_interval_ms())),
            assets_cache: RwLock::new(None),
        }))
    }

    pub async fn session(&self) -> GuangyaSession {
        self.session.read().await.clone()
    }

    pub async fn is_logged_in(&self) -> bool {
        self.session.read().await.logged_in()
    }

    async fn persist(&self, session: &GuangyaSession) -> AppResult<()> {
        settings::save_session(&self.pool, &self.keys, session).await?;
        *self.session.write().await = session.clone();
        // 账号/会话变化后失效容量缓存
        *self.assets_cache.write().await = None;
        Ok(())
    }

    pub async fn logout(&self) -> AppResult<()> {
        self.persist(&GuangyaSession::default()).await
    }

    fn account_headers(&self) -> HeaderMap {
        let sign = format!("wdi10.{}{:032x}", self.device_id, rand::random::<u128>());
        header_map(&[
            ("accept", "application/json, text/plain, */*".into()),
            ("content-type", "application/json".into()),
            ("origin", "https://www.guangyapan.com".into()),
            ("referer", "https://www.guangyapan.com/".into()),
            ("user-agent", USER_AGENT.into()),
            ("x-client-id", CLIENT_ID.into()),
            ("x-client-version", "0.0.1".into()),
            ("x-device-id", self.device_id.clone()),
            ("x-device-model", "chrome%2F147.0.0.0".into()),
            ("x-device-name", "PC-Chrome".into()),
            ("x-device-sign", sign),
            ("x-net-work-type", "NONE".into()),
            ("x-os-version", "MacIntel".into()),
            ("x-platform-version", "1".into()),
            ("x-protocol-version", "301".into()),
            ("x-provider-name", "NONE".into()),
            ("x-sdk-version", "9.0.2".into()),
        ])
    }

    async fn account_post(
        &self,
        path: &str,
        body: &Value,
        extra: &[(&'static str, String)],
        bearer: Option<&str>,
        treat_http_error_as_response: bool,
    ) -> AppResult<Value> {
        let mut headers = self.account_headers();
        for (k, v) in extra {
            if let (Ok(name), Ok(value)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                headers.insert(name, value);
            }
        }
        if let Some(token) = bearer {
            if let Ok(value) = HeaderValue::from_str(&format!("Bearer {token}")) {
                headers.insert(HeaderName::from_static("authorization"), value);
            }
        }
        let resp = self
            .http
            .post(format!("{ACCOUNT_BASE}{path}"))
            .headers(headers)
            .json(body)
            .send()
            .await
            .map_err(|e| AppError::Upstream(format!("光鸭账号接口请求失败: {e}")))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let val: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if (status.is_client_error() || status.is_server_error()) && !treat_http_error_as_response {
            if !val.is_null() {
                return Err(AppError::Upstream(format!(
                    "光鸭账号接口 {path} 失败: {}",
                    api_message(&val)
                )));
            }
            return Err(AppError::Upstream(format!(
                "光鸭账号接口 {path} 失败: HTTP {status} {}",
                snippet(&text)
            )));
        }
        if val.is_null() {
            return Err(AppError::Upstream(format!(
                "光鸭账号接口 {path} 返回异常: HTTP {status} {}",
                snippet(&text)
            )));
        }
        Ok(val)
    }

    // ---------- Login: SMS ----------

    pub async fn sms_start(&self, phone: &str) -> AppResult<Value> {
        let init = self
            .account_post(
                "/v1/shield/captcha/init",
                &json!({
                    "client_id": CLIENT_ID,
                    "action": "POST:/v1/auth/verification",
                    "device_id": self.device_id,
                    "meta": { "phone_number": phone },
                }),
                &[],
                None,
                true,
            )
            .await?;
        let captcha = vstr(&init["captcha_token"]);
        if captcha.is_empty() {
            let url = vstr(&init["url"]);
            if !url.is_empty() {
                return Err(AppError::Upstream(format!(
                    "光鸭要求完成人机验证，请先在浏览器打开并完成验证后重试: {url}"
                )));
            }
            return Err(AppError::Upstream(format!(
                "获取光鸭验证码 token 失败: {}",
                api_message(&init)
            )));
        }
        let send = self
            .account_post(
                "/v1/auth/verification",
                &json!({ "phone_number": phone, "target": "ANY", "client_id": CLIENT_ID }),
                &[("x-captcha-token", captcha.clone())],
                None,
                true,
            )
            .await?;
        let verification_id = vstr(&send["verification_id"]);
        if verification_id.is_empty() {
            return Err(AppError::Upstream(format!(
                "发送短信验证码失败: {}",
                api_message(&send)
            )));
        }
        Ok(json!({
            "verificationId": verification_id,
            "captchaToken": captcha,
        }))
    }

    pub async fn sms_complete(
        &self,
        phone: &str,
        code: &str,
        verification_id: &str,
        captcha_token: &str,
    ) -> AppResult<Value> {
        let verify = self
            .account_post(
                "/v1/auth/verification/verify",
                &json!({
                    "verification_id": verification_id,
                    "verification_code": code,
                    "client_id": CLIENT_ID,
                }),
                &[],
                None,
                true,
            )
            .await?;
        let verification_token = vstr(&verify["verification_token"]);
        if verification_token.is_empty() {
            return Err(AppError::Upstream(format!(
                "短信验证码校验失败: {}",
                api_message(&verify)
            )));
        }
        let signin = self
            .account_post(
                "/v1/auth/signin",
                &json!({
                    "verification_code": code,
                    "verification_token": verification_token,
                    "username": phone,
                    "client_id": CLIENT_ID,
                }),
                &[("x-captcha-token", captcha_token.to_string())],
                None,
                true,
            )
            .await?;
        let session = self.apply_token_response(&signin).await?;
        Ok(session_summary(&session))
    }

    // ---------- Login: QR (device code OAuth) ----------

    pub async fn qr_start(&self) -> AppResult<Value> {
        let resp = self
            .account_post(
                "/v1/auth/device/code",
                &json!({ "scope": "user", "client_id": CLIENT_ID }),
                &[],
                None,
                true,
            )
            .await?;
        let device_code = vstr(&resp["device_code"]);
        if device_code.is_empty() {
            return Err(AppError::Upstream(format!(
                "获取扫码登录设备码失败: {}",
                api_message(&resp)
            )));
        }
        Ok(json!({
            "deviceCode": device_code,
            "userCode": vstr(&resp["user_code"]),
            "verificationUri": vstr(&resp["verification_uri"]),
            "verificationUriComplete": vstr(&resp["verification_uri_complete"]),
            "interval": resp["interval"].as_i64().unwrap_or(5).max(2),
            "expiresIn": resp["expires_in"].as_i64().unwrap_or(300),
        }))
    }

    pub async fn qr_poll(&self, device_code: &str) -> AppResult<Value> {
        let resp = self
            .account_post(
                "/v1/auth/token",
                &json!({
                    "grant_type": "urn:ietf:params:oauth:grant-type:device_code",
                    "device_code": device_code,
                    "client_id": CLIENT_ID,
                }),
                &[],
                None,
                true,
            )
            .await?;
        if !vstr(&resp["access_token"]).is_empty() {
            let session = self.apply_token_response(&resp).await?;
            return Ok(json!({ "status": "success", "user": session.user }));
        }
        let err = vstr(&resp["error"]);
        let desc = vstr(&resp["error_description"]);
        let status = match err.as_str() {
            "authorization_pending" | "slow_down" => "pending",
            "expired_token" => "expired",
            "access_denied" => "denied",
            _ => "error",
        };
        Ok(json!({
            "status": status,
            "message": if !desc.is_empty() { desc } else { api_message(&resp) },
        }))
    }

    async fn apply_token_response(&self, resp: &Value) -> AppResult<GuangyaSession> {
        let access_token = vstr(&resp["access_token"]);
        if access_token.is_empty() {
            return Err(AppError::Upstream(format!(
                "光鸭登录失败: {}",
                api_message(resp)
            )));
        }
        let previous = self.session.read().await.clone();
        let refresh_token = {
            let rt = vstr(&resp["refresh_token"]);
            if rt.is_empty() {
                previous.refresh_token
            } else {
                rt
            }
        };
        let expires_in = resp["expires_in"].as_i64();
        let mut session = GuangyaSession {
            access_token,
            refresh_token,
            expires_at: expires_in.map(|s| Utc::now().timestamp() + s),
            user: None,
            logged_in_at: Some(Utc::now().timestamp()),
        };
        session.user = self.user_me_with(&session.access_token).await.ok();
        self.persist(&session).await?;
        Ok(session)
    }

    // ---------- Account ----------

    async fn user_me_with(&self, token: &str) -> AppResult<Value> {
        let headers = self.account_headers();
        let resp = self
            .http
            .get(format!("{ACCOUNT_BASE}/v1/user/me"))
            .headers(headers)
            .header("authorization", format!("Bearer {token}"))
            .send()
            .await?;
        let status = resp.status();
        let val: Value = resp.json().await.unwrap_or(Value::Null);
        if status.is_client_error() || status.is_server_error() || val.is_null() {
            return Err(AppError::Upstream(format!("获取光鸭用户信息失败: HTTP {status}")));
        }
        Ok(val)
    }

    pub async fn refresh(&self) -> AppResult<GuangyaSession> {
        self.refresh_impl(false).await
    }

    /// Refreshes the access token. When `force` is true the expiry pre-check is skipped
    /// (used after a 401/403 from the API even if the local expiry still looks valid).
    async fn refresh_impl(&self, force: bool) -> AppResult<GuangyaSession> {
        let _guard = self.refresh_lock.lock().await;
        if !force {
            let current = self.session.read().await.clone();
            if !current.logged_in() {
                return Err(AppError::Unauthorized("光鸭云盘未登录".into()));
            }
            if let Some(exp) = current.expires_at {
                if Utc::now().timestamp() < exp - 60 {
                    return Ok(current);
                }
            }
        }
        let current = self.session.read().await.clone();
        if current.refresh_token.is_empty() {
            return Err(AppError::Unauthorized("光鸭登录已失效，请重新登录".into()));
        }
        let resp = self
            .account_post(
                "/v1/auth/token",
                &json!({
                    "client_id": CLIENT_ID,
                    "grant_type": "refresh_token",
                    "refresh_token": current.refresh_token,
                }),
                &[("x-action", "401".into())],
                None,
                true,
            )
            .await?;
        let access_token = vstr(&resp["access_token"]);
        if access_token.is_empty() {
            return Err(AppError::Unauthorized(format!(
                "光鸭登录已失效，请重新登录: {}",
                api_message(&resp)
            )));
        }
        let new_refresh = vstr(&resp["refresh_token"]);
        let expires_in = resp["expires_in"].as_i64();
        let session = GuangyaSession {
            access_token,
            refresh_token: if new_refresh.is_empty() {
                current.refresh_token
            } else {
                new_refresh
            },
            expires_at: expires_in.map(|s| Utc::now().timestamp() + s),
            user: current.user.clone(),
            logged_in_at: current.logged_in_at,
        };
        self.persist(&session).await?;
        Ok(session)
    }

    // ---------- API calls ----------

    pub async fn post_api(&self, path: &str, body: Value) -> AppResult<Value> {
        let mut refreshed = false;
        loop {
            let mut session = self.session.read().await.clone();
            if !session.logged_in() {
                return Err(AppError::Unauthorized("光鸭云盘未登录".into()));
            }
            if let Some(exp) = session.expires_at {
                if Utc::now().timestamp() >= exp - 60 && !refreshed {
                    self.refresh().await?;
                    session = self.session.read().await.clone();
                }
            }
            let headers = header_map(&[
                ("accept", "application/json, text/plain, */*".into()),
                ("content-type", "application/json".into()),
                ("origin", "https://www.guangyapan.com".into()),
                ("referer", "https://www.guangyapan.com/".into()),
                ("user-agent", USER_AGENT.into()),
                ("did", self.device_id.clone()),
                ("dt", "4".into()),
                ("authorization", format!("Bearer {}", session.access_token)),
                ("traceparent", traceparent()),
            ]);
            self.limiter.acquire().await;
            let resp = self
                .http
                .post(format!("{API_BASE}{path}"))
                .headers(headers)
                .json(&body)
                .send()
                .await
                .map_err(|e| AppError::Upstream(format!("光鸭接口 {path} 请求失败: {e}")))?;
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            let val: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            if is_rate_limit_response(status, &val) {
                self.limiter.penalize(Duration::from_millis(1000)).await;
            }
            if (status.as_u16() == 401 || status.as_u16() == 403 || api_is_auth_invalid(&val))
                && !refreshed
                && !session.refresh_token.is_empty()
            {
                refreshed = true;
                self.refresh_impl(true).await?;
                continue;
            }
            if status.is_client_error() || status.is_server_error() {
                if !val.is_null() && !api_message(&val).is_empty() {
                    return Err(AppError::Upstream(format!(
                        "光鸭接口 {path} 失败: {}",
                        api_message(&val)
                    )));
                }
                return Err(AppError::Upstream(format!(
                    "光鸭接口 {path} 失败: HTTP {status} {}",
                    snippet(&text)
                )));
            }
            if val.is_null() {
                return Err(AppError::Upstream(format!(
                    "光鸭接口 {path} 返回非 JSON: {}",
                    snippet(&text)
                )));
            }
            return Ok(val);
        }
    }

    pub async fn api_data(&self, path: &str, body: Value) -> AppResult<Value> {
        let val = self.post_api(path, body).await?;
        let code = vnum(&val["code"]);
        let msg = vstr(&val["msg"]);
        if !api_response_ok(code, &msg) {
            return Err(AppError::Upstream(format!(
                "光鸭接口 {path} 失败: {msg} (code {code})"
            )));
        }
        Ok(val["data"].clone())
    }

    /// 对可重试的上游错误（限流 / 网络抖动 / 临时 5xx）做指数退避重试（带抖动）。
    async fn retry_upstream<T, F, Fut>(
        &self,
        label: &str,
        max_attempts: usize,
        op: F,
    ) -> AppResult<T>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = AppResult<T>>,
    {
        retry_transient(
            label,
            max_attempts,
            Duration::from_millis(400),
            Duration::from_secs(4),
            op,
        )
        .await
    }

    // ---------- File system ----------

    /// 读取文件/目录的父目录 ID（用于局部向上清理空目录，避免全盘 DFS）。
    pub async fn parent_id_of(&self, file_id: &str) -> AppResult<Option<String>> {
        let fid = file_id.to_string();
        self.retry_upstream("get_file_detail", 3, || {
            let fid = fid.clone();
            async move {
                let data = self
                    .api_data("/userres/v1/file/get_file_detail", json!({ "fileId": fid }))
                    .await?;
                let pid = vstr(&data["fileInfo"]["parentId"]);
                Ok((!pid.is_empty()).then_some(pid))
            }
        })
        .await
    }

    pub async fn list_page(&self, parent_id: &str, page: i64, page_size: i64) -> AppResult<(Vec<CloudFile>, i64)> {
        let pid = parent_id.to_string();
        self.retry_upstream("get_file_list", 5, || {
            let pid = pid.clone();
            async move {
                let data = self
                    .api_data(
                        "/userres/v1/file/get_file_list",
                        json!({
                            "parentId": pid,
                            "page": page,
                            "pageSize": page_size,
                            "orderBy": 3,
                            "sortType": 1,
                        }),
                    )
                    .await?;
                let total = vnum(&data["total"]);
                let list = data["list"]
                    .as_array()
                    .map(|arr| arr.iter().filter_map(parse_cloud_file).collect())
                    .unwrap_or_default();
                Ok((list, total))
            }
        })
        .await
    }

    pub async fn list_all(&self, parent_id: &str) -> AppResult<Vec<CloudFile>> {
        const PAGE_SIZE: i64 = 100;
        let mut out: Vec<CloudFile> = Vec::new();
        for page in 0..10_000 {
            let (list, total) = self.list_page(parent_id, page, PAGE_SIZE).await?;
            let count = list.len() as i64;
            out.extend(list);
            if count < PAGE_SIZE {
                break;
            }
            if total > 0 && out.len() as i64 >= total {
                break;
            }
        }
        Ok(out)
    }

    pub async fn create_dir(&self, parent_id: &str, name: &str) -> AppResult<CloudFile> {
        let body = json!({ "parentId": parent_id, "dirName": name, "failIfNameExist": false });
        let data = self
            .retry_upstream("create_dir", 3, || {
                let body = body.clone();
                async move {
                    self.api_data("/nd.bizuserres.s/v1/file/create_dir", body)
                        .await
                }
            })
            .await?;
        let mut file = parse_cloud_file(&data).ok_or_else(|| {
            AppError::Upstream(format!("创建目录成功但返回数据异常: {data}"))
        })?;
        file.is_dir = true;
        file.res_type = 2;
        if file.parent_id.is_empty() {
            file.parent_id = parent_id.to_string();
        }
        Ok(file)
    }

    pub async fn rename(&self, file_id: &str, new_name: &str) -> AppResult<()> {
        let body = json!({ "fileId": file_id, "newName": new_name });
        self.retry_upstream("rename", 5, || {
            let body = body.clone();
            async move {
                self.api_data("/nd.bizuserres.s/v1/file/rename", body)
                    .await
            }
        })
        .await?;
        Ok(())
    }

    pub async fn move_files(&self, file_ids: &[String], parent_id: &str) -> AppResult<()> {
        if file_ids.is_empty() {
            return Ok(());
        }
        let body = json!({ "fileIds": file_ids, "parentId": parent_id });
        let data = self
            .retry_upstream("move_file", 4, || {
                let body = body.clone();
                async move {
                    self.api_data("/nd.bizuserres.s/v1/file/move_file", body)
                        .await
                }
            })
            .await?;
        let task_id = vstr(&data["taskId"]);
        if !task_id.is_empty() {
            self.wait_task(&task_id).await?;
        }
        Ok(())
    }

    pub async fn delete_files(&self, file_ids: &[String]) -> AppResult<()> {
        if file_ids.is_empty() {
            return Ok(());
        }
        let body = json!({ "fileIds": file_ids });
        let data = self
            .retry_upstream("delete_file", 3, || {
                let body = body.clone();
                async move {
                    self.api_data("/nd.bizuserres.s/v1/file/delete_file", body)
                        .await
                }
            })
            .await?;
        let task_id = vstr(&data["taskId"]);
        if !task_id.is_empty() {
            self.wait_task(&task_id).await?;
        }
        Ok(())
    }

    pub async fn wait_task(&self, task_id: &str) -> AppResult<()> {
        let mut delay = Duration::from_millis(100);
        let tid = task_id.to_string();
        for _ in 0..60 {
            let data = self
                .retry_upstream("get_task_status", 4, || {
                    let tid = tid.clone();
                    async move {
                        self.api_data(
                            "/nd.bizuserres.s/v1/get_task_status",
                            json!({ "taskId": tid }),
                        )
                        .await
                    }
                })
                .await?;
            let status = vnum(&data["status"]);
            match status {
                2 => return Ok(()),
                -1 | 3 => {
                    return Err(AppError::Upstream(format!(
                        "光鸭异步任务失败 (task {task_id}, status {status})"
                    )))
                }
                _ => {
                    tokio::time::sleep(delay).await;
                    // 100ms 起逐步退避到 300ms，总等待时长与原固定 300ms × 60 次基本一致
                    delay = (delay + Duration::from_millis(100)).min(Duration::from_millis(300));
                }
            }
        }
        Err(AppError::Upstream(format!("光鸭异步任务超时 (task {task_id})")))
    }

    pub async fn download_url(&self, file_id: &str) -> AppResult<String> {
        let fid = file_id.to_string();
        let data = self
            .retry_upstream("get_res_download_url", 3, || {
                let fid = fid.clone();
                async move {
                    self.api_data(
                        "/nd.bizuserres.s/v1/get_res_download_url",
                        json!({ "fileId": fid }),
                    )
                    .await
                }
            })
            .await?;
        let url = {
            let signed = vstr(&data["signedURL"]);
            if signed.is_empty() {
                vstr(&data["downloadUrl"])
            } else {
                signed
            }
        };
        if url.is_empty() {
            return Err(AppError::Upstream("光鸭未返回下载链接".into()));
        }
        Ok(url)
    }

    pub async fn assets(&self) -> AppResult<Value> {
        self.api_data("/nd.bizassets.s/v1/get_assets", json!({})).await
    }

    /// 带 60 秒缓存的容量查询：dashboard 每次请求不再直接打光鸭上游。
    pub async fn assets_cached(&self) -> AppResult<Value> {
        const TTL: Duration = Duration::from_secs(60);
        if let Some((at, val)) = self.assets_cache.read().await.as_ref() {
            if at.elapsed() < TTL {
                return Ok(val.clone());
            }
        }
        let val = self.assets().await?;
        *self.assets_cache.write().await = Some((Instant::now(), val.clone()));
        Ok(val)
    }

    /// Shared streaming client (no overall timeout) used by the internal Range probe proxy.
    pub fn download_client(&self) -> &reqwest::Client {
        &self.download_http
    }
}

pub fn session_summary(session: &GuangyaSession) -> Value {
    let user = session.user.clone().unwrap_or(Value::Null);
    let nickname = {
        let n = vstr(&user["nickname"]);
        if !n.is_empty() { n } else { vstr(&user["name"]) }
    };
    json!({
        "loggedIn": session.logged_in(),
        "expiresAt": session.expires_at,
        "loggedInAt": session.logged_in_at,
        "user": user,
        "nickname": nickname,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_response_ok_flags_rate_limit_even_with_empty_message() {
        assert!(api_response_ok(0, ""));
        assert!(api_response_ok(200, "success"));
        assert!(api_response_ok(0, "ok"));
        assert!(!api_response_ok(400, ""), "non-zero code with empty msg must fail");
        assert!(!api_response_ok(127, ""));
        assert!(!api_response_ok(429, ""));
        assert!(!api_response_ok(0, "操作过于频繁，请稍后重试"));
        assert!(!api_response_ok(400, "invalid"));
    }

    #[test]
    fn upstream_error_code_parses_structured_codes() {
        assert_eq!(
            upstream_error_code("光鸭接口 /x 失败: 限流 (code 127)"),
            Some(127)
        );
        assert_eq!(upstream_error_code("光鸭接口 /x 失败: (code 143)"), Some(143));
        assert_eq!(upstream_error_code("plain text"), None);
        assert!(is_rate_limit_code(127) && is_rate_limit_code(429));
        assert!(is_not_found_code(143) && is_not_found_code(149));
    }

    #[test]
    fn retryable_upstream_classification() {
        assert!(is_retryable_upstream(&AppError::Upstream(
            "光鸭接口 /x 失败: 操作过于频繁 (code 127)".into()
        )));
        assert!(is_retryable_upstream(&AppError::Upstream(
            "光鸭接口 /x 失败: (code 429)".into()
        )));
        assert!(is_retryable_upstream(&AppError::Upstream(
            "光鸭接口 /x 请求失败: operation timed out".into()
        )));
        assert!(is_retryable_upstream(&AppError::Upstream(
            "光鸭接口 /x 失败: HTTP 502 Bad Gateway".into()
        )));
        // 参数错误 / 未授权不重试
        assert!(!is_retryable_upstream(&AppError::Upstream(
            "光鸭接口 /x 失败: 文件不存在 (code 143)".into()
        )));
        assert!(!is_retryable_upstream(&AppError::Upstream(
            "光鸭接口 /x 失败: HTTP 400".into()
        )));
        assert!(!is_retryable_upstream(&AppError::BadRequest("bad".into())));
    }

    #[tokio::test]
    async fn rate_limiter_spaces_requests_and_penalize_delays_next() {
        let limiter = ApiRateLimiter::new(Duration::from_millis(30));
        let t0 = Instant::now();
        limiter.acquire().await;
        limiter.acquire().await;
        assert!(
            t0.elapsed() >= Duration::from_millis(20),
            "two acquires should be spaced, elapsed={:?}",
            t0.elapsed()
        );
        limiter.penalize(Duration::from_millis(60)).await;
        let t1 = Instant::now();
        limiter.acquire().await;
        assert!(
            t1.elapsed() >= Duration::from_millis(40),
            "penalized limiter should cool down, elapsed={:?}",
            t1.elapsed()
        );
    }

    #[tokio::test]
    async fn retry_transient_retries_rate_limit_then_succeeds() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = AtomicUsize::new(0);
        let res = retry_transient(
            "test",
            4,
            Duration::from_millis(1),
            Duration::from_millis(2),
            || async {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                if n < 2 {
                    Err(AppError::Upstream(
                        "光鸭接口 /x 失败: 操作过于频繁，请稍后重试 (code 127)".into(),
                    ))
                } else {
                    Ok(42)
                }
            },
        )
        .await;
        assert_eq!(res.unwrap(), 42);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn retry_transient_stops_on_non_retryable_and_exhaustion() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = AtomicUsize::new(0);
        let res: AppResult<()> = retry_transient(
            "test",
            4,
            Duration::from_millis(1),
            Duration::from_millis(2),
            || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Err(AppError::Upstream(
                    "光鸭接口 /x 失败: 文件不存在 (code 143)".into(),
                ))
            },
        )
        .await;
        assert!(res.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let calls2 = AtomicUsize::new(0);
        let res2: AppResult<()> = retry_transient(
            "test",
            3,
            Duration::from_millis(1),
            Duration::from_millis(2),
            || async {
                calls2.fetch_add(1, Ordering::SeqCst);
                Err(AppError::Upstream(
                    "光鸭接口 /x 失败: HTTP 429 Too Many Requests".into(),
                ))
            },
        )
        .await;
        assert!(res2.is_err());
        assert_eq!(calls2.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn env_rate_interval_default_and_clamp() {
        // 仅验证默认/解析函数不会 panic；环境变量由部署配置控制
        let ms = env_min_interval_ms();
        assert!(ms <= 5000);
    }
}
