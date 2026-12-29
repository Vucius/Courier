use iced::widget::{container, row, text};
use iced::{Alignment, Background, Border, Element, Length};

use crate::app::Message;
use crate::components::icon::Icon;
use crate::theme::Palette;

pub fn chip<'a>(
    name: impl Into<String>,
    detail: impl Into<String>,
    palette: Palette,
) -> Element<'a, Message> {
    container(
        row![
            Icon::Paperclip.view_styled(15.0, palette.text_muted),
            text(name.into()).size(13).color(palette.text),
            text(detail.into()).size(12).color(palette.text_muted),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .padding([6, 10])
    .width(Length::Shrink)
    .style(move |_| container::Style {
        background: Some(Background::Color(palette.surface_alt)),
        border: Border {
            width: 1.0,
            radius: crate::theme::RADIUS_MD.into(),
            color: palette.divider,
        },
        ..container::Style::default()
    })
    .into()
}

pub fn image_placeholder<'a>(label: &'a str, palette: Palette) -> Element<'a, Message> {
    container(
        row![
            Icon::Image.view_styled(15.0, palette.text_muted),
            text(label).size(12).color(palette.text_muted),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .padding([6, 10])
    .style(move |_| container::Style {
        background: Some(Background::Color(palette.surface_alt)),
        border: Border {
            width: 1.0,
            radius: crate::theme::RADIUS_MD.into(),
            color: palette.divider,
        },
        ..container::Style::default()
    })
    .into()
}
