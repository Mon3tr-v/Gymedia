use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::Response;
use futures::TryStreamExt;
use serde::Deserialize;

use crate::error::{AppError, AppResult};
use crate::state::AppState;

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
    let url = state.guangya.download_url(&file_id).await?;
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    let mut req = state.guangya.download_client().get(&url);
    if let Some(range) = &range {
        req = req.header(header::RANGE, range);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| AppError::upstream(format!("探测代理请求光鸭 CDN 失败: {e}")))?;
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
