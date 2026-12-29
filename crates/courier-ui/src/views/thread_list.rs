use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use courier_proto::{AccountState, ThreadId, ThreadSummary};
use iced::font::Weight;
use iced::widget::{column, container, mouse_area, row, scrollable, text};
use iced::{Alignment, Background, Border, Color, Element, Font, Length};

use crate::app::Message;
use crate::components::icon::Icon;
use crate::theme::Palette;

pub struct ThreadListViewState<'a> {
    pub threads: Vec<&'a ThreadSummary>,
    pub accounts: &'a [AccountState],
    pub selected_thread: Option<&'a ThreadId>,
    pub title: &'a str,
    pub is_unified_inbox: bool,
    pub has_search_or_filters: bool,
    pub empty_role_missing: bool,
    pub palette: Palette,
}

pub fn view<'a>(state: ThreadListViewState<'a>) -> Element<'a, Message> {
    let palette = state.palette;
    let show_account_tag = state.is_unified_inbox && state.accounts.len() > 1;

    let mut list = column![
        crate::components::surface::header(
            state.title,
            text(summary_label(
                &state.threads,
                state.accounts,
                state.is_unified_inbox
            ))
            .size(12)
            .color(palette.text_muted),
            palette,
        ),
        crate::components::surface::divider(palette),
    ]
    .spacing(0)
    .height(Length::Fill);

    if state.threads.is_empty() {
        let (icon, title, detail, action) = if state.has_search_or_filters {
            (
                Icon::Search,
                "No matching messages",
                "Try a different search term or clear active filters.",
                Some(("Clear search", Message::ClearSearch)),
            )
        } else if state.empty_role_missing {
            (
                Icon::Folder,
                "Folder not synced yet",
                "Sync your account to load messages for this mailbox.",
                Some(("Sync now", Message::SyncNow)),
            )
        } else if state.accounts.is_empty() {
            (
                Icon::AccountAdd,
                "Welcome to Courier",
                "Add an IMAP, Gmail, Outlook, or JMAP account to get started.",
                Some(("Add account", Message::AddAccount)),
            )
        } else {
            (
                Icon::Inbox,
                "You're all caught up",
                "No messages in this mailbox right now.",
                Some(("Sync now", Message::SyncNow)),
            )
        };

        list = list.push(crate::components::empty_state::view(
            icon, title, detail, action, palette,
        ));
    } else {
        let mut scroll_col = column![].spacing(0);
        for thread in state.threads {
            let selected = state.selected_thread == Some(&thread.id);
            scroll_col = scroll_col.push(thread_row(
                thread,
                state.accounts,
                selected,
                show_account_tag,
                palette,
            ));
            scroll_col = scroll_col
                .push(container(crate::components::surface::divider(palette)).padding([0, 12]));
        }
        list = list.push(scrollable(scroll_col).height(Length::Fill));
    }

    list.into()
}

fn summary_label(
    threads: &[&ThreadSummary],
    accounts: &[AccountState],
    is_unified_inbox: bool,
) -> String {
    let message_label = if threads.len() == 1 {
        "message"
    } else {
        "messages"
    };

    if is_unified_inbox && accounts.len() > 1 {
        let mut account_count = 0usize;
        for account in accounts {
            if threads.iter().any(|thread| thread.account_id == account.id) {
                account_count += 1;
            }
        }
        if account_count > 1 {
            return format!(
                "{} {} · {} accounts",
                threads.len(),
                message_label,
                account_count
            );
        }
    }

    format!("{} {}", threads.len(), message_label)
}

fn thread_row<'a>(
    thread: &'a ThreadSummary,
    accounts: &'a [AccountState],
    selected: bool,
    show_account_tag: bool,
    palette: Palette,
) -> Element<'a, Message> {
    let semibold = Font {
        weight: Weight::Semibold,
        ..Font::DEFAULT
    };
    let sender_font = semibold;
    let subject_font = if thread.unread {
        semibold
    } else {
        Font::DEFAULT
    };
    let date_font = if thread.unread {
        semibold
    } else {
        Font::DEFAULT
    };
    let subject_color = if thread.unread {
        palette.text
    } else {
        palette.text_muted
    };
    let date_color = if thread.unread {
        palette.accent
    } else {
        palette.text_subtle
    };

    let sender_text = truncate_chars(&thread.sender, if show_account_tag { 18 } else { 26 });
    let subject_text = truncate_chars(
        if thread.subject.trim().is_empty() {
            "(No subject)"
        } else {
            &thread.subject
        },
        42,
    );
    let snippet_text = truncate_chars(
        &thread
            .snippet
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        92,
    );

    let mut top_row = row![
        text(sender_text)
            .size(13)
            .color(palette.text)
            .font(sender_font)
    ]
    .align_y(Alignment::Center)
    .spacing(6)
    .width(Length::Fill);

    if show_account_tag {
        let display_account = accounts
            .iter()
            .find(|account| account.id == thread.account_id)
            .map(|account| account.email.as_str())
            .unwrap_or(thread.account_id.0.as_str());
        top_row = top_row.push(
            text(format!("· {}", truncate_chars(display_account, 16)))
                .size(11)
                .color(palette.text_subtle),
        );
    }

    top_row = top_row.push(iced::widget::horizontal_space()).push(
        text(timestamp_label(thread.last_message_ts))
            .size(crate::theme::FONT_CAPTION)
            .color(date_color)
            .font(date_font),
    );

    let mut subject_row = row![
        text(subject_text)
            .size(13)
            .color(subject_color)
            .font(subject_font)
            .width(Length::Fill)
    ]
    .align_y(Alignment::Center)
    .spacing(5)
    .width(Length::Fill);

    if thread.is_starred {
        subject_row = subject_row.push(Icon::Star.view_styled(13.0, palette.warning));
    }
    if thread.has_attachment {
        subject_row = subject_row.push(Icon::Paperclip.view_styled(13.0, palette.text_subtle));
    }

    let content = column![
        top_row,
        subject_row,
        text(snippet_text)
            .size(12)
            .color(palette.text_subtle)
            .width(Length::Fill),
    ]
    .spacing(3)
    .width(Length::Fill);

    let leading = row![
        unread_dot(thread.unread, palette),
        crate::components::avatar::view(&thread.sender, selected, palette),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    let row_widget = crate::components::list::message_row(
        leading,
        content,
        selected,
        Message::SelectThread(thread.id.clone()),
        palette,
    );

    mouse_area(row_widget)
        .on_right_press(Message::OpenThreadContext(thread.id.clone()))
        .into()
}

fn unread_dot(unread: bool, palette: Palette) -> Element<'static, Message> {
    let color = if unread {
        palette.accent
    } else {
        Color::TRANSPARENT
    };

    container(text(""))
        .width(Length::Fixed(8.0))
        .height(Length::Fixed(8.0))
        .style(move |_| container::Style {
            background: Some(Background::Color(color)),
            border: Border {
                width: 0.0,
                radius: 4.0.into(),
                color: Color::TRANSPARENT,
            },
            ..container::Style::default()
        })
        .into()
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    let trimmed = value.trim();
    let mut chars = trimmed.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}…", collected.trim_end())
    } else {
        collected
    }
}

fn timestamp_label(timestamp: i64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(timestamp);
    format_timestamp_with_offset(timestamp, now, local_utc_offset_seconds())
}

pub fn format_timestamp_with_offset(timestamp: i64, now: i64, offset_seconds: i64) -> String {
    const SECS_PER_DAY: i64 = 86_400;
    let local_ts = timestamp.saturating_add(offset_seconds);
    let local_now = now.saturating_add(offset_seconds);
    let timestamp_day = local_ts.div_euclid(SECS_PER_DAY);
    let now_day = local_now.div_euclid(SECS_PER_DAY);

    if timestamp_day == now_day {
        return format!("{:02}:{:02}", hour(local_ts), minute(local_ts));
    }

    if now_day - timestamp_day == 1 {
        return "Yesterday".to_string();
    }

    if now_day > timestamp_day && now_day - timestamp_day < 7 {
        return weekday_label(timestamp_day).to_string();
    }

    let (_, month, day) = date_from_unix_days(timestamp_day);
    format!("{month:02}/{day:02}")
}

fn local_utc_offset_seconds() -> i64 {
    static OFFSET: OnceLock<i64> = OnceLock::new();
    *OFFSET.get_or_init(detect_local_utc_offset_seconds)
}

fn detect_local_utc_offset_seconds() -> i64 {
    #[cfg(unix)]
    {
        if let Ok(output) = std::process::Command::new("date").arg("+%z").output()
            && output.status.success()
        {
            let text = String::from_utf8_lossy(&output.stdout);
            if let Some(seconds) = parse_hhmm_offset(text.trim()) {
                return seconds;
            }
        }
    }
    0
}

#[cfg(any(unix, test))]
fn parse_hhmm_offset(raw: &str) -> Option<i64> {
    if raw.len() != 5 {
        return None;
    }
    let sign = match raw.as_bytes()[0] {
        b'+' => 1_i64,
        b'-' => -1_i64,
        _ => return None,
    };
    let hours: i64 = raw[1..3].parse().ok()?;
    let minutes: i64 = raw[3..5].parse().ok()?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(sign * (hours * 3_600 + minutes * 60))
}

fn hour(timestamp: i64) -> i64 {
    timestamp.rem_euclid(86_400) / 3_600
}

fn minute(timestamp: i64) -> i64 {
    timestamp.rem_euclid(3_600) / 60
}

fn weekday_label(day: i64) -> &'static str {
    const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    WEEKDAYS[day.rem_euclid(7) as usize]
}

fn date_from_unix_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_positive_and_negative_timezone_offsets() {
        assert_eq!(parse_hhmm_offset("+0800"), Some(8 * 3600));
        assert_eq!(parse_hhmm_offset("-0530"), Some(-(5 * 3600 + 1800)));
        assert_eq!(parse_hhmm_offset("+0000"), Some(0));
        assert_eq!(parse_hhmm_offset("invalid"), None);
    }

    #[test]
    fn formats_timestamps_in_local_timezone_not_utc() {
        // 2026-12-29 01:30:00 UTC -> 09:30 in +08:00
        let ts = 1_798_507_800;
        let now = ts + 600;
        assert_eq!(format_timestamp_with_offset(ts, now, 8 * 3600), "09:30");
        assert_eq!(format_timestamp_with_offset(ts, now, 0), "01:30");
    }

    #[test]
    fn formats_yesterday_label() {
        let now = 1_798_507_800;
        let yesterday = now - 86_400;
        assert_eq!(
            format_timestamp_with_offset(yesterday, now, 8 * 3600),
            "Yesterday"
        );
    }
}
