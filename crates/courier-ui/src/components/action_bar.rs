use iced::widget::{button, container, row, text, tooltip};
use iced::{Alignment, Background, Border, Color, Element, Length, Shadow};

use crate::app::Message;
use crate::components::icon::Icon;
use crate::theme::Palette;

pub fn button_primary<'a>(
    label: &'a str,
    message: Message,
    palette: Palette,
) -> Element<'a, Message> {
    button(text(label).size(13).color(palette.accent_text))
        .height(Length::Fixed(30.0))
        .padding([5, 12])
        .style(move |_, status| primary_style(palette, status))
        .on_press(message)
        .into()
}

pub fn button_primary_maybe<'a>(
    label: &'a str,
    message: Option<Message>,
    palette: Palette,
) -> Element<'a, Message> {
    let btn = button(text(label).size(13).color(if message.is_some() {
        palette.accent_text
    } else {
        palette.text_muted
    }))
    .height(Length::Fixed(30.0))
    .padding([5, 12])
    .style(move |_, status| primary_style(palette, status));

    if let Some(msg) = message {
        btn.on_press(msg).into()
    } else {
        btn.into()
    }
}

pub fn button_primary_with_icon<'a>(
    label: &'a str,
    icon: Icon,
    message: Message,
    palette: Palette,
) -> Element<'a, Message> {
    button(
        row![
            icon.view_styled(14.0, palette.accent_text),
            text(label).size(13).color(palette.accent_text)
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .height(Length::Fixed(30.0))
    .padding([5, 12])
    .style(move |_, status| primary_style(palette, status))
    .on_press(message)
    .into()
}

pub fn button_secondary<'a>(
    label: &'a str,
    message: Message,
    palette: Palette,
) -> Element<'a, Message> {
    button(text(label).size(13).color(palette.text))
        .height(Length::Fixed(30.0))
        .padding([5, 11])
        .style(move |_, status| secondary_style(palette, status))
        .on_press(message)
        .into()
}

pub fn button_secondary_with_icon<'a>(
    label: &'a str,
    icon: Icon,
    icon_color: Color,
    message: Message,
    palette: Palette,
) -> Element<'a, Message> {
    button(
        row![
            icon.view_styled(14.0, icon_color),
            text(label).size(13).color(palette.text)
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .height(Length::Fixed(30.0))
    .padding([5, 10])
    .style(move |_, status| secondary_style(palette, status))
    .on_press(message)
    .into()
}

pub fn button_ghost<'a>(
    label: &'a str,
    message: Message,
    palette: Palette,
) -> Element<'a, Message> {
    button(text(label).size(13).color(palette.text_muted))
        .height(Length::Fixed(28.0))
        .padding([4, 9])
        .style(move |_, status| ghost_style(palette, status, false))
        .on_press(message)
        .into()
}

pub fn button_ghost_accent<'a>(
    label: &'a str,
    message: Message,
    palette: Palette,
) -> Element<'a, Message> {
    button(text(label).size(13).color(palette.accent))
        .height(Length::Fixed(28.0))
        .padding([4, 9])
        .style(move |_, status| ghost_style(palette, status, false))
        .on_press(message)
        .into()
}

pub fn button_ghost_with_icon<'a>(
    label: &'a str,
    icon: Icon,
    icon_color: Color,
    message: Message,
    palette: Palette,
    active: bool,
) -> Element<'a, Message> {
    let text_color = if active { palette.accent } else { palette.text };
    button(
        row![
            icon.view_styled(15.0, icon_color),
            text(label).size(13).color(text_color)
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .height(Length::Fixed(28.0))
    .padding([4, 9])
    .style(move |_, status| ghost_style(palette, status, active))
    .on_press(message)
    .into()
}

pub fn icon_button<'a>(
    icon: Icon,
    icon_color: Color,
    tip: &'a str,
    message: Message,
    palette: Palette,
    active: bool,
) -> Element<'a, Message> {
    let btn = button(icon.view_styled(16.0, icon_color))
        .width(Length::Fixed(30.0))
        .height(Length::Fixed(28.0))
        .padding([6, 7])
        .style(move |_, status| ghost_style(palette, status, active))
        .on_press(message);

    tooltip(
        btn,
        container(text(tip).size(11).color(palette.text))
            .padding([4, 8])
            .style(move |_| container::Style {
                background: Some(Background::Color(palette.surface_alt)),
                border: Border {
                    width: 1.0,
                    radius: crate::theme::RADIUS_SM.into(),
                    color: palette.border,
                },
                shadow: Shadow {
                    color: Color {
                        a: if palette.dark { 0.45 } else { 0.14 },
                        ..Color::BLACK
                    },
                    offset: iced::Vector::new(0.0, 2.0),
                    blur_radius: 6.0,
                },
                text_color: Some(palette.text),
            }),
        tooltip::Position::Bottom,
    )
    .gap(4)
    .into()
}

pub fn button_danger_ghost<'a>(
    label: &'a str,
    message: Message,
    palette: Palette,
) -> Element<'a, Message> {
    button(text(label).size(13).color(palette.danger))
        .height(Length::Fixed(28.0))
        .padding([4, 9])
        .style(move |_, status| danger_ghost_style(palette, status))
        .on_press(message)
        .into()
}

pub fn button_danger_solid<'a>(
    label: &'a str,
    message: Message,
    palette: Palette,
) -> Element<'a, Message> {
    button(text(label).size(13).color(palette.accent_text))
        .height(Length::Fixed(30.0))
        .padding([5, 12])
        .style(move |_, status| danger_solid_style(palette, status))
        .on_press(message)
        .into()
}

pub fn filter_chip<'a>(
    label: &'a str,
    active: bool,
    message: Message,
    palette: Palette,
) -> Element<'a, Message> {
    let fg = if active {
        palette.accent
    } else {
        palette.text_muted
    };
    button(text(label).size(12).color(fg))
        .height(Length::Fixed(24.0))
        .padding([3, 9])
        .style(move |_, status| {
            let bg = match (active, status) {
                (true, _) => palette.row_selected,
                (false, button::Status::Hovered) => palette.surface_hover,
                (false, button::Status::Pressed) => palette.row_selected,
                (false, _) => palette.surface_alt,
            };
            let border_color = if active {
                palette.accent_muted
            } else {
                palette.divider
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: fg,
                border: Border {
                    width: 1.0,
                    radius: 12.0.into(),
                    color: border_color,
                },
                shadow: Shadow::default(),
            }
        })
        .on_press(message)
        .into()
}

fn primary_style(palette: Palette, status: button::Status) -> button::Style {
    let (bg, fg) = match status {
        button::Status::Hovered => (palette.accent_hover, palette.accent_text),
        button::Status::Pressed => (palette.accent_hover, palette.accent_text),
        button::Status::Disabled => (palette.surface_alt, palette.text_muted),
        button::Status::Active => (palette.accent_solid, palette.accent_text),
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: fg,
        border: Border {
            width: 0.0,
            radius: crate::theme::RADIUS_MD.into(),
            color: Color::TRANSPARENT,
        },
        shadow: Shadow::default(),
    }
}

fn secondary_style(palette: Palette, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered => palette.surface_hover,
        button::Status::Pressed => palette.row_selected,
        button::Status::Disabled => palette.surface_alt,
        button::Status::Active => palette.surface,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: palette.text,
        border: Border {
            width: 1.0,
            radius: crate::theme::RADIUS_MD.into(),
            color: palette.border,
        },
        shadow: Shadow::default(),
    }
}

fn ghost_style(palette: Palette, status: button::Status, active: bool) -> button::Style {
    let bg = match (active, status) {
        (true, _) => Some(Background::Color(palette.row_selected)),
        (false, button::Status::Hovered) => Some(Background::Color(palette.surface_hover)),
        (false, button::Status::Pressed) => Some(Background::Color(palette.row_selected)),
        _ => None,
    };
    button::Style {
        background: bg,
        text_color: if active { palette.accent } else { palette.text },
        border: Border {
            width: 0.0,
            radius: crate::theme::RADIUS_MD.into(),
            color: Color::TRANSPARENT,
        },
        shadow: Shadow::default(),
    }
}

fn danger_ghost_style(palette: Palette, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => {
            Some(Background::Color(palette.danger_bg))
        }
        _ => None,
    };
    button::Style {
        background: bg,
        text_color: palette.danger,
        border: Border {
            width: 0.0,
            radius: crate::theme::RADIUS_MD.into(),
            color: Color::TRANSPARENT,
        },
        shadow: Shadow::default(),
    }
}

fn danger_solid_style(palette: Palette, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => Color {
            r: (palette.danger_solid.r * 0.88).clamp(0.0, 1.0),
            g: (palette.danger_solid.g * 0.88).clamp(0.0, 1.0),
            b: (palette.danger_solid.b * 0.88).clamp(0.0, 1.0),
            a: 1.0,
        },
        _ => palette.danger_solid,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: palette.accent_text,
        border: Border {
            width: 0.0,
            radius: crate::theme::RADIUS_MD.into(),
            color: Color::TRANSPARENT,
        },
        shadow: Shadow::default(),
    }
}
