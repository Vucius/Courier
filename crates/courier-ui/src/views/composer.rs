use courier_proto::{DraftAttachment, SendQueueItem};
use iced::widget::{column, container, row, text, text_editor};
use iced::{Alignment, Background, Border, Element, Length};

use crate::app::Message;
use crate::components::icon::Icon;
use crate::theme::Palette;

pub struct ComposerViewState<'a> {
    pub from_display: &'a str,
    pub can_cycle_from: bool,
    pub to: &'a str,
    pub cc: &'a str,
    pub bcc: &'a str,
    pub show_cc_bcc: bool,
    pub subject: &'a str,
    pub body_content: &'a text_editor::Content,
    pub attachments: &'a [DraftAttachment],
    pub send_queue: &'a [SendQueueItem],
    pub network_online: bool,
    pub palette: Palette,
}

pub fn view<'a>(state: ComposerViewState<'a>) -> Element<'a, Message> {
    let palette = state.palette;
    let send_label = if state.network_online {
        "Send (⌘↩)"
    } else {
        "Save to Outbox"
    };
    let can_send = !state.to.trim().is_empty();

    let mut from_row = row![
        text("From")
            .size(12)
            .color(palette.text_muted)
            .width(Length::Fixed(72.0)),
        text(state.from_display)
            .size(13)
            .color(palette.text)
            .width(Length::Fill),
    ]
    .spacing(10)
    .padding([6, 12])
    .align_y(Alignment::Center);

    if state.can_cycle_from {
        from_row = from_row.push(crate::components::action_bar::button_ghost_accent(
            "Switch",
            Message::CycleDraftAccount,
            palette,
        ));
    }

    from_row = from_row.push(crate::components::action_bar::button_ghost(
        if state.show_cc_bcc {
            "Hide Cc/Bcc"
        } else {
            "+ Cc/Bcc"
        },
        Message::ToggleComposeCcBcc,
        palette,
    ));

    let mut content = column![
        crate::components::surface::header(
            "New Message",
            row![
                crate::components::action_bar::button_ghost_with_icon(
                    "Attach",
                    Icon::Paperclip,
                    palette.text,
                    Message::PickDraftAttachments,
                    palette,
                    false,
                ),
                crate::components::action_bar::button_ghost_with_icon(
                    "Close",
                    Icon::Close,
                    palette.text_muted,
                    Message::CloseCompose,
                    palette,
                    false,
                ),
                crate::components::action_bar::button_primary_maybe(
                    send_label,
                    can_send.then_some(Message::SendDraft),
                    palette,
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            palette,
        ),
        crate::components::surface::divider(palette),
        from_row,
        crate::components::form::labeled_input(
            "To",
            "recipient@example.com (comma-separated)",
            state.to,
            Message::DraftToChanged,
            palette,
        ),
    ]
    .spacing(0)
    .height(Length::Fill);

    if state.show_cc_bcc {
        content = content
            .push(crate::components::form::labeled_input(
                "Cc",
                "cc@example.com",
                state.cc,
                Message::DraftCcChanged,
                palette,
            ))
            .push(crate::components::form::labeled_input(
                "Bcc",
                "bcc@example.com",
                state.bcc,
                Message::DraftBccChanged,
                palette,
            ));
    }

    content = content.push(crate::components::form::labeled_input(
        "Subject",
        "Subject",
        state.subject,
        Message::DraftSubjectChanged,
        palette,
    ));

    if !state.attachments.is_empty() {
        content = content
            .push(crate::components::surface::divider(palette))
            .push(attachments_strip(state.attachments, palette));
    }

    content = content
        .push(crate::components::surface::divider(palette))
        .push(crate::components::form::body_editor(
            state.body_content,
            "Write your message…",
            Length::Fill,
            palette,
        ));

    if !state.send_queue.is_empty() {
        content = content
            .push(crate::components::surface::divider(palette))
            .push(send_queue_view(state.send_queue, palette));
    }

    container(content)
        .height(Length::Fill)
        .width(Length::Fill)
        .into()
}

fn attachments_strip<'a>(
    attachments: &'a [DraftAttachment],
    palette: Palette,
) -> Element<'a, Message> {
    let mut list = column![].spacing(4);
    for (index, item) in attachments.iter().enumerate() {
        let chip = container(
            row![
                Icon::Paperclip.view_styled(13.0, palette.text_muted),
                text(&item.filename)
                    .size(12)
                    .color(palette.text)
                    .width(Length::Fill),
                text(format_attachment_size(item.size))
                    .size(11)
                    .color(palette.text_subtle),
                crate::components::action_bar::icon_button(
                    Icon::Close,
                    palette.text_muted,
                    "Remove attachment",
                    Message::RemoveDraftAttachment(index),
                    palette,
                    false,
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([4, 10])
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(palette.surface_alt)),
            border: Border {
                color: palette.border,
                width: 1.0,
                radius: crate::theme::RADIUS_SM.into(),
            },
            ..container::Style::default()
        });
        list = list.push(chip);
    }

    container(
        row![
            text("Attachments")
                .size(12)
                .color(palette.text_muted)
                .width(Length::Fixed(72.0)),
            list.width(Length::Fill),
        ]
        .spacing(10)
        .align_y(Alignment::Start),
    )
    .padding([6, 12])
    .width(Length::Fill)
    .into()
}

fn format_attachment_size(size: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    if size >= MB {
        format!("{:.1} MB", size as f64 / MB as f64)
    } else if size >= KB {
        format!("{:.1} KB", size as f64 / KB as f64)
    } else {
        format!("{size} B")
    }
}

fn send_queue_view<'a>(queue: &'a [SendQueueItem], palette: Palette) -> Element<'a, Message> {
    let mut content = column![crate::components::list::section_label("OUTBOX", palette)]
        .spacing(6)
        .padding([8, 12]);

    for item in queue {
        content = content.push(send_queue_row(item, palette));
    }

    content.into()
}

fn send_queue_row<'a>(item: &'a SendQueueItem, palette: Palette) -> Element<'a, Message> {
    let subject = if item.subject.trim().is_empty() {
        "(No subject)"
    } else {
        item.subject.as_str()
    };
    let detail = format!(
        "{} · {} · attempt {}{}",
        item.status,
        send_timing_label(item),
        item.retry_count,
        item.last_error
            .as_ref()
            .map(|error| format!(" · {error}"))
            .unwrap_or_default()
    );

    let mut actions = row![].spacing(6).align_y(Alignment::Center);
    if item.status == "failed" || item.status == "cancelled" {
        actions = actions.push(crate::components::action_bar::button_ghost_accent(
            "Retry",
            Message::RetrySend(item.draft_id.clone()),
            palette,
        ));
    }
    if item.status == "pending" || item.status == "failed" {
        let label = if item.status == "pending" {
            "Undo"
        } else {
            "Cancel"
        };
        actions = actions.push(crate::components::action_bar::button_ghost(
            label,
            Message::CancelSend(item.draft_id.clone()),
            palette,
        ));
    }

    row![
        column![
            text(subject).size(13).color(palette.text),
            text(format!("To: {}", item.to.join(", ")))
                .size(12)
                .color(palette.text_muted),
            text(detail).size(11).color(palette.text_subtle),
        ]
        .spacing(2)
        .width(Length::Fill),
        actions,
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .into()
}

fn send_timing_label(item: &SendQueueItem) -> &'static str {
    if item.status == "pending" && item.retry_count == 0 {
        "undo window"
    } else if item.status == "pending" {
        "scheduled retry"
    } else {
        "manual action"
    }
}
