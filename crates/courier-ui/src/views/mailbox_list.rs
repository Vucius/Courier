use courier_proto::{MailboxId, MailboxRole, MailboxSummary};
use iced::Element;
use iced::widget::column;

use crate::app::{MailboxScope, Message};
use crate::components::icon::Icon;
use crate::theme::Palette;

pub fn view<'a>(
    mailboxes: &'a [MailboxSummary],
    selected_scope: &MailboxScope,
    palette: Palette,
) -> Element<'a, Message> {
    let inbox_unread: u32 = mailboxes
        .iter()
        .filter(|m| matches!(m.role, MailboxRole::Inbox))
        .map(|m| m.unread_count)
        .sum();

    let sent_mailbox = mailboxes
        .iter()
        .find(|m| matches!(m.role, MailboxRole::Sent));
    let drafts_mailbox = mailboxes
        .iter()
        .find(|m| matches!(m.role, MailboxRole::Drafts));
    let archive_mailbox = mailboxes
        .iter()
        .find(|m| matches!(m.role, MailboxRole::Archive));
    let trash_mailbox = mailboxes
        .iter()
        .find(|m| matches!(m.role, MailboxRole::Trash));

    let sent_unread: u32 = mailboxes
        .iter()
        .filter(|m| matches!(m.role, MailboxRole::Sent))
        .map(|m| m.unread_count)
        .sum();
    let drafts_unread: u32 = mailboxes
        .iter()
        .filter(|m| matches!(m.role, MailboxRole::Drafts))
        .map(|m| m.unread_count)
        .sum();
    let archive_unread: u32 = mailboxes
        .iter()
        .filter(|m| matches!(m.role, MailboxRole::Archive))
        .map(|m| m.unread_count)
        .sum();
    let trash_unread: u32 = mailboxes
        .iter()
        .filter(|m| matches!(m.role, MailboxRole::Trash))
        .map(|m| m.unread_count)
        .sum();

    let mut list = column![
        crate::components::list::section_label("FAVORITES", palette),
        mailbox_row(
            "Inbox",
            Icon::Inbox,
            MailboxScope::UnifiedInbox,
            inbox_unread,
            matches!(selected_scope, MailboxScope::UnifiedInbox),
            palette,
        ),
        mailbox_row(
            "Starred",
            Icon::Star,
            MailboxScope::Starred,
            0,
            matches!(selected_scope, MailboxScope::Starred),
            palette,
        ),
        crate::components::list::section_label("MAILBOXES", palette),
        role_mailbox_row(
            "Sent",
            Icon::Send,
            sent_mailbox.map(|m| &m.id),
            sent_unread,
            selected_scope,
            palette,
        ),
        role_mailbox_row(
            "Drafts",
            Icon::Drafts,
            drafts_mailbox.map(|m| &m.id),
            drafts_unread,
            selected_scope,
            palette,
        ),
        role_mailbox_row(
            "Archive",
            Icon::Archive,
            archive_mailbox.map(|m| &m.id),
            archive_unread,
            selected_scope,
            palette,
        ),
        role_mailbox_row(
            "Trash",
            Icon::Delete,
            trash_mailbox.map(|m| &m.id),
            trash_unread,
            selected_scope,
            palette,
        ),
    ]
    .spacing(2);

    let custom_mailboxes: Vec<&MailboxSummary> = mailboxes
        .iter()
        .filter(|m| matches!(m.role, MailboxRole::Custom))
        .collect();

    if !custom_mailboxes.is_empty() {
        list = list.push(crate::components::list::section_label("FOLDERS", palette));
        for mailbox in custom_mailboxes {
            let scope = MailboxScope::Folder(mailbox.id.clone(), mailbox.name.clone());
            let selected = matches!(
                selected_scope,
                MailboxScope::Folder(id, _) if *id == mailbox.id
            );
            list = list.push(mailbox_row(
                &mailbox.name,
                if selected {
                    Icon::FolderOpen
                } else {
                    Icon::Folder
                },
                scope,
                mailbox.unread_count,
                selected,
                palette,
            ));
        }
    }

    list.into()
}

fn role_mailbox_row<'a>(
    name: &'static str,
    icon: Icon,
    mailbox_id: Option<&'a MailboxId>,
    unread_count: u32,
    selected_scope: &MailboxScope,
    palette: Palette,
) -> Element<'a, Message> {
    let scope = match mailbox_id {
        Some(id) => MailboxScope::Folder(id.clone(), name.to_string()),
        None => MailboxScope::EmptyRole(name.to_string()),
    };
    let selected = match (mailbox_id, selected_scope) {
        (Some(id), MailboxScope::Folder(sel_id, _)) => id == sel_id,
        (None, MailboxScope::EmptyRole(sel_name)) => sel_name == name,
        _ => false,
    };

    mailbox_row(name, icon, scope, unread_count, selected, palette)
}

fn mailbox_row<'a>(
    name: &'a str,
    icon: Icon,
    scope: MailboxScope,
    unread_count: u32,
    selected: bool,
    palette: Palette,
) -> Element<'a, Message> {
    let trailing = if unread_count == 0 {
        None
    } else {
        Some(crate::components::badge::count(unread_count, palette))
    };

    let icon_color = if selected {
        palette.accent
    } else {
        palette.text_muted
    };

    crate::components::list::outline_row(
        icon.view_styled(15.0, icon_color),
        name,
        trailing,
        selected,
        Message::SelectMailboxScope(scope),
        palette,
    )
}
