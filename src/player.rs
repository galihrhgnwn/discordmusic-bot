use std::sync::Arc;
use std::time::{Duration, Instant};

use serenity::all::{ChannelId, Context, CreateMessage, GuildId};
use serenity::async_trait;
use songbird::events::{Event, EventContext, EventHandler as SongbirdEventHandler, TrackEvent};
use songbird::input::{HttpRequest, Input};
use songbird::Songbird;

use crate::config::ConfigArc;
use crate::embeds::{error_embed, info_embed, now_playing_embed};
use crate::state::{Quality, Song, State};
use crate::youtube;

/// Get the shared Songbird manager.
pub async fn manager(ctx: &Context) -> Arc<Songbird> {
    songbird::get(ctx).await.expect("Songbird initialised")
}

/// Send an error embed to a text channel.
async fn send_error(ctx: &Context, channel: ChannelId, msg: impl Into<String>) {
    let _ = channel
        .send_message(&ctx.http, CreateMessage::new().embed(error_embed(msg)))
        .await;
}

/// Send an info embed to a text channel.
async fn send_info(ctx: &Context, channel: ChannelId, embed: serenity::all::CreateEmbed) {
    let _ = channel
        .send_message(&ctx.http, CreateMessage::new().embed(embed))
        .await;
}

/// Update the Discord voice channel status line.
async fn update_voice_status(ctx: &Context, channel_id: ChannelId, title: Option<&str>) {
    let config = {
        let data = ctx.data.read().await;
        data.get::<ConfigArc>().expect("Config in TypeMap").clone()
    };
    if config.token.is_empty() {
        return;
    }
    let status = title
        .map(|t| format!("Now playing: {t}"))
        .unwrap_or_else(|| "Not playing anything".into());
    let client = reqwest::Client::new();
    let _ = client
        .put(format!(
            "https://discord.com/api/v10/channels/{}/voice-status",
            channel_id.get()
        ))
        .bearer_auth(format!("Bot {}", config.token))
        .json(&serde_json::json!({ "status": status }))
        .send()
        .await;
}

/// Try to start playing one song. On failure the caller skips to the next.
async fn try_play_song(
    ctx: &Context,
    guild_id: GuildId,
    song: &Song,
    voice_channel: ChannelId,
    text_channel: ChannelId,
    volume: u8,
    quality: Quality,
) -> Result<(), String> {
    // Join the voice channel if the bot is not connected yet.
    {
        let mgr = manager(ctx).await;
        if mgr.get(guild_id).is_none() {
            mgr.join(guild_id, voice_channel)
                .await
                .map_err(|_| "Failed to join your voice channel".to_string())?;
        }
    }

    let config = {
        let data = ctx.data.read().await;
        data.get::<ConfigArc>().expect("Config in TypeMap").clone()
    };
    let stream_url = if song.video_id.is_empty() {
        // Direct media URLs bypass YouTube resolution entirely.
        song.url.clone()
    } else {
        youtube::get_stream_url(&config, &song.video_id, quality)
            .await
            .map_err(|e| format!("Stream failed: {e}"))?
    };

    // Songs enqueued from a URL with a `t=` timestamp start at that offset.
    // Seeking is delegated to ffmpeg by placing `-ss` before the input, so
    // the stream does not need to be decoded from the beginning. The child
    // process writes a WAV stream that Songbird plays like any other input.
    let input = match song.start_time {
        Some(start) if start > 0 => {
            youtube::ffmpeg_seek_input(&config.ffmpeg_path, &stream_url, start)?
        }
        _ => Input::from(HttpRequest::new(reqwest::Client::new(), stream_url)),
    };

    let mgr = manager(ctx).await;
    let call = mgr
        .get(guild_id)
        .ok_or_else(|| "Voice connection lost".to_string())?;
    let track = {
        let mut call = call.lock().await;
        call.play_input(input)
    };
    let _ = track.set_volume(f32::from(volume) / 100.0);

    {
        let state = State::state_arc(ctx).await;
        let mut map = state.0.write().await;
        if let Some(st) = map.get_mut(&guild_id.get()) {
            st.started_at = Some(Instant::now());
            st.track = Some(track.clone());
        }
    }

    let _ = track.add_event(
        Event::Track(TrackEvent::End),
        TrackEndHandler {
            ctx: ctx.clone(),
            guild_id,
        },
    );
    let _ = track.add_event(
        Event::Track(TrackEvent::Error),
        TrackEndHandler {
            ctx: ctx.clone(),
            guild_id,
        },
    );

    update_voice_status(ctx, voice_channel, Some(&song.title)).await;
    send_info(ctx, text_channel, now_playing_embed(song, None)).await;
    Ok(())
}

/// Start playback of the queued song. Failed attempts are skipped in a loop
/// until a play succeeds or the queue is exhausted. No async recursion is
/// used, which keeps the future sized and `Send`.
pub async fn play_current(ctx: &Context, guild_id: GuildId) {
    // Short-circuit if a track is already being attempted.
    {
        let state = State::state_arc(ctx).await;
        let map = state.0.read().await;
        if let Some(st) = map.get(&guild_id.get()) {
            if st.task_active {
                return;
            }
        }
    }

    loop {
        let snapshot = {
            let state = State::state_arc(ctx).await;
            let mut map = state.0.write().await;
            let st = map.entry(guild_id.get()).or_default();
            if st.stop_requested {
                st.task_active = false;
                return;
            }
            if st.current.is_none() {
                st.current = st.queue.pop_front();
            }
            let Some(_) = st.current.clone() else {
                st.task_active = false;
                break;
            };
            st.task_active = true;
            st.last_activity = Instant::now();
            st.clone()
        };

        let Some(song) = snapshot.current.clone() else {
            break;
        };
        let Some(voice_channel) = snapshot.voice_channel_id else {
            break;
        };
        let Some(text_channel) = snapshot.text_channel_id else {
            break;
        };

        match try_play_song(
            ctx,
            guild_id,
            &song,
            ChannelId::new(voice_channel),
            ChannelId::new(text_channel),
            snapshot.volume,
            snapshot.quality,
        )
        .await
        {
            Ok(()) => return,
            Err(e) => {
                send_error(ctx, ChannelId::new(text_channel), e).await;
                // Skip the failed song and try the next queued one.
                let state = State::state_arc(ctx).await;
                let mut map = state.0.write().await;
                if let Some(st) = map.get_mut(&guild_id.get()) {
                    if let Some(failed) = st.current.take() {
                        st.history.insert(0, failed);
                        st.history.truncate(10);
                    }
                    st.current = st.queue.pop_front();
                    st.started_at = None;
                    st.task_active = false;
                    if st.current.is_none() {
                        break;
                    }
                } else {
                    break;
                }
            }
        }
    }
}

/// Move the current song to history and start the next one, if any.
pub async fn advance_and_play(ctx: &Context, guild_id: GuildId) {
    {
        let state = State::state_arc(ctx).await;
        let mut map = state.0.write().await;
        let st = map.entry(guild_id.get()).or_default();
        st.advance();
        st.task_active = false;
    }

    let should_play = {
        let state = State::state_arc(ctx).await;
        let map = state.0.read().await;
        map.get(&guild_id.get())
            .map(|st| st.current.is_some())
            .unwrap_or(false)
    };
    if should_play {
        play_current(ctx, guild_id).await;
    } else {
        maybe_autoplay_or_idle(ctx, guild_id).await;
    }
}

/// Triggered when a track finishes or errors, or when skipped via stop().
async fn on_track_end(ctx: &Context, guild_id: GuildId) {
    let state = State::state_arc(ctx).await;

    // If the stop command set the stop flag, leave and reset.
    let stop_requested = {
        let map = state.0.read().await;
        map.get(&guild_id.get())
            .map(|st| st.stop_requested)
            .unwrap_or(false)
    };
    if stop_requested {
        leave_voice(ctx, guild_id).await;
        return;
    }

    // A pending seek restarts the current song at the new position instead
    // of advancing to the next track.
    let seek_to = {
        let mut map = state.0.write().await;
        map.get_mut(&guild_id.get())
            .and_then(|st| st.seek_pending.take())
    };
    if let Some(target) = seek_to {
        {
            let mut map = state.0.write().await;
            if let Some(st) = map.get_mut(&guild_id.get()) {
                if let Some(song) = st.current.as_mut() {
                    song.start_time = Some(target);
                }
                st.started_at = None;
                st.task_active = false;
            }
        }
        play_current(ctx, guild_id).await;
        return;
    }

    // Loop mode: replay the same track.
    let loop_enabled = {
        let map = state.0.read().await;
        map.get(&guild_id.get())
            .map(|st| st.loop_enabled)
            .unwrap_or(false)
    };
    if loop_enabled {
        {
            let mut map = state.0.write().await;
            if let Some(st) = map.get_mut(&guild_id.get()) {
                st.started_at = None;
                st.task_active = false;
            }
        }
        play_current(ctx, guild_id).await;
        return;
    }

    advance_and_play(ctx, guild_id).await;
}

/// If autoplay is on, queue related songs. Otherwise schedule an idle leave.
async fn maybe_autoplay_or_idle(ctx: &Context, guild_id: GuildId) {
    let state = State::state_arc(ctx).await;
    let config = {
        let data = ctx.data.read().await;
        data.get::<ConfigArc>().expect("Config in TypeMap").clone()
    };

    let snapshot = {
        let map = state.0.read().await;
        map.get(&guild_id.get()).cloned().unwrap_or_default()
    };

    if snapshot.autoplay {
        if let Some(song) = snapshot.history.first() {
            let quality = Quality::parse(&song.quality);
            match youtube::get_related(
                &config,
                &song.title,
                3,
                "Autoplay",
                &song.requester_id,
                quality,
            )
            .await
            {
                Ok(songs) if !songs.is_empty() => {
                    {
                        let mut map = state.0.write().await;
                        let st = map.entry(guild_id.get()).or_default();
                        for s in songs {
                            st.enqueue(s);
                        }
                    }
                    play_current(ctx, guild_id).await;
                    return;
                }
                _ => {}
            }
        }
    }

    {
        let mut map = state.0.write().await;
        if let Some(st) = map.get_mut(&guild_id.get()) {
            st.task_active = false;
        }
    }

    // Playback has ended and nothing else is queued, so reflect the idle
    // state in the voice channel status before the inactivity timer runs.
    if let Some(vc) = snapshot.voice_channel_id {
        update_voice_status(ctx, ChannelId::new(vc), None).await;
    }

    if !snapshot.keep_join {
        let ctx = ctx.clone();
        let text_channel = snapshot.text_channel_id.map(ChannelId::new);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(300)).await;
            let leave = {
                let map = state.0.read().await;
                match map.get(&guild_id.get()) {
                    Some(st) => st.current.is_none() && st.queue.is_empty() && !st.keep_join,
                    None => true,
                }
            };
            if leave {
                if let Some(tc) = text_channel {
                    let _ = tc
                        .send_message(
                            &ctx.http,
                            CreateMessage::new()
                                .embed(info_embed(" Disconnected due to inactivity.")),
                        )
                        .await;
                }
                leave_voice(&ctx, guild_id).await;
            }
        });
    }
}

/// Leave the voice channel and reset per-guild runtime state.
pub async fn leave_voice(ctx: &Context, guild_id: GuildId) {
    // Clear the voice channel status before dropping the connection.
    {
        let state = State::state_arc(ctx).await;
        let map = state.0.read().await;
        if let Some(st) = map.get(&guild_id.get()) {
            if let Some(vc) = st.voice_channel_id {
                update_voice_status(ctx, ChannelId::new(vc), None).await;
            }
        }
    }
    let mgr = manager(ctx).await;
    let _ = mgr.remove(guild_id).await;
    {
        let state = State::state_arc(ctx).await;
        let mut map = state.0.write().await;
        if let Some(st) = map.get_mut(&guild_id.get()) {
            st.voice_channel_id = None;
            st.text_channel_id = None;
            st.track = None;
            st.started_at = None;
            st.task_active = false;
            st.stop_requested = false;
            st.pending_search.clear();
            st.queue_page = 1;
            st.current = None;
            st.seek_pending = None;
        }
    }
}

/// Skip to the next song. If a track is active, stop() triggers the end event.
pub async fn skip(ctx: &Context, guild_id: GuildId) {
    let state = State::state_arc(ctx).await;
    let track = {
        let map = state.0.read().await;
        map.get(&guild_id.get()).and_then(|st| st.track.clone())
    };
    match track {
        Some(t) => {
            let _ = t.stop();
        }
        None => advance_and_play(ctx, guild_id).await,
    }
}

/// Stop playback, clear the queue, and leave the voice channel.
pub async fn stop(ctx: &Context, guild_id: GuildId) {
    let state = State::state_arc(ctx).await;
    {
        let mut map = state.0.write().await;
        let st = map.entry(guild_id.get()).or_default();
        st.stop_requested = true;
        st.queue.clear();
        st.autoplay = false;
        st.seek_pending = None;
    }
    let track = {
        let map = state.0.read().await;
        map.get(&guild_id.get()).and_then(|st| st.track.clone())
    };
    match track {
        Some(t) => {
            let _ = t.stop();
        }
        None => leave_voice(ctx, guild_id).await,
    }
}

/// Pause the active track.
pub async fn pause(guild_track: Option<&songbird::tracks::TrackHandle>) -> Result<(), String> {
    match guild_track {
        Some(t) => t.pause().map_err(|e| e.to_string()),
        None => Err("Nothing is playing".into()),
    }
}

/// Resume the active track.
pub async fn resume(guild_track: Option<&songbird::tracks::TrackHandle>) -> Result<(), String> {
    match guild_track {
        Some(t) => t.play().map_err(|e| e.to_string()),
        None => Err("Nothing is playing".into()),
    }
}

/// Set volume on the active track, if any.
pub async fn set_volume(guild_track: Option<&songbird::tracks::TrackHandle>, volume: u8) {
    if let Some(t) = guild_track {
        let _ = t.set_volume(f32::from(volume) / 100.0);
    }
}

/// Track-end event handler that continues the queue.
struct TrackEndHandler {
    ctx: Context,
    guild_id: GuildId,
}

#[async_trait]
impl SongbirdEventHandler for TrackEndHandler {
    async fn act(&self, _ctx: &EventContext<'_>) -> Option<Event> {
        let ctx = self.ctx.clone();
        let guild_id = self.guild_id;
        tokio::spawn(async move {
            on_track_end(&ctx, guild_id).await;
        });
        None
    }
}
