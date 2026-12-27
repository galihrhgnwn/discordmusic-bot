use serenity::all::{
    ButtonStyle, Color, CreateActionRow, CreateButton, CreateEmbed, CreateEmbedFooter,
    CreateSelectMenu, CreateSelectMenuKind, CreateSelectMenuOption,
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

pub fn queue_listing(current: Option<&Song>, queue: &[Song]) -> String {
    let mut lines = Vec::new();
    if let Some(song) = current {
        lines.push(format!(
            "**► Now Playing:** {}  `{}`  {}",
            song.title,
            format_duration(song.duration),
            song.requester
        ));
    }
    for (i, s) in queue.iter().enumerate() {
        lines.push(format!(
            "**{}.** {}  `{}`  {}",
            i + 1,
            s.title,
            format_duration(s.duration),
            s.requester
        ));
    }
    if lines.is_empty() {
        "Queue is empty".to_string()
    } else {
        lines.join("\n")
    }
}

pub fn queue_embed(
    guild_name: &str,
    current: Option<&Song>,
    queue: &[Song],
    page: usize,
    pages: usize,
) -> CreateEmbed {
    CreateEmbed::new()
        .title(format!("Queue for {guild_name}"))
        .description(queue_listing(current, queue))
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
        **seek** <seconds|mm:ss> - Seek within the current song\n\n
        **recommend** - Related songs for the current song\n\n
        **keepjoin / quitjoin** - Toggle persistent voice presence\n\n
        **auth** login|logout|status - Manage YouTube cookies\n\n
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

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: u32) -> Song {
        Song {
            video_id: format!("vid{id}"),
            title: format!("Title {id}"),
            url: format!("https://www.youtube.com/watch?v=vid{id}"),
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
    fn queue_embed_lists_current_before_queued_items() {
        let current = song(0);
        let queue = vec![song(1), song(2)];
        let desc = queue_listing(Some(&current), &queue);
        let now = desc.find("Now Playing").expect("current song shown");
        let first = desc
            .find("**1.** Title 1")
            .expect("first queued item numbered");
        assert!(now < first, "current song must appear before queued items");
        assert!(desc.contains("Title 0"));
        assert!(desc.contains("**2.** Title 2"));
    }

    #[test]
    fn queue_embed_without_current_numbers_from_one() {
        let queue = vec![song(1), song(2)];
        let desc = queue_listing(None, &queue);
        assert!(!desc.contains("Now Playing"));
        assert!(desc.contains("**1.** Title 1"));
        assert!(desc.contains("**2.** Title 2"));
    }

    #[test]
    fn queue_embed_empty_state_reports_empty() {
        let desc = queue_listing(None, &[]);
        assert_eq!(desc, "Queue is empty");
    }
}
