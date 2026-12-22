mod commands;
mod config;
mod embeds;
mod player;
mod state;
mod utils;
mod youtube;

use std::sync::Arc;

use serenity::all::{GuildId, Interaction, Message, Ready};
use serenity::async_trait;
use serenity::prelude::*;
use songbird::serenity::SerenityInit;
use tracing::info;

use crate::commands as cmd;
use crate::config::{Config, ConfigArc};
use crate::state::State;

struct Handler;

#[async_trait]
impl EventHandler for Handler {
    async fn ready(&self, ctx: Context, ready: Ready) {
        info!("Logged in as {}", ready.user.name);

        let commands = cmd::slash_commands();
        let guild_id = {
            let data = ctx.data.read().await;
            data.get::<ConfigArc>().expect("Config in TypeMap").guild_id
        };
        let result = match guild_id {
            Some(gid) => {
                ctx.http
                    .create_guild_commands(GuildId::new(gid), &commands)
                    .await
            }
            None => ctx.http.create_global_commands(&commands).await,
        };
        match result {
            Ok(cmds) => info!("Registered {} slash commands", cmds.len()),
            Err(e) => info!("Failed to register slash commands: {e}"),
        }
    }

    async fn interaction_create(&self, ctx: Context, interaction: Interaction) {
        match interaction {
            Interaction::Command(command) => cmd::handle_interaction(&ctx, command).await,
            Interaction::Component(component) => cmd::handle_component(&ctx, component).await,
            _ => {}
        }
    }

    async fn message(&self, ctx: Context, new_message: Message) {
        if new_message.author.bot {
            return;
        }
        if let Some(content) = new_message.content.strip_prefix('!') {
            cmd::handle_message(&ctx, &new_message, content).await;
        }
    }
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,songbird=warn".into()),
        )
        .init();

    let _ = dotenvy::dotenv();

    let config = Arc::new(Config::from_env());
    if config.token.is_empty() {
        eprintln!("DISCORD_TOKEN is not set. Copy .env.example to .env and fill it in.");
        std::process::exit(1);
    }

    for dir in [&config.cache_dir, &config.data_dir, &config.download_dir] {
        let _ = std::fs::create_dir_all(dir);
    }

    // Let rst-ytdlp's ffmpeg helpers find the binary from the config.
    if !config.ffmpeg_path.is_empty() {
        std::env::set_var("FFMPEG_PATH", &config.ffmpeg_path);
    }

    let intents = GatewayIntents::non_privileged()
        | GatewayIntents::MESSAGE_CONTENT
        | GatewayIntents::GUILD_VOICE_STATES;

    let mut client = Client::builder(&config.token, intents)
        .event_handler(Handler)
        .register_songbird()
        .await
        .expect("Failed to create client");

    {
        let mut data = client.data.write().await;
        data.insert::<ConfigArc>(config);
        data.insert::<State>(Arc::new(State::new()));
    }

    let shard_manager = client.shard_manager.clone();
    tokio::select! {
        _ = wait_for_shutdown() => {
            info!("received shutdown signal, disconnecting from Discord");
            shard_manager.shutdown_all().await;
        }
        result = client.start() => {
            if let Err(why) = result {
                eprintln!("Client error: {why:?}");
            }
        }
    }
}

/// Resolve when the process should stop: SIGINT or SIGTERM on Unix,
/// Ctrl-C elsewhere. Used to shut the gateway down cleanly.
async fn wait_for_shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigint = signal(SignalKind::interrupt()).expect("install SIGINT handler");
        let mut sigterm = signal(SignalKind::terminate()).expect("install SIGTERM handler");
        tokio::select! {
            _ = sigint.recv() => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
