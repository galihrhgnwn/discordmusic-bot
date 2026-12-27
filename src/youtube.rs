//! Media backend backed by rst-ytdlp, the user's Rust YouTube downloader.
//!
//! This replaces the original bot's hosted PytubeDL HTTP API and the
//! external yt-dlp binary. rst-ytdlp is used as a library: its InnerTube
//! client fetches player responses, searches, and playlists, and the bot
//! picks audio formats from the streaming data for live playback.

use futures::stream::{self, StreamExt};

use rst_ytdlp::api;
use rst_ytdlp::dl;
use rst_ytdlp::merge;
use rst_ytdlp::model::{Format, PlayerResponse};
use rst_ytdlp::playlist;
use rst_ytdlp::search;
use rst_ytdlp::util::sanitize_filename;

use crate::config::Config;
use crate::state::{Quality, Song};

/// Path to the YouTube cookie file managed by /auth login and /auth logout.
pub fn auth_cookies_path(config: &Config) -> std::path::PathBuf {
    std::path::PathBuf::from(&config.data_dir)
        .join("auth")
        .join("cookies.txt")
}

/// Parse a Netscape cookie block into (name, value, secure) tuples.
/// Lines must be tab-separated with at least 7 fields. Expired and empty
/// cookies are skipped.
fn parse_netscape_block(text: &str) -> Result<Vec<(String, String, bool)>, String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let mut out = Vec::new();
    for (idx, raw) in text.lines().enumerate() {
        let line = raw.trim();
        let line = if let Some(rest) = line.strip_prefix("#HttpOnly_") {
            rest
        } else {
            line
        };
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').map(str::trim).collect();
        if fields.len() < 7 {
            return Err(format!("line {}: expected 7 tab-separated fields", idx + 1));
        }
        let secure = fields[3].eq_ignore_ascii_case("true");
        let expires: i64 = fields[4]
            .parse()
            .map_err(|_| format!("line {}: bad expiration timestamp", idx + 1))?;
        if expires > 0 && expires < now {
            continue;
        }
        let value = fields[6].to_string();
        if value.is_empty() {
            continue;
        }
        out.push((fields[5].to_string(), value, secure));
    }
    if out.is_empty() {
        return Err("no valid cookies were found in the pasted text".into());
    }
    Ok(out)
}

/// Save a Netscape-format cookie block for use by the InnerTube client.
/// Returns how many cookies were accepted.
pub fn save_auth_cookies(config: &Config, text: &str) -> Result<usize, String> {
    let parsed = parse_netscape_block(text)?;
    let path = auth_cookies_path(config);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, text).map_err(|e| e.to_string())?;
    Ok(parsed.len())
}

/// Remove the saved YouTube cookies. Returns true when a cookie file existed.
pub fn clear_auth_cookies(config: &Config) -> bool {
    std::fs::remove_file(auth_cookies_path(config)).is_ok()
}

/// Build a shared InnerTube HTTP client.
///
/// When /auth login saved a cookie file it is loaded into the jar so the
/// player and search requests look authenticated. Otherwise the client
/// only uses the public endpoints for search, player info, and playlist
/// expansion.
async fn client(config: &Config) -> Result<reqwest::Client, String> {
    let path = auth_cookies_path(config);
    let jar = if path.exists() {
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let jar = reqwest::cookie::Jar::default();
                if let Ok(cookies) = parse_netscape_block(&text) {
                    let base = reqwest::Url::parse("https://www.youtube.com/")
                        .map_err(|e| e.to_string())?;
                    for (name, value, secure) in cookies {
                        let secure_part = if secure { "; Secure" } else { "" };
                        // A cookie exported for any YouTube host is stored against
                        // the youtube.com domain so it applies to the watch page
                        // and the InnerTube endpoints alike.
                        jar.add_cookie_str(
                            &format!("{name}={value}; Domain=.youtube.com; Path=/{secure_part}"),
                            &base,
                        );
                    }
                }
                Some(jar)
            }
            Err(_) => None,
        }
    } else {
        None
    };
    api::http_client(None, jar).map_err(|e| e.to_string())
}

/// Build a `Song` from raw video details.
fn song_from_details(
    video_id: &str,
    details: &rst_ytdlp::model::VideoDetails,
    requester: &str,
    requester_id: &str,
    quality: Quality,
) -> Song {
    let duration = details.length_seconds.parse::<u64>().unwrap_or(0);
    Song {
        video_id: video_id.to_string(),
        title: details.title.clone(),
        url: format!("https://www.youtube.com/watch?v={video_id}"),
        duration,
        thumbnail: details.best_thumbnail_url().unwrap_or_default().to_string(),
        author: details.author.clone(),
        requester: requester.to_string(),
        requester_id: requester_id.to_string(),
        quality: quality.as_str().to_string(),
        start_time: None,
        source_note: String::new(),
    }
}

/// Pick an audio format from a player response for a quality level.
///
/// Low takes the lowest bitrate, medium prefers a stream at or below
/// 128 kbps, and high/lossless take the best available audio.
fn pick_audio_for_quality(pr: &PlayerResponse, quality: Quality) -> Option<&Format> {
    let audios: Vec<&Format> = pr
        .all_formats()
        .filter(|f| f.is_audio_stream() && f.has_url())
        .collect();
    if audios.is_empty() {
        return None;
    }
    match quality {
        Quality::Low => audios
            .iter()
            .copied()
            .min_by_key(|f| f.bitrate.unwrap_or(0)),
        Quality::Medium => audios
            .iter()
            .copied()
            .filter(|f| f.bitrate.unwrap_or(0) <= 128_000)
            .max_by_key(|f| f.bitrate.unwrap_or(0))
            .or_else(|| {
                audios
                    .iter()
                    .copied()
                    .min_by_key(|f| f.bitrate.unwrap_or(0))
            }),
        Quality::High | Quality::Lossless => {
            audios.into_iter().max_by_key(|f| f.bitrate.unwrap_or(0))
        }
    }
}

/// Search YouTube for `query`, returning up to `limit` results.
pub async fn search(
    config: &Config,
    query: &str,
    limit: usize,
    requester: &str,
    requester_id: &str,
    quality: Quality,
) -> Result<Vec<Song>, String> {
    let http = client(config).await?;
    let results = search::search(&http, query, limit.max(1))
        .await
        .map_err(|e| e.to_string())?;
    Ok(results
        .into_iter()
        .map(|r| Song {
            video_id: r.video_id.clone(),
            title: r.title,
            url: format!("https://www.youtube.com/watch?v={}", r.video_id),
            duration: r.duration_seconds,
            thumbnail: r.thumbnail.unwrap_or_default(),
            author: r.author,
            requester: requester.into(),
            requester_id: requester_id.into(),
            quality: quality.as_str().into(),
            start_time: None,
            source_note: String::new(),
        })
        .collect())
}

/// Fetch full metadata for a single video.
pub async fn get_video_info(
    config: &Config,
    video_id: &str,
    requester: &str,
    requester_id: &str,
    quality: Quality,
) -> Result<Song, String> {
    let http = client(config).await?;
    let (_, details) = api::fetch_player_response(&http, video_id)
        .await
        .map_err(|e| e.to_string())?;
    Ok(song_from_details(
        video_id,
        &details,
        requester,
        requester_id,
        quality,
    ))
}

/// Fetch items of a YouTube playlist, capped at `limit`.
///
/// The playlist id is expanded into video ids, then each video's metadata
/// is fetched with bounded concurrency. Entries that fail to resolve are
/// skipped.
pub async fn get_playlist(
    config: &Config,
    url: &str,
    limit: usize,
    requester: &str,
    requester_id: &str,
    quality: Quality,
) -> Result<Vec<Song>, String> {
    let list_id = crate::utils::parse_playlist_id(url)
        .ok_or_else(|| "Could not parse playlist ID from URL".to_string())?;
    let http = client(config).await?;
    let ids = playlist::fetch_playlist_video_ids(&http, &list_id)
        .await
        .map_err(|e| e.to_string())?;

    let songs: Vec<Song> = stream::iter(ids.into_iter().take(limit))
        .map(|id| {
            let http = http.clone();
            let requester = requester.to_string();
            let requester_id = requester_id.to_string();
            async move {
                match api::fetch_player_response(&http, &id).await {
                    Ok((_, details)) => Some(song_from_details(
                        &id,
                        &details,
                        &requester,
                        &requester_id,
                        quality,
                    )),
                    Err(_) => None,
                }
            }
        })
        .buffer_unordered(5)
        .filter_map(|s| async move { s })
        .collect()
        .await;

    if songs.is_empty() {
        Err("Playlist is empty or not found".to_string())
    } else {
        Ok(songs)
    }
}

/// Resolve a direct audio stream URL for a video.
///
/// The URL is resolved fresh at play time so queued songs always stream
/// from a still-valid signed URL.
pub async fn get_stream_url(
    config: &Config,
    video_id: &str,
    quality: Quality,
) -> Result<String, String> {
    let http = client(config).await?;
    let (player, _) = api::fetch_player_response(&http, video_id)
        .await
        .map_err(|e| e.to_string())?;
    let format = pick_audio_for_quality(&player, quality)
        .ok_or_else(|| "No compatible audio format found".to_string())?;
    format
        .url
        .clone()
        .ok_or_else(|| "Audio stream has no URL".to_string())
}

/// Build ffmpeg input arguments that skip to `seconds` before playback
/// starts. Placing `-ss` ahead of the input lets ffmpeg seek without
/// decoding the entire stream first.
pub fn seek_args(seconds: u64) -> Vec<String> {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let secs = seconds % 60;
    if hours > 0 {
        vec!["-ss".to_string(), format!("{hours}:{minutes:02}:{secs:02}")]
    } else {
        vec!["-ss".to_string(), format!("{minutes}:{secs:02}")]
    }
}

/// Spawn an ffmpeg process that streams the given URL from `start` seconds
/// onward as a WAV pipe, wrapped as a Songbird input. Used for video URLs
/// with a `t=` timestamp. Returns an error if the process cannot be started.
pub fn ffmpeg_seek_input(
    ffmpeg_path: &str,
    url: &str,
    start: u64,
) -> Result<songbird::input::Input, String> {
    use std::process::{Command, Stdio};

    let program = if ffmpeg_path.is_empty() {
        "ffmpeg"
    } else {
        ffmpeg_path
    };
    let seek = seek_args(start);
    let child = Command::new(program)
        .arg("-ss")
        .arg(&seek[1])
        .arg("-i")
        .arg(url)
        .arg("-vn")
        .arg("-ac")
        .arg("2")
        .arg("-ar")
        .arg("48000")
        .arg("-f")
        .arg("wav")
        .arg("-loglevel")
        .arg("error")
        .arg("pipe:1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Could not start ffmpeg for timestamp seek: {e}"))?;
    Ok(songbird::input::ChildContainer::from(child).into())
}

/// Find related songs for autoplay based on the last song title.
pub async fn get_related(
    config: &Config,
    title: &str,
    limit: usize,
    requester: &str,
    requester_id: &str,
    quality: Quality,
) -> Result<Vec<Song>, String> {
    let q = format!("{title} official audio");
    search(config, &q, limit, requester, requester_id, quality).await
}

/// Resolve a Spotify track URL to a search query via oEmbed.
pub async fn fetch_spotify_title(url: &str) -> Result<String, String> {
    let oembed =
        reqwest::Url::parse_with_params("https://open.spotify.com/oembed", &[("url", url)])
            .map_err(|e| e.to_string())?;
    let body = reqwest::get(oembed)
        .await
        .map_err(|e| format!("Spotify oEmbed request failed: {e}"))?
        .text()
        .await
        .map_err(|e| format!("Spotify oEmbed read failed: {e}"))?;
    let value: serde_json::Value =
        serde_json::from_str(&body).map_err(|_| "Could not get Spotify track info".to_string())?;
    value
        .get("title")
        .and_then(|t| t.as_str())
        .map(|t| t.replace(" - ", " "))
        .ok_or_else(|| "Could not get Spotify track info".to_string())
}

/// Download a video's audio as mp3 into the downloads directory.
///
/// The best audio stream is fetched through rst-ytdlp's downloader and
/// transcoded with ffmpeg into mp3.
pub async fn download_audio(
    config: &Config,
    video_id: &str,
    title: &str,
) -> Result<String, String> {
    let http = client(config).await?;
    let (player, _) = api::fetch_player_response(&http, video_id)
        .await
        .map_err(|e| e.to_string())?;
    let audio = pick_audio_for_quality(&player, Quality::High)
        .ok_or_else(|| "no audio stream available".to_string())?;
    let url = audio
        .url
        .clone()
        .ok_or_else(|| "audio stream has no URL".to_string())?;

    std::fs::create_dir_all(&config.download_dir).map_err(|e| e.to_string())?;
    let dir = std::path::Path::new(&config.download_dir);
    let tmp = dir.join(format!(".tmp-{video_id}.{}", audio.ext()));
    let out = dir.join(format!("{}.mp3", sanitize_filename(title)));

    dl::download(&http, &url, &tmp, true)
        .await
        .map_err(|e| e.to_string())?;
    merge::convert_audio(&tmp, &out, "mp3")
        .await
        .map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&tmp);
    Ok(out.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rst_ytdlp::model::{PlayerResponse, StreamingData};

    fn audio(bitrate: u32, url: &str) -> Format {
        Format {
            bitrate: Some(bitrate),
            url: Some(url.to_string()),
            mime_type: Some("audio/webm; codecs=\"opus\"".to_string()),
            ..Default::default()
        }
    }

    fn player_with_audios() -> PlayerResponse {
        PlayerResponse {
            streaming_data: StreamingData {
                adaptive_formats: vec![
                    audio(48_000, "u48"),
                    audio(96_000, "u96"),
                    audio(160_000, "u160"),
                    audio(320_000, "u320"),
                ],
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn quality_picks_bitrate_bands() {
        let pr = player_with_audios();
        assert_eq!(
            pick_audio_for_quality(&pr, Quality::Low)
                .unwrap()
                .url
                .as_deref(),
            Some("u48")
        );
        assert_eq!(
            pick_audio_for_quality(&pr, Quality::Medium)
                .unwrap()
                .url
                .as_deref(),
            Some("u96")
        );
        assert_eq!(
            pick_audio_for_quality(&pr, Quality::High)
                .unwrap()
                .url
                .as_deref(),
            Some("u320")
        );
        assert_eq!(
            pick_audio_for_quality(&pr, Quality::Lossless)
                .unwrap()
                .url
                .as_deref(),
            Some("u320")
        );
    }

    #[test]
    fn seek_args_format_as_clock_strings() {
        assert_eq!(seek_args(0), vec!["-ss".to_string(), "0:00".to_string()]);
        assert_eq!(seek_args(65), vec!["-ss".to_string(), "1:05".to_string()]);
        assert_eq!(
            seek_args(3723),
            vec!["-ss".to_string(), "1:02:03".to_string()]
        );
    }

    #[test]
    fn medium_quality_falls_back_to_lowest() {
        let pr = PlayerResponse {
            streaming_data: StreamingData {
                adaptive_formats: vec![audio(320_000, "u320")],
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            pick_audio_for_quality(&pr, Quality::Medium)
                .unwrap()
                .url
                .as_deref(),
            Some("u320")
        );
    }

    #[test]
    fn quality_returns_none_without_audio() {
        let pr = PlayerResponse::default();
        assert!(pick_audio_for_quality(&pr, Quality::High).is_none());
    }

    #[test]
    fn netscape_block_parses_valid_cookies() {
        let text = "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tFALSE\t0\tCONSENT\tYES+cb\n#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t4102444800\tSID\tabc123\n";
        let cookies = parse_netscape_block(text).unwrap();
        assert_eq!(cookies.len(), 2);
        assert_eq!(cookies[1].0, "SID");
        assert!(cookies[1].2);
    }

    #[test]
    fn netscape_block_skips_expired_cookies() {
        let text = ".youtube.com\tTRUE\t/\tFALSE\t1\tEXPIRED\tgone\n";
        assert!(parse_netscape_block(text).is_err());
    }

    #[test]
    fn netscape_block_rejects_short_lines() {
        assert!(parse_netscape_block(".youtube.com\tTRUE\t/").is_err());
        assert!(parse_netscape_block("").is_err());
    }
}
