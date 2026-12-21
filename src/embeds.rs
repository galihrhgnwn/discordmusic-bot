use serenity::all::{
    ButtonStyle, Color, CreateActionRow, CreateButton, CreateEmbed, CreateEmbedFooter,
    CreateMessage, CreateSelectMenu, CreateSelectMenuKind, CreateSelectMenuOption,
};

use crate::state::Song;
use crate::utils::{format_duration, progress_bar};

const EMBED_COLOR: u32 = 0xFF0000;

pub fn error_embed(msg: impl Into<String>) -> CreateEmbed {
    CreateEmbed::new()
        .description(msg)
        .color(Color::new(EMBED_COLOR))
        .footer(CreateEmbedFooter::new("smusic bot"))
}

pub fn info_embed(msg: impl Into<String>) -> CreateEmbed {
    CreateEmbed::new()
        .description(msg)
        .color(Color::new(EMBED_COLOR))
        .footer(CreateEmbedFooter::new("smusic bot"))
}

pub fn now_playing_embed(song: &Song, elapsed: Option<u64>) -> CreateEmbed {
    let total = song.duration;
    let total_str = if total > 0 {
        format_duration(total)
    } else {
        "??:??".into()
    };
    let mut embed = CreateEmbed::new()
        .title(" Now Playing")
        .description(format!("**[{}]({})**", song.title, song.url))
        .field(" Duration", &total_str, true)
        .field(" Requested by", song.requester.as_str(), true)
        .field(" Quality", song.quality.as_str(), true)
        .field(" Source", "rst-ytdlp", true)
        .color(Color::new(EMBED_COLOR))
        .footer(CreateEmbedFooter::new("smusic bot"));

    if !song.thumbnail.is_empty() {
        embed = embed.thumbnail(song.thumbnail.clone());
    }

    if let Some(elapsed) = elapsed {
        if total > 0 {
            let bar = progress_bar(elapsed, total, 12);
            embed = embed.field(
                " Progress",
                format!("{} {bar} {total_str}", format_duration(elapsed)),
                false,
            );
        }
    }

    embed
}

pub fn search_results_embed(query: &str, results: &[Song]) -> CreateEmbed {
    let desc = results
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let dur = if s.duration > 0 {
                format_duration(s.duration)
            } else {
                "?:??".into()
            };
            let author = if s.author.is_empty() {
                String::new()
            } else {
                format!("{}  ", s.author)
            };
            format!("**{}.** {}\n {author}{dur}", i + 1, s.title)
        })
        .collect::<Vec<_>>()
        .join("\n\n");

    CreateEmbed::new()
        .title(" Search Results")
        .description(if desc.is_empty() {
            "No results".to_string()
        } else {
            desc
        })
        .footer(CreateEmbedFooter::new(format!("Search: {query}")))
        .color(Color::new(EMBED_COLOR))
}

pub fn queue_embed(guild_name: &str, queue: &[Song], page: usize, pages: usize) -> CreateEmbed {
    let lines = queue
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let prefix = if i == 0 {
                " Now Playing:".to_string()
            } else {
                format!("{:?}.", i + 1)
            };
            format!(
                "**{prefix}** {}  `{}`  {}",
                s.title,
                format_duration(s.duration),
                s.requester
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    CreateEmbed::new()
        .title(format!("Queue for {guild_name}"))
        .description(if lines.is_empty() {
            "Queue is empty".to_string()
        } else {
            lines
        })
        .footer(CreateEmbedFooter::new(format!("Page {page}/{pages}")))
        .color(Color::new(EMBED_COLOR))
}

pub fn history_embed(history: &[Song]) -> CreateEmbed {
    let lines = history
        .iter()
        .enumerate()
        .map(|(i, s)| {
            format!(
                "**[{}]** {}  `{}`  {}",
                i + 1,
                s.title,
                format_duration(s.duration),
                s.requester
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    CreateEmbed::new()
        .title(" Playback History")
        .description(if lines.is_empty() {
            "No history yet".to_string()
        } else {
            lines
        })
        .footer(CreateEmbedFooter::new("smusic bot"))
        .color(Color::new(EMBED_COLOR))
}

pub fn help_embed() -> CreateEmbed {
    let desc = "**play** <title|url> - Play a song, playlist, or media URL\n\n
        **queue** view|clear|remove <index> - Manage the queue\n\n
        **pause / resume / skip / stop** - Playback controls\n\n
        **loop / shuffle / autoplay** - Queue modes\n\n
        **volume** <1-100> - Set volume\n\n
        **quality** <low|medium|high|lossless> - Set audio quality\n\n
        **now** - Show the current song\n\n
        **history** - Show playback history\n\n
        **download** - Download the current song\n\n
        **recommend** - Related songs for the current song\n\n
        **keepjoin / quitjoin** - Toggle persistent voice presence\n\n
        **help** - Show this list";
    CreateEmbed::new()
        .title(" smusic bot - Commands")
        .description(desc)
        .color(Color::new(EMBED_COLOR))
        .footer(CreateEmbedFooter::new("smusic bot"))
}

pub fn search_select_menu(results: &[Song]) -> CreateActionRow {
    let options = results
        .iter()
        .take(25)
        .enumerate()
        .map(|(i, s)| {
            let label = format!("{}: {}", i + 1, s.title);
            CreateSelectMenuOption::new(label.chars().take(100).collect::<String>(), i.to_string())
        })
        .collect::<Vec<_>>();

    let menu = CreateSelectMenu::new(
        "play_search_select",
        CreateSelectMenuKind::String { options },
    )
    .placeholder("Choose a song")
    .min_values(1)
    .max_values(1);

    CreateActionRow::SelectMenu(menu)
}

pub fn page_buttons(page: usize, pages: usize) -> CreateActionRow {
    let prev = CreateButton::new("prev_page")
        .label("Prev")
        .style(ButtonStyle::Primary)
        .disabled(page == 1);
    let next = CreateButton::new("next_page")
        .label("Next")
        .style(ButtonStyle::Primary)
        .disabled(page == pages);
    CreateActionRow::Buttons(vec![prev, next])
}

pub fn message_with_embed(embed: CreateEmbed) -> CreateMessage {
    CreateMessage::new().embed(embed)
}

pub fn message_with_embed_components(
    embed: CreateEmbed,
    components: Vec<CreateActionRow>,
) -> CreateMessage {
    CreateMessage::new().embed(embed).components(components)
}
