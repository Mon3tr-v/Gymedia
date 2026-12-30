use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;

use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MediaProbe {
    pub resolution: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub audio_channels: Option<String>,
    pub hdr: Option<String>,
    pub bitrate_kbps: Option<u64>,
    pub fps: Option<f64>,
    pub duration_secs: Option<f64>,
    pub format: Option<String>,
    pub video_streams: usize,
    pub audio_streams: usize,
    pub subtitle_streams: usize,
}

/// 视频编码的行业标准写法（AVC / HEVC / AV1 …），同时兼容 ffprobe `codec_name` 与旧版已存标签。
pub fn normalize_video_codec(codec: &str) -> String {
    match codec.trim().to_ascii_lowercase().as_str() {
        "avc1" | "avc3" | "avc" | "h264" | "h.264" => "AVC".into(),
        "h265" | "h.265" | "hevc" | "hev1" | "hvc1" => "HEVC".into(),
        "av1" | "av01" => "AV1".into(),
        "vp9" | "vp09" => "VP9".into(),
        "vp8" => "VP8".into(),
        "mpeg2video" | "mpeg2" | "mpeg-2" => "MPEG-2".into(),
        "mpeg4" | "mpeg-4" => "MPEG-4".into(),
        "vc1" | "wvc1" | "vc-1" => "VC-1".into(),
        "msmpeg4v3" | "divx" => "DivX".into(),
        "xvid" => "XviD".into(),
        "theora" => "Theora".into(),
        "prores" => "ProRes".into(),
        "dnxhd" => "DNxHD".into(),
        other => other.to_string(),
    }
}

/// 音频编码的行业标准写法（AAC / AC-3 / E-AC-3 / DTS / TrueHD / FLAC / Opus …）。
pub fn normalize_audio_codec(codec: &str) -> String {
    match codec.trim().to_ascii_lowercase().as_str() {
        "aac" | "libfdk_aac" => "AAC".into(),
        "ac3" | "ac-3" => "AC-3".into(),
        "eac3" | "e-ac-3" => "E-AC-3".into(),
        "dca" | "dts" => "DTS".into(),
        "truehd" | "true-hd" => "TrueHD".into(),
        "flac" => "FLAC".into(),
        "opus" => "Opus".into(),
        "vorbis" => "Vorbis".into(),
        "mp3" | "mp3float" => "MP3".into(),
        "alac" => "ALAC".into(),
        "pcm" => "PCM".into(),
        s if s.starts_with("pcm_") => "PCM".into(),
        other => other.to_string(),
    }
}

fn channels_label(channels: u32) -> Option<String> {
    match channels {
        1 => Some("1.0".into()),
        2 => Some("2.0".into()),
        4 => Some("4.0".into()),
        6 => Some("5.1".into()),
        7 => Some("6.1".into()),
        8 => Some("7.1".into()),
        0 => None,
        n => Some(format!("{n}ch")),
    }
}

fn parse_fraction(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.is_empty() || s == "0/0" {
        return None;
    }
    if let Some((a, b)) = s.split_once('/') {
        let num: f64 = a.trim().parse().ok()?;
        let den: f64 = b.trim().parse().ok()?;
        if den == 0.0 {
            return None;
        }
        let v = num / den;
        if v > 0.0 && v < 1000.0 {
            Some((v * 100.0).round() / 100.0)
        } else {
            None
        }
    } else {
        s.parse::<f64>().ok()
    }
}

fn detect_hdr(stream: &Value) -> Option<String> {
    if let Some(arr) = stream.get("side_data_list").and_then(|v| v.as_array()) {
        for sd in arr {
            let t = sd
                .get("side_data_type")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_lowercase();
            if t.contains("dovi") || t.contains("dolby vision") {
                return Some("DV".into());
            }
        }
    }
    let transfer = stream
        .get("color_transfer")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_lowercase();
    match transfer.as_str() {
        "smpte2084" => Some("HDR10".into()),
        "arib-std-b67" => Some("HLG".into()),
        _ => None,
    }
}

fn resolution_label(width: u32, height: u32) -> String {
    if width >= 3800 {
        "2160p".into()
    } else if width >= 2500 {
        "1440p".into()
    } else if width >= 1800 {
        "1080p".into()
    } else if width >= 1200 {
        "720p".into()
    } else if width >= 700 {
        "480p".into()
    } else if height > 0 {
        format!("{height}p")
    } else {
        "SD".into()
    }
}

pub fn probe_from_json(v: &Value) -> MediaProbe {
    let mut out = MediaProbe::default();
    let streams = v
        .get("streams")
        .and_then(|s| s.as_array())
        .cloned()
        .unwrap_or_default();
    let mut video: Option<&Value> = None;
    let mut audio: Option<&Value> = None;
    for s in &streams {
        let ct = s.get("codec_type").and_then(|x| x.as_str()).unwrap_or("");
        match ct {
            "video" => {
                // skip attached pictures (cover art) which are flagged as video streams
                let attached = s
                    .get("disposition")
                    .and_then(|d| d.get("attached_pic"))
                    .and_then(|x| x.as_i64())
                    .unwrap_or(0);
                if attached == 1 {
                    continue;
                }
                out.video_streams += 1;
                if video.is_none() {
                    video = Some(s);
                }
            }
            "audio" => {
                out.audio_streams += 1;
                if audio.is_none() {
                    audio = Some(s);
                }
            }
            "subtitle" => out.subtitle_streams += 1,
            _ => {}
        }
    }
    if let Some(st) = video {
        let width = st.get("width").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
        let height = st.get("height").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
        out.width = if width > 0 { Some(width) } else { None };
        out.height = if height > 0 { Some(height) } else { None };
        if width > 0 || height > 0 {
            out.resolution = Some(resolution_label(width, height));
        }
        if let Some(codec) = st.get("codec_name").and_then(|x| x.as_str()) {
            if !codec.is_empty() {
                out.video_codec = Some(normalize_video_codec(codec));
            }
        }
        out.hdr = detect_hdr(st);
        let fps_src = st
            .get("avg_frame_rate")
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty() && *s != "0/0")
            .or_else(|| st.get("r_frame_rate").and_then(|x| x.as_str()));
        if let Some(fps_src) = fps_src {
            if let Some(f) = parse_fraction(fps_src) {
                if f >= 1.0 {
                    out.fps = Some(f);
                }
            }
        }
        if let Some(d) = st
            .get("duration")
            .and_then(|x| x.as_str())
            .and_then(|s| s.parse::<f64>().ok())
        {
            out.duration_secs = Some(d);
        }
    }
    if let Some(st) = audio {
        if let Some(codec) = st.get("codec_name").and_then(|x| x.as_str()) {
            if !codec.is_empty() {
                out.audio_codec = Some(normalize_audio_codec(codec));
            }
        }
        let channels = st.get("channels").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
        out.audio_channels = channels_label(channels);
    }
    if let Some(fmt) = v.get("format") {
        if let Some(br) = fmt
            .get("bit_rate")
            .and_then(|x| x.as_str())
            .and_then(|s| s.parse::<u64>().ok())
        {
            out.bitrate_kbps = Some((br + 500) / 1000);
        }
        if out.duration_secs.is_none() {
            out.duration_secs = fmt
                .get("duration")
                .and_then(|x| x.as_str())
                .and_then(|s| s.parse::<f64>().ok());
        }
        if let Some(name) = fmt.get("format_name").and_then(|x| x.as_str()) {
            out.format = Some(name.to_string());
        }
    }
    out
}

/// Runs `ffprobe` on a local path or HTTP(S) URL. For URLs ffprobe itself issues HTTP Range
/// requests, so only the bytes it needs (headers / moov / cues …) are fetched instead of the whole file.
/// All values are real probe results, never guessed from the filename.
pub async fn probe_source(source: &str, ffprobe_path: &str, timeout_secs: u64) -> AppResult<MediaProbe> {
    let rw_timeout = format!("{}", timeout_secs.max(5).saturating_mul(1_000_000));
    let mut cmd = Command::new(ffprobe_path);
    cmd.args([
        "-v",
        "error",
        "-rw_timeout",
        rw_timeout.as_str(),
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
    ])
    .arg(source);
    // 超时 drop future 时同时杀掉 ffprobe 子进程，避免残留进程继续占用连接。
    cmd.kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let fut = cmd.output();
    let output = tokio::time::timeout(Duration::from_secs(timeout_secs.max(5)), fut)
        .await
        .map_err(|_| AppError::Upstream(format!("ffprobe 超时（{}s）", timeout_secs)))?
        .map_err(|e| AppError::Upstream(format!("无法执行 ffprobe（{ffprobe_path}）: {e}")))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        let snippet: String = err.chars().take(300).collect();
        return Err(AppError::Upstream(format!(
            "ffprobe 返回失败（{}）: {snippet}",
            output.status
        )));
    }
    let val: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| AppError::Upstream(format!("ffprobe 输出解析失败: {e}")))?;
    let probe = probe_from_json(&val);
    if probe.video_streams == 0 {
        return Err(AppError::Upstream("ffprobe 未检测到视频流".into()));
    }
    Ok(probe)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_probe_json() {
        let v = json!({
            "streams": [
                {"codec_type": "video", "codec_name": "hevc", "width": 3840, "height": 1600, "avg_frame_rate": "24000/1001", "color_transfer": "smpte2084"},
                {"codec_type": "audio", "codec_name": "eac3", "channels": 6},
                {"codec_type": "subtitle", "codec_name": "subrip"}
            ],
            "format": {"bit_rate": "8452123", "duration": "7560.5", "format_name": "matroska,webm"}
        });
        let p = probe_from_json(&v);
        assert_eq!(p.resolution.as_deref(), Some("2160p"));
        assert_eq!(p.video_codec.as_deref(), Some("HEVC"));
        assert_eq!(p.audio_codec.as_deref(), Some("E-AC-3"));
        assert_eq!(p.audio_channels.as_deref(), Some("5.1"));
        assert_eq!(p.hdr.as_deref(), Some("HDR10"));
        assert_eq!(p.fps, Some(23.98));
        assert_eq!(p.bitrate_kbps, Some(8452));
        assert_eq!(p.subtitle_streams, 1);
    }

    #[test]
    fn codec_labels_follow_industry_notation() {
        assert_eq!(normalize_video_codec("avc1"), "AVC");
        assert_eq!(normalize_video_codec("h264"), "AVC");
        assert_eq!(normalize_video_codec("H.264"), "AVC");
        assert_eq!(normalize_video_codec("hvc1"), "HEVC");
        assert_eq!(normalize_video_codec("av01"), "AV1");
        assert_eq!(normalize_video_codec("mpeg2video"), "MPEG-2");
        assert_eq!(normalize_video_codec("wvc1"), "VC-1");
        assert_eq!(normalize_video_codec("msmpeg4v3"), "DivX");
        assert_eq!(normalize_audio_codec("aac"), "AAC");
        assert_eq!(normalize_audio_codec("ac3"), "AC-3");
        assert_eq!(normalize_audio_codec("eac3"), "E-AC-3");
        assert_eq!(normalize_audio_codec("dca"), "DTS");
        assert_eq!(normalize_audio_codec("truehd"), "TrueHD");
        assert_eq!(normalize_audio_codec("flac"), "FLAC");
        assert_eq!(normalize_audio_codec("opus"), "Opus");
        assert_eq!(normalize_audio_codec("pcm_s24le"), "PCM");
        // 旧版存库的小写标签也能规范回标准写法
        assert_eq!(normalize_video_codec("hevc"), "HEVC");
        assert_eq!(normalize_audio_codec("eac3"), "E-AC-3");
    }
}
