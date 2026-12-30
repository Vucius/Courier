use std::collections::{HashMap, HashSet};

use courier_proto::{
    AttachmentId, AttachmentOpenRequest, AttachmentPreview, AttachmentPreviewKind,
    AttachmentSummary, AttachmentTransfer, AttachmentTransferStatus, MessageBody,
};
use courier_render::{ImageSource, RenderNode, RenderTree, TableCell};
use courier_security::{AttachmentRisk, classify_attachment};
use iced::font::{Style, Weight};
use iced::widget::{
    button, column, container, rich_text, row, scrollable, span, text, text_editor,
};
use iced::{Alignment, Background, Border, Element, Font, Length};

use crate::app::Message;
use crate::components::icon::Icon;
use crate::theme::Palette;

pub struct ReaderViewState<'a> {
    pub body: Option<&'a MessageBody>,
    pub render_tree: Option<&'a RenderTree>,
    pub attachment_preview: Option<&'a AttachmentPreview>,
    pub attachment_open: Option<&'a AttachmentOpenRequest>,
    pub attachment_transfers: &'a [AttachmentTransfer],
    pub attachment_progress_overrides: &'a HashMap<AttachmentId, f32>,
    pub inline_reply_open: bool,
    pub draft_to: &'a str,
    pub draft_subject: &'a str,
    pub draft_body_content: &'a text_editor::Content,
    pub account_display: Option<String>,
    pub network_online: bool,
    pub sender_trusted: bool,
    pub pending_link_url: Option<&'a str>,
    pub expanded_quotes: &'a HashSet<usize>,
    pub palette: Palette,
}

pub fn view<'a>(state: ReaderViewState<'a>) -> Element<'a, Message> {
    let palette = state.palette;
    match state.body {
        Some(body) => {
            let recipients = if body.to.is_empty() {
                "No recipients".to_string()
            } else {
                body.to.join(", ")
            };
            let mut metadata = vec![("From", body.from.clone()), ("To", recipients)];
            if let Some(account) = &state.account_display {
                metadata.push(("Account", account.clone()));
            }

            let subject_title = if body.subject.trim().is_empty() {
                "(No subject)"
            } else {
                body.subject.as_str()
            };

            let header_block = container(
                column![
                    text(subject_title)
                        .size(crate::theme::FONT_HEADING)
                        .font(Font {
                            weight: Weight::Semibold,
                            ..Font::DEFAULT
                        })
                        .color(palette.text)
                        .width(Length::Fill),
                    row![
                        crate::components::avatar::view(&body.from, false, palette),
                        crate::components::list::metadata_rows(metadata, palette),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Start),
                ]
                .spacing(10),
            )
            .padding([14, 18])
            .width(Length::Fill);

            let rendered_body = render_tree_view(
                body,
                state.render_tree,
                &body.body,
                &body.attachments,
                state.sender_trusted,
                state.pending_link_url,
                state.expanded_quotes,
                palette,
            );

            let mut content = column![header_block, crate::components::surface::divider(palette)]
                .height(Length::Fill)
                .width(Length::Fill);

            if !body.attachments.is_empty() {
                content = content.push(attachments_view(
                    &body.attachments,
                    state.attachment_preview,
                    state.attachment_open,
                    state.attachment_transfers,
                    state.attachment_progress_overrides,
                    palette,
                ));
                content = content.push(crate::components::surface::divider(palette));
            }

            content = content.push(rendered_body);

            if state.inline_reply_open {
                content = content.push(crate::components::surface::divider(palette));
                content = content.push(inline_reply_view(
                    state.draft_to,
                    state.draft_subject,
                    state.draft_body_content,
                    palette,
                ));
            }

            container(content)
                .height(Length::Fill)
                .width(Length::Fill)
                .into()
        }
        None => {
            let (detail, action) = if state.network_online {
                (
                    "Choose a conversation from the list, or compose a new message (⌘N).",
                    Some(("Compose", Message::Compose)),
                )
            } else {
                (
                    "You are working offline. Reconnect when you are ready to sync new mail.",
                    Some(("Reconnect", Message::ReconnectRequested)),
                )
            };
            crate::components::empty_state::view(
                Icon::Mail,
                "No message selected",
                detail,
                action,
                palette,
            )
        }
    }
}

fn inline_reply_view<'a>(
    to: &'a str,
    subject: &'a str,
    body_content: &'a text_editor::Content,
    palette: Palette,
) -> Element<'a, Message> {
    container(
        column![
            row![
                text("Quick Reply")
                    .size(12)
                    .font(Font {
                        weight: Weight::Semibold,
                        ..Font::DEFAULT
                    })
                    .color(palette.text),
                iced::widget::horizontal_space(),
                crate::components::action_bar::button_ghost_with_icon(
                    "Close",
                    Icon::Close,
                    palette.text_muted,
                    Message::CloseInlineReply,
                    palette,
                    false,
                ),
                crate::components::action_bar::button_primary_with_icon(
                    "Send (⌘↩)",
                    Icon::Send,
                    Message::SendDraft,
                    palette,
                ),
            ]
            .spacing(8)
            .padding([8, 12])
            .align_y(Alignment::Center),
            crate::components::form::labeled_input(
                "To",
                "name@example.com",
                to,
                Message::DraftToChanged,
                palette,
            ),
            crate::components::form::labeled_input(
                "Subject",
                "Subject",
                subject,
                Message::DraftSubjectChanged,
                palette,
            ),
            crate::components::form::body_editor(
                body_content,
                "Write your reply…",
                Length::Fixed(128.0),
                palette,
            ),
        ]
        .spacing(2),
    )
    .width(Length::Fill)
    .style(move |_| container::Style {
        background: Some(Background::Color(palette.surface_alt)),
        ..container::Style::default()
    })
    .into()
}

fn attachments_view<'a>(
    attachments: &'a [AttachmentSummary],
    preview: Option<&'a AttachmentPreview>,
    open_request: Option<&'a AttachmentOpenRequest>,
    transfers: &'a [AttachmentTransfer],
    progress_overrides: &'a HashMap<AttachmentId, f32>,
    palette: Palette,
) -> Element<'a, Message> {
    let mut content = column![crate::components::list::section_label(
        "ATTACHMENTS",
        palette
    )]
    .spacing(6)
    .padding([8, 16]);

    if let Some(notice) = attachment_policy_notice(attachments) {
        content = content.push(crate::components::notice::inline(
            crate::components::notice::NoticeKind::Warning,
            notice,
            palette,
        ));
    }

    for attachment in attachments {
        let transfer = transfers
            .iter()
            .find(|transfer| transfer.attachment.id == attachment.id);
        let smoothed_progress = progress_overrides.get(&attachment.id).copied();
        content = content.push(attachment_row(
            attachment,
            transfer,
            smoothed_progress,
            palette,
        ));
    }

    if let Some(preview) = preview {
        content = content.push(attachment_preview_view(preview, palette));
    }

    if let Some(open_request) = open_request {
        content = content.push(attachment_open_view(open_request, palette));
    }

    content.into()
}

fn attachment_row<'a>(
    attachment: &'a AttachmentSummary,
    transfer: Option<&'a AttachmentTransfer>,
    smoothed_progress: Option<f32>,
    palette: Palette,
) -> Element<'a, Message> {
    let status = transfer.map(|transfer| &transfer.status);
    let is_downloading = matches!(status, Some(AttachmentTransferStatus::Downloading));
    let is_failed = matches!(
        status,
        Some(AttachmentTransferStatus::Failed | AttachmentTransferStatus::Cancelled)
    );

    let mut actions = row![].spacing(4).align_y(Alignment::Center);
    match status {
        Some(AttachmentTransferStatus::Downloading) => {
            actions = actions.push(crate::components::action_bar::button_ghost(
                "Cancel",
                Message::CancelAttachmentDownload(attachment.id.clone()),
                palette,
            ));
        }
        _ if is_failed && attachment.blob_path.is_none() => {
            actions = actions.push(crate::components::action_bar::button_ghost_accent(
                "Retry",
                Message::RetryAttachmentDownload(attachment.id.clone()),
                palette,
            ));
        }
        _ if attachment.blob_path.is_none() => {
            actions = actions.push(crate::components::action_bar::button_ghost_accent(
                "Download",
                Message::DownloadAttachment(attachment.id.clone()),
                palette,
            ));
        }
        _ => {
            actions = actions.push(crate::components::action_bar::button_ghost(
                "Preview",
                Message::PreviewAttachment(attachment.id.clone()),
                palette,
            ));
            actions = actions.push(crate::components::action_bar::button_ghost_accent(
                "Open",
                Message::OpenAttachment(attachment.id.clone()),
                palette,
            ));
        }
    }

    let mut block = column![
        row![
            crate::components::attachment::chip(
                attachment.filename.clone(),
                attachment_detail(attachment),
                palette,
            ),
            iced::widget::horizontal_space(),
            actions,
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .width(Length::Fill),
    ]
    .spacing(4)
    .width(Length::Fill);

    if is_downloading {
        let raw_progress = transfer.map(|t| t.progress.clamp(0.0, 1.0)).unwrap_or(0.0);
        let progress = smoothed_progress.unwrap_or(raw_progress).clamp(0.0, 1.0);
        let pct = (progress * 100.0).round() as u8;
        let msg = transfer
            .map(|t| t.message.as_str())
            .unwrap_or("Downloading…");
        block = block.push(
            row![
                crate::components::progress::thin_bar(
                    progress,
                    palette.accent_solid,
                    palette.divider,
                    Length::Fixed(160.0),
                    6.0,
                ),
                text(format!("{pct}%")).size(11).color(palette.text),
                text(msg).size(11).color(palette.text_muted),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    } else if is_failed && let Some(t) = transfer {
        block = block.push(text(&t.message).size(11).color(palette.danger));
    }

    block.into()
}

fn attachment_preview_view<'a>(
    preview: &'a AttachmentPreview,
    palette: Palette,
) -> Element<'a, Message> {
    let mut content = column![
        row![
            text("Attachment Preview")
                .size(12)
                .font(Font {
                    weight: Weight::Semibold,
                    ..Font::DEFAULT
                })
                .color(palette.text),
            iced::widget::horizontal_space(),
            crate::components::action_bar::button_ghost_with_icon(
                "Dismiss",
                Icon::Close,
                palette.text_muted,
                Message::DismissAttachmentNotice,
                palette,
                false,
            ),
        ]
        .align_y(Alignment::Center),
        text(&preview.attachment.filename)
            .size(13)
            .color(palette.text),
        text(&preview.message).size(12).color(palette.text_muted),
    ]
    .spacing(6);

    match preview.kind {
        AttachmentPreviewKind::Text => {
            if let Some(content_text) = preview.content.as_ref() {
                content = content.push(
                    container(
                        text(content_text)
                            .size(12)
                            .font(Font::MONOSPACE)
                            .color(palette.text)
                            .width(Length::Fill),
                    )
                    .padding(10)
                    .width(Length::Fill)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(palette.surface)),
                        border: Border {
                            width: 1.0,
                            radius: crate::theme::RADIUS_SM.into(),
                            color: palette.divider,
                        },
                        ..container::Style::default()
                    }),
                );
            }
        }
        AttachmentPreviewKind::Image => {
            if let Some(path) = preview.path.as_deref()
                && std::path::Path::new(path).exists()
            {
                content = content.push(
                    container(iced::widget::image(path).content_fit(iced::ContentFit::Contain))
                        .width(Length::Fill)
                        .padding(8),
                );
            } else {
                content = content.push(crate::components::attachment::image_placeholder(
                    preview.path.as_deref().unwrap_or("Image attachment"),
                    palette,
                ));
            }
        }
        AttachmentPreviewKind::Pdf => {
            content = content.push(
                container(
                    row![
                        column![
                            text("PDF Document").size(13).color(palette.text),
                            text(preview.path.as_deref().unwrap_or("Local PDF attachment"))
                                .size(12)
                                .color(palette.text_muted),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        crate::components::action_bar::button_secondary(
                            "Open PDF",
                            Message::OpenAttachment(preview.attachment.id.clone()),
                            palette,
                        ),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                )
                .padding(10)
                .width(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(Background::Color(palette.surface)),
                    border: Border {
                        width: 1.0,
                        radius: crate::theme::RADIUS_SM.into(),
                        color: palette.divider,
                    },
                    ..container::Style::default()
                }),
            );
        }
        AttachmentPreviewKind::Unsupported
        | AttachmentPreviewKind::MissingBlob
        | AttachmentPreviewKind::Blocked => {}
    }

    container(content)
        .padding(10)
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(palette.surface_alt)),
            border: Border {
                width: 1.0,
                radius: crate::theme::RADIUS_MD.into(),
                color: palette.divider,
            },
            ..container::Style::default()
        })
        .into()
}

fn attachment_open_view<'a>(
    request: &'a AttachmentOpenRequest,
    palette: Palette,
) -> Element<'a, Message> {
    let kind = if request.allowed {
        crate::components::notice::NoticeKind::Info
    } else {
        crate::components::notice::NoticeKind::Error
    };
    let message = if request.allowed {
        match request.path.as_ref() {
            Some(path) => format!("Ready to open {} ({})", request.attachment.filename, path),
            None => format!("{} has no local file to open", request.attachment.filename),
        }
    } else {
        format!("{}: {}", request.attachment.filename, request.reason)
    };

    let mut action_row = row![
        iced::widget::horizontal_space(),
        crate::components::action_bar::button_ghost(
            "Dismiss",
            Message::DismissAttachmentNotice,
            palette,
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    if request.allowed && request.path.is_some() {
        action_row = action_row.push(crate::components::action_bar::button_primary(
            "Open with Default App",
            Message::ConfirmOpenAttachment(request.attachment.id.clone()),
            palette,
        ));
    }

    column![
        crate::components::notice::inline(kind, message, palette),
        action_row,
    ]
    .spacing(6)
    .width(Length::Fill)
    .into()
}

fn attachment_detail(attachment: &AttachmentSummary) -> String {
    let decision =
        classify_attachment(&attachment.filename, &attachment.mime_type, attachment.size);
    format!(
        "{} · {} · {}",
        format_size(attachment.size),
        attachment.mime_type,
        decision.reason
    )
}

fn attachment_policy_notice(attachments: &[AttachmentSummary]) -> Option<&'static str> {
    let mut has_caution = false;
    for attachment in attachments {
        match classify_attachment(&attachment.filename, &attachment.mime_type, attachment.size).risk
        {
            AttachmentRisk::Blocked => {
                return Some("One or more attachments are blocked by security policy.");
            }
            AttachmentRisk::Caution => has_caution = true,
            AttachmentRisk::Low => {}
        }
    }

    if has_caution {
        Some("Review attachment type and sender before opening.")
    } else {
        None
    }
}

fn format_size(size: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * 1024;

    if size >= MIB {
        format!("{:.1} MB", size as f64 / MIB as f64)
    } else if size >= KIB {
        format!("{:.1} KB", size as f64 / KIB as f64)
    } else {
        format!("{size} B")
    }
}

#[allow(clippy::too_many_arguments)]
fn render_tree_view<'a>(
    body: &'a MessageBody,
    render_tree: Option<&'a RenderTree>,
    fallback: &'a str,
    attachments: &'a [AttachmentSummary],
    sender_trusted: bool,
    pending_link_url: Option<&'a str>,
    expanded_quotes: &'a HashSet<usize>,
    palette: Palette,
) -> Element<'a, Message> {
    let mut content = column![].spacing(10).padding([14, 18]).width(Length::Fill);

    let is_html = body.content_type.to_ascii_lowercase().contains("html");
    let blocked_remote = render_tree.is_some_and(|tree| tree.blocked_remote_images);

    if let Some(url) = pending_link_url {
        content = content.push(link_confirmation_banner(url, palette));
    }

    if blocked_remote || (sender_trusted && is_html) || is_html {
        content = content.push(privacy_shield_strip(
            body,
            blocked_remote,
            sender_trusted,
            palette,
        ));
    }

    match render_tree {
        Some(tree) => {
            let mut quote_counter = 0usize;
            for node in &tree.nodes {
                content = content.push(render_node(
                    node,
                    attachments,
                    expanded_quotes,
                    &mut quote_counter,
                    false,
                    palette,
                ));
            }
        }
        None => {
            content = content.push(
                text(fallback)
                    .size(14)
                    .color(palette.text)
                    .width(Length::Fill),
            );
        }
    }

    scrollable(content).height(Length::Fill).into()
}

fn privacy_shield_strip<'a>(
    body: &'a MessageBody,
    blocked_remote_images: bool,
    sender_trusted: bool,
    palette: Palette,
) -> Element<'a, Message> {
    let (shield_color, status_copy) = if blocked_remote_images {
        (
            palette.warning,
            "Privacy Shield · Remote images blocked to protect your privacy.",
        )
    } else if sender_trusted {
        (
            palette.success,
            "Privacy Shield · Trusted sender (remote images allowed).",
        )
    } else {
        (
            palette.text_muted,
            "Privacy Shield · Rendered natively without WebView.",
        )
    };

    let mut actions = row![].spacing(6).align_y(Alignment::Center);
    if blocked_remote_images {
        actions = actions
            .push(crate::components::action_bar::button_secondary(
                "Load Once",
                Message::AllowRemoteImagesOnce(body.id.clone()),
                palette,
            ))
            .push(crate::components::action_bar::button_ghost_accent(
                "Trust Sender",
                Message::SetSenderTrusted(body.from.clone(), true),
                palette,
            ));
    } else if sender_trusted {
        actions = actions.push(crate::components::action_bar::button_ghost(
            "Revoke Trust",
            Message::SetSenderTrusted(body.from.clone(), false),
            palette,
        ));
    }

    actions = actions.push(crate::components::action_bar::button_ghost(
        "Safe HTML",
        Message::OpenInBrowser(body.id.clone()),
        palette,
    ));

    container(
        row![
            Icon::Shield.view_styled(15.0, shield_color),
            text(status_copy)
                .size(12)
                .color(palette.text_muted)
                .width(Length::Fill),
            actions,
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .padding([6, 10])
    .width(Length::Fill)
    .style(move |_| container::Style {
        background: Some(Background::Color(palette.surface_alt)),
        border: Border {
            width: 1.0,
            radius: crate::theme::RADIUS_MD.into(),
            color: if blocked_remote_images {
                palette.warning
            } else {
                palette.divider
            },
        },
        ..container::Style::default()
    })
    .into()
}

fn link_confirmation_banner<'a>(url: &'a str, palette: Palette) -> Element<'a, Message> {
    container(
        column![
            row![
                Icon::Shield.view_styled(15.0, palette.warning),
                text("Confirm external link before opening")
                    .size(12)
                    .color(palette.warning)
                    .font(Font {
                        weight: Weight::Semibold,
                        ..Font::DEFAULT
                    }),
                iced::widget::horizontal_space(),
                crate::components::action_bar::button_ghost(
                    "Cancel",
                    Message::DismissLinkConfirm,
                    palette,
                ),
                crate::components::action_bar::button_primary(
                    "Open in Browser",
                    Message::ConfirmOpenLink(url.to_string()),
                    palette,
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            text(url)
                .size(12)
                .font(Font::MONOSPACE)
                .color(palette.text)
                .width(Length::Fill),
        ]
        .spacing(6),
    )
    .padding([8, 12])
    .width(Length::Fill)
    .style(move |_| container::Style {
        background: Some(Background::Color(palette.surface_alt)),
        border: Border {
            width: 1.0,
            radius: crate::theme::RADIUS_MD.into(),
            color: palette.warning,
        },
        ..container::Style::default()
    })
    .into()
}

fn render_node<'a>(
    node: &'a RenderNode,
    attachments: &'a [AttachmentSummary],
    expanded_quotes: &'a HashSet<usize>,
    quote_counter: &mut usize,
    emphasize_header: bool,
    palette: Palette,
) -> Element<'a, Message> {
    match node {
        RenderNode::Text(value) => {
            let mut label = text(value).size(14).color(palette.text).width(Length::Fill);
            if emphasize_header {
                label = label.font(Font {
                    weight: Weight::Semibold,
                    ..Font::DEFAULT
                });
            }
            label.into()
        }
        RenderNode::Code(value) => code_inline(value, palette),
        RenderNode::Preformatted(value) => preformatted_block(value, palette),
        RenderNode::Paragraph(children) => render_paragraph(
            children,
            attachments,
            expanded_quotes,
            quote_counter,
            emphasize_header,
            palette,
        ),
        RenderNode::Heading { level, children } => text(children_text(children))
            .size(heading_size(*level))
            .color(palette.text)
            .font(Font {
                weight: Weight::Semibold,
                ..Font::DEFAULT
            })
            .width(Length::Fill)
            .into(),
        RenderNode::Link { href, children } => {
            let label = children_text(children);
            let display = if label.trim().is_empty() {
                href.clone()
            } else {
                label
            };
            rich_text([span(display)
                .color(palette.accent)
                .underline(true)
                .link(Message::LinkClicked(href.clone()))])
            .size(14)
            .width(Length::Fill)
            .into()
        }
        RenderNode::Image(source) => image_label(source, attachments, palette),
        RenderNode::BlockQuote {
            depth,
            collapsed,
            children,
        } => {
            let quote_index = *quote_counter;
            *quote_counter = quote_counter.saturating_add(1);
            let is_expanded = !*collapsed || expanded_quotes.contains(&quote_index);

            let mut quote = column![].spacing(6).width(Length::Fill);
            if *collapsed {
                let toggle_label = if is_expanded {
                    format!("Hide quoted reply (level {depth})")
                } else {
                    format!("Show quoted reply (level {depth})")
                };
                quote = quote.push(
                    button(text(toggle_label).size(12).color(palette.accent))
                        .padding([2, 6])
                        .style(move |_, status| button::Style {
                            background: match status {
                                button::Status::Hovered | button::Status::Pressed => {
                                    Some(Background::Color(palette.surface_hover))
                                }
                                _ => None,
                            },
                            text_color: palette.accent,
                            border: Border {
                                width: 0.0,
                                radius: crate::theme::RADIUS_SM.into(),
                                color: iced::Color::TRANSPARENT,
                            },
                            shadow: iced::Shadow::default(),
                        })
                        .on_press(Message::ToggleQuoteCollapsed(quote_index)),
                );
            }
            if is_expanded {
                for child in children {
                    quote = quote.push(render_node(
                        child,
                        attachments,
                        expanded_quotes,
                        quote_counter,
                        false,
                        palette,
                    ));
                }
            }
            container(quote)
                .padding([8, 12])
                .width(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(Background::Color(palette.surface_alt)),
                    border: Border {
                        width: 1.0,
                        radius: crate::theme::RADIUS_MD.into(),
                        color: palette.divider,
                    },
                    ..container::Style::default()
                })
                .into()
        }
        RenderNode::List { ordered, items } => {
            let mut list = column![].spacing(6).width(Length::Fill);
            for (index, item) in items.iter().enumerate() {
                let marker = if *ordered {
                    format!("{}.", index + 1)
                } else {
                    "•".to_string()
                };
                let mut item_body = column![].spacing(4).width(Length::Fill);
                for node in item {
                    item_body = item_body.push(render_node(
                        node,
                        attachments,
                        expanded_quotes,
                        quote_counter,
                        false,
                        palette,
                    ));
                }
                list = list.push(
                    row![
                        text(marker)
                            .size(14)
                            .color(palette.text_muted)
                            .width(Length::Fixed(22.0)),
                        item_body,
                    ]
                    .spacing(6)
                    .width(Length::Fill),
                );
            }
            list.into()
        }
        RenderNode::Strong(children) => text(children_text(children))
            .size(14)
            .color(palette.text)
            .font(Font {
                weight: Weight::Bold,
                ..Font::DEFAULT
            })
            .width(Length::Fill)
            .into(),
        RenderNode::Emphasis(children) => text(children_text(children))
            .size(14)
            .color(palette.text)
            .font(Font {
                style: Style::Italic,
                ..Font::DEFAULT
            })
            .width(Length::Fill)
            .into(),
        RenderNode::HorizontalRule => crate::components::surface::divider(palette),
        RenderNode::LineBreak => text("").height(Length::Fixed(6.0)).into(),
        RenderNode::Table { rows } => {
            table_view(rows, attachments, expanded_quotes, quote_counter, palette)
        }
    }
}

fn render_paragraph<'a>(
    children: &'a [RenderNode],
    attachments: &'a [AttachmentSummary],
    expanded_quotes: &'a HashSet<usize>,
    quote_counter: &mut usize,
    emphasize_header: bool,
    palette: Palette,
) -> Element<'a, Message> {
    let mut blocks: Vec<Element<'a, Message>> = Vec::new();
    let mut spans: Vec<iced::widget::text::Span<'a, Message>> = Vec::new();

    for child in children {
        if collect_inline_spans(child, &mut spans, emphasize_header, palette) {
            continue;
        }
        if !spans.is_empty() {
            let flushed = std::mem::take(&mut spans);
            blocks.push(rich_text(flushed).size(14).width(Length::Fill).into());
        }
        blocks.push(render_node(
            child,
            attachments,
            expanded_quotes,
            quote_counter,
            emphasize_header,
            palette,
        ));
    }

    if !spans.is_empty() {
        blocks.push(rich_text(spans).size(14).width(Length::Fill).into());
    }

    if blocks.len() == 1 {
        blocks.pop().unwrap()
    } else {
        column(blocks).spacing(6).width(Length::Fill).into()
    }
}

fn collect_inline_spans<'a>(
    node: &'a RenderNode,
    spans: &mut Vec<iced::widget::text::Span<'a, Message>>,
    emphasize_header: bool,
    palette: Palette,
) -> bool {
    match node {
        RenderNode::Text(value) => {
            let mut s = span(value.as_str()).color(palette.text);
            if emphasize_header {
                s = s.font(Font {
                    weight: Weight::Semibold,
                    ..Font::DEFAULT
                });
            }
            spans.push(s);
            true
        }
        RenderNode::Code(value) => {
            spans.push(
                span(format!(" {value} "))
                    .font(Font::MONOSPACE)
                    .color(palette.text)
                    .background(palette.surface_alt),
            );
            true
        }
        RenderNode::Strong(children) => {
            spans.push(
                span(children_text(children))
                    .font(Font {
                        weight: Weight::Bold,
                        ..Font::DEFAULT
                    })
                    .color(palette.text),
            );
            true
        }
        RenderNode::Emphasis(children) => {
            spans.push(
                span(children_text(children))
                    .font(Font {
                        style: Style::Italic,
                        ..Font::DEFAULT
                    })
                    .color(palette.text),
            );
            true
        }
        RenderNode::Link { href, children } => {
            let label = children_text(children);
            let display = if label.trim().is_empty() {
                href.clone()
            } else {
                label
            };
            spans.push(
                span(display)
                    .color(palette.accent)
                    .underline(true)
                    .link(Message::LinkClicked(href.clone())),
            );
            true
        }
        RenderNode::LineBreak => {
            spans.push(span("\n"));
            true
        }
        _ => false,
    }
}

fn code_inline<'a>(value: &'a str, palette: Palette) -> Element<'a, Message> {
    container(
        text(value)
            .size(13)
            .color(palette.text)
            .font(Font::MONOSPACE),
    )
    .padding([2, 6])
    .style(move |_| container::Style {
        background: Some(Background::Color(palette.surface_alt)),
        border: Border {
            width: 1.0,
            radius: crate::theme::RADIUS_SM.into(),
            color: palette.divider,
        },
        ..container::Style::default()
    })
    .into()
}

fn preformatted_block<'a>(value: &'a str, palette: Palette) -> Element<'a, Message> {
    container(
        scrollable(
            text(value)
                .size(13)
                .color(palette.text)
                .font(Font::MONOSPACE),
        )
        .direction(scrollable::Direction::Both {
            vertical: scrollable::Scrollbar::default(),
            horizontal: scrollable::Scrollbar::default(),
        }),
    )
    .padding(10)
    .width(Length::Fill)
    .style(move |_| container::Style {
        background: Some(Background::Color(palette.surface_alt)),
        border: Border {
            width: 1.0,
            radius: crate::theme::RADIUS_MD.into(),
            color: palette.divider,
        },
        ..container::Style::default()
    })
    .into()
}

fn table_view<'a>(
    rows: &'a [courier_render::TableRow],
    attachments: &'a [AttachmentSummary],
    expanded_quotes: &'a HashSet<usize>,
    quote_counter: &mut usize,
    palette: Palette,
) -> Element<'a, Message> {
    let mut table = column![].spacing(0).width(Length::Fill);

    for row_data in rows {
        let mut table_row = row![].spacing(0).width(Length::Fill);
        for cell in &row_data.cells {
            table_row = table_row.push(table_cell(
                cell,
                attachments,
                expanded_quotes,
                quote_counter,
                palette,
            ));
        }
        table = table.push(table_row);
    }

    container(table)
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(palette.surface)),
            border: Border {
                width: 1.0,
                radius: crate::theme::RADIUS_SM.into(),
                color: palette.divider,
            },
            ..container::Style::default()
        })
        .into()
}

fn table_cell<'a>(
    cell: &'a TableCell,
    attachments: &'a [AttachmentSummary],
    expanded_quotes: &'a HashSet<usize>,
    quote_counter: &mut usize,
    palette: Palette,
) -> Element<'a, Message> {
    let mut content = column![].spacing(4).width(Length::Fill);
    for node in &cell.nodes {
        content = content.push(render_node(
            node,
            attachments,
            expanded_quotes,
            quote_counter,
            cell.header,
            palette,
        ));
    }

    let background = if cell.header {
        palette.surface_alt
    } else {
        palette.surface
    };

    container(content)
        .padding(8)
        .width(Length::FillPortion(cell.colspan.max(1)))
        .style(move |_| container::Style {
            background: Some(Background::Color(background)),
            border: Border {
                width: 1.0,
                radius: 0.0.into(),
                color: palette.divider,
            },
            ..container::Style::default()
        })
        .into()
}

fn heading_size(level: u8) -> u16 {
    match level {
        1 => 21,
        2 => 18,
        3 => 16,
        _ => 15,
    }
}

fn image_label<'a>(
    source: &'a ImageSource,
    attachments: &'a [AttachmentSummary],
    palette: Palette,
) -> Element<'a, Message> {
    if let Some(attachment) = inline_image_attachment(source, attachments) {
        return inline_image_attachment_view(attachment, palette);
    }

    match source {
        ImageSource::RemoteUrl(url) if url == "blocked" => {
            crate::components::attachment::image_placeholder("Remote image blocked", palette)
        }
        ImageSource::RemoteUrl(url) => button(crate::components::attachment::chip(
            url,
            "remote image (allowed)",
            palette,
        ))
        .padding(0)
        .style(move |_, _| button::Style {
            background: None,
            text_color: palette.text,
            border: Border::default(),
            shadow: iced::Shadow::default(),
        })
        .on_press(Message::LinkClicked(url.clone()))
        .into(),
        ImageSource::Cid(value) => {
            crate::components::attachment::chip(value, "inline image", palette)
        }
        ImageSource::Attachment(value) => {
            crate::components::attachment::chip(value, "attachment image", palette)
        }
        ImageSource::LocalPath(value) => {
            if std::path::Path::new(value).exists() {
                container(iced::widget::image(value).content_fit(iced::ContentFit::Contain))
                    .width(Length::Fill)
                    .padding(8)
                    .into()
            } else {
                crate::components::attachment::chip(value, "image", palette)
            }
        }
    }
}

fn inline_image_attachment<'a>(
    source: &ImageSource,
    attachments: &'a [AttachmentSummary],
) -> Option<&'a AttachmentSummary> {
    match source {
        ImageSource::Cid(value) => {
            let needle = normalize_cid(value);
            attachments.iter().find(|attachment| {
                attachment.inline
                    && attachment
                        .content_id
                        .as_deref()
                        .map(normalize_cid)
                        .is_some_and(|content_id| content_id == needle)
            })
        }
        ImageSource::Attachment(value) | ImageSource::LocalPath(value) => {
            let needle = value.trim();
            attachments.iter().find(|attachment| {
                attachment.id.0 == needle || attachment.filename.eq_ignore_ascii_case(needle)
            })
        }
        ImageSource::RemoteUrl(_) => None,
    }
}

fn inline_image_attachment_view<'a>(
    attachment: &'a AttachmentSummary,
    palette: Palette,
) -> Element<'a, Message> {
    if let Some(path) = &attachment.blob_path {
        return container(iced::widget::image(path).content_fit(iced::ContentFit::Contain))
            .width(Length::Fill)
            .padding(8)
            .into();
    }

    container(
        row![
            crate::components::attachment::image_placeholder(&attachment.filename, palette),
            text("Inline image not downloaded")
                .size(12)
                .color(palette.text_muted),
            iced::widget::horizontal_space(),
            crate::components::action_bar::button_ghost_accent(
                "Download",
                Message::DownloadAttachment(attachment.id.clone()),
                palette,
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .width(Length::Fill),
    )
    .padding(8)
    .width(Length::Fill)
    .style(move |_| container::Style {
        background: Some(Background::Color(palette.surface_alt)),
        border: Border {
            width: 1.0,
            radius: crate::theme::RADIUS_SM.into(),
            color: palette.divider,
        },
        ..container::Style::default()
    })
    .into()
}

fn normalize_cid(value: &str) -> String {
    value
        .trim()
        .trim_start_matches("cid:")
        .trim_matches(['<', '>'])
        .to_ascii_lowercase()
}

fn children_text(children: &[RenderNode]) -> String {
    children
        .iter()
        .filter_map(|node| match node {
            RenderNode::Text(value) => Some(value.clone()),
            RenderNode::Code(value) | RenderNode::Preformatted(value) => Some(value.clone()),
            RenderNode::Link { children, .. }
            | RenderNode::Strong(children)
            | RenderNode::Emphasis(children)
            | RenderNode::Paragraph(children)
            | RenderNode::Heading { children, .. } => Some(children_text(children)),
            RenderNode::BlockQuote { children, .. } => Some(children_text(children)),
            RenderNode::Image(_) => Some("[image]".to_string()),
            RenderNode::LineBreak => Some("\n".to_string()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}
