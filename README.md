# smusic-bot (Rust)

A Discord music bot written in Rust, ported from the original Node.js/Discord.js codebase. It plays YouTube audio in voice channels, manages per-server queues, and exposes the same slash and `!` prefix command surface as the older bot.

## Why Rust

The original bot depended on Discord.js, a hosted PytubeDL HTTP API, and `youtubei.js`. The Rust port replaces all of that with the [rst-ytdlp](https://github.com/galihrhgnwn/rst-ytdlp) library (InnerTube client, search, playlists, downloader) plus [serenity](https://github.com/serenity-rs/serenity) and [songbird](https://github.com/serenity-rs/songbird) for the Discord gateway and voice streaming. No binary dependencies beyond ffmpeg are required.

## Architecture

```mermaid
flowchart TD
    GW[Discord Gateway] -->|interaction_create| CI[commands::handle_interaction]
    GW -->|message_create| CM[commands::handle_message]
    CI --> D[commands::dispatch]
    CM --> D
    D --> CMD[play / queue / playback / volume / quality / download / recommend / keepjoin / help]
    CMD --> PL[player::play_current]
    PL --> YT[youtube module]
    YT --> RST[rst-ytdlp library]
    RST --> IT[InnerTube API]
    PL --> SB[Songbird voice connection]
    SB --> VC[Voice channel]
    PL --> END[TrackEndHandler]
    END --> PL
```

## Features

- Play songs, playlists, and media URLs through slash commands or `!` prefix.
- Direct media URLs (MP3, M4A, Opus, FLAC, and other streamable audio served
  over HTTP) are played as-is without YouTube resolution.
- Search results presented in a Discord select menu; the requester picks a track.
- Per-server queues with skip, pause, resume, loop, autoplay, shuffle, and volume controls.
- Volume, quality, and persistent-join preferences are saved per server and
  restored the next time the bot starts.
- Audio streaming directly from YouTube via rst-ytdlp's InnerTube client; quality levels map to bitrate bands.
- Playlist expansion with bounded concurrency; Spotify links resolve through oEmbed then search.
- `/download` extracts the current song to mp3 using rst-ytdlp's downloader plus ffmpeg.
- `/seek` jumps within the current song, accepting seconds or mm:ss.
- Automatic voice channel status updates showing the current song title.
- Idle disconnect after 5 minutes unless `/keepjoin` is enabled.
- Video URLs with a `t=` timestamp start playback from that point, using ffmpeg for seeking.

## Requirements

- Rust 1.75+ toolchain.
- FFmpeg available on `PATH` or via `FFMPEG_PATH`.
- A Discord application with a valid bot token.

## Installation

```bash
git clone https://github.com/galihrhgnwn/discordmusic-bot.git
cd discordmusic-bot
cp .env.example .env
```

Edit `.env` and set `DISCORD_TOKEN`. Keep the file private and never commit it.

## Running the Bot

```bash
cargo run --release
```

The bot connects to Discord, registers slash commands (globally, or for a single guild when `DISCORD_GUILD_ID` is set), and starts listening. When playback starts it sets the voice channel status to `Now playing: <song title>`; when playback stops or the queue empties, it changes the status to `Not playing anything`.

## Commands

Every command is available through both Discord slash commands and the `!` message prefix. For example, use `/play query:lofi` or `!play lofi`.

| Command | Description |
| --- | --- |
| `/play query:<title or URL>` | Play a song, playlist, Spotify link, or direct audio URL. Search results open a selection menu. |
| `/queue view` | View the queue (paginated when long). |
| `/queue clear` | Clear the queue. |
| `/queue remove index:<number>` | Remove an item from the queue. |
| `/pause` | Pause playback. |
| `/resume` | Resume playback. |
| `/skip` | Skip the current song. |
| `/stop` | Stop playback and clear the queue. |
| `/loop` | Toggle loop mode. |
| `/autoplay` | Toggle autoplay. |
| `/shuffle` | Shuffle the queue. |
| `/volume level:<1-100>` | Set the playback volume. |
| `/quality level:<low|medium|high|lossless>` | Set the preferred audio quality. |
| `/now` | Show the currently playing song with a progress bar. |
| `/history` | Show playback history. |
| `/download` | Download the current song as mp3. |
| `/seek position:<seconds|mm:ss>` | Jump to a position in the current song. |
| `/recommend` | Queue related songs based on the current song. |
| `/auth login [cookies]` | Save YouTube cookies exported from a browser logged into YouTube (Netscape format). Without the optional argument, paste the cookie block as the next message within 2 minutes. |
| `/auth logout` | Remove the saved YouTube cookies. |
| `/auth status` | Show whether YouTube cookies are configured. |
| `/keepjoin` | Keep the bot in the voice channel after the queue ends. |
| `/quitjoin` | Disable persistent voice channel mode. |
| `/help` | Show the command list. |

## Environment Variables

| Variable | Required | Description |
| --- | --- | --- |
| `DISCORD_TOKEN` | Yes | Bot token from the Discord Developer Portal. |
| `DISCORD_GUILD_ID` | No | Server ID for immediate command registration. Leave empty for global registration. |
| `AUTH_WEB_URL` | No | Kept for compatibility; not used yet. Default: `http://localhost:25557`. |
| `BOT_OWNER_ID` | No | Discord user ID of the bot owner. |
| `FFMPEG_PATH` | No | Path to the ffmpeg binary. Default: `ffmpeg`. |
| `DOWNLOAD_DIR` | No | Directory where `/download` saves mp3 files. Default: `./downloads`. |
| `CACHE_DIR` | No | Scratch directory for temporary files. Default: `./cache`. |
| `DATA_DIR` | No | Directory for runtime data. Default: `./data`. |

## Development

```bash
cargo fmt
cargo clippy -- -D warnings
cargo test
cargo build --release
```

Keep the working tree clean and never commit credentials or runtime caches. Unit tests cover URL parsing, queue operations, quality selection, and the search result parser; audio streaming requires a live Discord token and voice channel.

## Known Limitations

- YouTube cookie authentication (`/auth`) and music charts (`/chart`) from the original bot are not ported. They depend on authenticated InnerTube sessions; rst-ytdlp does not expose that flow yet.
- `/auth login` stores a Netscape cookie export under `DATA_DIR/auth/cookies.txt`; the InnerTube client loads it so age-gated or IP-flagged requests are authenticated.
- Personal YouTube Music playlists (`/playlist`) are not ported for the same reason.
- Timestamp seeking (`t=`) jumps within the media, but some live streams ignore seek requests and start from the live edge.

## License

MIT. See [LICENSE](LICENSE). Follow the applicable service terms and laws when using external media sources.
