use std::env;
use std::sync::Arc;

use serenity::prelude::*;

/// Type map key for the shared runtime configuration.
pub struct ConfigArc;

impl TypeMapKey for ConfigArc {
    type Value = Arc<Config>;
}

/// Runtime configuration loaded from environment variables.
#[derive(Clone, Debug)]
pub struct Config {
    pub token: String,
    pub guild_id: Option<u64>,
    pub auth_web_url: String,
    pub bot_owner_id: Option<u64>,
    pub ffmpeg_path: String,
    pub download_dir: String,
    pub cache_dir: String,
    pub data_dir: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            token: String::new(),
            guild_id: None,
            auth_web_url: "http://localhost:25557".into(),
            bot_owner_id: None,
            ffmpeg_path: "ffmpeg".into(),
            download_dir: "./downloads".into(),
            cache_dir: "./cache".into(),
            data_dir: "./data".into(),
        }
    }
}

impl Config {
    pub fn from_env() -> Self {
        let mut c = Self::default();
        c.token = env::var("DISCORD_TOKEN").unwrap_or_default();
        c.guild_id = env::var("DISCORD_GUILD_ID")
            .ok()
            .and_then(|s| s.parse().ok());
        c.auth_web_url = env::var("AUTH_WEB_URL").unwrap_or(c.auth_web_url);
        c.bot_owner_id = env::var("BOT_OWNER_ID").ok().and_then(|s| s.parse().ok());
        c.ffmpeg_path = env::var("FFMPEG_PATH").unwrap_or(c.ffmpeg_path);
        c.download_dir = env::var("DOWNLOAD_DIR").unwrap_or(c.download_dir);
        c.cache_dir = env::var("CACHE_DIR").unwrap_or(c.cache_dir);
        c.data_dir = env::var("DATA_DIR").unwrap_or(c.data_dir);
        c
    }
}
