use regex::Regex;
use std::sync::OnceLock;

/// What kind of input a play command received.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputType {
    YoutubeVideo,
    YoutubePlaylist,
    Spotify,
    DirectUrl,
    Search,
}

pub fn detect_input_type(input: &str) -> InputType {
    if input.starts_with("http://") || input.starts_with("https://") {
        if input.contains("spotify.com") {
            InputType::Spotify
        } else if input.contains("youtube.com") || input.contains("youtu.be") {
            if input.contains("list=") {
                InputType::YoutubePlaylist
            } else {
                InputType::YoutubeVideo
            }
        } else {
            InputType::DirectUrl
        }
    } else {
        InputType::Search
    }
}

fn video_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?:youtu\.be/([A-Za-z0-9_-]{11})|/(?:shorts|embed)/([A-Za-z0-9_-]{11})|[?&]v=([A-Za-z0-9_-]{11}))",
        )
        .expect("valid video id regex")
    })
}

pub fn parse_video_id(url: &str) -> Option<String> {
    let caps = video_id_re().captures(url)?;
    caps.get(1)
        .or_else(|| caps.get(2))
        .or_else(|| caps.get(3))
        .map(|m| m.as_str().to_string())
}

fn playlist_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[?&]list=([A-Za-z0-9_-]+)").expect("valid playlist id regex"))
}

pub fn parse_playlist_id(url: &str) -> Option<String> {
    playlist_id_re()
        .captures(url)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

/// Parse a YouTube timestamp parameter (t=90, t=1m30s) into seconds.
pub fn parse_timestamp(url: &str) -> Option<u64> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"[?&#]t=([^\s&]+)").expect("valid timestamp regex"));
    let raw = re.captures(url)?.get(1)?.as_str();

    if raw.chars().all(|c| c.is_ascii_digit()) {
        return raw.parse().ok();
    }

    let mut seconds: u64 = 0;
    let mut any = false;
    if let Some(caps) = Regex::new(r"(\d+)h").ok().and_then(|r| r.captures(raw)) {
        if let Some(m) = caps.get(1) {
            seconds += m.as_str().parse::<u64>().ok()? * 3600;
            any = true;
        }
    }
    if let Some(caps) = Regex::new(r"(\d+)m").ok().and_then(|r| r.captures(raw)) {
        if let Some(m) = caps.get(1) {
            seconds += m.as_str().parse::<u64>().ok()? * 60;
            any = true;
        }
    }
    if let Some(caps) = Regex::new(r"(\d+)s").ok().and_then(|r| r.captures(raw)) {
        if let Some(m) = caps.get(1) {
            seconds += m.as_str().parse::<u64>().ok()?;
            any = true;
        }
    }

    if any && seconds > 0 {
        Some(seconds)
    } else {
        None
    }
}

pub fn format_duration(seconds: u64) -> String {
    let h = seconds / 3600;
    let m = (seconds % 3600) / 60;
    let s = seconds % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

pub fn progress_bar(elapsed: u64, total: u64, len: usize) -> String {
    if total == 0 {
        return "░".repeat(len);
    }
    let filled = ((elapsed as f64 / total as f64) * len as f64).round() as usize;
    let filled = filled.min(len);
    "█".repeat(filled) + &"░".repeat(len - filled)
}

/// Parse a seek argument into seconds. Accepts plain seconds ("90"), clock
/// times ("1:30", "1:02:03"), and YouTube-style durations ("1m30s").
pub fn parse_seek_arg(arg: &str) -> Option<u64> {
    let raw = arg.trim();
    if raw.is_empty() {
        return None;
    }
    if raw.chars().all(|c| c.is_ascii_digit())
        || raw.bytes().any(|b| matches!(b, b'h' | b'm' | b's'))
    {
        if let Some(seconds) = parse_timestamp(&format!("https://example.com/?t={raw}")) {
            return Some(seconds);
        }
    }
    let parts: Vec<&str> = raw.split(':').collect();
    match parts.len() {
        2 => {
            let m: u64 = parts[0].parse().ok()?;
            let s: u64 = parts[1].parse().ok()?;
            if s >= 60 {
                return None;
            }
            Some(m * 60 + s)
        }
        3 => {
            let h: u64 = parts[0].parse().ok()?;
            let m: u64 = parts[1].parse().ok()?;
            let s: u64 = parts[2].parse().ok()?;
            if m >= 60 || s >= 60 {
                return None;
            }
            Some(h * 3600 + m * 60 + s)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_input_types() {
        assert_eq!(detect_input_type("lofi"), InputType::Search);
        assert_eq!(
            detect_input_type("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            InputType::YoutubeVideo
        );
        assert_eq!(
            detect_input_type("https://youtu.be/dQw4w9WgXcQ"),
            InputType::YoutubeVideo
        );
        assert_eq!(
            detect_input_type("https://www.youtube.com/playlist?list=PL123"),
            InputType::YoutubePlaylist
        );
        assert_eq!(
            detect_input_type("https://open.spotify.com/track/12345"),
            InputType::Spotify
        );
    }

    #[test]
    fn detects_direct_urls() {
        assert_eq!(
            detect_input_type("https://cdn.example.com/mix.mp3"),
            InputType::DirectUrl
        );
        assert_eq!(
            detect_input_type("https://soundcloud.com/artist/track"),
            InputType::DirectUrl
        );
        assert_eq!(
            detect_input_type("https://example.com/podcast?list=episodes"),
            InputType::DirectUrl
        );
        assert_eq!(
            detect_input_type("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=PL123"),
            InputType::YoutubePlaylist
        );
    }

    #[test]
    fn parses_video_ids() {
        assert_eq!(
            parse_video_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=42"),
            Some("dQw4w9WgXcQ".to_string())
        );
        assert_eq!(
            parse_video_id("https://youtu.be/dQw4w9WgXcQ"),
            Some("dQw4w9WgXcQ".to_string())
        );
        assert_eq!(parse_video_id("not a url"), None);
    }

    #[test]
    fn parses_shorts_embed_and_mobile_urls() {
        assert_eq!(
            parse_video_id("https://www.youtube.com/shorts/dQw4w9WgXcQ"),
            Some("dQw4w9WgXcQ".to_string())
        );
        assert_eq!(
            parse_video_id("https://www.youtube.com/embed/dQw4w9WgXcQ"),
            Some("dQw4w9WgXcQ".to_string())
        );
        assert_eq!(
            parse_video_id("https://m.youtube.com/watch?v=dQw4w9WgXcQ"),
            Some("dQw4w9WgXcQ".to_string())
        );
    }

    #[test]
    fn parses_playlist_ids() {
        assert_eq!(
            parse_playlist_id("https://www.youtube.com/playlist?list=PL123abc"),
            Some("PL123abc".to_string())
        );
        assert_eq!(parse_playlist_id("https://youtu.be/dQw4w9WgXcQ"), None);
    }

    #[test]
    fn parses_timestamps() {
        assert_eq!(parse_timestamp("https://youtu.be/x?t=90"), Some(90));
        assert_eq!(parse_timestamp("https://youtu.be/x?t=1m30s"), Some(90));
        assert_eq!(parse_timestamp("https://youtu.be/x?t=1h2m3s"), Some(3723));
        assert_eq!(parse_timestamp("https://youtu.be/x"), None);
    }

    #[test]
    fn formats_durations() {
        assert_eq!(format_duration(0), "0:00");
        assert_eq!(format_duration(65), "1:05");
        assert_eq!(format_duration(3723), "1:02:03");
    }

    #[test]
    fn builds_progress_bars() {
        assert_eq!(progress_bar(0, 100, 10), "░".repeat(10));
        assert_eq!(progress_bar(50, 100, 10), "█████░░░░░");
        assert_eq!(progress_bar(100, 100, 10), "█".repeat(10));
        assert_eq!(progress_bar(10, 0, 10), "░".repeat(10));
    }

    #[test]
    fn parses_seek_arguments() {
        assert_eq!(parse_seek_arg("90"), Some(90));
        assert_eq!(parse_seek_arg("1:30"), Some(90));
        assert_eq!(parse_seek_arg("1:02:03"), Some(3723));
        assert_eq!(parse_seek_arg("1m30s"), Some(90));
        assert_eq!(parse_seek_arg("1h2m3s"), Some(3723));
        assert_eq!(parse_seek_arg("abc"), None);
        assert_eq!(parse_seek_arg("1:90"), None);
        assert_eq!(parse_seek_arg(""), None);
        assert_eq!(parse_seek_arg("  "), None);
    }
}
