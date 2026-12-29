use iced::widget::{column, row, text, text_editor, text_input};
use iced::{Alignment, Background, Border, Element, Length};

use crate::app::Message;
use crate::theme::Palette;

pub fn labeled_input<'a>(
    label: &'a str,
    placeholder: &'a str,
    value: &'a str,
    on_input: fn(String) -> Message,
    palette: Palette,
) -> Element<'a, Message> {
    row![
        text(label)
            .size(12)
            .color(palette.text_muted)
            .width(Length::Fixed(72.0)),
        text_input(placeholder, value)
            .on_input(on_input)
            .size(13)
            .padding([7, 9])
            .width(Length::Fill)
            .style(move |_, status| input_style(palette, status)),
    ]
    .spacing(10)
    .padding([6, 12])
    .align_y(Alignment::Center)
    .into()
}

pub fn labeled_password_input<'a>(
    label: &'a str,
    placeholder: &'a str,
    value: &'a str,
    on_input: fn(String) -> Message,
    palette: Palette,
) -> Element<'a, Message> {
    row![
        text(label)
            .size(12)
            .color(palette.text_muted)
            .width(Length::Fixed(72.0)),
        text_input(placeholder, value)
            .on_input(on_input)
            .secure(true)
            .size(13)
            .padding([7, 9])
            .width(Length::Fill)
            .style(move |_, status| input_style(palette, status)),
    ]
    .spacing(10)
    .padding([6, 12])
    .align_y(Alignment::Center)
    .into()
}

pub fn body_editor<'a>(
    content: &'a text_editor::Content,
    placeholder: &'a str,
    height: Length,
    palette: Palette,
) -> Element<'a, Message> {
    column![
        text_editor(content)
            .placeholder(placeholder)
            .on_action(Message::DraftBodyEdited)
            .height(height)
            .padding(10)
            .style(move |_, status| editor_style(palette, status)),
    ]
    .padding([8, 12])
    .width(Length::Fill)
    .height(height)
    .into()
}

pub fn input_style(palette: Palette, status: text_input::Status) -> text_input::Style {
    let border_color = match status {
        text_input::Status::Focused => palette.accent,
        text_input::Status::Hovered => palette.border,
        _ => palette.divider,
    };
    text_input::Style {
        background: Background::Color(palette.surface),
        border: Border {
            width: if matches!(status, text_input::Status::Focused) {
                1.5
            } else {
                1.0
            },
            radius: crate::theme::RADIUS_MD.into(),
            color: border_color,
        },
        icon: palette.text_muted,
        placeholder: palette.text_subtle,
        value: palette.text,
        selection: palette.row_selected,
    }
}

pub fn editor_style(palette: Palette, status: text_editor::Status) -> text_editor::Style {
    let border_color = match status {
        text_editor::Status::Focused => palette.accent,
        text_editor::Status::Hovered => palette.border,
        _ => palette.divider,
    };
    text_editor::Style {
        background: Background::Color(palette.surface),
        border: Border {
            width: if matches!(status, text_editor::Status::Focused) {
                1.5
            } else {
                1.0
            },
            radius: crate::theme::RADIUS_MD.into(),
            color: border_color,
        },
        icon: palette.text_muted,
        placeholder: palette.text_subtle,
        value: palette.text,
        selection: palette.row_selected,
    }
}
