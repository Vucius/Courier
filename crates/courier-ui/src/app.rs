use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::components::icon::Icon;
use crate::easing::{CubicBezier, Tween};
use crate::theme::Palette;
use courier_app::{EngineConfig, EngineHandle, open_with_system_default, spawn_engine};
use courier_proto::{
    AccountConfig, AccountId, AccountState, AttachmentId, AttachmentOpenRequest, AttachmentPreview,
    AttachmentTransfer, AuthType, ConflictResolution, ConflictSummary, CredentialKind,
    CredentialRef, CredentialSecret, DesktopNotification, DraftAttachment, DraftId, DraftMessage,
    EngineCommand, EngineEvent, IdentityConfig, IdentityId, IdentitySummary, MailboxId,
    MailboxSummary, MessageBody, MessageId, NotificationKind, NotificationPolicyState,
    ProviderKind, SendQueueItem, ThreadId, ThreadSummary,
};
use courier_render::{
    RenderNode, RenderTree, render_tree_from_html_with_policy, render_tree_from_text,
};
use iced::futures::SinkExt;
use iced::keyboard::{Key, Modifiers, key};
use iced::widget::{button, column, container, row, scrollable, text, text_editor, text_input};
use iced::{
    Alignment, Background, Border, Color, Element, Font, Length, Subscription, Task, Theme, window,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowKind {
    Main,
    AccountSettings,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MailboxScope {
    UnifiedInbox,
    Starred,
    Folder(MailboxId, String),
    EmptyRole(String),
}

impl MailboxScope {
    fn title(&self) -> &str {
        match self {
            MailboxScope::UnifiedInbox => "Inbox",
            MailboxScope::Starred => "Starred",
            MailboxScope::Folder(_, name) => name.as_str(),
            MailboxScope::EmptyRole(name) => name.as_str(),
        }
    }

    fn mailbox_id(&self) -> Option<MailboxId> {
        match self {
            MailboxScope::Folder(id, _) => Some(id.clone()),
            MailboxScope::UnifiedInbox | MailboxScope::Starred | MailboxScope::EmptyRole(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingMailActionKind {
    Archive,
    Trash,
}

#[derive(Debug, Clone)]
struct PendingMailAction {
    message_id: MessageId,
    thread_id: ThreadId,
    subject: String,
    kind: PendingMailActionKind,
    seconds_remaining: u8,
    started_at: Instant,
    duration: Duration,
}

impl PendingMailAction {
    fn remaining_fraction(&self, now: Instant) -> f32 {
        if self.duration.is_zero() {
            return 0.0;
        }
        let elapsed = now.saturating_duration_since(self.started_at);
        (1.0 - elapsed.as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0)
    }
}

const UNDO_WINDOW: Duration = Duration::from_secs(5);
const SEND_CONFIRM_DURATION: Duration = Duration::from_millis(2000);
const FILTER_TWEEN_DURATION: Duration = Duration::from_millis(160);
const PROGRESS_TWEEN_DURATION: Duration = Duration::from_millis(180);

#[derive(Debug, Clone)]
pub enum Message {
    Noop,
    SyncNow,
    EngineEvent(EngineEvent),
    SelectMailboxScope(MailboxScope),
    AddAccount,
    OpenSettings,
    Compose,
    ComposeReply,
    ComposeReplyAll,
    ComposeForward,
    CloseCompose,
    ReplyInline,
    CloseInlineReply,
    CancelActivePanel,
    ArchiveSelected,
    MarkReadSelected,
    TrashSelected,
    UndoPendingAction,
    AnimationTick(Instant),
    SearchChanged(String),
    ClearSearch,
    ToggleSearchFilters,
    ToggleFilterUnread,
    ToggleFilterAttachment,
    ToggleFilterStarred,
    SelectThread(ThreadId),
    DraftToChanged(String),
    DraftCcChanged(String),
    DraftBccChanged(String),
    ToggleComposeCcBcc,
    CycleDraftAccount,
    DraftSubjectChanged(String),
    DraftBodyEdited(text_editor::Action),
    PickDraftAttachments,
    DraftAttachmentsPicked(Result<Vec<DraftAttachment>, String>),
    RemoveDraftAttachment(usize),
    SendDraft,
    RetrySend(DraftId),
    CancelSend(DraftId),
    PreviewAttachment(AttachmentId),
    OpenAttachment(AttachmentId),
    ConfirmOpenAttachment(AttachmentId),
    DownloadAttachment(AttachmentId),
    CancelAttachmentDownload(AttachmentId),
    RetryAttachmentDownload(AttachmentId),
    ProbeNetwork,
    DismissAttachmentNotice,
    OpenInBrowser(MessageId),
    LinkClicked(String),
    ConfirmOpenLink(String),
    DismissLinkConfirm,
    AllowRemoteImagesOnce(MessageId),
    SetSenderTrusted(String, bool),
    ClearNotifications,
    ToggleConflictsPanel,
    ResolveConflict(MessageId, ConflictResolution),
    AccountEmailChanged(String),
    AccountImapHostChanged(String),
    AccountImapPortChanged(String),
    AccountSmtpHostChanged(String),
    AccountSmtpPortChanged(String),
    AccountPasswordChanged(String),
    AccountAuthTypeChanged(AuthType),
    AccountOAuthClientIdChanged(String),
    AccountManualConfigToggled(bool),
    SaveAccount,
    TestAccountConnection,
    BeginOAuth2(AccountId),
    EditAccount(AccountId),
    ToggleAccountEnabled(AccountId, bool),
    RequestDeleteAccount,
    CancelDeleteAccount,
    ConfirmDeleteAccount(AccountId),
    IdentityNameChanged(String),
    IdentityEmailChanged(String),
    SaveIdentity,
    RequestDeleteIdentity(IdentityId),
    CancelDeleteIdentity,
    ConfirmDeleteIdentity(IdentityId),
    SelectNextThread,
    SelectPreviousThread,
    OpenThreadContext(ThreadId),
    OpenSelectedThreadContext,
    CloseThreadContext,
    ToggleReaderMoreMenu,
    ToggleShortcutsHelp,
    ToggleDarkMode,
    ToggleQuoteCollapsed(usize),
    WindowResized(window::Id, iced::Size),
    KeyPressed {
        key: Key,
        modifiers: Modifiers,
        captured: bool,
        window_id: window::Id,
    },
    WindowOpened(WindowKind, window::Id),
    WindowClosed(window::Id),
    ShowNarrowList,
    ReconnectRequested,
    WorkOfflineRequested,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    Reader,
    Compose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NarrowPaneView {
    List,
    Detail,
}

pub struct App {
    engine: EngineHandle,
    dark_mode: bool,
    accounts: Vec<AccountState>,
    identities: Vec<IdentitySummary>,
    mailboxes: Vec<MailboxSummary>,
    threads: Vec<ThreadSummary>,
    selected_scope: MailboxScope,
    selected_thread: Option<ThreadId>,
    selected_body: Option<MessageBody>,
    selected_render: Option<RenderTree>,
    trusted_senders: HashSet<String>,
    allowed_remote_image_messages: HashSet<MessageId>,
    pending_link_url: Option<String>,
    expanded_quotes: HashSet<usize>,
    attachment_preview: Option<AttachmentPreview>,
    attachment_open: Option<AttachmentOpenRequest>,
    attachment_transfers: Vec<AttachmentTransfer>,
    attachment_progress_tweens: HashMap<AttachmentId, Tween>,
    attachment_progress_snapshot: HashMap<AttachmentId, f32>,
    send_queue: Vec<SendQueueItem>,
    send_started_at: Option<Instant>,
    send_sent_until: Option<Instant>,
    conflicts: Vec<ConflictSummary>,
    conflicts_panel_open: bool,
    notifications: Vec<DesktopNotification>,
    unread_notifications: u32,
    notification_policy: NotificationPolicyState,
    network_online: bool,
    search_query: String,
    search_filters_open: bool,
    search_filters_tween: Tween,
    anim_now: Instant,
    filter_unread: bool,
    filter_has_attachment: bool,
    filter_starred: bool,
    draft_to: String,
    draft_cc: String,
    draft_bcc: String,
    show_compose_cc_bcc: bool,
    draft_account_index: usize,
    draft_subject: String,
    draft_body_content: text_editor::Content,
    draft_attachments: Vec<DraftAttachment>,
    draft_seq: u64,
    view_mode: ViewMode,
    inline_reply_open: bool,
    reader_more_menu_open: bool,
    context_thread: Option<ThreadId>,
    pending_mail_action: Option<PendingMailAction>,
    main_window: Option<window::Id>,
    account_window: Option<window::Id>,
    shortcuts_help_visible: bool,
    editing_account_id: Option<AccountId>,
    account_email: String,
    account_imap_host: String,
    account_imap_port: String,
    account_smtp_host: String,
    account_smtp_port: String,
    account_password: String,
    account_auth_type: Option<AuthType>,
    account_oauth_client_id: String,
    account_manual_config: bool,
    account_form_error: Option<String>,
    account_post_save_notice: Option<String>,
    confirm_delete_account: bool,
    pending_delete_identity: Option<IdentityId>,
    identity_name: String,
    identity_email: String,
    account_connection_status: String,
    status: String,
    pub window_size: iced::Size,
    pub narrow_pane_view: NarrowPaneView,
}

pub fn init() -> (App, Task<Message>) {
    let data_dir = default_data_dir();
    let (engine, _join) = spawn_engine(EngineConfig { data_dir });
    let dark_mode = crate::theme::detect_system_dark_mode();

    let app = App {
        engine,
        dark_mode,
        accounts: Vec::new(),
        identities: Vec::new(),
        mailboxes: Vec::new(),
        threads: Vec::new(),
        selected_scope: MailboxScope::UnifiedInbox,
        selected_thread: None,
        selected_body: None,
        selected_render: None,
        trusted_senders: HashSet::new(),
        allowed_remote_image_messages: HashSet::new(),
        pending_link_url: None,
        expanded_quotes: HashSet::new(),
        attachment_preview: None,
        attachment_open: None,
        attachment_transfers: Vec::new(),
        attachment_progress_tweens: HashMap::new(),
        attachment_progress_snapshot: HashMap::new(),
        send_queue: Vec::new(),
        send_started_at: None,
        send_sent_until: None,
        conflicts: Vec::new(),
        conflicts_panel_open: false,
        notifications: Vec::new(),
        unread_notifications: 0,
        notification_policy: NotificationPolicyState {
            quiet: false,
            quiet_until: None,
            suppressed_count: 0,
            last_suppressed_at: None,
            reason: "Notifications enabled".to_string(),
        },
        network_online: true,
        search_query: String::new(),
        search_filters_open: false,
        search_filters_tween: Tween::settled(0.0),
        anim_now: Instant::now(),
        filter_unread: false,
        filter_has_attachment: false,
        filter_starred: false,
        draft_to: String::new(),
        draft_cc: String::new(),
        draft_bcc: String::new(),
        show_compose_cc_bcc: false,
        draft_account_index: 0,
        draft_subject: String::new(),
        draft_body_content: text_editor::Content::new(),
        draft_attachments: Vec::new(),
        draft_seq: 0,
        view_mode: ViewMode::Reader,
        inline_reply_open: false,
        reader_more_menu_open: false,
        context_thread: None,
        pending_mail_action: None,
        main_window: None,
        account_window: None,
        shortcuts_help_visible: false,
        editing_account_id: None,
        account_email: String::new(),
        account_imap_host: String::new(),
        account_imap_port: "993".to_string(),
        account_smtp_host: String::new(),
        account_smtp_port: "587".to_string(),
        account_password: String::new(),
        account_auth_type: None,
        account_oauth_client_id: String::new(),
        account_manual_config: false,
        account_form_error: None,
        account_post_save_notice: None,
        confirm_delete_account: false,
        pending_delete_identity: None,
        identity_name: String::new(),
        identity_email: String::new(),
        account_connection_status: String::new(),
        status: "Ready".to_string(),
        window_size: iced::Size::new(1280.0, 820.0),
        narrow_pane_view: NarrowPaneView::List,
    };

    let (_, open_main) = window::open(window::Settings {
        size: iced::Size::new(1280.0, 820.0),
        min_size: Some(iced::Size::new(760.0, 540.0)),
        position: window::Position::Centered,
        ..Default::default()
    });

    (
        app,
        open_main.map(|id| Message::WindowOpened(WindowKind::Main, id)),
    )
}

pub fn update(app: &mut App, message: Message) -> Task<Message> {
    match message {
        Message::Noop => Task::none(),
        Message::SyncNow => {
            let engine = app.engine.clone();
            let account_ids = enabled_account_ids(app);
            if account_ids.is_empty() {
                app.status = "No enabled accounts to sync".to_string();
                return Task::none();
            }
            app.status = "Syncing…".to_string();
            Task::perform(
                async move {
                    for account_id in account_ids {
                        let _ = engine.send(EngineCommand::SyncNow(account_id)).await;
                    }
                },
                |_| Message::Noop,
            )
        }
        Message::EngineEvent(event) => handle_engine_event(app, event),
        Message::WindowOpened(kind, id) => {
            match kind {
                WindowKind::Main => app.main_window = Some(id),
                WindowKind::AccountSettings => app.account_window = Some(id),
            }
            Task::none()
        }
        Message::WindowClosed(id) => {
            if app.account_window == Some(id) {
                app.account_window = None;
                app.confirm_delete_account = false;
                app.pending_delete_identity = None;
            }
            if app.main_window == Some(id) {
                app.main_window = None;
                let flush = flush_pending_mail_action(app);
                return Task::batch([flush, iced::exit()]);
            }
            Task::none()
        }
        Message::SelectMailboxScope(scope) => {
            app.selected_scope = scope.clone();
            app.selected_body = None;
            app.selected_render = None;
            app.attachment_preview = None;
            app.attachment_open = None;
            app.selected_thread = None;
            app.narrow_pane_view = NarrowPaneView::List;
            app.view_mode = ViewMode::Reader;
            app.inline_reply_open = false;
            app.reader_more_menu_open = false;
            app.context_thread = None;
            app.status = format!("Viewing {}", scope.title());

            if matches!(scope, MailboxScope::EmptyRole(_)) {
                app.threads.clear();
                return Task::none();
            }

            dispatch_list_threads(app)
        }
        Message::AddAccount => {
            app.editing_account_id = None;
            reset_account_form(app);
            app.context_thread = None;
            app.status = "Add a new mail account".to_string();
            open_account_window(app)
        }
        Message::OpenSettings => {
            if let Some(first_real) = app
                .accounts
                .iter()
                .find(|account| account.id.0 != "local-demo")
                .or_else(|| app.accounts.first())
                .cloned()
            {
                return update(app, Message::EditAccount(first_real.id));
            }
            update(app, Message::AddAccount)
        }
        Message::Compose => {
            app.view_mode = ViewMode::Compose;
            app.shortcuts_help_visible = false;
            app.inline_reply_open = false;
            app.reader_more_menu_open = false;
            app.context_thread = None;
            app.narrow_pane_view = NarrowPaneView::Detail;
            app.draft_to.clear();
            app.draft_cc.clear();
            app.draft_bcc.clear();
            app.show_compose_cc_bcc = false;
            app.draft_subject.clear();
            app.draft_body_content = text_editor::Content::new();
            app.draft_attachments.clear();
            app.status = "Composing new message".to_string();
            Task::none()
        }
        Message::ComposeReply => {
            if let Some(body) = app.selected_body.as_ref() {
                let reply_to = body.from.clone();
                let subject = reply_subject(&body.subject);
                let plain = plain_text_for_quote(body, app.selected_render.as_ref());
                let text_body = format!(
                    "\n\nOn an earlier message, {} wrote:\n> {}",
                    body.from,
                    plain.replace('\n', "\n> ")
                );
                app.view_mode = ViewMode::Compose;
                app.shortcuts_help_visible = false;
                app.inline_reply_open = false;
                app.reader_more_menu_open = false;
                app.context_thread = None;
                app.narrow_pane_view = NarrowPaneView::Detail;
                app.draft_to = reply_to;
                app.draft_cc.clear();
                app.draft_bcc.clear();
                app.show_compose_cc_bcc = false;
                app.draft_subject = subject;
                app.draft_body_content = text_editor::Content::with_text(&text_body);
                app.draft_attachments.clear();
                app.status = "Reply draft ready".to_string();
            } else {
                app.status = "Select a message to reply".to_string();
            }
            Task::none()
        }
        Message::ComposeReplyAll => {
            if let Some(body) = app.selected_body.as_ref() {
                let self_email = active_account_email(app).to_ascii_lowercase();
                let mut cc_list = Vec::new();
                for recipient in &body.to {
                    let trimmed = recipient.trim();
                    if !trimmed.is_empty()
                        && !trimmed.eq_ignore_ascii_case(&body.from)
                        && !trimmed.to_ascii_lowercase().contains(&self_email)
                    {
                        cc_list.push(trimmed.to_string());
                    }
                }
                let subject = reply_subject(&body.subject);
                let plain = plain_text_for_quote(body, app.selected_render.as_ref());
                let text_body = format!(
                    "\n\nOn an earlier message, {} wrote:\n> {}",
                    body.from,
                    plain.replace('\n', "\n> ")
                );
                app.view_mode = ViewMode::Compose;
                app.shortcuts_help_visible = false;
                app.inline_reply_open = false;
                app.reader_more_menu_open = false;
                app.context_thread = None;
                app.narrow_pane_view = NarrowPaneView::Detail;
                app.draft_to = body.from.clone();
                app.draft_cc = cc_list.join(", ");
                app.draft_bcc.clear();
                app.show_compose_cc_bcc = !app.draft_cc.is_empty();
                app.draft_subject = subject;
                app.draft_body_content = text_editor::Content::with_text(&text_body);
                app.draft_attachments.clear();
                app.status = "Reply-all draft ready".to_string();
            } else {
                app.status = "Select a message to reply".to_string();
            }
            Task::none()
        }
        Message::ComposeForward => {
            if let Some(body) = app.selected_body.as_ref() {
                let subject = if body.subject.to_ascii_lowercase().starts_with("fwd:") {
                    body.subject.clone()
                } else {
                    format!("Fwd: {}", body.subject)
                };
                let plain = plain_text_for_quote(body, app.selected_render.as_ref());
                let text_body = format!(
                    "\n\n---------- Forwarded message ----------\nFrom: {}\nTo: {}\nSubject: {}\n\n{}",
                    body.from,
                    body.to.join(", "),
                    body.subject,
                    plain
                );
                let carried_attachments: Vec<DraftAttachment> = body
                    .attachments
                    .iter()
                    .filter(|att| !att.inline)
                    .filter_map(|att| {
                        let path = att.blob_path.as_ref()?;
                        let meta = std::fs::metadata(path).ok()?;
                        if !meta.is_file() {
                            return None;
                        }
                        Some(DraftAttachment {
                            path: path.clone(),
                            filename: att.filename.clone(),
                            mime_type: att.mime_type.clone(),
                            size: meta.len(),
                        })
                    })
                    .collect();
                let carried_count = carried_attachments.len();
                app.view_mode = ViewMode::Compose;
                app.shortcuts_help_visible = false;
                app.inline_reply_open = false;
                app.reader_more_menu_open = false;
                app.context_thread = None;
                app.narrow_pane_view = NarrowPaneView::Detail;
                app.draft_to.clear();
                app.draft_cc.clear();
                app.draft_bcc.clear();
                app.show_compose_cc_bcc = false;
                app.draft_subject = subject;
                app.draft_body_content = text_editor::Content::with_text(&text_body);
                app.draft_attachments = carried_attachments;
                app.status = if carried_count > 0 {
                    format!(
                        "Forward draft ready ({carried_count} attachment{} included)",
                        if carried_count == 1 { "" } else { "s" }
                    )
                } else {
                    "Forward draft ready".to_string()
                };
            } else {
                app.status = "Select a message to forward".to_string();
            }
            Task::none()
        }
        Message::CloseCompose => {
            app.view_mode = ViewMode::Reader;
            app.status = "Returned to reader".to_string();
            Task::none()
        }
        Message::ToggleReaderMoreMenu => {
            app.reader_more_menu_open = !app.reader_more_menu_open;
            Task::none()
        }
        Message::ToggleShortcutsHelp => {
            app.shortcuts_help_visible = !app.shortcuts_help_visible;
            app.reader_more_menu_open = false;
            app.context_thread = None;
            Task::none()
        }
        Message::ToggleDarkMode => {
            app.dark_mode = !app.dark_mode;
            app.status = if app.dark_mode {
                "Switched to Dark Mode".to_string()
            } else {
                "Switched to Light Mode".to_string()
            };
            Task::none()
        }
        Message::ReplyInline => {
            if let Some(body) = app.selected_body.as_ref() {
                let reply_to = body.from.clone();
                let subject = reply_subject(&body.subject);
                app.view_mode = ViewMode::Reader;
                app.shortcuts_help_visible = false;
                app.inline_reply_open = true;
                app.reader_more_menu_open = false;
                app.context_thread = None;
                app.draft_to = reply_to;
                app.draft_subject = subject;
                app.draft_body_content = text_editor::Content::new();
                app.status = "Quick reply ready".to_string();
            } else {
                app.status = "Select a message to reply".to_string();
            }
            Task::none()
        }
        Message::CloseInlineReply => {
            app.inline_reply_open = false;
            app.status = "Reply closed".to_string();
            Task::none()
        }
        Message::CancelActivePanel => {
            if app.pending_link_url.is_some() {
                app.pending_link_url = None;
                app.status = "Cancelled opening external link".to_string();
            } else if app.reader_more_menu_open {
                app.reader_more_menu_open = false;
            } else if app.shortcuts_help_visible {
                app.shortcuts_help_visible = false;
            } else if app.confirm_delete_account {
                app.confirm_delete_account = false;
            } else if app.pending_delete_identity.is_some() {
                app.pending_delete_identity = None;
            } else if app.account_window.is_some() {
                app.status = "Account settings closed".to_string();
                return close_account_window(app);
            } else if app.conflicts_panel_open {
                app.conflicts_panel_open = false;
            } else if app.context_thread.is_some() {
                app.context_thread = None;
            } else if app.inline_reply_open {
                app.inline_reply_open = false;
            } else if app.view_mode == ViewMode::Compose {
                app.view_mode = ViewMode::Reader;
            }
            Task::none()
        }
        Message::ArchiveSelected => stage_mail_action(app, PendingMailActionKind::Archive),
        Message::TrashSelected => stage_mail_action(app, PendingMailActionKind::Trash),
        Message::UndoPendingAction => {
            if let Some(pending) = app.pending_mail_action.take() {
                let thread_id = pending.thread_id.clone();
                app.selected_thread = Some(thread_id.clone());
                app.status = "Action undone".to_string();
                let engine = app.engine.clone();
                return Task::perform(
                    async move {
                        let _ = engine.send(EngineCommand::LoadThread(thread_id)).await;
                    },
                    |_| Message::Noop,
                );
            }
            Task::none()
        }
        Message::AnimationTick(now) => {
            app.anim_now = now;
            if let Some(until) = app.send_sent_until
                && now >= until
            {
                app.send_sent_until = None;
            }
            refresh_attachment_progress_snapshot(app, now);
            if let Some(pending) = app.pending_mail_action.as_mut() {
                let elapsed = now.saturating_duration_since(pending.started_at);
                if elapsed >= pending.duration {
                    return flush_pending_mail_action(app);
                }
                let remaining_secs = (pending.duration - elapsed).as_secs_f32().ceil() as u8;
                pending.seconds_remaining = remaining_secs.max(1);
            }
            Task::none()
        }
        Message::MarkReadSelected => {
            if app.view_mode == ViewMode::Reader
                && let Some(body) = app.selected_body.as_ref()
            {
                let is_unread = app
                    .threads
                    .iter()
                    .any(|t| t.id == body.thread_id && t.unread);
                let target_read = is_unread;
                let engine = app.engine.clone();
                let message_id = body.id.clone();
                app.status = if target_read {
                    "Marked as read".to_string()
                } else {
                    "Marked as unread".to_string()
                };
                return Task::perform(
                    async move {
                        let _ = engine
                            .send(EngineCommand::MarkRead(message_id, target_read))
                            .await;
                    },
                    |_| Message::Noop,
                );
            }
            Task::none()
        }
        Message::SearchChanged(query) => {
            app.search_query = query;
            dispatch_list_threads(app)
        }
        Message::ClearSearch => {
            app.search_query.clear();
            app.filter_unread = false;
            app.filter_has_attachment = false;
            app.filter_starred = false;
            sync_search_filters_tween(app);
            app.status = "Search cleared".to_string();
            dispatch_list_threads(app)
        }
        Message::ToggleSearchFilters => {
            app.search_filters_open = !app.search_filters_open;
            sync_search_filters_tween(app);
            Task::none()
        }
        Message::ToggleFilterUnread => {
            app.filter_unread = !app.filter_unread;
            sync_search_filters_tween(app);
            dispatch_list_threads(app)
        }
        Message::ToggleFilterAttachment => {
            app.filter_has_attachment = !app.filter_has_attachment;
            sync_search_filters_tween(app);
            dispatch_list_threads(app)
        }
        Message::ToggleFilterStarred => {
            app.filter_starred = !app.filter_starred;
            sync_search_filters_tween(app);
            dispatch_list_threads(app)
        }
        Message::SelectThread(thread_id) => {
            app.selected_thread = Some(thread_id.clone());
            app.narrow_pane_view = NarrowPaneView::Detail;
            app.view_mode = ViewMode::Reader;
            app.shortcuts_help_visible = false;
            app.inline_reply_open = false;
            app.reader_more_menu_open = false;
            app.context_thread = None;
            app.attachment_preview = None;
            app.attachment_open = None;
            let engine = app.engine.clone();
            Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::LoadThread(thread_id)).await;
                },
                |_| Message::Noop,
            )
        }
        Message::DraftToChanged(value) => {
            app.draft_to = value;
            Task::none()
        }
        Message::DraftCcChanged(value) => {
            app.draft_cc = value;
            Task::none()
        }
        Message::DraftBccChanged(value) => {
            app.draft_bcc = value;
            Task::none()
        }
        Message::ToggleComposeCcBcc => {
            app.show_compose_cc_bcc = !app.show_compose_cc_bcc;
            Task::none()
        }
        Message::CycleDraftAccount => {
            if !app.accounts.is_empty() {
                app.draft_account_index = (app.draft_account_index + 1) % app.accounts.len();
            }
            Task::none()
        }
        Message::DraftSubjectChanged(value) => {
            app.draft_subject = value;
            Task::none()
        }
        Message::DraftBodyEdited(action) => {
            app.draft_body_content.perform(action);
            Task::none()
        }
        Message::PickDraftAttachments => {
            app.status = "Choose file(s) to attach…".to_string();
            Task::perform(
                pick_draft_attachment_files(),
                Message::DraftAttachmentsPicked,
            )
        }
        Message::DraftAttachmentsPicked(result) => {
            match result {
                Ok(files) if files.is_empty() => {
                    app.status = "No files attached".to_string();
                }
                Ok(files) => {
                    let mut added = 0usize;
                    for file in files {
                        if !app
                            .draft_attachments
                            .iter()
                            .any(|existing| existing.path == file.path)
                        {
                            app.draft_attachments.push(file);
                            added += 1;
                        }
                    }
                    app.status = if added > 0 {
                        format!(
                            "Attached {added} file{} ({} total)",
                            if added == 1 { "" } else { "s" },
                            app.draft_attachments.len()
                        )
                    } else {
                        "Selected file(s) already attached".to_string()
                    };
                }
                Err(error) => {
                    app.status = error;
                }
            }
            Task::none()
        }
        Message::RemoveDraftAttachment(index) => {
            if index < app.draft_attachments.len() {
                let removed = app.draft_attachments.remove(index);
                app.status = format!("Removed attachment {}", removed.filename);
            }
            Task::none()
        }
        Message::SendDraft => {
            if app.draft_to.trim().is_empty() {
                app.status = "Add at least one recipient before sending".to_string();
                Task::none()
            } else {
                app.draft_seq = app.draft_seq.saturating_add(1);
                let draft_id = next_draft_id(app.draft_seq);
                let body_text = app.draft_body_content.text();
                let draft = DraftMessage {
                    id: draft_id,
                    account_id: selected_draft_account_id(app),
                    to: split_csv(&app.draft_to),
                    cc: split_csv(&app.draft_cc),
                    bcc: split_csv(&app.draft_bcc),
                    subject: app.draft_subject.clone(),
                    body: body_text,
                    attachments: Vec::new(),
                    files: app.draft_attachments.clone(),
                };
                let engine = app.engine.clone();
                app.inline_reply_open = false;
                if app.network_online {
                    let now = Instant::now();
                    app.anim_now = now;
                    app.send_started_at = Some(now);
                    app.send_sent_until = None;
                }
                app.status = if app.network_online {
                    "Sending message (5s Undo available)…".to_string()
                } else {
                    "Saved to Outbox".to_string()
                };
                Task::perform(
                    async move {
                        let _ = engine.send(EngineCommand::SaveDraft(draft)).await;
                    },
                    |_| Message::Noop,
                )
            }
        }
        Message::RetrySend(draft_id) => {
            let engine = app.engine.clone();
            app.status = "Retrying send…".to_string();
            Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::RetrySend(draft_id)).await;
                },
                |_| Message::Noop,
            )
        }
        Message::CancelSend(draft_id) => {
            let engine = app.engine.clone();
            app.send_started_at = None;
            app.status = "Send cancelled".to_string();
            Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::CancelSend(draft_id)).await;
                },
                |_| Message::Noop,
            )
        }
        Message::PreviewAttachment(attachment_id) => {
            let engine = app.engine.clone();
            app.status = "Loading attachment preview…".to_string();
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::PreviewAttachment(attachment_id))
                        .await;
                },
                |_| Message::Noop,
            )
        }
        Message::OpenAttachment(attachment_id) => {
            let engine = app.engine.clone();
            app.status = "Checking attachment safety policy…".to_string();
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::OpenAttachment(attachment_id))
                        .await;
                },
                |_| Message::Noop,
            )
        }
        Message::ConfirmOpenAttachment(attachment_id) => {
            let engine = app.engine.clone();
            app.status = "Opening attachment…".to_string();
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::ConfirmOpenAttachment(attachment_id))
                        .await;
                },
                |_| Message::Noop,
            )
        }
        Message::DownloadAttachment(attachment_id) => {
            let engine = app.engine.clone();
            app.status = "Downloading attachment…".to_string();
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::DownloadAttachment(attachment_id))
                        .await;
                },
                |_| Message::Noop,
            )
        }
        Message::CancelAttachmentDownload(attachment_id) => {
            let engine = app.engine.clone();
            app.status = "Download cancelled".to_string();
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::CancelAttachmentDownload(attachment_id))
                        .await;
                },
                |_| Message::Noop,
            )
        }
        Message::RetryAttachmentDownload(attachment_id) => {
            let engine = app.engine.clone();
            app.status = "Retrying attachment download…".to_string();
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::RetryAttachmentDownload(attachment_id))
                        .await;
                },
                |_| Message::Noop,
            )
        }
        Message::ProbeNetwork => {
            let engine = app.engine.clone();
            Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::ProbeNetwork).await;
                },
                |_| Message::Noop,
            )
        }
        Message::DismissAttachmentNotice => {
            app.attachment_preview = None;
            app.attachment_open = None;
            Task::none()
        }
        Message::OpenInBrowser(message_id) => {
            app.reader_more_menu_open = false;
            let engine = app.engine.clone();
            app.status = "Opening offline Safe HTML preview in browser".to_string();
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::OpenMessageInBrowser(message_id))
                        .await;
                },
                |_| Message::Noop,
            )
        }
        Message::LinkClicked(url) => {
            app.pending_link_url = Some(url);
            app.status = "Review external link before opening".to_string();
            Task::none()
        }
        Message::ConfirmOpenLink(url) => {
            app.pending_link_url = None;
            let engine = app.engine.clone();
            app.status = "Opened link in default browser".to_string();
            Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::OpenExternalLink(url)).await;
                },
                |_| Message::Noop,
            )
        }
        Message::DismissLinkConfirm => {
            app.pending_link_url = None;
            app.status = "Cancelled opening external link".to_string();
            Task::none()
        }
        Message::AllowRemoteImagesOnce(message_id) => {
            app.allowed_remote_image_messages.insert(message_id);
            refresh_selected_render_tree(app);
            app.status = "Remote images allowed for this message".to_string();
            Task::none()
        }
        Message::SetSenderTrusted(sender, trusted) => {
            if let Some(normalized) = normalize_sender_email(&sender) {
                if trusted {
                    app.trusted_senders.insert(normalized);
                } else {
                    app.trusted_senders.remove(&normalized);
                }
            }
            refresh_selected_render_tree(app);
            let engine = app.engine.clone();
            app.status = if trusted {
                "Sender added to trusted list".to_string()
            } else {
                "Sender removed from trusted list".to_string()
            };
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::SetSenderTrusted { sender, trusted })
                        .await;
                },
                |_| Message::Noop,
            )
        }
        Message::ToggleQuoteCollapsed(index) => {
            if !app.expanded_quotes.insert(index) {
                app.expanded_quotes.remove(&index);
            }
            Task::none()
        }
        Message::ClearNotifications => {
            app.notifications.clear();
            app.unread_notifications = 0;
            app.status = "Notifications cleared".to_string();
            Task::none()
        }
        Message::ToggleConflictsPanel => {
            app.conflicts_panel_open = !app.conflicts_panel_open;
            Task::none()
        }
        Message::ResolveConflict(message_id, resolution) => {
            let engine = app.engine.clone();
            app.status = "Resolving sync conflict…".to_string();
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::ResolveConflict(message_id, resolution))
                        .await;
                },
                |_| Message::Noop,
            )
        }
        Message::AccountEmailChanged(value) => {
            app.account_email = value;
            app.account_form_error = None;
            apply_smart_account_defaults(app);
            Task::none()
        }
        Message::AccountImapHostChanged(value) => {
            app.account_manual_config = true;
            app.account_imap_host = value;
            app.account_form_error = None;
            Task::none()
        }
        Message::AccountImapPortChanged(value) => {
            app.account_manual_config = true;
            app.account_imap_port = value;
            app.account_form_error = None;
            Task::none()
        }
        Message::AccountSmtpHostChanged(value) => {
            app.account_manual_config = true;
            app.account_smtp_host = value;
            app.account_form_error = None;
            Task::none()
        }
        Message::AccountSmtpPortChanged(value) => {
            app.account_manual_config = true;
            app.account_smtp_port = value;
            app.account_form_error = None;
            Task::none()
        }
        Message::AccountPasswordChanged(value) => {
            app.account_password = value;
            app.account_form_error = None;
            Task::none()
        }
        Message::AccountAuthTypeChanged(auth_type) => {
            app.account_auth_type = Some(auth_type);
            app.account_form_error = None;
            Task::none()
        }
        Message::AccountOAuthClientIdChanged(value) => {
            app.account_oauth_client_id = value;
            app.account_form_error = None;
            Task::none()
        }
        Message::AccountManualConfigToggled(value) => {
            app.account_manual_config = value;
            if provider_defaults_for_email(&app.account_email).is_some() {
                apply_smart_account_defaults(app);
            }
            Task::none()
        }
        Message::SaveAccount => match account_config_from_form(app) {
            Ok(account) => {
                if app.editing_account_id.is_none()
                    && matches!(account.auth_type, AuthType::Password)
                    && app.account_password.trim().is_empty()
                {
                    let error = "Enter the mailbox password or app password".to_string();
                    app.account_form_error = Some(error.clone());
                    app.status = error;
                    return Task::none();
                }
                app.account_form_error = None;
                app.account_post_save_notice = None;
                let engine = app.engine.clone();
                let password_secret = account_password_secret(app, &account);
                app.status = if app.editing_account_id.is_some() {
                    "Updating account…".to_string()
                } else {
                    "Saving account…".to_string()
                };
                Task::perform(
                    async move {
                        if let Some(secret) = password_secret {
                            let _ = engine
                                .send(EngineCommand::SaveCredentialSecret(secret))
                                .await;
                        }
                        let _ = engine.send(EngineCommand::SaveAccount(account)).await;
                    },
                    |_| Message::Noop,
                )
            }
            Err(error) => {
                app.account_form_error = Some(error.clone());
                app.status = error;
                Task::none()
            }
        },
        Message::TestAccountConnection => match account_config_from_form(app) {
            Ok(account) => {
                app.account_form_error = None;
                let engine = app.engine.clone();
                let password_secret = account_password_secret(app, &account);
                app.account_connection_status = "Testing IMAP and SMTP authentication…".to_string();
                app.status = "Testing account connection…".to_string();
                Task::perform(
                    async move {
                        let _ = engine
                            .send(EngineCommand::TestAccountConnection {
                                account,
                                secret: password_secret,
                            })
                            .await;
                    },
                    |_| Message::Noop,
                )
            }
            Err(error) => {
                app.account_form_error = Some(error.clone());
                app.account_connection_status = error.clone();
                app.status = error;
                Task::none()
            }
        },
        Message::BeginOAuth2(account_id) => {
            app.account_form_error = None;
            let engine = app.engine.clone();
            app.status = "Preparing OAuth2 authorization…".to_string();
            Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::BeginOAuth2(account_id)).await;
                },
                |_| Message::Noop,
            )
        }
        Message::EditAccount(account_id) => {
            if let Some(account) = app
                .accounts
                .iter()
                .find(|account| account.id == account_id)
                .cloned()
            {
                let provider_defaults = provider_defaults_for_email(&account.email);
                let manual_config = provider_defaults
                    .as_ref()
                    .map(|defaults| {
                        account.provider != defaults.provider
                            || !endpoint_matches_or_is_stale_guess(
                                &account.imap_host,
                                account.imap_port,
                                defaults.imap_host,
                                defaults.imap_port,
                            )
                            || !endpoint_matches_or_is_stale_guess(
                                &account.smtp_host,
                                account.smtp_port,
                                defaults.smtp_host,
                                defaults.smtp_port,
                            )
                    })
                    .unwrap_or(true);
                app.editing_account_id = Some(account.id);
                app.account_email = account.email;
                app.account_imap_host = account.imap_host;
                app.account_imap_port = account.imap_port.to_string();
                app.account_smtp_host = account.smtp_host;
                app.account_smtp_port = account.smtp_port.to_string();
                app.account_auth_type = Some(account.auth_type);
                app.account_oauth_client_id = account.oauth_client_id.unwrap_or_default();
                app.account_manual_config = manual_config;
                if !app.account_manual_config {
                    apply_smart_account_defaults(app);
                }
                app.account_password.clear();
                app.identity_name.clear();
                app.identity_email.clear();
                app.account_connection_status.clear();
                app.account_form_error = None;
                app.account_post_save_notice = None;
                app.confirm_delete_account = false;
                app.pending_delete_identity = None;
                return open_account_window(app);
            }
            app.status = "Account no longer exists".to_string();
            Task::none()
        }
        Message::ToggleAccountEnabled(account_id, enabled) => {
            let engine = app.engine.clone();
            app.status = if enabled {
                "Account enabled".to_string()
            } else {
                "Account disabled".to_string()
            };
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::SetAccountEnabled(account_id, enabled))
                        .await;
                },
                |_| Message::Noop,
            )
        }
        Message::RequestDeleteAccount => {
            app.confirm_delete_account = true;
            Task::none()
        }
        Message::CancelDeleteAccount => {
            app.confirm_delete_account = false;
            Task::none()
        }
        Message::ConfirmDeleteAccount(account_id) => {
            app.confirm_delete_account = false;
            app.editing_account_id = None;
            reset_account_form(app);
            let engine = app.engine.clone();
            app.status = "Account removed".to_string();
            let close_task = close_account_window(app);
            let delete_task = Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::DeleteAccount(account_id)).await;
                },
                |_| Message::Noop,
            );
            Task::batch([close_task, delete_task])
        }
        Message::IdentityNameChanged(value) => {
            app.identity_name = value;
            app.account_form_error = None;
            Task::none()
        }
        Message::IdentityEmailChanged(value) => {
            app.identity_email = value;
            app.account_form_error = None;
            Task::none()
        }
        Message::SaveIdentity => match identity_config_from_form(app) {
            Ok(identity) => {
                app.account_form_error = None;
                let engine = app.engine.clone();
                app.status = "Saving sending alias…".to_string();
                Task::perform(
                    async move {
                        let _ = engine.send(EngineCommand::SaveIdentity(identity)).await;
                    },
                    |_| Message::Noop,
                )
            }
            Err(error) => {
                app.account_form_error = Some(error.clone());
                app.status = error;
                Task::none()
            }
        },
        Message::RequestDeleteIdentity(identity_id) => {
            app.pending_delete_identity = Some(identity_id);
            Task::none()
        }
        Message::CancelDeleteIdentity => {
            app.pending_delete_identity = None;
            Task::none()
        }
        Message::ConfirmDeleteIdentity(identity_id) => {
            app.pending_delete_identity = None;
            let engine = app.engine.clone();
            app.status = "Alias removed".to_string();
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::DeleteIdentity(identity_id))
                        .await;
                },
                |_| Message::Noop,
            )
        }
        Message::SelectNextThread => select_relative_thread(app, 1),
        Message::SelectPreviousThread => select_relative_thread(app, -1),
        Message::OpenSelectedThreadContext => {
            if let Some(thread_id) = app.selected_thread.clone() {
                app.context_thread = Some(thread_id);
            } else {
                app.status = "Select a message for quick actions".to_string();
            }
            Task::none()
        }
        Message::OpenThreadContext(thread_id) => {
            app.context_thread = Some(thread_id.clone());
            app.view_mode = ViewMode::Reader;
            app.inline_reply_open = false;
            app.selected_thread = Some(thread_id.clone());
            app.attachment_preview = None;
            app.attachment_open = None;
            let engine = app.engine.clone();
            Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::LoadThread(thread_id)).await;
                },
                |_| Message::Noop,
            )
        }
        Message::CloseThreadContext => {
            app.context_thread = None;
            Task::none()
        }
        Message::WindowResized(id, size) => {
            if app.main_window == Some(id) {
                app.window_size = size;
            }
            Task::none()
        }
        Message::KeyPressed {
            key,
            modifiers,
            captured,
            window_id,
        } => handle_key_press(app, key, modifiers, captured, window_id),
        Message::ShowNarrowList => {
            app.narrow_pane_view = NarrowPaneView::List;
            Task::none()
        }
        Message::ReconnectRequested => {
            let engine = app.engine.clone();
            let account_ids = enabled_account_ids(app);
            app.network_online = true;
            app.status = "Online — syncing mail".to_string();
            Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::SetNetworkOnline(true)).await;
                    let _ = engine.send(EngineCommand::RunDueSendQueue).await;
                    for account_id in account_ids {
                        let _ = engine.send(EngineCommand::SyncNow(account_id)).await;
                    }
                },
                |_| Message::Noop,
            )
        }
        Message::WorkOfflineRequested => {
            let engine = app.engine.clone();
            app.network_online = false;
            app.status = "Working offline".to_string();
            Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::SetNetworkOnline(false)).await;
                },
                |_| Message::Noop,
            )
        }
    }
}

pub fn subscription(app: &App) -> Subscription<Message> {
    let mut receiver = app.engine.subscribe();

    let engine_events = Subscription::run_with_id(
        "courier-engine-events",
        iced::stream::channel(100, move |mut output| async move {
            loop {
                match receiver.recv().await {
                    Ok(event) => {
                        let _ = output.send(Message::EngineEvent(event)).await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }),
    );

    let ui_events = iced::event::listen_with(|event, status, window_id| match event {
        iced::Event::Window(window::Event::Resized(size)) => {
            Some(Message::WindowResized(window_id, size))
        }
        iced::Event::Keyboard(iced::keyboard::Event::KeyPressed { key, modifiers, .. }) => {
            Some(Message::KeyPressed {
                key,
                modifiers,
                captured: status == iced::event::Status::Captured,
                window_id,
            })
        }
        _ => None,
    });

    let mut subscriptions = vec![
        engine_events,
        ui_events,
        iced::time::every(Duration::from_secs(60)).map(|_| Message::ProbeNetwork),
        window::close_events().map(Message::WindowClosed),
    ];

    if has_active_animations(app) {
        subscriptions.push(
            iced::time::every(Duration::from_millis(33))
                .map(|_| Message::AnimationTick(Instant::now())),
        );
    }

    Subscription::batch(subscriptions)
}

pub fn view(app: &App, id: window::Id) -> Element<'_, Message> {
    if app.account_window == Some(id) {
        return account_settings_window(app);
    }

    main_window_view(app)
}

pub fn title(app: &App, id: window::Id) -> String {
    if app.account_window == Some(id) {
        "Courier Settings".to_string()
    } else {
        "Courier".to_string()
    }
}

pub fn theme(app: &App, _id: window::Id) -> Theme {
    crate::theme::iced_theme(app.dark_mode)
}

fn palette_for(app: &App) -> Palette {
    crate::theme::palette(app.dark_mode)
}

fn main_window_view(app: &App) -> Element<'_, Message> {
    let palette = palette_for(app);
    let narrow = app.window_size.width <= crate::theme::NARROW_BREAKPOINT;

    let pending_hidden_thread = app
        .pending_mail_action
        .as_ref()
        .map(|pending| &pending.thread_id);

    let visible_threads: Vec<&ThreadSummary> = app
        .threads
        .iter()
        .filter(|thread| pending_hidden_thread != Some(&thread.id))
        .collect();

    let mailboxes = crate::views::mailbox_list::view(&app.mailboxes, &app.selected_scope, palette);

    let sidebar_content = scrollable(
        column![sidebar_accounts(app, palette), mailboxes]
            .spacing(8)
            .padding(iced::Padding {
                top: 8.0,
                right: 8.0,
                bottom: 16.0,
                left: 8.0,
            }),
    )
    .height(Length::Fill);

    let has_active_filters = app.filter_unread || app.filter_has_attachment || app.filter_starred;
    let mut thread_column = column![
        container(crate::components::search::view(
            &app.search_query,
            app.search_filters_open,
            has_active_filters,
            palette,
        ))
        .padding(iced::Padding {
            top: 10.0,
            right: 12.0,
            bottom: 8.0,
            left: 12.0,
        }),
    ]
    .spacing(0)
    .height(Length::Fill);

    let filter_progress = app.search_filters_tween.value_at(app.anim_now);
    if filter_progress > 0.01 {
        let strip_height = (34.0 * filter_progress).max(1.0);
        thread_column = thread_column.push(
            container(
                row![
                    crate::components::action_bar::filter_chip(
                        "Unread",
                        app.filter_unread,
                        Message::ToggleFilterUnread,
                        palette,
                    ),
                    crate::components::action_bar::filter_chip(
                        "Attachments",
                        app.filter_has_attachment,
                        Message::ToggleFilterAttachment,
                        palette,
                    ),
                    crate::components::action_bar::filter_chip(
                        "Starred",
                        app.filter_starred,
                        Message::ToggleFilterStarred,
                        palette,
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .height(Length::Fixed(strip_height))
            .clip(true)
            .padding(iced::Padding {
                top: 0.0,
                right: 12.0,
                bottom: (8.0 * filter_progress).round(),
                left: 12.0,
            }),
        );
    }

    if let Some(context_thread) = app.context_thread.as_ref() {
        thread_column = thread_column.push(thread_context_menu(app, context_thread, palette));
    }

    thread_column = thread_column.push(crate::views::thread_list::view(
        crate::views::thread_list::ThreadListViewState {
            threads: visible_threads,
            accounts: &app.accounts,
            selected_thread: app.selected_thread.as_ref(),
            title: app.selected_scope.title(),
            is_unified_inbox: matches!(app.selected_scope, MailboxScope::UnifiedInbox),
            has_search_or_filters: !app.search_query.trim().is_empty() || has_active_filters,
            empty_role_missing: matches!(app.selected_scope, MailboxScope::EmptyRole(_)),
            palette,
        },
    ));

    let detail_content: Element<'_, Message> = if app.shortcuts_help_visible {
        shortcuts_help_overlay(palette)
    } else if app.view_mode == ViewMode::Compose {
        let from_display = active_account_email(app);
        crate::views::composer::view(crate::views::composer::ComposerViewState {
            from_display,
            can_cycle_from: app.accounts.len() > 1,
            to: &app.draft_to,
            cc: &app.draft_cc,
            bcc: &app.draft_bcc,
            show_cc_bcc: app.show_compose_cc_bcc,
            subject: &app.draft_subject,
            body_content: &app.draft_body_content,
            attachments: &app.draft_attachments,
            send_queue: &app.send_queue,
            network_online: app.network_online,
            palette,
        })
    } else {
        let account_display = (app.accounts.len() > 1)
            .then(|| {
                app.selected_thread
                    .as_ref()
                    .and_then(|thread_id| app.threads.iter().find(|t| t.id == *thread_id))
                    .and_then(|thread| app.accounts.iter().find(|a| a.id == thread.account_id))
                    .map(|account| account.email.clone())
            })
            .flatten();

        let mut reader_col = column![].height(Length::Fill).width(Length::Fill);

        if app.reader_more_menu_open && app.selected_body.is_some() {
            reader_col = reader_col
                .push(reader_overflow_strip(app, palette))
                .push(crate::components::surface::divider(palette));
        }

        reader_col = reader_col.push(crate::views::reader::view(
            crate::views::reader::ReaderViewState {
                body: app.selected_body.as_ref(),
                render_tree: app.selected_render.as_ref(),
                attachment_preview: app.attachment_preview.as_ref(),
                attachment_open: app.attachment_open.as_ref(),
                attachment_transfers: &app.attachment_transfers,
                attachment_progress_overrides: &app.attachment_progress_snapshot,
                inline_reply_open: app.inline_reply_open,
                draft_to: &app.draft_to,
                draft_subject: &app.draft_subject,
                draft_body_content: &app.draft_body_content,
                account_display,
                network_online: app.network_online,
                sender_trusted: app
                    .selected_body
                    .as_ref()
                    .is_some_and(|body| is_sender_trusted(app, &body.from)),
                pending_link_url: app.pending_link_url.as_deref(),
                expanded_quotes: &app.expanded_quotes,
                palette,
            },
        ));
        reader_col.into()
    };

    let split_view = if !narrow {
        row![
            crate::components::surface::sidebar_pane(sidebar_content, palette)
                .width(Length::Fixed(crate::theme::SIDEBAR_WIDTH)),
            crate::components::surface::vertical_divider(palette),
            crate::components::surface::content_pane(thread_column, palette)
                .width(Length::Fixed(crate::theme::THREAD_LIST_WIDTH)),
            crate::components::surface::vertical_divider(palette),
            crate::components::surface::content_pane(detail_content, palette).width(Length::Fill),
        ]
        .height(Length::Fill)
        .spacing(0)
    } else if app.narrow_pane_view == NarrowPaneView::List {
        row![
            crate::components::surface::sidebar_pane(sidebar_content, palette)
                .width(Length::Fixed(210.0)),
            crate::components::surface::vertical_divider(palette),
            crate::components::surface::content_pane(thread_column, palette).width(Length::Fill),
        ]
        .height(Length::Fill)
        .spacing(0)
    } else {
        row![
            crate::components::surface::sidebar_pane(sidebar_content, palette)
                .width(Length::Fixed(210.0)),
            crate::components::surface::vertical_divider(palette),
            crate::components::surface::content_pane(detail_content, palette).width(Length::Fill),
        ]
        .height(Length::Fill)
        .spacing(0)
    };

    let mut shell = column![
        unified_toolbar_view(app, narrow, palette),
        crate::components::surface::divider(palette),
    ]
    .spacing(0)
    .height(Length::Fill);

    if let Some(banner) = global_banners_view(app, palette) {
        shell = shell
            .push(banner)
            .push(crate::components::surface::divider(palette));
    }

    if app.conflicts_panel_open && !app.conflicts.is_empty() {
        shell = shell
            .push(conflicts_view(&app.conflicts, palette))
            .push(crate::components::surface::divider(palette));
    }

    shell = shell
        .push(split_view)
        .push(crate::components::surface::divider(palette))
        .push(crate::components::status_bar::view(
            &app.status,
            app.network_online,
            app.dark_mode,
            palette,
        ));

    crate::components::surface::app_shell(shell, palette).into()
}

fn unified_toolbar_view(app: &App, narrow: bool, palette: Palette) -> Element<'_, Message> {
    let mut left_cluster = row![
        crate::components::action_bar::button_primary_with_icon(
            "Compose",
            Icon::Compose,
            Message::Compose,
            palette,
        ),
        crate::components::action_bar::icon_button(
            Icon::Sync,
            palette.text_muted,
            "Sync all accounts",
            Message::SyncNow,
            palette,
            false,
        ),
        crate::components::action_bar::icon_button(
            Icon::Settings,
            palette.text_muted,
            "Account settings (⌘,)",
            Message::OpenSettings,
            palette,
            app.account_window.is_some(),
        ),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    if narrow && app.narrow_pane_view == NarrowPaneView::Detail {
        left_cluster = left_cluster.push(crate::components::action_bar::button_ghost_with_icon(
            "Back",
            Icon::Back,
            palette.text,
            Message::ShowNarrowList,
            palette,
            false,
        ));
    }

    let mut right_cluster = row![].spacing(4).align_y(Alignment::Center);
    if app.view_mode == ViewMode::Reader
        && !app.shortcuts_help_visible
        && let Some(body) = app.selected_body.as_ref()
    {
        let is_unread = app
            .threads
            .iter()
            .any(|t| t.id == body.thread_id && t.unread);
        let mark_label = if is_unread { "Read" } else { "Unread" };

        right_cluster = right_cluster
            .push(crate::components::action_bar::button_ghost_with_icon(
                "Reply",
                Icon::Reply,
                palette.text,
                Message::ComposeReply,
                palette,
                false,
            ))
            .push(crate::components::action_bar::button_ghost_with_icon(
                "Archive",
                Icon::Archive,
                palette.text,
                Message::ArchiveSelected,
                palette,
                false,
            ))
            .push(crate::components::action_bar::button_ghost_with_icon(
                "Delete",
                Icon::Delete,
                palette.danger,
                Message::TrashSelected,
                palette,
                false,
            ))
            .push(crate::components::action_bar::button_ghost_with_icon(
                mark_label,
                Icon::CheckCircle,
                palette.text_muted,
                Message::MarkReadSelected,
                palette,
                false,
            ))
            .push(crate::components::action_bar::icon_button(
                Icon::More,
                if app.reader_more_menu_open {
                    palette.accent
                } else {
                    palette.text_muted
                },
                "More actions (Reply All, Forward, Safe HTML)",
                Message::ToggleReaderMoreMenu,
                palette,
                app.reader_more_menu_open,
            ));
    }

    crate::components::surface::unified_toolbar(
        row![
            left_cluster,
            iced::widget::horizontal_space(),
            right_cluster
        ]
        .spacing(12)
        .align_y(Alignment::Center),
        palette,
    )
    .into()
}

fn reader_overflow_strip(app: &App, palette: Palette) -> Element<'_, Message> {
    let mut actions = row![
        crate::components::action_bar::button_ghost_with_icon(
            "Reply All (⌘⇧R)",
            Icon::ReplyAll,
            palette.text,
            Message::ComposeReplyAll,
            palette,
            false,
        ),
        crate::components::action_bar::button_ghost_with_icon(
            "Forward (⌘⇧F)",
            Icon::Forward,
            palette.text,
            Message::ComposeForward,
            palette,
            false,
        ),
        crate::components::action_bar::button_ghost_with_icon(
            "Quick Reply (R)",
            Icon::Reply,
            palette.text,
            Message::ReplyInline,
            palette,
            false,
        ),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    if let Some(body) = app.selected_body.as_ref()
        && body.content_type.to_ascii_lowercase().contains("html")
    {
        actions = actions.push(crate::components::action_bar::button_ghost_with_icon(
            "Safe HTML Preview",
            Icon::Shield,
            palette.accent,
            Message::OpenInBrowser(body.id.clone()),
            palette,
            false,
        ));
    }

    actions = actions.push(iced::widget::horizontal_space()).push(
        crate::components::action_bar::icon_button(
            Icon::Close,
            palette.text_muted,
            "Close menu",
            Message::ToggleReaderMoreMenu,
            palette,
            false,
        ),
    );

    container(actions)
        .padding([6, 14])
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(palette.surface_alt)),
            ..container::Style::default()
        })
        .into()
}

fn sidebar_accounts(app: &App, palette: Palette) -> Element<'_, Message> {
    let mut col = column![
        row![
            crate::components::list::section_label("ACCOUNTS", palette),
            crate::components::action_bar::icon_button(
                Icon::AccountAdd,
                palette.accent,
                "Add account",
                Message::AddAccount,
                palette,
                false,
            ),
        ]
        .align_y(Alignment::Center),
    ]
    .spacing(2);

    if app.accounts.is_empty() {
        col = col.push(
            container(crate::components::action_bar::button_secondary_with_icon(
                "Add mail account",
                Icon::AccountAdd,
                palette.accent,
                Message::AddAccount,
                palette,
            ))
            .padding([4, 6]),
        );
    } else {
        for account in &app.accounts {
            let account_has_error = app.notifications.iter().any(|notification| {
                notification.kind == NotificationKind::Error
                    && notification.account_id.as_ref() == Some(&account.id)
            });
            let dot_color = if account_has_error {
                palette.danger
            } else if !account.enabled {
                palette.text_subtle
            } else if !app.network_online {
                palette.warning
            } else {
                palette.success
            };

            let status_dot = container(text(""))
                .width(Length::Fixed(7.0))
                .height(Length::Fixed(7.0))
                .style(move |_| container::Style {
                    background: Some(Background::Color(dot_color)),
                    border: Border {
                        width: 0.0,
                        radius: 4.0.into(),
                        color: Color::TRANSPARENT,
                    },
                    ..container::Style::default()
                });

            let subtitle = if account_has_error {
                "Needs attention"
            } else if !account.enabled {
                "Disabled"
            } else {
                provider_name(&account.provider)
            };

            let row_btn = button(
                row![
                    status_dot,
                    column![
                        text(&account.email).size(12).color(palette.text),
                        text(subtitle).size(10).color(if account_has_error {
                            palette.danger
                        } else {
                            palette.text_subtle
                        }),
                    ]
                    .spacing(1)
                    .width(Length::Fill),
                    Icon::Settings.view_styled(13.0, palette.text_subtle),
                ]
                .spacing(8)
                .padding([6, 8])
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding(0)
            .style(move |_, status| button::Style {
                background: match status {
                    button::Status::Hovered => Some(Background::Color(palette.surface_hover)),
                    button::Status::Pressed => Some(Background::Color(palette.row_selected)),
                    _ => None,
                },
                text_color: palette.text,
                border: Border {
                    width: 0.0,
                    radius: crate::theme::RADIUS_MD.into(),
                    color: Color::TRANSPARENT,
                },
                shadow: iced::Shadow::default(),
            })
            .on_press(Message::EditAccount(account.id.clone()));

            col = col.push(row_btn);
        }
    }

    col.into()
}

fn global_banners_view(app: &App, palette: Palette) -> Option<Element<'_, Message>> {
    let mut rows: Vec<Element<'_, Message>> = Vec::new();

    if let Some(pending) = app.pending_mail_action.as_ref() {
        let verb = match pending.kind {
            PendingMailActionKind::Archive => "Archived",
            PendingMailActionKind::Trash => "Moved to Trash",
        };
        let label = format!(
            "{verb} \"{}\" ({}s)",
            pending.subject, pending.seconds_remaining
        );
        let remaining_frac = pending.remaining_fraction(app.anim_now);
        rows.push(
            column![
                row![
                    Icon::Undo.view_styled(15.0, palette.accent),
                    text(label).size(12).color(palette.text).width(Length::Fill),
                    crate::components::action_bar::button_primary(
                        "Undo (⌘Z)",
                        Message::UndoPendingAction,
                        palette,
                    ),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
                crate::components::progress::countdown_bar(
                    remaining_frac,
                    palette.accent_solid,
                    palette,
                ),
            ]
            .spacing(6)
            .into(),
        );
    }

    if let Some(item) = app
        .send_queue
        .iter()
        .find(|item| item.status == "pending" && item.retry_count == 0)
    {
        let remaining_frac = app
            .send_started_at
            .map(|started| {
                let elapsed = app.anim_now.saturating_duration_since(started);
                (1.0 - elapsed.as_secs_f32() / UNDO_WINDOW.as_secs_f32()).clamp(0.0, 1.0)
            })
            .unwrap_or(1.0);
        rows.push(
            column![
                row![
                    Icon::Send.view_styled(15.0, palette.accent),
                    text("Sending message…")
                        .size(12)
                        .color(palette.text)
                        .width(Length::Fill),
                    crate::components::action_bar::button_secondary(
                        "Undo Send",
                        Message::CancelSend(item.draft_id.clone()),
                        palette,
                    ),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
                crate::components::progress::countdown_bar(
                    remaining_frac,
                    palette.accent_solid,
                    palette,
                ),
            ]
            .spacing(6)
            .into(),
        );
    } else if app
        .send_sent_until
        .is_some_and(|until| app.anim_now < until)
    {
        rows.push(crate::components::progress::send_confirmation_pill(
            "Message sent",
            palette,
        ));
    }

    if !app.network_online {
        rows.push(
            row![
                Icon::WifiOff.view_styled(15.0, palette.warning),
                text("Working Offline — outbound messages will queue in Outbox.")
                    .size(12)
                    .color(palette.text)
                    .width(Length::Fill),
                crate::components::action_bar::button_secondary(
                    "Reconnect",
                    Message::ReconnectRequested,
                    palette,
                ),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .into(),
        );
    }

    if !app.conflicts.is_empty() {
        let label = if app.conflicts.len() == 1 {
            "1 sync conflict requires review".to_string()
        } else {
            format!("{} sync conflicts require review", app.conflicts.len())
        };
        rows.push(
            row![
                Icon::Warning.view_styled(15.0, palette.warning),
                text(label).size(12).color(palette.text).width(Length::Fill),
                crate::components::action_bar::button_secondary(
                    if app.conflicts_panel_open {
                        "Hide"
                    } else {
                        "Resolve"
                    },
                    Message::ToggleConflictsPanel,
                    palette,
                ),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .into(),
        );
    }

    if let Some(notification) = app
        .notifications
        .iter()
        .rev()
        .find(|notification| notification.kind == NotificationKind::Error)
    {
        let review_msg = notification
            .account_id
            .clone()
            .map(Message::EditAccount)
            .unwrap_or(Message::OpenSettings);
        rows.push(
            row![
                Icon::Error.view_styled(15.0, palette.danger),
                text(&notification.body)
                    .size(12)
                    .color(palette.text)
                    .width(Length::Fill),
                crate::components::action_bar::button_secondary("Review", review_msg, palette),
                crate::components::action_bar::button_ghost(
                    "Dismiss",
                    Message::ClearNotifications,
                    palette,
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        );
    }

    if rows.is_empty() {
        return None;
    }

    Some(
        container(column(rows).spacing(6))
            .padding([8, 14])
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(palette.surface_alt)),
                ..container::Style::default()
            })
            .into(),
    )
}

fn conflicts_view<'a>(conflicts: &'a [ConflictSummary], palette: Palette) -> Element<'a, Message> {
    let mut content = column![
        row![
            crate::components::list::section_label("SYNC CONFLICTS", palette),
            iced::widget::horizontal_space(),
            crate::components::action_bar::button_ghost_with_icon(
                "Close",
                Icon::Close,
                palette.text_muted,
                Message::ToggleConflictsPanel,
                palette,
                false,
            ),
        ]
        .align_y(Alignment::Center)
    ]
    .spacing(6)
    .padding([8, 14]);

    for conflict in conflicts.iter().take(5) {
        content = content.push(
            row![
                column![
                    text(&conflict.subject).size(13).color(palette.text),
                    text(&conflict.reason).size(12).color(palette.text_muted),
                ]
                .spacing(2)
                .width(Length::Fill),
                crate::components::action_bar::button_ghost(
                    "Open",
                    Message::SelectThread(conflict.thread_id.clone()),
                    palette,
                ),
                crate::components::action_bar::button_secondary(
                    "Keep Local",
                    Message::ResolveConflict(
                        conflict.message_id.clone(),
                        ConflictResolution::KeepLocal,
                    ),
                    palette,
                ),
                crate::components::action_bar::button_secondary(
                    "Accept Remote",
                    Message::ResolveConflict(
                        conflict.message_id.clone(),
                        ConflictResolution::AcceptRemote,
                    ),
                    palette,
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    }

    container(content)
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(palette.surface_alt)),
            ..container::Style::default()
        })
        .into()
}

fn thread_context_menu<'a>(
    app: &'a App,
    thread_id: &'a ThreadId,
    palette: Palette,
) -> Element<'a, Message> {
    let title = app
        .threads
        .iter()
        .find(|thread| thread.id == *thread_id)
        .map(|thread| thread.subject.as_str())
        .unwrap_or("Message actions");

    container(
        column![
            row![
                text("Quick Actions")
                    .size(11)
                    .font(Font {
                        weight: iced::font::Weight::Semibold,
                        ..Font::DEFAULT
                    })
                    .color(palette.accent),
                iced::widget::horizontal_space(),
                crate::components::action_bar::icon_button(
                    Icon::Close,
                    palette.text_muted,
                    "Close",
                    Message::CloseThreadContext,
                    palette,
                    false,
                ),
            ]
            .align_y(Alignment::Center),
            text(title).size(12).color(palette.text),
            row![
                crate::components::action_bar::button_ghost_with_icon(
                    "Reply",
                    Icon::Reply,
                    palette.text,
                    Message::ReplyInline,
                    palette,
                    false,
                ),
                crate::components::action_bar::button_ghost_with_icon(
                    "Archive",
                    Icon::Archive,
                    palette.text,
                    Message::ArchiveSelected,
                    palette,
                    false,
                ),
                crate::components::action_bar::button_ghost_with_icon(
                    "Delete",
                    Icon::Delete,
                    palette.danger,
                    Message::TrashSelected,
                    palette,
                    false,
                ),
            ]
            .spacing(4),
        ]
        .spacing(4)
        .padding([8, 12]),
    )
    .width(Length::Fill)
    .style(move |_| container::Style {
        background: Some(Background::Color(palette.surface_alt)),
        border: Border {
            width: 1.0,
            radius: 0.0.into(),
            color: palette.divider,
        },
        ..container::Style::default()
    })
    .into()
}

fn shortcuts_help_overlay<'a>(palette: Palette) -> Element<'a, Message> {
    let card = crate::components::surface::modal_card(
        column![
            row![
                text("Keyboard Shortcuts")
                    .size(crate::theme::FONT_HEADING)
                    .font(Font {
                        weight: iced::font::Weight::Semibold,
                        ..Font::DEFAULT
                    })
                    .color(palette.text),
                iced::widget::horizontal_space(),
                crate::components::action_bar::button_ghost_with_icon(
                    "Close",
                    Icon::Close,
                    palette.text_muted,
                    Message::ToggleShortcutsHelp,
                    palette,
                    false,
                ),
            ]
            .align_y(Alignment::Center),
            crate::components::surface::divider(palette),
            scrollable(
                column![
                    shortcut_row("⌘N / C", "Compose new message", palette),
                    shortcut_row("⌘F / /", "Focus search bar", palette),
                    shortcut_row("⌘,", "Open Account Settings", palette),
                    shortcut_row("⌘⇧L", "Toggle Light / Dark Mode", palette),
                    shortcut_row("⌘R / R", "Reply / Quick reply", palette),
                    shortcut_row("⌘⇧R", "Reply All", palette),
                    shortcut_row("⌘⇧F", "Forward message", palette),
                    shortcut_row("⌘↩", "Send message while composing", palette),
                    shortcut_row("⌘Z", "Undo recent Archive or Delete", palette),
                    shortcut_row("J / ↓  ·  K / ↑", "Next / previous conversation", palette),
                    shortcut_row("E", "Archive selected message", palette),
                    shortcut_row("⌘⌫ / D", "Move selected message to Trash", palette),
                    shortcut_row("M", "Open quick actions for selected thread", palette),
                    shortcut_row("Esc", "Close active panel or dialog", palette),
                    shortcut_row("?", "Toggle this shortcuts guide", palette),
                ]
                .spacing(8)
            )
            .height(Length::Fill),
        ]
        .spacing(12)
        .padding(20),
        palette,
    )
    .width(Length::Fixed(480.0))
    .height(Length::Fixed(500.0));

    container(card).center(Length::Fill).padding(24).into()
}

fn shortcut_row<'a>(
    keys: &'static str,
    description: &'static str,
    palette: Palette,
) -> Element<'a, Message> {
    row![
        container(
            text(keys)
                .size(11)
                .font(Font::MONOSPACE)
                .color(palette.text)
        )
        .padding([3, 8])
        .width(Length::Fixed(128.0))
        .style(move |_| container::Style {
            background: Some(Background::Color(palette.surface_alt)),
            border: Border {
                width: 1.0,
                radius: crate::theme::RADIUS_SM.into(),
                color: palette.divider,
            },
            ..container::Style::default()
        }),
        text(description).size(13).color(palette.text_muted),
    ]
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

fn open_account_window(app: &mut App) -> Task<Message> {
    if let Some(id) = app.account_window {
        return window::gain_focus(id);
    }

    let (_, open) = window::open(window::Settings {
        size: iced::Size::new(620.0, 620.0),
        min_size: Some(iced::Size::new(540.0, 500.0)),
        position: window::Position::Centered,
        resizable: true,
        exit_on_close_request: true,
        ..Default::default()
    });

    open.map(|id| Message::WindowOpened(WindowKind::AccountSettings, id))
}

fn close_account_window(app: &mut App) -> Task<Message> {
    let Some(id) = app.account_window.take() else {
        return Task::none();
    };
    window::close(id)
}

fn account_settings_window(app: &App) -> Element<'_, Message> {
    let palette = palette_for(app);
    let defaults = provider_defaults_for_email(&app.account_email);
    let use_defaults = defaults.is_some() && !app.account_manual_config;
    let provider_kind = selected_account_provider(app, defaults.as_ref(), use_defaults);
    let provider_label = defaults
        .as_ref()
        .map(|defaults| defaults.label)
        .or_else(|| edited_account(app).map(|account| provider_name(&account.provider)))
        .unwrap_or("Custom IMAP/SMTP");
    let auth_type = selected_account_auth_type(app, &provider_kind, defaults.as_ref());
    let smart_config_active = defaults.is_some();
    let editing_account_enabled = edited_account(app).map(|account| account.enabled);
    let mut trusted_list: Vec<String> = app.trusted_senders.iter().cloned().collect();
    trusted_list.sort();

    crate::views::account_setup::view(crate::views::account_setup::AccountSetupViewState {
        identities: &app.identities,
        trusted_senders: trusted_list,
        editing_account_id: app.editing_account_id.as_ref(),
        editing_account_enabled,
        email: &app.account_email,
        provider_kind,
        provider_label,
        smart_config_active,
        manual_config: app.account_manual_config,
        auth_type,
        oauth_client_id: &app.account_oauth_client_id,
        imap_host: &app.account_imap_host,
        imap_port: &app.account_imap_port,
        smtp_host: &app.account_smtp_host,
        smtp_port: &app.account_smtp_port,
        password: &app.account_password,
        identity_name: &app.identity_name,
        identity_email: &app.identity_email,
        connection_status: &app.account_connection_status,
        form_error: app.account_form_error.as_deref(),
        post_save_notice: app.account_post_save_notice.as_deref(),
        confirm_delete_account: app.confirm_delete_account,
        pending_delete_identity: app.pending_delete_identity.as_ref(),
        palette,
    })
}

fn handle_key_press(
    app: &mut App,
    key: Key,
    modifiers: Modifiers,
    captured: bool,
    window_id: window::Id,
) -> Task<Message> {
    // Account Settings window only accepts Esc / Cmd+W to dismiss.
    if app.account_window == Some(window_id) {
        if matches!(key.as_ref(), Key::Named(key::Named::Escape))
            || (modifiers.command() && matches!(key.as_ref(), Key::Character("w")))
        {
            return update(app, Message::CancelActivePanel);
        }
        return Task::none();
    }

    if matches!(key.as_ref(), Key::Named(key::Named::Escape)) {
        return update(app, Message::CancelActivePanel);
    }

    // macOS Command / Ctrl shortcuts.
    if modifiers.command() {
        match key.as_ref() {
            Key::Character("n") if !modifiers.shift() => return update(app, Message::Compose),
            Key::Character("f") if !modifiers.shift() => {
                return text_input::focus(crate::components::search::search_input_id());
            }
            Key::Character(",") => return update(app, Message::OpenSettings),
            Key::Character("l") if modifiers.shift() => {
                return update(app, Message::ToggleDarkMode);
            }
            Key::Named(key::Named::Enter)
                if app.view_mode == ViewMode::Compose || app.inline_reply_open =>
            {
                return update(app, Message::SendDraft);
            }
            Key::Character("z") if !captured && app.pending_mail_action.is_some() => {
                return update(app, Message::UndoPendingAction);
            }
            Key::Character("r") if !captured && modifiers.shift() => {
                return update(app, Message::ComposeReplyAll);
            }
            Key::Character("r") if !captured => return update(app, Message::ComposeReply),
            Key::Character("f") if !captured && modifiers.shift() => {
                return update(app, Message::ComposeForward);
            }
            Key::Named(key::Named::Backspace | key::Named::Delete) if !captured => {
                return update(app, Message::TrashSelected);
            }
            _ => return Task::none(),
        }
    }

    // Bare single-key shortcuts: strictly guarded against focused inputs & editing views.
    if !allows_single_key_shortcut(
        captured,
        modifiers,
        app.view_mode == ViewMode::Reader,
        app.inline_reply_open,
    ) {
        return Task::none();
    }

    match key.as_ref() {
        Key::Character("j") | Key::Named(key::Named::ArrowDown) => {
            update(app, Message::SelectNextThread)
        }
        Key::Character("k") | Key::Named(key::Named::ArrowUp) => {
            update(app, Message::SelectPreviousThread)
        }
        Key::Character("c") => update(app, Message::Compose),
        Key::Character("/") => text_input::focus(crate::components::search::search_input_id()),
        Key::Character("m") => update(app, Message::OpenSelectedThreadContext),
        Key::Character("e") => update(app, Message::ArchiveSelected),
        Key::Character("r") => update(app, Message::ReplyInline),
        Key::Character("d") | Key::Named(key::Named::Delete) => update(app, Message::TrashSelected),
        Key::Character("?") => update(app, Message::ToggleShortcutsHelp),
        _ => Task::none(),
    }
}

fn allows_single_key_shortcut(
    captured_by_widget: bool,
    modifiers: Modifiers,
    in_reader_mode: bool,
    inline_reply_open: bool,
) -> bool {
    !captured_by_widget
        && !modifiers.command()
        && !modifiers.control()
        && !modifiers.alt()
        && in_reader_mode
        && !inline_reply_open
}

fn stage_mail_action(app: &mut App, kind: PendingMailActionKind) -> Task<Message> {
    if app.view_mode != ViewMode::Reader {
        return Task::none();
    }

    let Some((message_id, thread_id, subject)) = app.selected_body.as_ref().map(|body| {
        let subject = if body.subject.trim().is_empty() {
            "(No subject)".to_string()
        } else {
            body.subject.clone()
        };
        (body.id.clone(), body.thread_id.clone(), subject)
    }) else {
        app.status = match kind {
            PendingMailActionKind::Archive => "Select a message to archive".to_string(),
            PendingMailActionKind::Trash => "Select a message to delete".to_string(),
        };
        return Task::none();
    };

    let flush_previous = flush_pending_mail_action(app);

    let now = Instant::now();
    app.anim_now = now;
    app.pending_mail_action = Some(PendingMailAction {
        message_id,
        thread_id,
        subject,
        kind,
        seconds_remaining: UNDO_WINDOW.as_secs() as u8,
        started_at: now,
        duration: UNDO_WINDOW,
    });
    app.selected_body = None;
    app.selected_render = None;
    app.attachment_preview = None;
    app.attachment_open = None;
    app.selected_thread = None;
    app.inline_reply_open = false;
    app.reader_more_menu_open = false;
    app.context_thread = None;
    app.status = match kind {
        PendingMailActionKind::Archive => "Archived (press ⌘Z to undo)".to_string(),
        PendingMailActionKind::Trash => "Moved to Trash (press ⌘Z to undo)".to_string(),
    };

    flush_previous
}

fn flush_pending_mail_action(app: &mut App) -> Task<Message> {
    let Some(pending) = app.pending_mail_action.take() else {
        return Task::none();
    };
    let engine = app.engine.clone();
    let command = match pending.kind {
        PendingMailActionKind::Archive => EngineCommand::ArchiveMessage(pending.message_id),
        PendingMailActionKind::Trash => EngineCommand::MoveToTrash(pending.message_id),
    };
    Task::perform(
        async move {
            let _ = engine.send(command).await;
        },
        |_| Message::Noop,
    )
}

fn dispatch_list_threads(app: &App) -> Task<Message> {
    let engine = app.engine.clone();
    let mailbox_id = app.selected_scope.mailbox_id();
    let query = effective_search_query(
        &app.search_query,
        &app.selected_scope,
        app.filter_unread,
        app.filter_has_attachment,
        app.filter_starred,
    );
    Task::perform(
        async move {
            let _ = engine
                .send(EngineCommand::ListThreads { mailbox_id, query })
                .await;
        },
        |_| Message::Noop,
    )
}

fn effective_search_query(
    raw_query: &str,
    scope: &MailboxScope,
    filter_unread: bool,
    filter_has_attachment: bool,
    filter_starred: bool,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    let trimmed = raw_query.trim();
    if !trimmed.is_empty() {
        parts.push(trimmed.to_string());
    }
    if filter_unread && !trimmed.contains("is:unread") {
        parts.push("is:unread".to_string());
    }
    if filter_has_attachment && !trimmed.contains("has:attachment") {
        parts.push("has:attachment".to_string());
    }
    if (filter_starred || matches!(scope, MailboxScope::Starred)) && !trimmed.contains("is:starred")
    {
        parts.push("is:starred".to_string());
    }
    parts.join(" ")
}

fn next_draft_id(seq: u64) -> DraftId {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    DraftId(format!("draft:{millis}-{seq}"))
}

fn provider_name(provider: &ProviderKind) -> &'static str {
    match provider {
        ProviderKind::GenericImap => "IMAP",
        ProviderKind::Gmail => "Gmail",
        ProviderKind::Outlook => "Outlook",
        ProviderKind::Jmap => "JMAP",
    }
}

fn handle_engine_event(app: &mut App, event: EngineEvent) -> Task<Message> {
    match event {
        EngineEvent::Ready => {
            app.status = "Ready".to_string();
            let engine = app.engine.clone();
            return Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::ListSendQueue).await;
                    let _ = engine.send(EngineCommand::ListConflicts).await;
                    let _ = engine.send(EngineCommand::CredentialStatus).await;
                    let _ = engine.send(EngineCommand::RunDueSendQueue).await;
                },
                |_| Message::Noop,
            );
        }
        EngineEvent::AccountsUpdated(accounts) => {
            app.accounts = accounts;
            if app.draft_account_index >= app.accounts.len() {
                app.draft_account_index = 0;
            }
        }
        EngineEvent::IdentitiesUpdated(identities) => {
            app.identities = identities;
        }
        EngineEvent::TrustedSendersUpdated(senders) => {
            app.trusted_senders = senders.into_iter().collect();
            refresh_selected_render_tree(app);
        }
        EngineEvent::MailboxesUpdated(mailboxes) => {
            app.mailboxes = mailboxes;
        }
        EngineEvent::AccountSaved(account) => {
            let defaults = provider_defaults_for_email(&account.email);
            let needs_oauth = matches!(
                selected_account_auth_type(app, &account.provider, defaults.as_ref()),
                AuthType::OAuth2
            );
            app.status = format!("Account saved: {}", account.email);
            if needs_oauth {
                app.editing_account_id = Some(account.id);
                app.account_password.clear();
                app.account_post_save_notice = Some(
                    "Account saved. Click Authorize with OAuth2 below to complete browser sign-in."
                        .to_string(),
                );
                return Task::none();
            }
            app.editing_account_id = None;
            app.view_mode = ViewMode::Reader;
            reset_account_form(app);
            return close_account_window(app);
        }
        EngineEvent::AccountConnectionTested(result) => {
            let imap = endpoint_status("Incoming mail", &result.imap);
            let smtp = endpoint_status("Outgoing mail", &result.smtp);
            app.account_connection_status = format!("{imap} {smtp}");
            app.status = if result.imap.ok && result.smtp.ok {
                "Connection verified".to_string()
            } else {
                if is_authentication_error(result.imap.error.as_deref())
                    || is_authentication_error(result.smtp.error.as_deref())
                {
                    app.account_password.clear();
                }
                "Please review the highlighted account settings".to_string()
            };
        }
        EngineEvent::OAuth2AuthorizationStarted(result) => {
            app.status = match result {
                Ok(request) => match open_with_system_default(&request.auth_url) {
                    Ok(()) => "Opened OAuth2 sign-in in system browser".to_string(),
                    Err(_) => format!("OAuth2 authorization ready: {}", request.auth_url),
                },
                Err(error) => {
                    app.account_form_error = Some(error.clone());
                    format!("OAuth2 setup failed: {error}")
                }
            };
        }
        EngineEvent::OAuth2Completed(result) => {
            app.status = match result {
                Ok(reference) => {
                    app.account_post_save_notice = Some("OAuth2 sign-in complete.".to_string());
                    format!("OAuth2 credential stored: {}", reference.key)
                }
                Err(error) => {
                    app.account_form_error = Some(error.clone());
                    format!("OAuth2 incomplete: {error}")
                }
            };
        }
        EngineEvent::CredentialStoreChecked(status) => {
            if !status.available {
                app.status = user_facing_error(&status.message);
            }
        }
        EngineEvent::CredentialSaved(result) => {
            if let Err(error) = result {
                app.account_form_error = Some(format!("Credential storage failed: {error}"));
                app.status = format!("Credential storage failed: {error}");
            } else {
                app.account_password.clear();
            }
        }
        EngineEvent::IdentitySaved(identity) => {
            app.identity_name.clear();
            app.identity_email.clear();
            app.status = format!("Alias saved: {}", identity.email);
        }
        EngineEvent::SyncProgress { progress, .. } => {
            app.status = format!("Syncing {:.0}%", progress * 100.0);
        }
        EngineEvent::NewMessages { messages, .. } => {
            if !messages.is_empty() {
                app.status = format!("{} new message(s)", messages.len());
            }
        }
        EngineEvent::ThreadsUpdated(threads) => {
            if !matches!(app.selected_scope, MailboxScope::EmptyRole(_)) {
                app.threads = threads;
            }
        }
        EngineEvent::MessageLoaded(body) => {
            app.pending_link_url = None;
            app.expanded_quotes.clear();
            let allow_remote = is_remote_images_allowed(app, &body);
            app.selected_render = Some(render_message_body(&body, allow_remote));
            app.selected_thread = Some(body.thread_id.clone());
            app.selected_body = Some(body);
        }
        EngineEvent::AttachmentPreviewLoaded(result) => match result {
            Ok(preview) => {
                app.attachment_open = None;
                app.status = preview.message.clone();
                app.attachment_preview = Some(preview);
            }
            Err(error) => {
                app.attachment_preview = None;
                app.status = user_facing_error(&error);
            }
        },
        EngineEvent::AttachmentOpenPrepared(request) => {
            app.attachment_preview = None;
            app.status = if request.allowed {
                format!("Attachment ready: {}", request.reason)
            } else {
                format!("Attachment blocked: {}", request.reason)
            };
            app.attachment_open = Some(request);
        }
        EngineEvent::AttachmentOpenExecuted(result) => match result {
            Ok(request) => {
                app.attachment_preview = None;
                app.attachment_open = None;
                app.status = format!("Opened {}", request.attachment.filename);
            }
            Err(error) => {
                app.status = user_facing_error(&format!("Attachment open failed: {error}"));
            }
        },
        EngineEvent::AttachmentTransfersUpdated(transfers) => {
            let now = Instant::now();
            app.anim_now = now;
            let active_ids: HashSet<AttachmentId> = transfers
                .iter()
                .filter(|t| t.status == courier_proto::AttachmentTransferStatus::Downloading)
                .map(|t| t.attachment.id.clone())
                .collect();
            app.attachment_progress_tweens
                .retain(|id, _| active_ids.contains(id));
            for transfer in &transfers {
                if transfer.status == courier_proto::AttachmentTransferStatus::Downloading {
                    let target = transfer.progress.clamp(0.0, 1.0);
                    app.attachment_progress_tweens
                        .entry(transfer.attachment.id.clone())
                        .and_modify(|tween| {
                            tween.retarget(
                                target,
                                now,
                                PROGRESS_TWEEN_DURATION,
                                CubicBezier::SNAPPY_OUT,
                            );
                        })
                        .or_insert_with(|| {
                            Tween::new(
                                0.0,
                                target,
                                now,
                                PROGRESS_TWEEN_DURATION,
                                CubicBezier::SNAPPY_OUT,
                            )
                        });
                }
            }
            app.attachment_transfers = transfers;
            refresh_attachment_progress_snapshot(app, now);
        }
        EngineEvent::SendQueueUpdated(queue) => {
            let has_pending_initial = queue
                .iter()
                .any(|item| item.status == "pending" && item.retry_count == 0);
            if has_pending_initial {
                if app.send_started_at.is_none() {
                    let now = Instant::now();
                    app.anim_now = now;
                    app.send_started_at = Some(now);
                }
            } else {
                app.send_started_at = None;
            }
            app.send_queue = queue;
        }
        EngineEvent::NetworkStatusChanged(status) => {
            let was_offline = !app.network_online;
            app.network_online = status.online;
            if !status.online {
                app.status = status.reason;
            }
            if was_offline && app.network_online {
                return network_resume_task(app);
            }
        }
        EngineEvent::ConflictsUpdated(conflicts) => {
            app.conflicts = conflicts;
            if app.conflicts.is_empty() {
                app.conflicts_panel_open = false;
            } else {
                app.status = format!("{} sync conflict(s)", app.conflicts.len());
            }
        }
        EngineEvent::NotificationRaised(mut notification) => {
            notification.body = user_facing_error(&notification.body);
            if notification.kind == NotificationKind::Error {
                app.status = notification.title.clone();
            }
            app.notifications.push(notification);
            app.unread_notifications = app.unread_notifications.saturating_add(1);
            if app.notifications.len() > 20 {
                let overflow = app.notifications.len() - 20;
                app.notifications.drain(0..overflow);
            }
        }
        EngineEvent::NotificationPolicyChanged(policy) => {
            app.notification_policy = policy;
        }
        EngineEvent::SendResult { result, .. } => {
            app.send_started_at = None;
            app.status = match result {
                Ok(()) => {
                    let now = Instant::now();
                    app.anim_now = now;
                    app.send_sent_until = Some(now + SEND_CONFIRM_DURATION);
                    app.draft_to.clear();
                    app.draft_cc.clear();
                    app.draft_bcc.clear();
                    app.draft_subject.clear();
                    app.draft_body_content = text_editor::Content::new();
                    app.draft_attachments.clear();
                    app.view_mode = ViewMode::Reader;
                    "Message sent".to_string()
                }
                Err(error) => {
                    app.send_sent_until = None;
                    user_facing_error(&format!("Send failed: {error}"))
                }
            };
        }
        EngineEvent::Error(error) => {
            let friendly = user_facing_error(&error);
            if app.account_window.is_some() {
                app.account_form_error = Some(friendly.clone());
            }
            app.status = friendly;
        }
    }

    Task::none()
}

fn network_resume_task(app: &App) -> Task<Message> {
    let engine = app.engine.clone();
    let account_ids = enabled_account_ids(app);
    Task::perform(
        async move {
            let _ = engine.send(EngineCommand::RunDueSendQueue).await;
            for account_id in account_ids {
                let _ = engine.send(EngineCommand::SyncNow(account_id)).await;
            }
        },
        |_| Message::Noop,
    )
}

fn enabled_account_ids(app: &App) -> Vec<AccountId> {
    app.accounts
        .iter()
        .filter(|account| account.enabled)
        .map(|account| account.id.clone())
        .collect()
}

fn selected_draft_account_id(app: &App) -> AccountId {
    if let Some(account) = app.accounts.get(app.draft_account_index) {
        return account.id.clone();
    }
    if let Some(mb_id) = app.selected_scope.mailbox_id()
        && let Some(mb) = app.mailboxes.iter().find(|m| m.id == mb_id)
    {
        return mb.account_id.clone();
    }
    if let Some(acc) = app.accounts.iter().find(|a| a.enabled) {
        return acc.id.clone();
    }
    if let Some(acc) = app.accounts.first() {
        return acc.id.clone();
    }
    AccountId("local-demo".to_string())
}

fn active_account_email(app: &App) -> &str {
    app.accounts
        .get(app.draft_account_index)
        .or_else(|| app.accounts.iter().find(|a| a.enabled))
        .or_else(|| app.accounts.first())
        .map(|a| a.email.as_str())
        .unwrap_or("you@example.test")
}

fn render_message_body(body: &MessageBody, allow_remote_images: bool) -> RenderTree {
    if body.content_type.to_ascii_lowercase().contains("html") {
        render_tree_from_html_with_policy(&body.body, allow_remote_images)
    } else {
        render_tree_from_text(&body.body)
    }
}

fn normalize_sender_email(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = if let (Some(start), Some(end)) = (trimmed.rfind('<'), trimmed.rfind('>'))
        && start + 1 < end
    {
        &trimmed[start + 1..end]
    } else {
        trimmed
    };
    let normalized = candidate.trim().to_ascii_lowercase();
    if normalized.contains('@') && !normalized.chars().any(char::is_whitespace) {
        Some(normalized)
    } else {
        None
    }
}

fn is_sender_trusted(app: &App, sender: &str) -> bool {
    normalize_sender_email(sender).is_some_and(|email| app.trusted_senders.contains(&email))
}

fn is_remote_images_allowed(app: &App, body: &MessageBody) -> bool {
    app.allowed_remote_image_messages.contains(&body.id) || is_sender_trusted(app, &body.from)
}

fn refresh_selected_render_tree(app: &mut App) {
    if let Some(body) = app.selected_body.as_ref() {
        let allow_remote = is_remote_images_allowed(app, body);
        app.selected_render = Some(render_message_body(body, allow_remote));
    }
}

fn select_relative_thread(app: &mut App, direction: isize) -> Task<Message> {
    if app.view_mode != ViewMode::Reader || app.threads.is_empty() {
        return Task::none();
    }

    let pending_hidden = app.pending_mail_action.as_ref().map(|p| &p.thread_id);
    let visible: Vec<&ThreadSummary> = app
        .threads
        .iter()
        .filter(|t| pending_hidden != Some(&t.id))
        .collect();
    if visible.is_empty() {
        return Task::none();
    }

    let current_index = app
        .selected_thread
        .as_ref()
        .and_then(|selected| visible.iter().position(|thread| thread.id == *selected));
    let next_index = match (current_index, direction.is_negative()) {
        (Some(index), true) => index.saturating_sub(1),
        (Some(index), false) => (index + 1).min(visible.len() - 1),
        (None, true) => visible.len() - 1,
        (None, false) => 0,
    };
    let thread_id = visible[next_index].id.clone();
    let engine = app.engine.clone();

    app.selected_thread = Some(thread_id.clone());
    app.inline_reply_open = false;
    app.reader_more_menu_open = false;
    app.context_thread = None;
    app.attachment_preview = None;
    app.attachment_open = None;

    Task::perform(
        async move {
            let _ = engine.send(EngineCommand::LoadThread(thread_id)).await;
        },
        |_| Message::Noop,
    )
}

fn reply_subject(subject: &str) -> String {
    if subject.trim_start().to_ascii_lowercase().starts_with("re:") {
        subject.to_string()
    } else {
        format!("Re: {subject}")
    }
}

fn plain_text_for_quote(body: &MessageBody, render_tree: Option<&RenderTree>) -> String {
    if !body.content_type.to_ascii_lowercase().contains("html") {
        return body.body.clone();
    }
    if let Some(tree) = render_tree {
        let mut out = String::new();
        collect_render_nodes_text(&tree.nodes, &mut out);
        let trimmed = out.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let fallback = render_tree_from_html_with_policy(&body.body, false);
    let mut out = String::new();
    collect_render_nodes_text(&fallback.nodes, &mut out);
    let trimmed = out.trim();
    if trimmed.is_empty() {
        body.body.clone()
    } else {
        trimmed.to_string()
    }
}

fn push_inline_text(out: &mut String, piece: &str) {
    if piece.is_empty() {
        return;
    }
    if let (Some(prev), Some(next)) = (out.chars().last(), piece.chars().next())
        && !prev.is_whitespace()
        && !next.is_whitespace()
        && !matches!(next, ',' | '.' | ';' | ':' | '!' | '?' | ')' | ']' | '}')
        && !matches!(prev, '(' | '[' | '{')
    {
        out.push(' ');
    }
    out.push_str(piece);
}

fn collect_render_nodes_text(nodes: &[RenderNode], out: &mut String) {
    for node in nodes {
        match node {
            RenderNode::Text(value) | RenderNode::Code(value) => push_inline_text(out, value),
            RenderNode::Preformatted(value) => {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str(value);
                out.push('\n');
            }
            RenderNode::Paragraph(children) | RenderNode::Heading { children, .. } => {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                collect_render_nodes_text(children, out);
                if !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            RenderNode::Link { href, children } => {
                let start = out.len();
                collect_render_nodes_text(children, out);
                if out.len() == start {
                    push_inline_text(out, href);
                }
            }
            RenderNode::Strong(children) | RenderNode::Emphasis(children) => {
                collect_render_nodes_text(children, out);
            }
            RenderNode::BlockQuote { children, .. } => {
                let mut inner = String::new();
                collect_render_nodes_text(children, &mut inner);
                for line in inner.trim().lines() {
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                    out.push_str("> ");
                    out.push_str(line);
                    out.push('\n');
                }
            }
            RenderNode::List { ordered, items } => {
                for (index, item) in items.iter().enumerate() {
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                    if *ordered {
                        out.push_str(&format!("{}. ", index + 1));
                    } else {
                        out.push_str("- ");
                    }
                    collect_render_nodes_text(item, out);
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                }
            }
            RenderNode::Table { rows } => {
                for row in rows {
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                    for (idx, cell) in row.cells.iter().enumerate() {
                        if idx > 0 {
                            out.push_str(" | ");
                        }
                        collect_render_nodes_text(&cell.nodes, out);
                    }
                    out.push('\n');
                }
            }
            RenderNode::HorizontalRule => {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str("---\n");
            }
            RenderNode::LineBreak => out.push('\n'),
            RenderNode::Image(_) => {}
        }
    }
}

const MAX_DRAFT_ATTACHMENT_BYTES: u64 = 25 * 1024 * 1024;

async fn pick_draft_attachment_files() -> Result<Vec<DraftAttachment>, String> {
    let paths = pick_os_file_paths().await?;
    let mut attachments = Vec::new();
    for path in paths {
        let meta = std::fs::metadata(&path)
            .map_err(|error| format!("Cannot read attachment '{}': {error}", path.display()))?;
        if !meta.is_file() {
            continue;
        }
        if meta.len() > MAX_DRAFT_ATTACHMENT_BYTES {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
            return Err(format!("Attachment '{name}' exceeds the 25 MB size limit"));
        }
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("attachment.bin")
            .to_string();
        attachments.push(DraftAttachment {
            path: path.to_string_lossy().to_string(),
            mime_type: guess_mime_type(&path).to_string(),
            filename,
            size: meta.len(),
        });
    }
    Ok(attachments)
}

async fn pick_os_file_paths() -> Result<Vec<PathBuf>, String> {
    tokio::task::spawn_blocking(pick_os_file_paths_blocking)
        .await
        .map_err(|error| format!("File chooser task failed: {error}"))?
}

fn pick_os_file_paths_blocking() -> Result<Vec<PathBuf>, String> {
    #[cfg(target_os = "macos")]
    {
        let script = r#"
set chosen to choose file with prompt "Attach files" with multiple selections allowed
set outputText to ""
repeat with itemRef in chosen
    set outputText to outputText & POSIX path of itemRef & linefeed
end repeat
return outputText
"#;
        let output = std::process::Command::new("osascript")
            .arg("-e")
            .arg(script)
            .output()
            .map_err(|error| format!("Failed to open file chooser: {error}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if stderr.contains("-128") || stderr.to_ascii_lowercase().contains("cancel") {
                return Ok(Vec::new());
            }
            return Err(format!("File chooser failed: {}", stderr.trim()));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        Ok(stdout
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(PathBuf::from)
            .collect())
    }

    #[cfg(target_os = "windows")]
    {
        let script = r#"
Add-Type -AssemblyName System.Windows.Forms
$dialog = New-Object System.Windows.Forms.OpenFileDialog
$dialog.Title = 'Attach files'
$dialog.Multiselect = $true
if ($dialog.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {
    $dialog.FileNames -join "`n"
}
"#;
        let output = std::process::Command::new("powershell")
            .args(["-NoProfile", "-STA", "-Command", script])
            .output()
            .map_err(|error| format!("Failed to open file chooser: {error}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("File chooser failed: {}", stderr.trim()));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        Ok(stdout
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(PathBuf::from)
            .collect())
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let output = match std::process::Command::new("zenity")
            .args([
                "--file-selection",
                "--multiple",
                "--separator=\n",
                "--title=Attach files",
            ])
            .output()
        {
            Ok(output) => output,
            Err(_) => std::process::Command::new("kdialog")
                .args(["--getopenfilename", "--multiple", "--separate-output"])
                .output()
                .map_err(|error| format!("No file picker available (zenity/kdialog): {error}"))?,
        };
        if !output.status.success() {
            return Ok(Vec::new());
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        Ok(stdout
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(PathBuf::from)
            .collect())
    }
}

fn guess_mime_type(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase());
    match ext.as_deref() {
        Some("pdf") => "application/pdf",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("txt" | "log") => "text/plain",
        Some("md") => "text/markdown",
        Some("csv") => "text/csv",
        Some("html" | "htm") => "text/html",
        Some("json") => "application/json",
        Some("xml") => "application/xml",
        Some("zip") => "application/zip",
        Some("gz" | "tgz") => "application/gzip",
        Some("doc") => "application/msword",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("xls") => "application/vnd.ms-excel",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("ppt") => "application/vnd.ms-powerpoint",
        Some("pptx") => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        Some("eml") => "message/rfc822",
        _ => "application/octet-stream",
    }
}

fn split_csv(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn account_config_from_form(app: &App) -> Result<AccountConfig, String> {
    let email = app.account_email.trim();
    if email.is_empty() || !email.contains('@') {
        return Err("Enter a valid email address".to_string());
    }

    let defaults = provider_defaults_for_email(email);
    let use_defaults = defaults.is_some() && !app.account_manual_config;
    let provider = selected_account_provider(app, defaults.as_ref(), use_defaults);
    let auth_type = selected_account_auth_type(app, &provider, defaults.as_ref());

    let (imap_host, imap_port, smtp_host, smtp_port) = if use_defaults {
        let defaults = defaults.as_ref().expect("checked above");
        (
            defaults.imap_host.to_string(),
            defaults.imap_port,
            defaults.smtp_host.to_string(),
            defaults.smtp_port,
        )
    } else {
        let imap_host = app.account_imap_host.trim();
        let smtp_host = app.account_smtp_host.trim();
        if imap_host.is_empty() {
            return Err("Enter the incoming IMAP server address".to_string());
        }
        if smtp_host.is_empty() {
            return Err("Enter the outgoing SMTP server address".to_string());
        }
        (
            imap_host.to_string(),
            parse_port(&app.account_imap_port, "IMAP")?,
            smtp_host.to_string(),
            parse_port(&app.account_smtp_port, "SMTP")?,
        )
    };

    let oauth_client_id = if matches!(auth_type, AuthType::OAuth2) {
        let trimmed = app.account_oauth_client_id.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    } else {
        None
    };

    Ok(AccountConfig {
        id: app
            .editing_account_id
            .clone()
            .unwrap_or_else(|| AccountId(format!("account:{}", safe_identifier(email)))),
        email: email.to_string(),
        provider,
        imap_host,
        imap_port,
        smtp_host,
        smtp_port,
        auth_type,
        oauth_client_id,
    })
}

fn account_password_secret(app: &App, account: &AccountConfig) -> Option<CredentialSecret> {
    let password = app.account_password.trim();
    if password.is_empty() || !matches!(account.auth_type, AuthType::Password) {
        return None;
    }

    Some(CredentialSecret {
        reference: CredentialRef {
            account_id: account.id.clone(),
            kind: CredentialKind::Password,
            service: "dev.hephaestus.courier.password".to_string(),
            key: format!("{}:password", account.id.0),
        },
        secret: password.to_string(),
    })
}

fn edited_account(app: &App) -> Option<&AccountState> {
    let account_id = app.editing_account_id.as_ref()?;
    app.accounts
        .iter()
        .find(|account| account.id == *account_id)
}

fn identity_config_from_form(app: &App) -> Result<IdentityConfig, String> {
    let account_id = app
        .editing_account_id
        .clone()
        .ok_or_else(|| "Save the account before adding a sending alias".to_string())?;
    let name = app.identity_name.trim();
    let email = app.identity_email.trim();

    if name.is_empty() {
        return Err("Enter a display name for the sending alias".to_string());
    }
    if email.is_empty() || !email.contains('@') {
        return Err("Enter a valid alias email address".to_string());
    }

    Ok(IdentityConfig {
        id: IdentityId(format!(
            "identity:{}:{}",
            safe_identifier(&account_id.0),
            safe_identifier(email)
        )),
        account_id,
        name: name.to_string(),
        email: email.to_string(),
        reply_to: None,
    })
}

fn reset_account_form(app: &mut App) {
    app.account_email.clear();
    app.account_imap_host.clear();
    app.account_imap_port = "993".to_string();
    app.account_smtp_host.clear();
    app.account_smtp_port = "587".to_string();
    app.account_password.clear();
    app.account_auth_type = None;
    app.account_oauth_client_id.clear();
    app.account_manual_config = false;
    app.account_form_error = None;
    app.account_post_save_notice = None;
    app.confirm_delete_account = false;
    app.pending_delete_identity = None;
    app.identity_name.clear();
    app.identity_email.clear();
    app.account_connection_status.clear();
}

fn endpoint_status(label: &str, result: &courier_proto::EndpointCheckResult) -> String {
    if result.ok {
        format!("{label}: verified.")
    } else {
        format!(
            "{label}: {}.",
            user_facing_error(result.error.as_deref().unwrap_or("unknown error"))
        )
    }
}

fn user_facing_error(message: &str) -> String {
    let lower = message.to_ascii_lowercase();
    if lower.contains("missing endpoint")
        || lower.contains("no such host")
        || lower.contains("dns")
        || lower.contains("failed to lookup")
        || lower.contains("could not resolve")
        || lower.contains("cannot resolve")
        || lower.contains("connection refused")
        || lower.contains("invalid imap server")
        || lower.contains("imap.o")
    {
        "Unable to connect to the mail server. Check that the server address is correct".to_string()
    } else if is_authentication_error(Some(message)) {
        "The mailbox password is incorrect or expired. Enter the password again".to_string()
    } else if lower.contains("oauth") {
        "Secure sign-in is required for this mail provider. Open Account Settings to authorize OAuth2."
            .to_string()
    } else if lower.contains("timeout") || lower.contains("timed out") {
        "The mail server did not respond in time. Check your network and try again".to_string()
    } else if lower.contains("tls")
        || lower.contains("ssl")
        || lower.contains("certificate")
        || lower.contains("handshake")
    {
        "Unable to establish a secure connection to the mail server".to_string()
    } else if lower.contains("sync failed") {
        "Sync could not complete. Review the account settings and try again".to_string()
    } else if message.trim().is_empty() {
        "Something went wrong. Try again".to_string()
    } else {
        message
            .trim_start_matches("ERR ")
            .trim_start_matches("failed: ")
            .to_string()
    }
}

fn is_authentication_error(message: Option<&str>) -> bool {
    let Some(message) = message else {
        return false;
    };
    let lower = message.to_ascii_lowercase();
    lower.contains("auth")
        || lower.contains("login")
        || lower.contains("credential")
        || lower.contains("password")
        || lower.contains("invalid user")
        || lower.contains("invalid login")
}

fn parse_port(value: &str, label: &str) -> Result<u16, String> {
    value
        .trim()
        .parse::<u16>()
        .map_err(|_| format!("Enter a valid {label} port"))
}

#[derive(Debug, Clone)]
struct MailProviderDefaults {
    label: &'static str,
    provider: ProviderKind,
    auth_type: AuthType,
    imap_host: &'static str,
    imap_port: u16,
    smtp_host: &'static str,
    smtp_port: u16,
}

fn provider_defaults_for_email(email: &str) -> Option<MailProviderDefaults> {
    let domain = account_domain(email)?;
    match domain.as_str() {
        "outlook.com" | "hotmail.com" | "live.com" | "msn.com" => Some(MailProviderDefaults {
            label: "Outlook Mail",
            provider: ProviderKind::Outlook,
            auth_type: AuthType::OAuth2,
            imap_host: "outlook.office365.com",
            imap_port: 993,
            smtp_host: "smtp-mail.outlook.com",
            smtp_port: 587,
        }),
        "gmail.com" | "googlemail.com" => Some(MailProviderDefaults {
            label: "Gmail",
            provider: ProviderKind::Gmail,
            auth_type: AuthType::Password,
            imap_host: "imap.gmail.com",
            imap_port: 993,
            smtp_host: "smtp.gmail.com",
            smtp_port: 587,
        }),
        _ => None,
    }
}

fn apply_smart_account_defaults(app: &mut App) {
    let Some(defaults) = provider_defaults_for_email(&app.account_email) else {
        if account_domain(&app.account_email).is_none() && !app.account_manual_config {
            app.account_imap_host.clear();
            app.account_smtp_host.clear();
        }
        return;
    };

    app.account_imap_host = defaults.imap_host.to_string();
    app.account_imap_port = defaults.imap_port.to_string();
    app.account_smtp_host = defaults.smtp_host.to_string();
    app.account_smtp_port = defaults.smtp_port.to_string();
}

fn endpoint_matches_or_is_stale_guess(
    host: &str,
    port: u16,
    default_host: &str,
    default_port: u16,
) -> bool {
    let host = host.trim().to_ascii_lowercase();
    if host == default_host && port == default_port {
        return true;
    }

    host.starts_with("imap.") || host.starts_with("smtp.") || host == "imap.o" || host == "smtp.o"
}

fn selected_account_provider(
    app: &App,
    defaults: Option<&MailProviderDefaults>,
    use_defaults: bool,
) -> ProviderKind {
    if use_defaults {
        return defaults
            .map(|defaults| defaults.provider.clone())
            .unwrap_or(ProviderKind::GenericImap);
    }

    edited_account(app)
        .map(|account| account.provider.clone())
        .unwrap_or(ProviderKind::GenericImap)
}

fn selected_account_auth_type(
    app: &App,
    provider: &ProviderKind,
    defaults: Option<&MailProviderDefaults>,
) -> AuthType {
    match provider {
        ProviderKind::Outlook => AuthType::OAuth2,
        ProviderKind::Gmail => app
            .account_auth_type
            .clone()
            .or_else(|| edited_account(app).map(|account| account.auth_type.clone()))
            .or_else(|| defaults.map(|defaults| defaults.auth_type.clone()))
            .unwrap_or(AuthType::Password),
        ProviderKind::GenericImap => AuthType::Password,
        ProviderKind::Jmap => app
            .account_auth_type
            .clone()
            .or_else(|| edited_account(app).map(|account| account.auth_type.clone()))
            .unwrap_or(AuthType::Password),
    }
}

fn account_domain(email: &str) -> Option<String> {
    let (_, domain) = email.trim().split_once('@')?;
    let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    if domain.is_empty() || !domain.contains('.') {
        None
    } else {
        Some(domain)
    }
}

fn safe_identifier(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '-'
            }
        })
        .collect()
}

const DATA_DIR_NAME: &str = ".courier";
#[cfg(any(target_os = "macos", target_os = "windows"))]
const BUNDLE_IDENTIFIER: &str = "dev.hephaestus.courier";

fn default_data_dir() -> PathBuf {
    let explicit = std::env::var_os("COURIER_DATA_DIR").map(PathBuf::from);
    let current_exe = std::env::current_exe().ok();
    let current_dir = std::env::current_dir().ok();
    let home_dir = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let platform_app_data = platform_app_data_root(home_dir.as_deref());

    resolve_data_dir(
        explicit.as_deref(),
        current_exe.as_deref(),
        current_dir.as_deref(),
        home_dir.as_deref(),
        platform_app_data.as_deref(),
    )
}

fn platform_app_data_root(home_dir: Option<&Path>) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        home_dir.map(|home| {
            home.join("Library")
                .join("Application Support")
                .join(BUNDLE_IDENTIFIER)
        })
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(app_data) = std::env::var_os("APPDATA")
            .or_else(|| std::env::var_os("LOCALAPPDATA"))
            .filter(|value| !value.is_empty())
        {
            Some(PathBuf::from(app_data).join(BUNDLE_IDENTIFIER))
        } else {
            home_dir.map(|home| home.join(DATA_DIR_NAME))
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
            Some(PathBuf::from(xdg).join("courier"))
        } else {
            home_dir.map(|home| home.join(DATA_DIR_NAME))
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows", unix)))]
    {
        home_dir.map(|home| home.join(DATA_DIR_NAME))
    }
}

fn is_macos_app_bundle_exe(exe: &Path) -> bool {
    let Some(macos_dir) = exe.parent() else {
        return false;
    };
    if macos_dir.file_name().and_then(|name| name.to_str()) != Some("MacOS") {
        return false;
    }
    let Some(contents_dir) = macos_dir.parent() else {
        return false;
    };
    if contents_dir.file_name().and_then(|name| name.to_str()) != Some("Contents") {
        return false;
    }
    contents_dir
        .parent()
        .and_then(|bundle_dir| bundle_dir.extension())
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
}

fn resolve_data_dir(
    explicit_override: Option<&Path>,
    current_exe: Option<&Path>,
    current_dir: Option<&Path>,
    home_dir: Option<&Path>,
    platform_app_data: Option<&Path>,
) -> PathBuf {
    if let Some(path) = explicit_override.filter(|path| !path.as_os_str().is_empty()) {
        return path.to_path_buf();
    }

    let launched_from_macos_bundle = current_exe.is_some_and(is_macos_app_bundle_exe);

    if !launched_from_macos_bundle
        && let Some(cwd) = current_dir
        && cwd.parent().is_some()
        && (cwd.join(DATA_DIR_NAME).exists() || cwd.join("Cargo.toml").exists())
    {
        return cwd.join(DATA_DIR_NAME);
    }

    if let Some(app_data) = platform_app_data {
        return app_data.to_path_buf();
    }

    if let Some(home) = home_dir {
        return home.join(DATA_DIR_NAME);
    }

    current_dir
        .unwrap_or_else(|| Path::new("."))
        .join(DATA_DIR_NAME)
}

fn has_active_animations(app: &App) -> bool {
    let now = app.anim_now;
    let has_pending_send = app.send_started_at.is_some()
        && app
            .send_queue
            .iter()
            .any(|item| item.status == "pending" && item.retry_count == 0);
    app.pending_mail_action.is_some()
        || has_pending_send
        || app.send_sent_until.is_some_and(|until| now < until)
        || app.search_filters_tween.is_active(now)
        || app
            .attachment_progress_tweens
            .values()
            .any(|tween| tween.is_active(now))
}

fn sync_search_filters_tween(app: &mut App) {
    let has_active_filters = app.filter_unread || app.filter_has_attachment || app.filter_starred;
    let target = if app.search_filters_open || has_active_filters {
        1.0
    } else {
        0.0
    };
    let now = Instant::now();
    app.anim_now = now;
    app.search_filters_tween
        .retarget(target, now, FILTER_TWEEN_DURATION, CubicBezier::SNAPPY_OUT);
}

fn refresh_attachment_progress_snapshot(app: &mut App, now: Instant) {
    app.attachment_progress_snapshot.clear();
    for (id, tween) in &app.attachment_progress_tweens {
        app.attachment_progress_snapshot
            .insert(id.clone(), tween.value_at(now).clamp(0.0, 1.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_test_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "courier-ui-test-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn explicit_data_dir_override_wins() {
        let resolved = resolve_data_dir(
            Some(Path::new("/sandbox/custom-courier")),
            Some(Path::new(
                "/Applications/Courier.app/Contents/MacOS/courier-ui",
            )),
            Some(Path::new("/")),
            Some(Path::new("/sandbox/home")),
            Some(Path::new(
                "/sandbox/home/Library/Application Support/dev.hephaestus.courier",
            )),
        );
        assert_eq!(resolved, PathBuf::from("/sandbox/custom-courier"));
    }

    #[test]
    fn macos_app_bundle_never_uses_root_or_cwd() {
        assert!(is_macos_app_bundle_exe(Path::new(
            "/Applications/Courier.app/Contents/MacOS/courier-ui"
        )));
        assert!(!is_macos_app_bundle_exe(Path::new(
            "/sandbox/Courier/target/release/courier-ui"
        )));

        let app_support =
            PathBuf::from("/sandbox/home/Library/Application Support/dev.hephaestus.courier");
        let resolved = resolve_data_dir(
            None,
            Some(Path::new(
                "/Applications/Courier.app/Contents/MacOS/courier-ui",
            )),
            Some(Path::new("/")),
            Some(Path::new("/sandbox/home")),
            Some(&app_support),
        );
        assert_eq!(resolved, app_support);
    }

    #[test]
    fn dev_checkout_keeps_local_dot_courier_dir() {
        let temp_repo = unique_test_dir("dev-repo");
        std::fs::create_dir_all(&temp_repo).expect("create temp repo dir");
        std::fs::write(temp_repo.join("Cargo.toml"), "[workspace]\n")
            .expect("write dummy Cargo.toml");

        let resolved = resolve_data_dir(
            None,
            Some(&temp_repo.join("target/debug/courier-ui")),
            Some(&temp_repo),
            Some(Path::new("/sandbox/home")),
            Some(Path::new(
                "/sandbox/home/Library/Application Support/dev.hephaestus.courier",
            )),
        );

        let _ = std::fs::remove_dir_all(&temp_repo);
        assert_eq!(resolved, temp_repo.join(".courier"));
    }

    #[test]
    fn existing_cwd_dot_courier_is_preserved_for_standalone_binary() {
        let temp_portable = unique_test_dir("portable");
        std::fs::create_dir_all(temp_portable.join(".courier")).expect("create temp .courier dir");

        let resolved = resolve_data_dir(
            None,
            Some(&temp_portable.join("courier-ui")),
            Some(&temp_portable),
            Some(Path::new("/sandbox/home")),
            Some(Path::new(
                "/sandbox/home/Library/Application Support/dev.hephaestus.courier",
            )),
        );

        let _ = std::fs::remove_dir_all(&temp_portable);
        assert_eq!(resolved, temp_portable.join(".courier"));
    }

    #[test]
    fn standalone_binary_in_root_falls_back_to_platform_app_data() {
        let app_support =
            PathBuf::from("/sandbox/home/Library/Application Support/dev.hephaestus.courier");
        let resolved = resolve_data_dir(
            None,
            Some(Path::new("/usr/bin/courier-ui")),
            Some(Path::new("/")),
            Some(Path::new("/sandbox/home")),
            Some(&app_support),
        );
        assert_eq!(resolved, app_support);
    }

    #[test]
    fn single_key_shortcuts_blocked_when_widget_captured_or_editing() {
        assert!(allows_single_key_shortcut(
            false,
            Modifiers::empty(),
            true,
            false
        ));
        assert!(!allows_single_key_shortcut(
            true,
            Modifiers::empty(),
            true,
            false
        ));
        assert!(!allows_single_key_shortcut(
            false,
            Modifiers::empty(),
            false,
            false
        ));
        assert!(!allows_single_key_shortcut(
            false,
            Modifiers::empty(),
            true,
            true
        ));
        assert!(!allows_single_key_shortcut(
            false,
            Modifiers::COMMAND,
            true,
            false
        ));
    }

    #[test]
    fn effective_search_query_combines_scope_and_filter_chips() {
        assert_eq!(
            effective_search_query("invoice", &MailboxScope::UnifiedInbox, true, true, false),
            "invoice is:unread has:attachment"
        );
        assert_eq!(
            effective_search_query("", &MailboxScope::Starred, false, false, false),
            "is:starred"
        );
        assert_eq!(
            effective_search_query(
                "is:unread foo",
                &MailboxScope::UnifiedInbox,
                true,
                false,
                false
            ),
            "is:unread foo"
        );
    }

    #[test]
    fn draft_ids_are_unique_across_consecutive_sends() {
        let a = next_draft_id(1);
        let b = next_draft_id(2);
        assert_ne!(a, b);
    }

    #[test]
    fn plain_text_for_quote_strips_html_markup_cleanly() {
        let html_body = MessageBody {
            id: MessageId("msg:1".to_string()),
            thread_id: ThreadId("thread:1".to_string()),
            subject: "Quarterly Update".to_string(),
            from: "alice@example.com".to_string(),
            to: vec!["bob@example.com".to_string()],
            content_type: "text/html".to_string(),
            body: "<html><body><p>Hello <b>Bob</b>,</p><p>See the update.</p></body></html>"
                .to_string(),
            attachments: Vec::new(),
        };
        let tree = render_tree_from_html_with_policy(&html_body.body, false);
        let plain = plain_text_for_quote(&html_body, Some(&tree));
        assert!(plain.contains("Hello Bob,"));
        assert!(plain.contains("See the update."));
        assert!(!plain.contains("<html>"));
        assert!(!plain.contains("<b>"));
    }

    #[test]
    fn guess_mime_type_maps_common_extensions() {
        assert_eq!(guess_mime_type(Path::new("report.pdf")), "application/pdf");
        assert_eq!(guess_mime_type(Path::new("photo.JPG")), "image/jpeg");
        assert_eq!(guess_mime_type(Path::new("notes.txt")), "text/plain");
        assert_eq!(
            guess_mime_type(Path::new("archive.unknown")),
            "application/octet-stream"
        );
    }

    #[test]
    fn pending_mail_action_remaining_fraction_decays_linearly() {
        let t0 = Instant::now();
        let pending = PendingMailAction {
            message_id: MessageId("msg:1".to_string()),
            thread_id: ThreadId("thread:1".to_string()),
            subject: "Invoice".to_string(),
            kind: PendingMailActionKind::Archive,
            seconds_remaining: 5,
            started_at: t0,
            duration: Duration::from_secs(5),
        };
        assert!((pending.remaining_fraction(t0) - 1.0).abs() < 1e-4);
        assert!((pending.remaining_fraction(t0 + Duration::from_millis(2500)) - 0.5).abs() < 1e-4);
        assert!((pending.remaining_fraction(t0 + Duration::from_secs(6)) - 0.0).abs() < 1e-4);
    }
}
