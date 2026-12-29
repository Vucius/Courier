use iced::widget::{button, container, row, text_input};
use iced::{Alignment, Background, Border, Color, Element, Length, Shadow};

use crate::app::Message;
use crate::components::icon::Icon;
use crate::theme::Palette;

pub fn search_input_id() -> text_input::Id {
    text_input::Id::new("courier-search-input")
}

pub fn view<'a>(
    query: &'a str,
    filters_open: bool,
    has_active_filters: bool,
    palette: Palette,
) -> Element<'a, Message> {
    let mut bar = row![
        Icon::Search.view_styled(15.0, palette.text_subtle),
        text_input("Search mail (⌘F)", query)
            .id(search_input_id())
            .on_input(Message::SearchChanged)
            .size(13)
            .padding([5, 4])
            .width(Length::Fill)
            .style(move |_, status| search_input_style(palette, status)),
    ]
    .align_y(Alignment::Center)
    .spacing(6);

    if !query.is_empty() {
        bar = bar.push(crate::components::action_bar::icon_button(
            Icon::Close,
            palette.text_muted,
            "Clear search",
            Message::ClearSearch,
            palette,
            false,
        ));
    }

    let filter_color = if filters_open || has_active_filters {
        palette.accent
    } else {
        palette.text_muted
    };
    bar = bar.push(
        button(Icon::Filter.view_styled(15.0, filter_color))
            .width(Length::Fixed(26.0))
            .height(Length::Fixed(26.0))
            .padding([5, 5])
            .style(move |_, status| {
                let bg = match (filters_open || has_active_filters, status) {
                    (true, _) => Some(Background::Color(palette.row_selected)),
                    (false, button::Status::Hovered) => {
                        Some(Background::Color(palette.surface_hover))
                    }
                    _ => None,
                };
                button::Style {
                    background: bg,
                    text_color: filter_color,
                    border: Border {
                        width: 0.0,
                        radius: crate::theme::RADIUS_SM.into(),
                        color: Color::TRANSPARENT,
                    },
                    shadow: Shadow::default(),
                }
            })
            .on_press(Message::ToggleSearchFilters),
    );

    container(bar)
        .padding([3, 8])
        .style(move |_| container::Style {
            background: Some(Background::Color(palette.surface_alt)),
            border: Border {
                width: 1.0,
                radius: crate::theme::RADIUS_MD.into(),
                color: palette.divider,
            },
            ..container::Style::default()
        })
        .width(Length::Fill)
        .into()
}

fn search_input_style(palette: Palette, _status: text_input::Status) -> text_input::Style {
    text_input::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: Border {
            width: 0.0,
            radius: 0.0.into(),
            color: Color::TRANSPARENT,
        },
        icon: palette.text_muted,
        placeholder: palette.text_subtle,
        value: palette.text,
        selection: palette.row_selected,
    }
}
