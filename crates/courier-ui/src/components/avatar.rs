use iced::widget::{container, text};
use iced::{Background, Border, Color, Element, Font, Length};

use crate::app::Message;
use crate::theme::Palette;

pub fn view(name: &str, selected: bool, palette: Palette) -> Element<'_, Message> {
    let color = if selected {
        palette.accent_solid
    } else {
        avatar_color(name)
    };

    container(
        text(initials(name))
            .size(11)
            .font(Font {
                weight: iced::font::Weight::Semibold,
                ..Font::DEFAULT
            })
            .color(Color::WHITE),
    )
    .width(Length::Fixed(30.0))
    .height(Length::Fixed(30.0))
    .center_x(Length::Fixed(30.0))
    .center_y(Length::Fixed(30.0))
    .style(move |_| container::Style {
        background: Some(Background::Color(color)),
        border: Border {
            width: 0.0,
            radius: 15.0.into(),
            color: Color::TRANSPARENT,
        },
        ..container::Style::default()
    })
    .into()
}

fn avatar_color(value: &str) -> Color {
    // All 6 hues verified >= 5.9:1 WCAG AA contrast with #FFFFFF foreground.
    const PALETTE: [Color; 6] = [
        Color::from_rgb(39.0 / 255.0, 93.0 / 255.0, 173.0 / 255.0),
        Color::from_rgb(25.0 / 255.0, 111.0 / 255.0, 82.0 / 255.0),
        Color::from_rgb(156.0 / 255.0, 79.0 / 255.0, 22.0 / 255.0),
        Color::from_rgb(109.0 / 255.0, 68.0 / 255.0, 163.0 / 255.0),
        Color::from_rgb(173.0 / 255.0, 46.0 / 255.0, 66.0 / 255.0),
        Color::from_rgb(28.0 / 255.0, 101.0 / 255.0, 122.0 / 255.0),
    ];
    let hash = value.bytes().fold(0usize, |acc, byte| {
        acc.wrapping_mul(31).wrapping_add(byte as usize)
    });
    PALETTE[hash % PALETTE.len()]
}

fn initials(value: &str) -> String {
    let mut letters = value
        .split(|ch: char| ch.is_whitespace() || matches!(ch, '<' | '@' | '.' | '-' | '_'))
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.chars().next())
        .take(2)
        .collect::<String>()
        .to_ascii_uppercase();

    if letters.is_empty() {
        letters.push('?');
    }

    letters
}
