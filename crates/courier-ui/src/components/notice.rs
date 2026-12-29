use iced::widget::{container, row, text};
use iced::{Alignment, Background, Border, Element, Font, Length};

use crate::app::Message;
use crate::theme::Palette;

#[derive(Debug, Clone, Copy)]
pub enum NoticeKind {
    Info,
    Warning,
    Success,
    Error,
}

pub fn inline<'a>(
    kind: NoticeKind,
    message: impl Into<String>,
    palette: Palette,
) -> Element<'a, Message> {
    let message = message.into();
    let (accent, label, bg) = match kind {
        NoticeKind::Info => (palette.accent, "Info", palette.surface_alt),
        NoticeKind::Warning => (palette.warning, "Notice", palette.surface_alt),
        NoticeKind::Success => (palette.success, "Done", palette.surface_alt),
        NoticeKind::Error => (palette.danger, "Error", palette.danger_bg),
    };

    container(
        row![
            text(label)
                .size(11)
                .font(Font {
                    weight: iced::font::Weight::Semibold,
                    ..Font::DEFAULT
                })
                .color(accent),
            text(message).size(12).color(palette.text),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .padding([8, 12])
    .width(Length::Fill)
    .style(move |_| container::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            width: 1.0,
            radius: crate::theme::RADIUS_MD.into(),
            color: accent,
        },
        ..container::Style::default()
    })
    .into()
}
