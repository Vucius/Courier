use iced::Element;
use iced::widget::{container, row, text};
use iced::{Alignment, Background, Length};

use crate::app::Message;
use crate::components::icon::Icon;
use crate::components::notice::NoticeKind;
use crate::theme::Palette;

pub fn view<'a>(
    status: &'a str,
    network_online: bool,
    dark_mode: bool,
    palette: Palette,
) -> Element<'a, Message> {
    let kind = status_kind(status);
    let accent = match kind {
        NoticeKind::Info => palette.text_muted,
        NoticeKind::Warning => palette.warning,
        NoticeKind::Success => palette.success,
        NoticeKind::Error => palette.danger,
    };

    let (net_icon, net_label, net_color, net_msg) = if network_online {
        (
            Icon::Wifi,
            "Online",
            palette.success,
            Message::WorkOfflineRequested,
        )
    } else {
        (
            Icon::WifiOff,
            "Offline",
            palette.warning,
            Message::ReconnectRequested,
        )
    };

    let mut status_row = row![text(status).size(11).color(accent)]
        .spacing(10)
        .align_y(Alignment::Center);

    status_row = status_row
        .push(iced::widget::horizontal_space())
        .push(crate::components::action_bar::button_ghost_with_icon(
            net_label, net_icon, net_color, net_msg, palette, false,
        ))
        .push(crate::components::action_bar::icon_button(
            if dark_mode { Icon::Sun } else { Icon::Moon },
            palette.text_muted,
            if dark_mode {
                "Switch to Light Mode (⌘⇧L)"
            } else {
                "Switch to Dark Mode (⌘⇧L)"
            },
            Message::ToggleDarkMode,
            palette,
            false,
        ))
        .push(crate::components::action_bar::button_ghost(
            "Shortcuts (?)",
            Message::ToggleShortcutsHelp,
            palette,
        ));

    container(status_row)
        .width(Length::Fill)
        .height(Length::Fixed(32.0))
        .center_y(Length::Fixed(32.0))
        .padding([0, 12])
        .style(move |_| container::Style {
            background: Some(Background::Color(palette.sidebar_bg)),
            ..container::Style::default()
        })
        .into()
}

fn status_kind(status: &str) -> NoticeKind {
    let value = status.to_ascii_lowercase();

    if value.contains("fail") || value.contains("error") || value.contains("blocked") {
        NoticeKind::Error
    } else if value.contains("offline") || value.contains("paused") || value.contains("conflict") {
        NoticeKind::Warning
    } else if value.contains("sent")
        || value.contains("verified")
        || value.contains("saved")
        || value.contains("undone")
    {
        NoticeKind::Success
    } else {
        NoticeKind::Info
    }
}
