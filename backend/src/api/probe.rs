use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::Response;
use futures::TryStreamExt;
use once_cell::sync::Lazy;
use serde::Deserialize;

use crate::error::{AppError, AppResult};
use crate::state::AppState;

/// 探测用签名下载链接短期缓存：一次 ffprobe 会发起多个 Range 请求，避免每次都调用光鸭签名接口。
const PROBE_URL_TTL: Duration = Duration::from_secs(300);
const PROBE_URL_CACHE_MAX: usize = 1024;
/// 单次探测 Range 上游请求的整体超时（避免 CDN 卡住时探测代理请求永久挂起）。
const PROBE_UPSTREAM_TIMEOUT: Duration = Duration::from_secs(120);

static PROBE_URL_CACHE: Lazy<Mutex<HashMap<String, (String, Instant)>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

fn cached_probe_url(file_id: &str) -> Option<String> {
    let guard = PROBE_URL_CACHE.lock().ok()?;
    guard
        .get(file_id)
        .filter(|(_, at)| at.elapsed() < PROBE_URL_TTL)
        .map(|(url, _)| url.clone())
}

fn store_probe_url(file_id: &str, url: &str) {
    if let Ok(mut guard) = PROBE_URL_CACHE.lock() {
        if guard.len() >= PROBE_URL_CACHE_MAX {
            // 先清过期项；仍满时淘汰最旧条目，避免 clear-all 丢弃全部热点 URL。
            guard.retain(|_, (_, at)| at.elapsed() < PROBE_URL_TTL);
            while guard.len() >= PROBE_URL_CACHE_MAX {
                let Some(oldest) = guard
                    .iter()
                    .min_by_key(|(_, (_, at))| *at)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                guard.remove(&oldest);
            }
        }
        guard.insert(file_id.to_string(), (url.to_string(), Instant::now()));
    }
}

fn drop_probe_url(file_id: &str) {
    if let Ok(mut guard) = PROBE_URL_CACHE.lock() {
        guard.remove(file_id);
    }
}

async fn probe_download_url(state: &AppState, file_id: &str) -> AppResult<String> {
    if let Some(url) = cached_probe_url(file_id) {
        return Ok(url);
    }
    let url = state.guangya.download_url(file_id).await?;
    store_probe_url(file_id, &url);
    Ok(url)
}

#[derive(Debug, Deserialize)]
pub struct ProbeQuery {
    pub token: String,
}

/// 仅限容器内部访问的 Range 探测代理：ffprobe 通过 HTTP Range 按需读取光鸭签名链接的
/// 头部/尾部等元数据（如 mp4 的 moov、mkv 的 cues），不再把整个视频下载到本地。
/// 路由不在 /api 下，nginx 不会对外暴露；另用随机 probe_token 防护。
pub async fn probe_stream(
    State(state): State<AppState>,
    Path(file_id): Path<String>,
    Query(q): Query<ProbeQuery>,
    headers: HeaderMap,
) -> AppResult<Response> {
    if q.token != state.probe_token {
        return Err(AppError::Unauthorized("invalid probe token".into()));
    }
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    let mut attempt = 0;
    let resp = loop {
        let url = probe_download_url(&state, &file_id).await?;
        let mut req = state
            .guangya
            .download_client()
            .get(&url)
            .timeout(PROBE_UPSTREAM_TIMEOUT);
        if let Some(range) = &range {
            req = req.header(header::RANGE, range);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| AppError::upstream(format!("探测代理请求光鸭 CDN 失败: {e}")))?;
        // 签名链接过期/失效时清缓存重新获取一次
        if matches!(resp.status().as_u16(), 401 | 403 | 410) && attempt == 0 {
            attempt += 1;
            drop_probe_url(&file_id);
            continue;
        }
        break resp;
    };
    let status = resp.status();

    let mut out_headers = HeaderMap::new();
    for name in [
        header::CONTENT_TYPE,
        header::CONTENT_LENGTH,
        header::CONTENT_RANGE,
        header::ACCEPT_RANGES,
        header::LAST_MODIFIED,
        header::ETAG,
    ] {
        if let Some(v) = resp.headers().get(&name) {
            if let Ok(hv) = HeaderValue::from_bytes(v.as_bytes()) {
                out_headers.insert(name, hv);
            }
        }
    }
    if !out_headers.contains_key(header::ACCEPT_RANGES) {
        out_headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    }
    out_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));

    let stream = resp.bytes_stream().map_err(std::io::Error::other);
    let mut res = Response::new(Body::from_stream(stream));
    *res.status_mut() = status;
    *res.headers_mut() = out_headers;
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_url_cache_stores_and_invalidates() {
        let id = "unit-test-probe-file";
        drop_probe_url(id);
        assert!(cached_probe_url(id).is_none());
        store_probe_url(id, "https://example.invalid/video");
        assert_eq!(
            cached_probe_url(id).as_deref(),
            Some("https://example.invalid/video")
        );
        drop_probe_url(id);
        assert!(cached_probe_url(id).is_none());
    }
}
