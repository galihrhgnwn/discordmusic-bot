use std::time::{Duration, Instant};

use serenity::all::{
    ChannelId, CommandDataOptionValue, CommandInteraction, CommandOptionType, ComponentInteraction,
    ComponentInteractionDataKind, Context, CreateActionRow, CreateAttachment, CreateCommand,
    CreateCommandOption, CreateEmbed, CreateInteractionResponse, CreateInteractionResponseFollowup,
    CreateInteractionResponseMessage, CreateMessage, GuildId, Message, User,
};

use crate::config::ConfigArc;
use crate::embeds::{
    error_embed, help_embed, history_embed, info_embed, now_playing_embed, page_buttons,
    queue_embed, search_results_embed, search_select_menu,
};
use crate::player;
use crate::state::{Quality, State};
use crate::utils::{
    detect_input_type, format_duration, parse_playlist_id, parse_seek_arg, parse_timestamp,
    parse_video_id, InputType,
};
use crate::youtube;

const QUEUE_PAGE_SIZE: usize = 10;

/// Where a command's reply should go: a plain channel or a deferred interaction.
#[derive(Clone)]
pub enum ReplyTo {
    Channel(ChannelId),
    Interaction(Box<CommandInteraction>),
}

impl ReplyTo {
    /// Channel id associated with this reply target.
    pub fn channel_id(&self) -> ChannelId {
        match self {
            ReplyTo::Channel(c) => *c,
            ReplyTo::Interaction(i) => i.channel_id,
        }
    }

    /// Send an embed to this target.
    pub async fn send_embed(
        &self,
        ctx: &Context,
        embed: CreateEmbed,
    ) -> Result<Message, serenity::Error> {
        match self {
            ReplyTo::Channel(c) => {
                let msg = CreateMessage::new().embed(embed);
                c.send_message(&ctx.http, msg).await
            }
            ReplyTo::Interaction(i) => {
                let fm = CreateInteractionResponseFollowup::new().embed(embed);
                i.create_followup(&ctx.http, fm).await
            }
        }
    }

    /// Send an embed with action rows (buttons or select menus) to this target.
    pub async fn send_embed_components(
        &self,
        ctx: &Context,
        embed: CreateEmbed,
        components: Vec<CreateActionRow>,
    ) -> Result<Message, serenity::Error> {
        match self {
            ReplyTo::Channel(c) => {
                let msg = CreateMessage::new().embed(embed).components(components);
                c.send_message(&ctx.http, msg).await
            }
            ReplyTo::Interaction(i) => {
                let fm = CreateInteractionResponseFollowup::new()
                    .embed(embed)
                    .components(components);
                i.create_followup(&ctx.http, fm).await
            }
        }
    }
}

/// Shared context passed to every command implementation.
pub struct CmdCtx<'a> {
    pub ctx: &'a Context,
    pub guild_id: GuildId,
    pub author: &'a User,
    pub reply: ReplyTo,
}

impl CmdCtx<'_> {
    async fn send_error(&self, msg: impl Into<String>) {
        let _ = self.reply.send_embed(self.ctx, error_embed(msg)).await;
    }

    async fn send_info(&self, msg: impl Into<String>) {
        let _ = self.reply.send_embed(self.ctx, info_embed(msg)).await;
    }
}

/// Shortcut to read the global config from the context.
pub async fn config(ctx: &Context) -> std::sync::Arc<crate::config::Config> {
    let data = ctx.data.read().await;
    data.get::<ConfigArc>().expect("Config in TypeMap").clone()
}

/// The user's current voice channel, if any, from the guild cache.
fn user_voice_channel(ctx: &Context, guild_id: GuildId, user_id: u64) -> Option<ChannelId> {
    let uid = serenity::all::UserId::new(user_id);
    ctx.cache
        .guild(guild_id)
        .and_then(|g| g.voice_states.get(&uid).and_then(|vs| vs.channel_id))
}

/// Fetch a clone of this guild's state.
async fn guild_state(ctx: &Context, guild_id: GuildId) -> crate::state::GuildState {
    let state = State::state_arc(ctx).await;
    let map = state.0.read().await;
    map.get(&guild_id.get()).cloned().unwrap_or_default()
}

/// Set the starting position of a song in the voice channel and begin playback.
async fn ensure_voice_and_play(c: &CmdCtx<'_>) {
    let Some(voice_channel) = user_voice_channel(c.ctx, c.guild_id, c.author.id.get()) else {
        c.send_error("Join a voice channel first").await;
        return;
    };

    {
        let state = State::state_arc(c.ctx).await;
        let mut map = state.0.write().await;
        let st = map.entry(c.guild_id.get()).or_default();
        if !st.prefs_loaded {
            let cfg = config(c.ctx).await;
            st.load_prefs(&cfg.data_dir, c.guild_id.get());
        }
        st.voice_channel_id = Some(voice_channel.get());
        st.text_channel_id = Some(c.reply.channel_id().get());
        st.last_activity = Instant::now();
    }

    player::play_current(c.ctx, c.guild_id).await;
}

/// Enqueue a song and start playback if idle.
async fn enqueue_and_play(c: &CmdCtx<'_>, song: crate::state::Song) {
    let should_start = {
        let state = State::state_arc(c.ctx).await;
        let mut map = state.0.write().await;
        let st = map.entry(c.guild_id.get()).or_default();
        let idle = st.current.is_none() && st.queue.is_empty();
        st.enqueue(song);
        idle
    };

    if should_start {
        ensure_voice_and_play(c).await;
    } else {
        c.send_info(" Added to queue.").await;
    }
}

/// Resolve the current guild's quality preference.
async fn quality_of(ctx: &Context, guild_id: GuildId) -> Quality {
    guild_state(ctx, guild_id).await.quality
}

/// Play a single video URL or video id.
async fn play_video(c: &CmdCtx<'_>, input: &str) {
    let Some(video_id) = parse_video_id(input) else {
        c.send_error("Could not parse video ID from URL").await;
        return;
    };
    let start = parse_timestamp(input);
    let cfg = config(c.ctx).await;
    let quality = quality_of(c.ctx, c.guild_id).await;
    match youtube::get_video_info(
        &cfg,
        &video_id,
        &c.author.tag(),
        &c.author.id.get().to_string(),
        quality,
    )
    .await
    {
        Ok(mut song) => {
            song.start_time = start;
            enqueue_and_play(c, song).await;
        }
        Err(e) => c.send_error(e).await,
    }
}

/// Play a YouTube playlist URL.
async fn play_playlist(c: &CmdCtx<'_>, input: &str) {
    let Some(list_id) = parse_playlist_id(input) else {
        c.send_error("Could not parse playlist ID from URL").await;
        return;
    };
    let url = format!("https://www.youtube.com/playlist?list={list_id}");
    let cfg = config(c.ctx).await;
    let quality = quality_of(c.ctx, c.guild_id).await;
    match youtube::get_playlist(
        &cfg,
        &url,
        50,
        &c.author.tag(),
        &c.author.id.get().to_string(),
        quality,
    )
    .await
    {
        Ok(songs) => {
            if songs.is_empty() {
                c.send_error("Playlist is empty or not found").await;
                return;
            }
            let state = State::state_arc(c.ctx).await;
            let should_start = {
                let mut map = state.0.write().await;
                let st = map.entry(c.guild_id.get()).or_default();
                let idle = st.current.is_none() && st.queue.is_empty();
                for s in songs {
                    st.enqueue(s);
                }
                idle
            };
            if should_start {
                ensure_voice_and_play(c).await;
            } else {
                c.send_info(" Added playlist to queue.").await;
            }
        }
        Err(e) => c.send_error(e).await,
    }
}

/// Resolve a Spotify track URL and play the top YouTube match.
async fn play_spotify(c: &CmdCtx<'_>, input: &str) {
    let cfg = config(c.ctx).await;
    let query = match youtube::fetch_spotify_title(input).await {
        Ok(q) => q,
        Err(e) => {
            c.send_error(e).await;
            return;
        }
    };
    let quality = quality_of(c.ctx, c.guild_id).await;
    match youtube::search(
        &cfg,
        &query,
        5,
        &c.author.tag(),
        &c.author.id.get().to_string(),
        quality,
    )
    .await
    {
        Ok(mut songs) if !songs.is_empty() => {
            songs[0].source_note = format!("Spotify -> YouTube: {query}");
            let song = songs.remove(0);
            enqueue_and_play(c, song).await;
        }
        _ => {
            c.send_error(format!("No YouTube match found for: {query}"))
                .await
        }
    }
}

/// Play a direct media URL by streaming it without YouTube resolution.
async fn play_direct_url(c: &CmdCtx<'_>, url: &str) {
    let title = url
        .rsplit('/')
        .find(|s| !s.is_empty())
        .unwrap_or("Stream")
        .to_string();
    let quality = quality_of(c.ctx, c.guild_id).await;
    let song = crate::state::Song {
        video_id: String::new(),
        title,
        url: url.to_string(),
        duration: 0,
        thumbnail: String::new(),
        author: String::new(),
        requester: c.author.tag().to_owned(),
        requester_id: c.author.id.get().to_string(),
        quality: quality.as_str().to_string(),
        start_time: None,
        source_note: "Direct media URL".into(),
    };
    enqueue_and_play(c, song).await;
}

/// Search with a select menu for the user to pick from.
async fn play_search(c: &CmdCtx<'_>, query: &str) {
    let cfg = config(c.ctx).await;
    let quality = quality_of(c.ctx, c.guild_id).await;
    let results = match youtube::search(
        &cfg,
        query,
        20,
        &c.author.tag(),
        &c.author.id.get().to_string(),
        quality,
    )
    .await
    {
        Ok(r) => r,
        Err(e) => {
            c.send_error(e).await;
            return;
        }
    };

    {
        let state = State::state_arc(c.ctx).await;
        let mut map = state.0.write().await;
        let st = map.entry(c.guild_id.get()).or_default();
        st.pending_search = results.clone();
    }

    let embed = search_results_embed(query, &results);
    let row = search_select_menu(&results);
    if let Err(e) = c.reply.send_embed_components(c.ctx, embed, vec![row]).await {
        c.send_error(format!("Failed to show results: {e}")).await;
        return;
    }

    c.send_info("Search results shown. Pick a song from the menu below.")
        .await;
}

async fn handle_play(c: &CmdCtx<'_>, args: &[String]) {
    if args.is_empty() {
        c.send_error("Provide a link or song title").await;
        return;
    }
    let input = args.join(" ");
    match detect_input_type(&input) {
        InputType::YoutubeVideo => play_video(c, &input).await,
        InputType::YoutubePlaylist => play_playlist(c, &input).await,
        InputType::Spotify => play_spotify(c, &input).await,
        InputType::DirectUrl => play_direct_url(c, &input).await,
        InputType::Search => play_search(c, &input).await,
    }
}

async fn handle_queue(c: &CmdCtx<'_>, args: &[String]) {
    let sub = args.first().map(|s| s.to_ascii_lowercase());
    match sub.as_deref() {
        Some("clear") => {
            {
                let state = State::state_arc(c.ctx).await;
                let mut map = state.0.write().await;
                if let Some(st) = map.get_mut(&c.guild_id.get()) {
                    st.clear_queue();
                    st.queue_page = 1;
                }
            }
            c.send_info(" Queue cleared").await;
        }
        Some("remove") => {
            let Some(idx) = args.get(1).and_then(|s| s.parse::<usize>().ok()) else {
                c.send_error("Usage: queue remove <index>").await;
                return;
            };
            let removed = {
                let state = State::state_arc(c.ctx).await;
                let mut map = state.0.write().await;
                map.get_mut(&c.guild_id.get())
                    .and_then(|st| st.remove(idx).ok())
            };
            match removed {
                Some(song) => c.send_info(format!(" Removed: {}", song.title)).await,
                None => c.send_error("Invalid index").await,
            }
        }
        _ => {
            let st = guild_state(c.ctx, c.guild_id).await;
            if st.queue.is_empty() && st.current.is_none() {
                c.send_error("Queue is empty").await;
                return;
            }
            let pages = (st.queue.len().saturating_add(QUEUE_PAGE_SIZE - 1)) / QUEUE_PAGE_SIZE;
            let page = st.queue_page.clamp(1, pages.max(1));
            let start = (page - 1) * QUEUE_PAGE_SIZE;
            let items: Vec<_> = st
                .queue
                .iter()
                .skip(start)
                .take(QUEUE_PAGE_SIZE)
                .cloned()
                .collect();
            let embed = queue_embed("this server", st.current.as_ref(), &items, page, pages);
            if pages > 1 {
                let row = page_buttons(page, pages);
                let _ = c.reply.send_embed_components(c.ctx, embed, vec![row]).await;
            } else {
                let _ = c.reply.send_embed(c.ctx, embed).await;
            }
        }
    }
}

async fn handle_playback(c: &CmdCtx<'_>, cmd: &str) {
    let state = State::state_arc(c.ctx).await;
    let track = {
        let map = state.0.read().await;
        map.get(&c.guild_id.get()).and_then(|st| st.track.clone())
    };
    match cmd {
        "pause" => match player::pause(track.as_ref()).await {
            Ok(()) => c.send_info(" Paused").await,
            Err(e) => c.send_error(e).await,
        },
        "resume" => match player::resume(track.as_ref()).await {
            Ok(()) => c.send_info(" Resumed").await,
            Err(e) => c.send_error(e).await,
        },
        "skip" => {
            player::skip(c.ctx, c.guild_id).await;
            c.send_info(" Skipped").await;
        }
        "stop" => {
            player::stop(c.ctx, c.guild_id).await;
            c.send_info(" Stopped and queue cleared.").await;
        }
        "loop" => {
            let state = State::state_arc(c.ctx).await;
            let now = {
                let mut map = state.0.write().await;
                let st = map.entry(c.guild_id.get()).or_default();
                st.loop_enabled = !st.loop_enabled;
                st.loop_enabled
            };
            c.send_info(format!(" Loop: {}", if now { "ON" } else { "OFF" }))
                .await;
        }
        "autoplay" => {
            let state = State::state_arc(c.ctx).await;
            let now = {
                let mut map = state.0.write().await;
                let st = map.entry(c.guild_id.get()).or_default();
                st.autoplay = !st.autoplay;
                st.autoplay
            };
            c.send_info(format!(" Autoplay: {}", if now { "ON" } else { "OFF" }))
                .await;
        }
        "now" => {
            let st = guild_state(c.ctx, c.guild_id).await;
            match st.song() {
                Some(song) => {
                    let elapsed = st.started_at.map(|t| t.elapsed().as_secs());
                    let _ = c
                        .reply
                        .send_embed(c.ctx, now_playing_embed(song, elapsed))
                        .await;
                }
                None => c.send_error("Nothing is playing").await,
            }
        }
        "history" => {
            let st = guild_state(c.ctx, c.guild_id).await;
            let h = st.history();
            if h.is_empty() {
                c.send_error("No history yet").await;
            } else {
                let _ = c.reply.send_embed(c.ctx, history_embed(&h)).await;
            }
        }
        _ => {}
    }
}

/// Jump to a position in the current song. The seek is queued on the guild
/// state and applied when the current track ends: the track is stopped and
/// replayed from the new offset via ffmpeg.
async fn handle_seek(c: &CmdCtx<'_>, args: &[String]) {
    let Some(arg) = args.first() else {
        c.send_error("Usage: seek <seconds|mm:ss>").await;
        return;
    };
    let Some(target) = parse_seek_arg(arg) else {
        c.send_error("Invalid seek time. Use seconds or mm:ss.")
            .await;
        return;
    };
    let state = State::state_arc(c.ctx).await;
    let (track, duration) = {
        let map = state.0.read().await;
        match map.get(&c.guild_id.get()) {
            Some(st) => match st.current.as_ref() {
                Some(song) => (st.track.clone(), song.duration),
                None => (None, 0),
            },
            None => (None, 0),
        }
    };
    if duration == 0 && track.is_none() {
        c.send_error("Nothing is playing").await;
        return;
    }
    if duration > 0 && target >= duration {
        c.send_error(format!(
            "Seek target {target} exceeds the song duration of {duration} seconds"
        ))
        .await;
        return;
    }
    {
        let mut map = state.0.write().await;
        let st = map.entry(c.guild_id.get()).or_default();
        st.seek_pending = Some(target);
    }
    match track {
        Some(t) => {
            let _ = t.stop();
        }
        None => player::play_current(c.ctx, c.guild_id).await,
    }
    c.send_info(format!("Seeking to {}...", format_duration(target)))
        .await;
}

async fn handle_volume(c: &CmdCtx<'_>, args: &[String]) {
    let Some(val) = args.first().and_then(|s| s.parse::<u8>().ok()) else {
        c.send_error("Volume must be 1-100").await;
        return;
    };
    if val == 0 || val > 100 {
        c.send_error("Volume must be 1-100").await;
        return;
    }
    let state = State::state_arc(c.ctx).await;
    let cfg = config(c.ctx).await;
    let track = {
        let mut map = state.0.write().await;
        let st = map.entry(c.guild_id.get()).or_default();
        st.volume = val;
        st.prefs_loaded = true;
        let _ = st.save_prefs(&cfg.data_dir, c.guild_id.get());
        st.track.clone()
    };
    player::set_volume(track.as_ref(), val).await;
    c.send_info(format!(" Volume: {val}%")).await;
}

async fn handle_quality(c: &CmdCtx<'_>, args: &[String]) {
    let q = args
        .first()
        .map(|s| Quality::parse(s))
        .unwrap_or(Quality::High);
    {
        let state = State::state_arc(c.ctx).await;
        let cfg = config(c.ctx).await;
        let mut map = state.0.write().await;
        let st = map.entry(c.guild_id.get()).or_default();
        st.quality = q;
        st.prefs_loaded = true;
        let _ = st.save_prefs(&cfg.data_dir, c.guild_id.get());
    }
    c.send_info(format!(" Quality set to: {}", q.as_str()))
        .await;
}

async fn handle_download(c: &CmdCtx<'_>) {
    let st = guild_state(c.ctx, c.guild_id).await;
    let Some(song) = st.song() else {
        c.send_error("Nothing is playing").await;
        return;
    };
    let cfg = config(c.ctx).await;
    match youtube::download_audio(&cfg, &song.video_id, &song.title).await {
        Ok(path) => {
            let attachment = match CreateAttachment::path(&path).await {
                Ok(a) => a,
                Err(e) => {
                    c.send_error(format!("Could not read downloaded file: {e}"))
                        .await;
                    return;
                }
            };
            match &c.reply {
                ReplyTo::Channel(ch) => {
                    let msg = CreateMessage::new()
                        .content(format!("Downloaded: {}", song.title))
                        .add_file(attachment);
                    let _ = ch.send_message(&c.ctx.http, msg).await;
                }
                ReplyTo::Interaction(i) => {
                    let fm = CreateInteractionResponseFollowup::new()
                        .content(format!("Downloaded: {}", song.title))
                        .add_file(attachment);
                    let _ = i.create_followup(&c.ctx.http, fm).await;
                }
            }
        }
        Err(e) => c.send_error(e).await,
    }
}

async fn handle_recommend(c: &CmdCtx<'_>) {
    let st = guild_state(c.ctx, c.guild_id).await;
    let Some(song) = st.song() else {
        c.send_error("Nothing is playing").await;
        return;
    };
    let cfg = config(c.ctx).await;
    let quality = st.quality;
    match youtube::get_related(
        &cfg,
        &song.title,
        3,
        "Recommend",
        &song.requester_id,
        quality,
    )
    .await
    {
        Ok(songs) if !songs.is_empty() => {
            let state = State::state_arc(c.ctx).await;
            let mut map = state.0.write().await;
            let st = map.entry(c.guild_id.get()).or_default();
            let count = songs.len();
            for s in songs {
                st.enqueue(s);
            }
            c.send_info(format!(" Added {count} recommended song(s) to the queue."))
                .await;
        }
        _ => c.send_error("Could not find related songs.").await,
    }
}

async fn handle_join_mode(c: &CmdCtx<'_>, keep: bool) {
    {
        let state = State::state_arc(c.ctx).await;
        let cfg = config(c.ctx).await;
        let mut map = state.0.write().await;
        let st = map.entry(c.guild_id.get()).or_default();
        st.keep_join = keep;
        st.prefs_loaded = true;
        let _ = st.save_prefs(&cfg.data_dir, c.guild_id.get());
    }
    c.send_info(if keep {
        " Keep join enabled: the bot stays in the voice channel."
    } else {
        " Keep join disabled: the bot leaves after inactivity."
    })
    .await;
}

async fn handle_shuffle(c: &CmdCtx<'_>) {
    let state = State::state_arc(c.ctx).await;
    let len = {
        let mut map = state.0.write().await;
        let st = map.entry(c.guild_id.get()).or_default();
        st.shuffle();
        st.queue.len()
    };
    if len <= 1 {
        c.send_error("Queue needs at least two songs to shuffle")
            .await;
    } else {
        c.send_info(" Queue shuffled").await;
    }
}

/// How long a pending /auth login waits for the pasted cookie block.
const AUTH_LOGIN_TTL: Duration = Duration::from_secs(120);

/// Handle /auth login, /auth logout, and /auth status.
///
/// Login flow: when no cookie text comes with the command, the bot arms a
/// pending login for this guild and the user pastes the exported Netscape
/// cookie block as their next message. The raw message content is captured
/// before command parsing so multi-line pastes survive intact.
async fn handle_auth(c: &CmdCtx<'_>, args: &[String]) {
    let sub = args.first().map(|s| s.to_ascii_lowercase());
    match sub.as_deref() {
        Some("login") => {
            // Allow a short inline block: `auth login <cookies...>`
            let inline = args[1..].join(" ").trim().to_string();
            if inline.len() >= 40 {
                let cfg = config(c.ctx).await;
                match youtube::save_auth_cookies(&cfg, &inline) {
                    Ok(n) => {
                        c.send_info(format!(
                            " Saved {n} cookies. YouTube requests are now authenticated."
                        ))
                        .await;
                    }
                    Err(e) => {
                        c.send_error(format!("Could not save cookies: {e}")).await;
                    }
                }
                return;
            }
            let state = State::state_arc(c.ctx).await;
            {
                let mut map = state.0.write().await;
                let st = map.entry(c.guild_id.get()).or_default();
                st.pending_auth = Some(crate::state::AuthPending {
                    user_id: c.author.id.get(),
                    created_at: Instant::now(),
                });
            }
            c.send_info(
                "Send the cookie block as your next message. Export it with a browser \
                 extension (Netscape format) and paste it here within 2 minutes. Do this \
                 in a private channel or DM.",
            )
            .await;
        }
        Some("logout") => {
            let cfg = config(c.ctx).await;
            let removed = youtube::clear_auth_cookies(&cfg);
            {
                let state = State::state_arc(c.ctx).await;
                let mut map = state.0.write().await;
                if let Some(st) = map.get_mut(&c.guild_id.get()) {
                    st.pending_auth = None;
                }
            }
            c.send_info(if removed {
                " Logged out: YouTube cookies removed."
            } else {
                " Not logged in (no cookie file found)."
            })
            .await;
        }
        _ => {
            let cfg = config(c.ctx).await;
            let path = youtube::auth_cookies_path(&cfg);
            if path.exists() {
                c.send_info(format!(" Logged in. Cookie file: {}", path.display()))
                    .await;
            } else {
                c.send_info(" Not logged in. Use /auth login and paste a cookies.txt export.")
                    .await;
            }
        }
    }
}

/// Route a command name to its implementation.
pub async fn dispatch(c: &CmdCtx<'_>, name: &str, args: &[String]) {
    match name {
        "play" => handle_play(c, args).await,
        "queue" => handle_queue(c, args).await,
        "pause" | "resume" | "skip" | "stop" | "loop" | "autoplay" | "now" | "history" => {
            handle_playback(c, name).await
        }
        "volume" => handle_volume(c, args).await,
        "seek" => handle_seek(c, args).await,
        "quality" => handle_quality(c, args).await,
        "shuffle" => handle_shuffle(c).await,
        "download" => handle_download(c).await,
        "recommend" => handle_recommend(c).await,
        "keepjoin" => handle_join_mode(c, true).await,
        "quitjoin" => handle_join_mode(c, false).await,
        "auth" => handle_auth(c, args).await,
        "help" => {
            let _ = c.reply.send_embed(c.ctx, help_embed()).await;
        }
        _ => {
            c.send_error(format!("Unknown command: {name}")).await;
        }
    }
}

/// Map slash command options into a flat argument vector.
fn map_options(interaction: &CommandInteraction) -> Vec<String> {
    let mut args = Vec::new();
    for opt in &interaction.data.options {
        match &opt.value {
            CommandDataOptionValue::String(s) => args.push(s.clone()),
            CommandDataOptionValue::Integer(i) => args.push(i.to_string()),
            CommandDataOptionValue::SubCommand(options)
            | CommandDataOptionValue::SubCommandGroup(options) => {
                args.push(opt.name.clone());
                for sub in options {
                    match &sub.value {
                        CommandDataOptionValue::String(s) => args.push(s.clone()),
                        CommandDataOptionValue::Integer(i) => args.push(i.to_string()),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    args
}

/// Handle a chat input interaction.
pub async fn handle_interaction(ctx: &Context, interaction: CommandInteraction) {
    let Some(guild_id) = interaction.guild_id else {
        return;
    };
    let author = interaction.user.clone();

    // Defer quickly so long operations (network, download) have time.
    let deferred = interaction.clone();
    let _ = deferred.defer(ctx).await;

    let args = map_options(&interaction);
    let name = interaction.data.name.clone();
    let reply = ReplyTo::Interaction(Box::new(interaction));
    let c = CmdCtx {
        ctx,
        guild_id,
        author: &author,
        reply,
    };
    dispatch(&c, &name, &args).await;
}

/// Handle a message with the `!` prefix.
pub async fn handle_message(ctx: &Context, msg: &Message, content: &str) {
    let Some(guild_id) = msg.guild_id else {
        return;
    };
    if msg.author.bot {
        return;
    }

    // A pending /auth login consumes the next message as cookie data before
    // any command parsing happens, so multi-line pastes are preserved.
    let take_paste = {
        let state = State::state_arc(ctx).await;
        let mut map = state.0.write().await;
        if let Some(st) = map.get_mut(&guild_id.get()) {
            if let Some(p) = st.pending_auth.as_ref() {
                if p.user_id == msg.author.id.get() && p.created_at.elapsed() < AUTH_LOGIN_TTL {
                    st.pending_auth = None;
                    true
                } else if p.created_at.elapsed() >= AUTH_LOGIN_TTL {
                    st.pending_auth = None;
                    false
                } else {
                    false
                }
            } else {
                false
            }
        } else {
            false
        }
    };
    if take_paste {
        let cfg = config(ctx).await;
        match youtube::save_auth_cookies(&cfg, content) {
            Ok(n) => {
                let _ = msg
                    .channel_id
                    .send_message(
                        &ctx.http,
                        CreateMessage::new().embed(crate::embeds::info_embed(format!(
                            " Saved {n} cookies. YouTube requests are now authenticated."
                        ))),
                    )
                    .await;
            }
            Err(e) => {
                let _ = msg
                    .channel_id
                    .send_message(
                        &ctx.http,
                        CreateMessage::new().embed(crate::embeds::error_embed(format!(
                            "Could not save cookies: {e}"
                        ))),
                    )
                    .await;
            }
        }
        return;
    }

    let args = parse_prefix_args(content);
    let Some(name) = args.first().cloned() else {
        return;
    };
    let name = name.to_ascii_lowercase();
    let reply = ReplyTo::Channel(msg.channel_id);
    let c = CmdCtx {
        ctx,
        guild_id,
        author: &msg.author,
        reply,
    };
    dispatch(&c, &name, &args[1..]).await;
}

/// Split a command string into quoted-aware arguments.
fn parse_prefix_args(content: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_quote = false;
    for ch in content.chars() {
        match ch {
            '"' => {
                in_quote = !in_quote;
            }
            c if c.is_whitespace() && !in_quote => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Handle select menu and pagination button interactions.
pub async fn handle_component(ctx: &Context, component: ComponentInteraction) {
    let Some(guild_id) = component.guild_id else {
        return;
    };
    let custom_id = component.data.custom_id.clone();

    match custom_id.as_str() {
        "play_search_select" => {
            let idx = match &component.data.kind {
                ComponentInteractionDataKind::StringSelect { values } => {
                    values.first().and_then(|v| v.parse::<usize>().ok())
                }
                _ => None,
            };
            if let Some(idx) = idx {
                let song = {
                    let state = State::state_arc(ctx).await;
                    let map = state.0.read().await;
                    map.get(&guild_id.get())
                        .and_then(|st| st.pending_search.get(idx))
                        .cloned()
                };
                if let Some(song) = song {
                    let c = CmdCtx {
                        ctx,
                        guild_id,
                        author: &component.user,
                        reply: ReplyTo::Channel(component.channel_id),
                    };
                    enqueue_and_play(&c, song).await;
                }
            }
            let _ = component
                .create_response(
                    ctx,
                    CreateInteractionResponse::UpdateMessage(
                        CreateInteractionResponseMessage::new().components(Vec::new()),
                    ),
                )
                .await;
        }
        "prev_page" | "next_page" => {
            let state = State::state_arc(ctx).await;
            let st = {
                let mut map = state.0.write().await;
                let st = map.entry(guild_id.get()).or_default();
                if custom_id == "prev_page" {
                    st.queue_page = st.queue_page.saturating_sub(1).max(1);
                } else {
                    st.queue_page += 1;
                }
                st.clone()
            };
            let total = st.queue.len();
            let pages = (total.saturating_add(QUEUE_PAGE_SIZE - 1)) / QUEUE_PAGE_SIZE;
            let page = st.queue_page.clamp(1, pages.max(1));
            let start = (page - 1) * QUEUE_PAGE_SIZE;
            let items: Vec<_> = st
                .queue
                .iter()
                .skip(start)
                .take(QUEUE_PAGE_SIZE)
                .cloned()
                .collect();
            let embed = queue_embed("this server", st.current.as_ref(), &items, page, pages);
            let row = page_buttons(page, pages);
            let _ = component
                .create_response(
                    ctx,
                    CreateInteractionResponse::UpdateMessage(
                        CreateInteractionResponseMessage::new()
                            .embed(embed)
                            .components(vec![row]),
                    ),
                )
                .await;
        }
        _ => {}
    }
}

/// The slash command definitions registered on ready.
pub fn slash_commands() -> Vec<CreateCommand> {
    vec![
        CreateCommand::new("play")
            .description("Play a song, playlist, or media URL")
            .add_option(
                CreateCommandOption::new(
                    CommandOptionType::String,
                    "query",
                    "Song title, playlist, or URL",
                )
                .required(true),
            ),
        CreateCommand::new("queue")
            .description("View or manage the queue")
            .add_option(CreateCommandOption::new(
                CommandOptionType::SubCommand,
                "view",
                "View the current queue",
            ))
            .add_option(CreateCommandOption::new(
                CommandOptionType::SubCommand,
                "clear",
                "Clear the queue",
            ))
            .add_option(
                CreateCommandOption::new(
                    CommandOptionType::SubCommand,
                    "remove",
                    "Remove a queue item",
                )
                .add_sub_option(
                    CreateCommandOption::new(
                        CommandOptionType::Integer,
                        "index",
                        "Queue item number",
                    )
                    .required(true)
                    .min_int_value(1),
                ),
            ),
        CreateCommand::new("pause").description("Pause playback"),
        CreateCommand::new("resume").description("Resume playback"),
        CreateCommand::new("skip").description("Skip the current song"),
        CreateCommand::new("stop").description("Stop playback and clear the queue"),
        CreateCommand::new("loop").description("Toggle loop mode"),
        CreateCommand::new("autoplay").description("Toggle autoplay"),
        CreateCommand::new("now").description("Show the current song"),
        CreateCommand::new("history").description("Show playback history"),
        CreateCommand::new("shuffle").description("Shuffle the queue"),
        CreateCommand::new("volume")
            .description("Set the playback volume")
            .add_option(
                CreateCommandOption::new(
                    CommandOptionType::Integer,
                    "level",
                    "Volume from 1 to 100",
                )
                .required(true)
                .min_int_value(1)
                .max_int_value(100),
            ),
        CreateCommand::new("quality")
            .description("Set playback quality")
            .add_option(
                CreateCommandOption::new(CommandOptionType::String, "level", "Quality level")
                    .required(true)
                    .add_string_choice("Low", "low")
                    .add_string_choice("Medium", "medium")
                    .add_string_choice("High", "high")
                    .add_string_choice("Lossless", "lossless"),
            ),
        CreateCommand::new("download").description("Download the current song"),
        CreateCommand::new("seek")
            .description("Seek within the current song")
            .add_option(
                CreateCommandOption::new(
                    CommandOptionType::String,
                    "position",
                    "Target position in seconds or mm:ss",
                )
                .required(true),
            ),
        CreateCommand::new("recommend")
            .description("Get recommendations based on the current song"),
        CreateCommand::new("keepjoin").description("Keep the bot in the voice channel"),
        CreateCommand::new("quitjoin").description("Disable persistent voice channel mode"),
        CreateCommand::new("help").description("Show the command list"),
        CreateCommand::new("auth")
            .description("Manage YouTube authentication cookies")
            .add_option(
                CreateCommandOption::new(
                    CommandOptionType::SubCommand,
                    "login",
                    "Log in by pasting a cookies.txt export",
                )
                .add_sub_option(
                    CreateCommandOption::new(
                        CommandOptionType::String,
                        "cookies",
                        "Netscape cookie block (optional; paste it in chat instead)",
                    )
                    .required(false),
                ),
            )
            .add_option(CreateCommandOption::new(
                CommandOptionType::SubCommand,
                "logout",
                "Remove the saved YouTube cookies",
            ))
            .add_option(CreateCommandOption::new(
                CommandOptionType::SubCommand,
                "status",
                "Show whether YouTube cookies are configured",
            )),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_prefix_args_with_quotes() {
        assert_eq!(
            parse_prefix_args("play lofi hip hop"),
            vec!["play", "lofi", "hip", "hop"]
        );
        assert_eq!(
            parse_prefix_args("play \"Never Gonna Give You Up\""),
            vec!["play", "Never Gonna Give You Up"]
        );
        assert_eq!(parse_prefix_args(""), Vec::<String>::new());
    }
}
