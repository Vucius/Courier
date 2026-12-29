use iced::widget::{column, container, text};
use iced::{Alignment, Background, Border, Element, Font, Length};

use crate::app::Message;
use crate::components::icon::Icon;
use crate::theme::Palette;

pub fn view<'a>(
    icon: Icon,
    title: &'a str,
    detail: &'a str,
    action: Option<(&'a str, Message)>,
    palette: Palette,
) -> Element<'a, Message> {
    let mut stack = column![
        container(icon.view_styled(24.0, palette.accent))
            .width(Length::Fixed(48.0))
            .height(Length::Fixed(48.0))
            .center_x(Length::Fixed(48.0))
            .center_y(Length::Fixed(48.0))
            .style(move |_| container::Style {
                background: Some(Background::Color(palette.row_selected)),
                border: Border {
                    width: 0.0,
                    radius: 24.0.into(),
                    color: iced::Color::TRANSPARENT,
                },
                ..container::Style::default()
            }),
        text(title)
            .size(15)
            .font(Font {
                weight: iced::font::Weight::Semibold,
                ..Font::DEFAULT
            })
            .color(palette.text),
        text(detail).size(13).color(palette.text_muted),
    ]
    .align_x(Alignment::Center)
    .spacing(crate::theme::SPACE_SM);

    if let Some((label, message)) = action {
        stack = stack.push(
            container(crate::components::action_bar::button_primary(
                label, message, palette,
            ))
            .padding([6, 0]),
        );
    }

    container(stack).padding(24).center(Length::Fill).into()
}
