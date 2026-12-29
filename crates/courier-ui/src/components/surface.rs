use iced::widget::{Container, container, horizontal_rule, row, text, vertical_rule};
use iced::{Alignment, Background, Border, Color, Element, Length, Shadow, Vector};

use crate::app::Message;
use crate::theme::Palette;

pub fn app_shell<'a>(
    content: impl Into<Element<'a, Message>>,
    palette: Palette,
) -> Container<'a, Message> {
    container(content)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(palette.surface)),
            text_color: Some(palette.text),
            ..container::Style::default()
        })
}

pub fn sidebar_pane<'a>(
    content: impl Into<Element<'a, Message>>,
    palette: Palette,
) -> Container<'a, Message> {
    container(content)
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(palette.sidebar_bg)),
            text_color: Some(palette.text),
            ..container::Style::default()
        })
}

pub fn content_pane<'a>(
    content: impl Into<Element<'a, Message>>,
    palette: Palette,
) -> Container<'a, Message> {
    container(content)
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(palette.surface)),
            text_color: Some(palette.text),
            ..container::Style::default()
        })
}

pub fn unified_toolbar<'a>(
    content: impl Into<Element<'a, Message>>,
    palette: Palette,
) -> Container<'a, Message> {
    container(content)
        .width(Length::Fill)
        .height(Length::Fixed(crate::theme::TOOLBAR_HEIGHT))
        .padding([0, 12])
        .center_y(Length::Fixed(crate::theme::TOOLBAR_HEIGHT))
        .style(move |_| container::Style {
            background: Some(Background::Color(palette.sidebar_bg)),
            text_color: Some(palette.text),
            ..container::Style::default()
        })
}

pub fn modal_card<'a>(
    content: impl Into<Element<'a, Message>>,
    palette: Palette,
) -> Container<'a, Message> {
    container(content).style(move |_| container::Style {
        background: Some(Background::Color(palette.surface)),
        border: Border {
            width: 1.0,
            radius: crate::theme::RADIUS_LG.into(),
            color: palette.border,
        },
        shadow: Shadow {
            color: Color {
                a: if palette.dark { 0.45 } else { 0.14 },
                ..Color::BLACK
            },
            offset: Vector::new(0.0, 10.0),
            blur_radius: 28.0,
        },
        text_color: Some(palette.text),
    })
}

pub fn header<'a>(
    title: &'a str,
    trailing: impl Into<Element<'a, Message>>,
    palette: Palette,
) -> Element<'a, Message> {
    row![
        text(title)
            .size(crate::theme::FONT_TITLE)
            .font(iced::Font {
                weight: iced::font::Weight::Semibold,
                ..iced::Font::DEFAULT
            })
            .color(palette.text),
        iced::widget::horizontal_space(),
        trailing.into()
    ]
    .align_y(Alignment::Center)
    .spacing(crate::theme::SPACE_SM)
    .padding([10, 14])
    .into()
}

pub fn divider<'a>(palette: Palette) -> Element<'a, Message> {
    horizontal_rule(1)
        .style(move |_| iced::widget::rule::Style {
            color: palette.divider,
            width: 1,
            radius: 0.0.into(),
            fill_mode: iced::widget::rule::FillMode::Full,
        })
        .into()
}

pub fn vertical_divider<'a>(palette: Palette) -> Element<'a, Message> {
    vertical_rule(1)
        .style(move |_| iced::widget::rule::Style {
            color: palette.divider,
            width: 1,
            radius: 0.0.into(),
            fill_mode: iced::widget::rule::FillMode::Full,
        })
        .into()
}
