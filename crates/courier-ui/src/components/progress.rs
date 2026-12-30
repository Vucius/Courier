use iced::widget::{container, progress_bar, row, text};
use iced::{Alignment, Background, Border, Color, Element, Font, Length};

use crate::app::Message;
use crate::components::icon::Icon;
use crate::theme::Palette;

/// Styled slim rounded progress bar for download transfers and countdowns.
pub fn thin_bar<'a>(
    progress: f32,
    fill: Color,
    track: Color,
    width: Length,
    height: f32,
) -> Element<'a, Message> {
    let clamped = progress.clamp(0.0, 1.0);
    let radius = (height / 2.0).max(2.0);
    progress_bar(0.0..=1.0, clamped)
        .width(width)
        .height(Length::Fixed(height))
        .style(move |_| progress_bar::Style {
            background: Background::Color(track),
            bar: Background::Color(fill),
            border: Border {
                width: 0.0,
                radius: radius.into(),
                color: Color::TRANSPARENT,
            },
        })
        .into()
}

/// Smooth shrinking countdown strip used underneath undoable action banners.
pub fn countdown_bar<'a>(
    remaining_fraction: f32,
    accent: Color,
    palette: Palette,
) -> Element<'a, Message> {
    thin_bar(
        remaining_fraction,
        accent,
        palette.divider,
        Length::Fill,
        3.0,
    )
}

/// Transient micro-feedback pill shown briefly after an outbound send completes.
pub fn send_confirmation_pill<'a>(
    label: impl Into<String>,
    palette: Palette,
) -> Element<'a, Message> {
    let label = label.into();
    container(
        row![
            Icon::CheckCircle.view_styled(14.0, palette.success),
            text(label)
                .size(12)
                .font(Font {
                    weight: iced::font::Weight::Medium,
                    ..Font::DEFAULT
                })
                .color(palette.text),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .padding([4, 10])
    .style(move |_| container::Style {
        background: Some(Background::Color(palette.surface_alt)),
        border: Border {
            width: 1.0,
            radius: crate::theme::RADIUS_MD.into(),
            color: palette.success,
        },
        ..container::Style::default()
    })
    .into()
}
