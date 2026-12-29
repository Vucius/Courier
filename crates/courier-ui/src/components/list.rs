use iced::widget::{button, column, container, row, text};
use iced::{Alignment, Background, Border, Color, Element, Font, Length, Shadow};

use crate::app::Message;
use crate::theme::Palette;

pub fn section_label<'a>(label: &'a str, palette: Palette) -> Element<'a, Message> {
    container(
        text(label)
            .size(crate::theme::FONT_CAPTION)
            .font(Font {
                weight: iced::font::Weight::Semibold,
                ..Font::DEFAULT
            })
            .color(palette.text_subtle),
    )
    .padding([6, 8])
    .width(Length::Fill)
    .into()
}

pub fn outline_row<'a>(
    leading: impl Into<Element<'a, Message>>,
    label: &'a str,
    trailing: Option<Element<'a, Message>>,
    selected: bool,
    on_press: Message,
    palette: Palette,
) -> Element<'a, Message> {
    let label_font = if selected {
        Font {
            weight: iced::font::Weight::Semibold,
            ..Font::DEFAULT
        }
    } else {
        Font::DEFAULT
    };

    let mut content = row![
        leading.into(),
        text(label)
            .size(13)
            .font(label_font)
            .color(if selected {
                palette.accent
            } else {
                palette.text
            })
            .width(Length::Fill)
    ]
    .align_y(Alignment::Center)
    .spacing(crate::theme::SPACE_SM)
    .padding([0, 8])
    .width(Length::Fill);

    if let Some(trailing) = trailing {
        content = content.push(trailing);
    }

    button(
        container(content)
            .width(Length::Fill)
            .height(Length::Fixed(30.0))
            .center_y(Length::Fixed(30.0)),
    )
    .style(move |_, status| sidebar_row_style(selected, status, palette))
    .padding(0)
    .width(Length::Fill)
    .on_press(on_press)
    .into()
}

pub fn message_row<'a>(
    leading: impl Into<Element<'a, Message>>,
    content: impl Into<Element<'a, Message>>,
    selected: bool,
    on_press: Message,
    palette: Palette,
) -> Element<'a, Message> {
    let inner = row![leading.into(), content.into()]
        .align_y(Alignment::Start)
        .spacing(10)
        .padding([10, 12])
        .width(Length::Fill);

    button(inner)
        .style(move |_, status| list_row_style(selected, status, palette))
        .padding(0)
        .width(Length::Fill)
        .on_press(on_press)
        .into()
}

pub fn metadata_rows<'a>(rows: Vec<(&'a str, String)>, palette: Palette) -> Element<'a, Message> {
    let mut content = column![].spacing(4);

    for (label, value) in rows {
        content = content.push(
            row![
                text(label)
                    .size(12)
                    .color(palette.text_subtle)
                    .width(Length::Fixed(56.0)),
                text(value).size(13).color(palette.text),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    }

    content.into()
}

fn sidebar_row_style(selected: bool, status: button::Status, palette: Palette) -> button::Style {
    let background = match (selected, status) {
        (true, _) => Some(Background::Color(palette.row_selected)),
        (false, button::Status::Hovered) => Some(Background::Color(palette.surface_hover)),
        (false, button::Status::Pressed) => Some(Background::Color(palette.row_selected)),
        (false, _) => None,
    };

    button::Style {
        background,
        text_color: if selected {
            palette.accent
        } else {
            palette.text
        },
        border: Border {
            width: 0.0,
            radius: crate::theme::RADIUS_MD.into(),
            color: Color::TRANSPARENT,
        },
        shadow: Shadow::default(),
    }
}

fn list_row_style(selected: bool, status: button::Status, palette: Palette) -> button::Style {
    let background = match (selected, status) {
        (true, _) => palette.row_selected,
        (false, button::Status::Hovered) => palette.surface_hover,
        (false, button::Status::Pressed) => palette.row_selected,
        (false, _) => palette.surface,
    };

    button::Style {
        background: Some(Background::Color(background)),
        text_color: palette.text,
        border: Border {
            width: 0.0,
            radius: 0.0.into(),
            color: Color::TRANSPARENT,
        },
        shadow: Shadow::default(),
    }
}
