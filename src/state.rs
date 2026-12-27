use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use rand::seq::SliceRandom;
use serenity::prelude::*;
use songbird::tracks::TrackHandle;
use tokio::sync::RwLock;

/// Audio quality preference, mirroring the original bot's levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quality {
    Low,
    Medium,
    High,
    Lossless,
}

impl Quality {
    pub fn parse(input: &str) -> Self {
        match input.to_ascii_lowercase().as_str() {
            "low" => Quality::Low,
            "medium" => Quality::Medium,
            "lossless" => Quality::Lossless,
            _ => Quality::High,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Quality::Low => "low",
            Quality::Medium => "medium",
            Quality::High => "high",
            Quality::Lossless => "lossless",
        }
    }
}

/// A pending /auth login waiting for the user to paste cookie data.
#[derive(Debug, Clone)]
pub struct AuthPending {
    pub user_id: u64,
    pub created_at: Instant,
}

/// A single queued track.
#[derive(Debug, Clone)]
pub struct Song {
    pub video_id: String,
    pub title: String,
    pub url: String,
    pub duration: u64,
    pub thumbnail: String,
    pub author: String,
    pub requester: String,
    pub requester_id: String,
    pub quality: String,
    pub start_time: Option<u64>,
    pub source_note: String,
}

/// Per-guild playback state.
#[derive(Debug, Clone)]
pub struct GuildState {
    pub queue: VecDeque<Song>,
    pub history: Vec<Song>,
    pub loop_enabled: bool,
    pub autoplay: bool,
    pub volume: u8,
    pub quality: Quality,
    pub keep_join: bool,
    pub current: Option<Song>,
    pub started_at: Option<Instant>,
    pub track: Option<TrackHandle>,
    pub seek_pending: Option<u64>,
    pub voice_channel_id: Option<u64>,
    pub text_channel_id: Option<u64>,
    pub task_active: bool,
    pub stop_requested: bool,
    pub pending_search: Vec<Song>,
    pub queue_page: usize,
    pub last_activity: Instant,
    pub prefs_loaded: bool,
    pub pending_auth: Option<AuthPending>,
}

impl Default for GuildState {
    fn default() -> Self {
        Self {
            queue: VecDeque::new(),
            history: Vec::new(),
            loop_enabled: false,
            autoplay: false,
            volume: 100,
            quality: Quality::High,
            keep_join: false,
            current: None,
            started_at: None,
            track: None,
            seek_pending: None,
            voice_channel_id: None,
            text_channel_id: None,
            task_active: false,
            stop_requested: false,
            pending_search: Vec::new(),
            queue_page: 1,
            last_activity: Instant::now(),
            prefs_loaded: false,
            pending_auth: None,
        }
    }
}

impl GuildState {
    pub fn song(&self) -> Option<&Song> {
        self.current.as_ref()
    }

    pub fn enqueue(&mut self, song: Song) {
        self.queue.push_back(song);
    }

    /// Remove the front of the queue after a song finishes.
    pub fn advance(&mut self) {
        if let Some(song) = self.current.take() {
            self.history.insert(0, song);
            self.history.truncate(10);
        }
        self.current = self.queue.pop_front();
        self.started_at = None;
    }

    pub fn clear_queue(&mut self) {
        self.queue.clear();
    }

    pub fn remove(&mut self, index: usize) -> Result<Song, String> {
        if index == 0 || index > self.queue.len() {
            return Err("Invalid index".to_string());
        }
        Ok(self.queue.remove(index - 1).unwrap())
    }

    pub fn shuffle(&mut self) {
        if self.queue.len() <= 1 {
            return;
        }
        let mut rest: Vec<Song> = self.queue.drain(..).collect();
        rest.shuffle(&mut rand::thread_rng());
        self.queue = rest.into();
    }

    pub fn history(&self) -> Vec<Song> {
        self.history.clone()
    }

    /// Path to the file that persists per-guild preferences.
    fn prefs_path(data_dir: &str, guild_id: u64) -> std::path::PathBuf {
        std::path::PathBuf::from(data_dir).join(format!("guild-{guild_id}.json"))
    }

    /// Load saved volume, quality, and join-mode preferences for this guild
    /// when a preferences file exists. Marks the state as loaded so a later
    /// command does not overwrite runtime changes with stale file values.
    pub fn load_prefs(&mut self, data_dir: &str, guild_id: u64) {
        self.prefs_loaded = true;
        let Ok(text) = std::fs::read_to_string(Self::prefs_path(data_dir, guild_id)) else {
            return;
        };
        let Ok(prefs) = serde_json::from_str::<PersistedPrefs>(&text) else {
            return;
        };
        if (1..=100).contains(&prefs.volume) {
            self.volume = prefs.volume;
        }
        self.quality = Quality::parse(&prefs.quality);
        self.keep_join = prefs.keep_join;
    }

    /// Save the volume, quality, and join-mode preferences for this guild so
    /// they survive a bot restart.
    pub fn save_prefs(&self, data_dir: &str, guild_id: u64) -> std::io::Result<()> {
        let prefs = PersistedPrefs {
            volume: self.volume,
            quality: self.quality.as_str().to_string(),
            keep_join: self.keep_join,
        };
        let path = Self::prefs_path(data_dir, guild_id);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(
            path,
            serde_json::to_vec_pretty(&prefs).expect("serialize prefs"),
        )
    }
}

/// Subset of guild state that survives a bot restart.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct PersistedPrefs {
    volume: u8,
    quality: String,
    keep_join: bool,
}

/// Global state map keyed by guild id.
pub struct State(pub RwLock<HashMap<u64, GuildState>>);

impl TypeMapKey for State {
    type Value = Arc<State>;
}

impl State {
    /// Shortcut to fetch the shared state handle from the context.
    pub async fn state_arc(ctx: &Context) -> Arc<State> {
        let data = ctx.data.read().await;
        data.get::<State>().expect("State in TypeMap").clone()
    }

    pub fn new() -> Self {
        State(RwLock::new(HashMap::new()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str) -> Song {
        Song {
            video_id: id.into(),
            title: format!("Title {id}"),
            url: format!("https://www.youtube.com/watch?v={id}"),
            duration: 100,
            thumbnail: String::new(),
            author: String::new(),
            requester: "tester".into(),
            requester_id: "1".into(),
            quality: "high".into(),
            start_time: None,
            source_note: String::new(),
        }
    }

    #[test]
    fn queue_advance_moves_to_history() {
        let mut s = GuildState::default();
        s.enqueue(song("a"));
        s.enqueue(song("b"));
        s.current = s.queue.pop_front();
        s.advance();
        assert_eq!(s.song().unwrap().video_id, "b");
        assert_eq!(s.history.len(), 1);
        assert_eq!(s.history[0].video_id, "a");
    }

    #[test]
    fn queue_advance_empty_queue() {
        let mut s = GuildState::default();
        s.enqueue(song("a"));
        s.current = s.queue.pop_front();
        s.advance();
        assert!(s.song().is_none());
        assert!(s.queue.is_empty());
        assert_eq!(s.history.len(), 1);
    }

    #[test]
    fn history_capped_at_ten() {
        let mut s = GuildState::default();
        for i in 0..15 {
            s.enqueue(song(&i.to_string()));
            s.current = s.queue.pop_front();
            s.advance();
        }
        assert_eq!(s.history.len(), 10);
        assert_eq!(s.history[0].video_id, "14");
    }

    #[test]
    fn remove_indexes_from_one() {
        let mut s = GuildState::default();
        s.enqueue(song("a"));
        s.enqueue(song("b"));
        s.enqueue(song("c"));
        assert_eq!(s.remove(2).unwrap().video_id, "b");
        assert_eq!(s.queue.len(), 2);
        assert!(s.remove(5).is_err());
        assert!(s.remove(0).is_err());
    }

    #[test]
    fn shuffle_keeps_all_songs() {
        let mut s = GuildState::default();
        for i in 0..10 {
            s.enqueue(song(&i.to_string()));
        }
        let before: Vec<String> = s.queue.iter().map(|x| x.video_id.clone()).collect();
        s.shuffle();
        let mut after: Vec<String> = s.queue.iter().map(|x| x.video_id.clone()).collect();
        after.sort();
        let mut expected = before.clone();
        expected.sort();
        assert_eq!(after, expected);
    }

    #[test]
    fn quality_parsing() {
        assert_eq!(Quality::parse("low"), Quality::Low);
        assert_eq!(Quality::parse("MEDIUM"), Quality::Medium);
        assert_eq!(Quality::parse("high"), Quality::High);
        assert_eq!(Quality::parse("lossless"), Quality::Lossless);
        assert_eq!(Quality::parse("junk"), Quality::High);
    }

    #[test]
    fn prefs_roundtrip() {
        let dir = std::env::temp_dir().join(format!("smusic-prefs-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("guild-7.json");
        let _ = std::fs::remove_file(&path);

        let s = GuildState {
            volume: 42,
            quality: Quality::Medium,
            keep_join: true,
            ..Default::default()
        };
        s.save_prefs(dir.to_str().unwrap(), 7).unwrap();

        let mut loaded = GuildState::default();
        loaded.load_prefs(dir.to_str().unwrap(), 7);
        assert_eq!(loaded.volume, 42);
        assert_eq!(loaded.quality, Quality::Medium);
        assert!(loaded.keep_join);
        assert!(loaded.prefs_loaded);

        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn prefs_load_missing_file_is_quiet() {
        let dir = std::env::temp_dir().join(format!("smusic-prefs-missing-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let mut s = GuildState::default();
        s.load_prefs(dir.to_str().unwrap(), 99);
        assert!(s.prefs_loaded);
        assert_eq!(s.volume, 100);
        let _ = std::fs::remove_dir_all(dir);
    }
}
