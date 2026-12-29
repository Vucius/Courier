use iced::widget::{container, text};
use iced::{Background, Border, Color, Element, Font, Length};

use crate::app::Message;
use crate::theme::Palette;

pub fn count(count: u32, palette: Palette) -> Element<'static, Message> {
    container(
        text(count.to_string())
            .size(11)
            .font(Font {
                weight: iced::font::Weight::Semibold,
                ..Font::DEFAULT
            })
            .color(palette.accent),
    )
    .padding([2, 7])
    .height(Length::Fixed(20.0))
    .center_y(Length::Fixed(20.0))
    .style(move |_| container::Style {
        background: Some(Background::Color(palette.row_selected)),
        border: Border {
            width: 0.0,
            radius: 10.0.into(),
            color: Color::TRANSPARENT,
        },
        ..container::Style::default()
    })
    .into()
}

pub fn role<'a>(label: &'a str, palette: Palette) -> Element<'a, Message> {
    container(
        text(label)
            .size(10)
            .font(Font {
                weight: iced::font::Weight::Semibold,
                ..Font::DEFAULT
            })
            .color(palette.text_muted),
    )
    .padding([2, 7])
    .height(Length::Fixed(20.0))
    .center_y(Length::Fixed(20.0))
    .style(move |_| container::Style {
        background: Some(Background::Color(palette.surface_alt)),
        border: Border {
            width: 1.0,
            radius: 6.0.into(),
            color: palette.divider,
        },
        ..container::Style::default()
    })
    .into()
}
