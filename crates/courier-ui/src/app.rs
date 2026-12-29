use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::components::icon::Icon;
use courier_app::{EngineConfig, EngineHandle, open_with_system_default, spawn_engine};
use courier_proto::{
    AccountConfig, AccountId, AccountState, AttachmentId, AttachmentOpenRequest, AttachmentPreview,
    AttachmentTransfer, AuthType, ConflictResolution, ConflictSummary, CredentialKind,
    CredentialRef, CredentialSecret, DesktopNotification, DraftId, DraftMessage, EngineCommand,
    EngineEvent, IdentityConfig, IdentityId, IdentitySummary, MailboxId, MailboxSummary,
    MessageBody, MessageId, NotificationKind, NotificationPolicyState, ProviderKind, SendQueueItem,
    ThreadId, ThreadSummary,
};
use courier_render::{RenderTree, render_tree_from_html_with_policy, render_tree_from_text};
use iced::futures::SinkExt;
use iced::keyboard::{Key, Modifiers, key};
use iced::widget::{column, container, progress_bar, row, text};
use iced::{Element, Length, Subscription, Task, Theme, window};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowKind {
    Main,
    AccountSettings,
}

#[derive(Debug, Clone)]
pub enum Message {
    SyncNow,
    SyncQueued,
    EngineEvent(EngineEvent),
    MailboxSelected(Option<MailboxId>, String),
    AddAccount,
    Compose,
    ComposeReply,
    ComposeForward,
    CloseCompose,
    ReplyInline,
    CloseInlineReply,
    CancelActivePanel,
    ArchiveSelected,
    MarkReadSelected,
    TrashSelected,
    SearchChanged(String),
    SelectThread(ThreadId),
    DraftToChanged(String),
    DraftSubjectChanged(String),
    DraftBodyChanged(String),
    SendDraft,
    RetrySend(DraftId),
    CancelSend(DraftId),
    PreviewAttachment(AttachmentId),
    OpenAttachment(AttachmentId),
    ConfirmOpenAttachment(AttachmentId),
    DownloadAttachment(AttachmentId),
    CancelAttachmentDownload(AttachmentId),
    RetryAttachmentDownload(AttachmentId),
    #[allow(dead_code)]
    SetNetworkOnline(bool),
    ProbeNetwork,
    #[allow(dead_code)]
    SetNotificationsQuiet(bool),
    #[allow(dead_code)]
    SetNotificationsQuietFor(i64),
    DismissAttachmentNotice,
    OpenInBrowser(MessageId),
    LinkClicked(String),
    ConfirmOpenLink(String),
    DismissLinkConfirm,
    AllowRemoteImagesOnce(MessageId),
    SetSenderTrusted(String, bool),
    ToggleQuoteCollapsed(usize),
    ClearNotifications,
    #[allow(dead_code)]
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
    DeleteAccount(AccountId),
    IdentityNameChanged(String),
    IdentityEmailChanged(String),
    SaveIdentity,
    DeleteIdentity(IdentityId),
    SelectNextThread,
    SelectPreviousThread,
    OpenThreadContext(ThreadId),
    OpenSelectedThreadContext,
    CloseThreadContext,
    ToggleShortcutsHelp,
    UiTick,
    EventOccurred(iced::Event),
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
    accounts: Vec<AccountState>,
    identities: Vec<IdentitySummary>,
    mailboxes: Vec<MailboxSummary>,
    threads: Vec<ThreadSummary>,
    selected_mailbox_id: Option<MailboxId>,
    selected_mailbox_name: String,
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
    send_queue: Vec<SendQueueItem>,
    conflicts: Vec<ConflictSummary>,
    notifications: Vec<DesktopNotification>,
    unread_notifications: u32,
    notification_policy: NotificationPolicyState,
    network_online: bool,
    search_query: String,
    draft_to: String,
    draft_subject: String,
    draft_body: String,
    view_mode: ViewMode,
    inline_reply_open: bool,
    context_thread: Option<ThreadId>,
    transition_label: String,
    transition_ticks_remaining: u8,
    main_window: Option<window::Id>,
    account_window: Option<window::Id>,
    account_setup_visible: bool,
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

    let app = App {
        engine,
        accounts: Vec::new(),
        identities: Vec::new(),
        mailboxes: Vec::new(),
        threads: Vec::new(),
        selected_mailbox_id: None,
        selected_mailbox_name: "Unified Inbox".to_string(),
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
        send_queue: Vec::new(),
        conflicts: Vec::new(),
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
        draft_to: String::new(),
        draft_subject: String::new(),
        draft_body: String::new(),
        view_mode: ViewMode::Reader,
        inline_reply_open: false,
        context_thread: None,
        transition_label: String::new(),
        transition_ticks_remaining: 0,
        main_window: None,
        account_window: None,
        account_setup_visible: false,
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
        identity_name: String::new(),
        identity_email: String::new(),
        account_connection_status: String::new(),
        status: "Ready".to_string(),
        window_size: iced::Size::new(1280.0, 800.0),
        narrow_pane_view: NarrowPaneView::List,
    };

    let (_, open_main) = window::open(window::Settings {
        size: iced::Size::new(1280.0, 800.0),
        position: window::Position::Centered,
        ..Default::default()
    });

    (
        app,
        open_main.map(|id| Message::WindowOpened(WindowKind::Main, id)),
    )
}

pub fn update(app: &mut App, message: Message) -> Task<Message> {
    if account_window_blocks_main(app, &message) {
        return app
            .account_window
            .map(window::gain_focus)
            .unwrap_or_else(Task::none);
    }

    match message {
        Message::SyncNow => {
            let engine = app.engine.clone();
            let account_ids = enabled_account_ids(app);
            app.status = "Sync queued".to_string();
            Task::perform(
                async move {
                    for account_id in account_ids {
                        let _ = engine.send(EngineCommand::SyncNow(account_id)).await;
                    }
                },
                |_| Message::SyncQueued,
            )
        }
        Message::SyncQueued => {
            app.status = "Waiting for engine events".to_string();
            Task::none()
        }
        Message::EngineEvent(event) => handle_engine_event(app, event),
        Message::WindowOpened(kind, id) => {
            match kind {
                WindowKind::Main => app.main_window = Some(id),
                WindowKind::AccountSettings => {
                    app.account_window = Some(id);
                    app.account_setup_visible = true;
                }
            }
            Task::none()
        }
        Message::WindowClosed(id) => {
            if app.account_window == Some(id) {
                app.account_window = None;
                app.account_setup_visible = false;
            }
            if app.main_window == Some(id) {
                app.main_window = None;
                return iced::exit();
            }
            Task::none()
        }
        Message::MailboxSelected(mailbox_id, name) => {
            if app.account_window.is_some() {
                return app
                    .account_window
                    .map(window::gain_focus)
                    .unwrap_or_else(Task::none);
            }
            app.selected_mailbox_id = mailbox_id.clone();
            app.selected_mailbox_name = name.clone();
            app.selected_body = None;
            app.selected_render = None;
            app.attachment_preview = None;
            app.attachment_open = None;
            app.selected_thread = None;
            app.narrow_pane_view = NarrowPaneView::List;
            app.view_mode = ViewMode::Reader;
            app.inline_reply_open = false;
            app.context_thread = None;
            start_view_transition(app, "Mailbox view");
            app.status = format!("{name} selected");

            let engine = app.engine.clone();
            let query = app.search_query.clone();
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::ListThreads { mailbox_id, query })
                        .await;
                },
                |_| Message::SyncQueued,
            )
        }
        Message::AddAccount => {
            app.editing_account_id = None;
            reset_account_form(app);
            app.context_thread = None;
            app.inline_reply_open = false;
            app.status = "Account settings opened".to_string();
            open_account_window(app)
        }
        Message::Compose => {
            if app.account_window.is_some() {
                return app
                    .account_window
                    .map(window::gain_focus)
                    .unwrap_or_else(Task::none);
            }
            app.view_mode = ViewMode::Compose;
            app.inline_reply_open = false;
            app.context_thread = None;
            start_view_transition(app, "Compose");
            app.status = "Draft ready".to_string();
            Task::none()
        }
        Message::ComposeReply => {
            if let Some(body) = app.selected_body.as_ref() {
                let reply_to = body.from.clone();
                let subject = reply_subject(&body.subject);
                let text_body = format!(
                    "\n\n{} wrote:\n> {}",
                    body.from,
                    body.body.replace('\n', "\n> ")
                );
                app.view_mode = ViewMode::Compose;
                app.inline_reply_open = false;
                app.context_thread = None;
                start_view_transition(app, "Compose");
                app.draft_to = reply_to;
                app.draft_subject = subject;
                app.draft_body = text_body;
                app.status = "Reply ready".to_string();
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
                let text_body = format!(
                    "\n\n---------- Forwarded message ---------\nFrom: {}\nTo: {}\nSubject: {}\n\n{}",
                    body.from,
                    body.to.join(", "),
                    body.subject,
                    body.body
                );
                app.view_mode = ViewMode::Compose;
                app.inline_reply_open = false;
                app.context_thread = None;
                start_view_transition(app, "Compose");
                app.draft_to = String::new();
                app.draft_subject = subject;
                app.draft_body = text_body;
                app.status = "Forward ready".to_string();
            } else {
                app.status = "Select a message to forward".to_string();
            }
            Task::none()
        }
        Message::CloseCompose => {
            app.view_mode = ViewMode::Reader;
            start_view_transition(app, "Reader");
            app.status = "Reading view ready".to_string();
            Task::none()
        }
        Message::ToggleShortcutsHelp => {
            if app.account_window.is_some() {
                return app
                    .account_window
                    .map(window::gain_focus)
                    .unwrap_or_else(Task::none);
            }
            app.shortcuts_help_visible = !app.shortcuts_help_visible;
            app.context_thread = None;
            start_view_transition(
                app,
                if app.shortcuts_help_visible {
                    "Shortcuts help"
                } else {
                    "Reader"
                },
            );
            Task::none()
        }
        Message::ReplyInline => {
            if let Some(body) = app.selected_body.as_ref() {
                let reply_to = body.from.clone();
                let subject = reply_subject(&body.subject);
                app.account_setup_visible = false;
                app.view_mode = ViewMode::Reader;
                app.inline_reply_open = true;
                app.context_thread = None;
                start_view_transition(app, "Inline reply");
                app.draft_to = reply_to;
                app.draft_subject = subject;
                app.status = "Reply ready".to_string();
            } else {
                app.status = "Select a message to reply".to_string();
            }
            Task::none()
        }
        Message::CloseInlineReply => {
            app.inline_reply_open = false;
            start_view_transition(app, "Reader");
            app.status = "Reply closed".to_string();
            Task::none()
        }
        Message::CancelActivePanel => {
            if app.pending_link_url.is_some() {
                app.pending_link_url = None;
                app.status = "Cancelled opening external link".to_string();
            } else if app.shortcuts_help_visible {
                app.shortcuts_help_visible = false;
                start_view_transition(app, "Reader");
                app.status = "Shortcuts help closed".to_string();
            } else if app.account_setup_visible {
                app.status = "Account settings closed".to_string();
                return close_account_window(app);
            } else if app.context_thread.is_some() {
                app.context_thread = None;
                start_view_transition(app, "Thread list");
                app.status = "Thread actions closed".to_string();
            } else if app.inline_reply_open {
                app.inline_reply_open = false;
                start_view_transition(app, "Reader");
                app.status = "Reply closed".to_string();
            } else if app.view_mode == ViewMode::Compose {
                app.view_mode = ViewMode::Reader;
                start_view_transition(app, "Reader");
                app.status = "Reading view ready".to_string();
            }
            Task::none()
        }
        Message::ArchiveSelected => {
            if app.view_mode == ViewMode::Reader && !app.account_setup_visible {
                if let Some(body) = app.selected_body.as_ref() {
                    let engine = app.engine.clone();
                    let message_id = body.id.clone();
                    app.selected_body = None;
                    app.selected_render = None;
                    app.attachment_preview = None;
                    app.attachment_open = None;
                    app.selected_thread = None;
                    app.inline_reply_open = false;
                    app.context_thread = None;
                    app.status = "Archive queued".to_string();
                    Task::perform(
                        async move {
                            let _ = engine.send(EngineCommand::ArchiveMessage(message_id)).await;
                        },
                        |_| Message::SyncQueued,
                    )
                } else {
                    app.status = selected_action_status(app, "Archive");
                    Task::none()
                }
            } else {
                Task::none()
            }
        }
        Message::MarkReadSelected => {
            if app.view_mode == ViewMode::Reader && !app.account_setup_visible {
                if let Some(body) = app.selected_body.as_ref() {
                    let is_unread = app
                        .threads
                        .iter()
                        .any(|t| t.id == body.thread_id && t.unread);
                    let target_read = is_unread;
                    let engine = app.engine.clone();
                    let message_id = body.id.clone();
                    app.status = if target_read {
                        "Marking read...".to_string()
                    } else {
                        "Marking unread...".to_string()
                    };
                    Task::perform(
                        async move {
                            let _ = engine
                                .send(EngineCommand::MarkRead(message_id, target_read))
                                .await;
                        },
                        |_| Message::SyncQueued,
                    )
                } else {
                    app.status = selected_action_status(app, "Mark read");
                    Task::none()
                }
            } else {
                Task::none()
            }
        }
        Message::TrashSelected => {
            if app.view_mode == ViewMode::Reader && !app.account_setup_visible {
                if let Some(body) = app.selected_body.as_ref() {
                    let engine = app.engine.clone();
                    let message_id = body.id.clone();
                    app.selected_body = None;
                    app.selected_render = None;
                    app.attachment_preview = None;
                    app.attachment_open = None;
                    app.selected_thread = None;
                    app.inline_reply_open = false;
                    app.context_thread = None;
                    app.status = "Move to trash queued".to_string();
                    Task::perform(
                        async move {
                            let _ = engine.send(EngineCommand::MoveToTrash(message_id)).await;
                        },
                        |_| Message::SyncQueued,
                    )
                } else {
                    app.status = selected_action_status(app, "Move to trash");
                    Task::none()
                }
            } else {
                Task::none()
            }
        }
        Message::SearchChanged(query) => {
            app.search_query = query.clone();
            let engine = app.engine.clone();
            let mailbox_id = app.selected_mailbox_id.clone();
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::ListThreads { mailbox_id, query })
                        .await;
                },
                |_| Message::SyncQueued,
            )
        }
        Message::SelectThread(thread_id) => {
            app.account_setup_visible = false;
            app.selected_thread = Some(thread_id.clone());
            app.narrow_pane_view = NarrowPaneView::Detail;
            app.view_mode = ViewMode::Reader;
            app.inline_reply_open = false;
            app.context_thread = None;
            start_view_transition(app, "Reader");
            app.attachment_preview = None;
            app.attachment_open = None;
            app.status = "Loading message".to_string();
            let engine = app.engine.clone();
            Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::LoadThread(thread_id)).await;
                },
                |_| Message::SyncQueued,
            )
        }
        Message::DraftToChanged(value) => {
            app.draft_to = value;
            Task::none()
        }
        Message::DraftSubjectChanged(value) => {
            app.draft_subject = value;
            Task::none()
        }
        Message::DraftBodyChanged(value) => {
            app.draft_body = value;
            Task::none()
        }
        Message::SendDraft => {
            if app.draft_to.trim().is_empty() {
                app.status = "Add a recipient before sending".to_string();
                Task::none()
            } else {
                let draft = DraftMessage {
                    id: DraftId(format!(
                        "draft:{}",
                        app.draft_subject.trim().replace(' ', "-")
                    )),
                    account_id: active_account_id(app),
                    to: split_csv(&app.draft_to),
                    cc: Vec::new(),
                    bcc: Vec::new(),
                    subject: app.draft_subject.clone(),
                    body: app.draft_body.clone(),
                    attachments: Vec::new(),
                };
                let engine = app.engine.clone();
                app.status = "Draft queued for send".to_string();
                Task::perform(
                    async move {
                        let _ = engine.send(EngineCommand::SaveDraft(draft)).await;
                    },
                    |_| Message::SyncQueued,
                )
            }
        }
        Message::RetrySend(draft_id) => {
            let engine = app.engine.clone();
            app.status = "Retrying send".to_string();
            Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::RetrySend(draft_id)).await;
                },
                |_| Message::SyncQueued,
            )
        }
        Message::CancelSend(draft_id) => {
            let engine = app.engine.clone();
            app.status = "Cancelling send".to_string();
            Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::CancelSend(draft_id)).await;
                },
                |_| Message::SyncQueued,
            )
        }
        Message::PreviewAttachment(attachment_id) => {
            let engine = app.engine.clone();
            app.status = "Loading attachment preview".to_string();
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::PreviewAttachment(attachment_id))
                        .await;
                },
                |_| Message::SyncQueued,
            )
        }
        Message::OpenAttachment(attachment_id) => {
            let engine = app.engine.clone();
            app.status = "Checking attachment policy".to_string();
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::OpenAttachment(attachment_id))
                        .await;
                },
                |_| Message::SyncQueued,
            )
        }
        Message::ConfirmOpenAttachment(attachment_id) => {
            let engine = app.engine.clone();
            app.status = "Opening attachment".to_string();
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::ConfirmOpenAttachment(attachment_id))
                        .await;
                },
                |_| Message::SyncQueued,
            )
        }
        Message::DownloadAttachment(attachment_id) => {
            let engine = app.engine.clone();
            app.status = "Downloading attachment".to_string();
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::DownloadAttachment(attachment_id))
                        .await;
                },
                |_| Message::SyncQueued,
            )
        }
        Message::CancelAttachmentDownload(attachment_id) => {
            let engine = app.engine.clone();
            app.status = "Cancelling attachment download".to_string();
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::CancelAttachmentDownload(attachment_id))
                        .await;
                },
                |_| Message::SyncQueued,
            )
        }
        Message::RetryAttachmentDownload(attachment_id) => {
            let engine = app.engine.clone();
            app.status = "Retrying attachment download".to_string();
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::RetryAttachmentDownload(attachment_id))
                        .await;
                },
                |_| Message::SyncQueued,
            )
        }
        Message::SetNetworkOnline(online) => {
            let engine = app.engine.clone();
            let account_ids = enabled_account_ids(app);
            app.network_online = online;
            app.status = if online {
                "Network sends and sync enabled".to_string()
            } else {
                "Network sends and sync paused".to_string()
            };
            Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::SetNetworkOnline(online)).await;
                    if online {
                        let _ = engine.send(EngineCommand::RunDueSendQueue).await;
                        for account_id in account_ids {
                            let _ = engine.send(EngineCommand::SyncNow(account_id)).await;
                        }
                    }
                },
                |_| Message::SyncQueued,
            )
        }
        Message::ProbeNetwork => {
            let engine = app.engine.clone();
            Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::ProbeNetwork).await;
                },
                |_| Message::SyncQueued,
            )
        }
        Message::SetNotificationsQuiet(quiet) => {
            let engine = app.engine.clone();
            app.notification_policy.quiet = quiet;
            app.notification_policy.quiet_until = None;
            app.status = if quiet {
                "Quiet notifications enabled".to_string()
            } else {
                "Notifications enabled".to_string()
            };
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::SetNotificationsQuiet(quiet))
                        .await;
                },
                |_| Message::SyncQueued,
            )
        }
        Message::SetNotificationsQuietFor(seconds) => {
            let engine = app.engine.clone();
            app.notification_policy.quiet = true;
            app.status = format!(
                "Quiet notifications enabled for {}",
                quiet_duration_label(seconds)
            );
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::SetNotificationsQuietFor(seconds))
                        .await;
                },
                |_| Message::SyncQueued,
            )
        }
        Message::DismissAttachmentNotice => {
            app.attachment_preview = None;
            app.attachment_open = None;
            Task::none()
        }
        Message::OpenInBrowser(message_id) => {
            let engine = app.engine.clone();
            app.status = "Opening offline safe HTML preview in browser".to_string();
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::OpenMessageInBrowser(message_id))
                        .await;
                },
                |_| Message::SyncQueued,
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
            app.status = "Opening link in system browser".to_string();
            Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::OpenExternalLink(url)).await;
                },
                |_| Message::SyncQueued,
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
            app.status = "Allowed remote images for this message".to_string();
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
                |_| Message::SyncQueued,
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
        Message::ResolveConflict(message_id, resolution) => {
            let engine = app.engine.clone();
            app.status = "Resolving conflict".to_string();
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::ResolveConflict(message_id, resolution))
                        .await;
                },
                |_| Message::SyncQueued,
            )
        }
        Message::AccountEmailChanged(value) => {
            app.account_email = value;
            apply_smart_account_defaults(app);
            Task::none()
        }
        Message::AccountImapHostChanged(value) => {
            app.account_manual_config = true;
            app.account_imap_host = value;
            Task::none()
        }
        Message::AccountImapPortChanged(value) => {
            app.account_manual_config = true;
            app.account_imap_port = value;
            Task::none()
        }
        Message::AccountSmtpHostChanged(value) => {
            app.account_manual_config = true;
            app.account_smtp_host = value;
            Task::none()
        }
        Message::AccountSmtpPortChanged(value) => {
            app.account_manual_config = true;
            app.account_smtp_port = value;
            Task::none()
        }
        Message::AccountPasswordChanged(value) => {
            app.account_password = value;
            Task::none()
        }
        Message::AccountAuthTypeChanged(auth_type) => {
            app.account_auth_type = Some(auth_type);
            Task::none()
        }
        Message::AccountOAuthClientIdChanged(value) => {
            app.account_oauth_client_id = value;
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
                let engine = app.engine.clone();
                let password_secret = account_password_secret(app, &account);
                app.status = if app.editing_account_id.is_some() {
                    "Updating account".to_string()
                } else {
                    "Saving account".to_string()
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
                    |_| Message::SyncQueued,
                )
            }
            Err(error) => {
                app.status = error;
                Task::none()
            }
        },
        Message::TestAccountConnection => match account_config_from_form(app) {
            Ok(account) => {
                let engine = app.engine.clone();
                let password_secret = account_password_secret(app, &account);
                app.account_connection_status = "Testing IMAP and SMTP authentication".to_string();
                app.status = "Testing account connection".to_string();
                Task::perform(
                    async move {
                        let _ = engine
                            .send(EngineCommand::TestAccountConnection {
                                account,
                                secret: password_secret,
                            })
                            .await;
                    },
                    |_| Message::SyncQueued,
                )
            }
            Err(error) => {
                app.account_connection_status = error.clone();
                app.status = error;
                Task::none()
            }
        },
        Message::BeginOAuth2(account_id) => {
            let engine = app.engine.clone();
            app.status = "Preparing OAuth2 authorization".to_string();
            Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::BeginOAuth2(account_id)).await;
                },
                |_| Message::SyncQueued,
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
                app.account_auth_type = Some(account.auth_type);
                app.account_oauth_client_id = account.oauth_client_id.unwrap_or_default();
                app.account_manual_config = manual_config;
                if !app.account_manual_config {
                    apply_smart_account_defaults(app);
                }
                app.account_smtp_host = account.smtp_host;
                app.account_smtp_port = account.smtp_port.to_string();
                if !app.account_manual_config {
                    apply_smart_account_defaults(app);
                }
                app.account_password.clear();
                app.identity_name.clear();
                app.identity_email.clear();
                app.account_connection_status.clear();
                app.status = "Editing account".to_string();
                return open_account_window(app);
            } else {
                app.status = "Account no longer exists".to_string();
            }
            Task::none()
        }
        Message::ToggleAccountEnabled(account_id, enabled) => {
            let engine = app.engine.clone();
            app.status = if enabled {
                "Enabling account".to_string()
            } else {
                "Disabling account".to_string()
            };
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::SetAccountEnabled(account_id, enabled))
                        .await;
                },
                |_| Message::SyncQueued,
            )
        }
        Message::DeleteAccount(account_id) => {
            let engine = app.engine.clone();
            app.status = "Deleting account".to_string();
            Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::DeleteAccount(account_id)).await;
                },
                |_| Message::SyncQueued,
            )
        }
        Message::IdentityNameChanged(value) => {
            app.identity_name = value;
            Task::none()
        }
        Message::IdentityEmailChanged(value) => {
            app.identity_email = value;
            Task::none()
        }
        Message::SaveIdentity => match identity_config_from_form(app) {
            Ok(identity) => {
                let engine = app.engine.clone();
                app.status = "Saving identity".to_string();
                Task::perform(
                    async move {
                        let _ = engine.send(EngineCommand::SaveIdentity(identity)).await;
                    },
                    |_| Message::SyncQueued,
                )
            }
            Err(error) => {
                app.status = error;
                Task::none()
            }
        },
        Message::DeleteIdentity(identity_id) => {
            let engine = app.engine.clone();
            app.status = "Deleting identity".to_string();
            Task::perform(
                async move {
                    let _ = engine
                        .send(EngineCommand::DeleteIdentity(identity_id))
                        .await;
                },
                |_| Message::SyncQueued,
            )
        }
        Message::SelectNextThread => select_relative_thread(app, 1),
        Message::SelectPreviousThread => select_relative_thread(app, -1),
        Message::OpenSelectedThreadContext => {
            if let Some(thread_id) = app.selected_thread.clone() {
                app.context_thread = Some(thread_id);
                start_view_transition(app, "Quick actions");
                app.status = "Thread actions ready".to_string();
            } else {
                app.status = "Select a thread for actions".to_string();
            }
            Task::none()
        }
        Message::OpenThreadContext(thread_id) => {
            app.context_thread = Some(thread_id.clone());
            app.account_setup_visible = false;
            app.view_mode = ViewMode::Reader;
            app.inline_reply_open = false;
            app.selected_thread = Some(thread_id.clone());
            app.attachment_preview = None;
            app.attachment_open = None;
            start_view_transition(app, "Quick actions");
            app.status = "Thread actions ready".to_string();
            let engine = app.engine.clone();
            Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::LoadThread(thread_id)).await;
                },
                |_| Message::SyncQueued,
            )
        }
        Message::CloseThreadContext => {
            app.context_thread = None;
            start_view_transition(app, "Thread list");
            app.status = "Thread actions closed".to_string();
            Task::none()
        }
        Message::UiTick => {
            app.transition_ticks_remaining = app.transition_ticks_remaining.saturating_sub(1);
            Task::none()
        }
        Message::EventOccurred(event) => {
            if let iced::Event::Window(iced::window::Event::Resized(size)) = event {
                app.window_size = iced::Size::new(size.width, size.height);
            }
            Task::none()
        }
        Message::ShowNarrowList => {
            app.narrow_pane_view = NarrowPaneView::List;
            Task::none()
        }
        Message::ReconnectRequested => {
            let engine = app.engine.clone();
            let account_ids = enabled_account_ids(app);
            app.network_online = true;
            app.status = "Network sends and sync enabled".to_string();
            Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::SetNetworkOnline(true)).await;
                    let _ = engine.send(EngineCommand::RunDueSendQueue).await;
                    for account_id in account_ids {
                        let _ = engine.send(EngineCommand::SyncNow(account_id)).await;
                    }
                },
                |_| Message::SyncQueued,
            )
        }
        Message::WorkOfflineRequested => {
            let engine = app.engine.clone();
            app.network_online = false;
            app.status = "Network sends and sync paused".to_string();
            Task::perform(
                async move {
                    let _ = engine.send(EngineCommand::SetNetworkOnline(false)).await;
                },
                |_| Message::SyncQueued,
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

    let mut subscriptions = vec![
        engine_events,
        iced::keyboard::on_key_press(keyboard_shortcut),
        iced::time::every(Duration::from_secs(60)).map(|_| Message::ProbeNetwork),
        iced::event::listen().map(Message::EventOccurred),
        window::close_events().map(Message::WindowClosed),
    ];
    if app.transition_ticks_remaining > 0 {
        subscriptions.push(iced::time::every(Duration::from_millis(50)).map(|_| Message::UiTick));
    }

    Subscription::batch(subscriptions)
}

pub fn view(app: &App, id: window::Id) -> Element<'_, Message> {
    if app.account_window == Some(id) {
        return account_settings_window(app);
    }

    main_window_view(app)
}

fn main_window_view(app: &App) -> Element<'_, Message> {
    let mailboxes = crate::views::mailbox_list::view(
        &app.mailboxes,
        app.selected_mailbox_id.as_ref(),
        &app.selected_mailbox_name,
    );
    let visible_threads = app.threads.iter().collect::<Vec<_>>();
    let threads = crate::views::thread_list::view(
        &visible_threads,
        &app.accounts,
        app.selected_thread.as_ref(),
        &app.selected_mailbox_name,
    );
    let mut reader = if app.shortcuts_help_visible {
        shortcuts_help_modal()
    } else if app.view_mode == ViewMode::Compose {
        column![crate::views::composer::view(
            &app.draft_to,
            &app.draft_subject,
            &app.draft_body,
            &app.send_queue,
            app.network_online,
        )]
        .height(Length::Fill)
        .spacing(0)
        .into()
    } else {
        let mut reader_stack = column![reader_action_bar(app)]
            .height(Length::Fill)
            .spacing(10);
        let account_display = app
            .selected_thread
            .as_ref()
            .and_then(|thread_id| app.threads.iter().find(|t| t.id == *thread_id))
            .and_then(|thread| app.accounts.iter().find(|a| a.id == thread.account_id))
            .map(|account| account.email.clone());

        reader_stack = reader_stack.push(crate::views::reader::view(
            crate::views::reader::ReaderViewState {
                body: app.selected_body.as_ref(),
                render_tree: app.selected_render.as_ref(),
                attachment_preview: app.attachment_preview.as_ref(),
                attachment_open: app.attachment_open.as_ref(),
                attachment_transfers: &app.attachment_transfers,
                inline_reply_open: app.inline_reply_open,
                draft_to: &app.draft_to,
                draft_subject: &app.draft_subject,
                draft_body: &app.draft_body,
                account_display,
                network_online: app.network_online,
                sender_trusted: app
                    .selected_body
                    .as_ref()
                    .is_some_and(|body| is_sender_trusted(app, &body.from)),
                pending_link_url: app.pending_link_url.as_deref(),
                expanded_quotes: &app.expanded_quotes,
            },
        ));
        reader_stack.into()
    };
    if app.transition_ticks_remaining > 0 {
        reader = column![transition_strip(app), reader]
            .height(Length::Fill)
            .spacing(crate::theme::SPACE_SM)
            .into();
    }

    use iced::widget::button;

    let sidebar = column![
        crate::components::surface::header(
            "Courier",
            row![
                button(Icon::Settings.view_styled(14.0, crate::theme::TEXT_MUTED))
                    .padding(4)
                    .style(button::text)
                    .on_press(Message::AddAccount),
            ]
            .align_y(iced::Alignment::Center)
        ),
        button(
            row![
                Icon::Compose.view_styled(16.0, iced::Color::WHITE),
                text("Compose").size(14).color(iced::Color::WHITE)
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center)
        )
        .width(Length::Fill)
        .padding(10)
        .style(iced::widget::button::primary)
        .on_press(Message::Compose),
        button(
            row![
                Icon::Sync.view_styled(16.0, crate::theme::TEXT),
                text("Sync all").size(14).color(crate::theme::TEXT)
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center)
        )
        .width(Length::Fill)
        .padding(10)
        .on_press(Message::SyncNow)
        .style(|_, status| {
            let bg = match status {
                button::Status::Hovered => crate::theme::SURFACE_HOVER,
                button::Status::Pressed => crate::theme::ROW_SELECTED,
                _ => crate::theme::SURFACE,
            };
            button::Style {
                background: Some(iced::Background::Color(bg)),
                text_color: crate::theme::TEXT,
                border: iced::Border {
                    color: crate::theme::BORDER,
                    width: 1.0,
                    radius: crate::theme::RADIUS_MD.into(),
                },
                shadow: iced::Shadow::default(),
            }
        }),
        sidebar_accounts(app),
        crate::components::surface::divider(),
        mailboxes,
        iced::widget::vertical_space(),
    ]
    .spacing(crate::theme::SPACE_SM)
    .padding(crate::theme::SPACE_SM);

    let mut thread_column = column![crate::components::search::view(&app.search_query)]
        .spacing(crate::theme::SPACE_SM)
        .padding(crate::theme::SPACE_SM)
        .height(Length::Fill);
    if let Some(context_thread) = app.context_thread.as_ref() {
        thread_column = thread_column.push(thread_context_menu(app, context_thread));
    }
    thread_column = thread_column.push(threads);

    let content = if app.window_size.width > 1200.0 {
        row![
            crate::components::surface::pane(sidebar)
                .width(Length::Fixed(crate::theme::SIDEBAR_WIDTH)),
            crate::components::surface::pane(thread_column)
                .width(Length::Fixed(crate::theme::THREAD_LIST_WIDTH)),
            crate::components::surface::pane(reader).width(Length::Fill),
        ]
    } else {
        if app.narrow_pane_view == NarrowPaneView::List {
            row![
                crate::components::surface::pane(sidebar)
                    .width(Length::Fixed(crate::theme::SIDEBAR_WIDTH)),
                crate::components::surface::pane(thread_column).width(Length::Fill),
            ]
        } else {
            row![
                crate::components::surface::pane(sidebar)
                    .width(Length::Fixed(crate::theme::SIDEBAR_WIDTH)),
                crate::components::surface::pane(reader).width(Length::Fill),
            ]
        }
    }
    .height(Length::Fill)
    .spacing(crate::theme::SPACE_SM);

    let mut main_col = column![];

    if !app.network_online {
        main_col = main_col.push(
            container(
                row![
                    Icon::Warning.view_styled(16.0, crate::theme::DANGER),
                    text("Working Offline").size(13).color(crate::theme::TEXT),
                    iced::widget::horizontal_space(),
                    crate::components::action_bar::button_text(
                        "Reconnect",
                        Message::ReconnectRequested
                    )
                ]
                .align_y(iced::Alignment::Center)
                .spacing(8),
            )
            .padding(8)
            .width(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(crate::theme::SURFACE_ALT)),
                border: iced::Border {
                    width: 1.0,
                    radius: 4.0.into(),
                    color: crate::theme::WARNING,
                },
                ..container::Style::default()
            }),
        );
    }

    if !app.conflicts.is_empty() || !app.notifications.is_empty() {
        main_col = main_col.push(global_banners_view(app));
    }

    main_col = main_col
        .push(content)
        .push(crate::components::status_bar::view(
            &app.status,
            shortcut_hint(app),
        ));

    crate::components::surface::app_background(
        main_col
            .spacing(crate::theme::SPACE_SM)
            .padding(crate::theme::APP_PADDING),
    )
    .into()
}

pub fn title(app: &App, id: window::Id) -> String {
    if app.account_window == Some(id) {
        "Courier Account Settings".to_string()
    } else {
        "Courier".to_string()
    }
}

pub fn theme(_app: &App, _id: window::Id) -> Theme {
    Theme::Light
}

fn account_window_blocks_main(app: &App, message: &Message) -> bool {
    if app.account_window.is_none() {
        return false;
    }

    matches!(
        message,
        Message::SyncNow
            | Message::MailboxSelected(_, _)
            | Message::Compose
            | Message::ReplyInline
            | Message::ArchiveSelected
            | Message::MarkReadSelected
            | Message::TrashSelected
            | Message::SearchChanged(_)
            | Message::SelectThread(_)
            | Message::SendDraft
            | Message::PreviewAttachment(_)
            | Message::OpenAttachment(_)
            | Message::DownloadAttachment(_)
            | Message::SelectNextThread
            | Message::SelectPreviousThread
            | Message::OpenThreadContext(_)
            | Message::OpenSelectedThreadContext
            | Message::ToggleShortcutsHelp
            | Message::ShowNarrowList
            | Message::ReconnectRequested
            | Message::WorkOfflineRequested
    )
}

fn open_account_window(app: &mut App) -> Task<Message> {
    app.account_setup_visible = true;
    if let Some(id) = app.account_window {
        return window::gain_focus(id);
    }

    let (_, open) = window::open(window::Settings {
        size: iced::Size::new(600.0, 550.0),
        min_size: Some(iced::Size::new(600.0, 550.0)),
        max_size: Some(iced::Size::new(600.0, 550.0)),
        position: window::Position::Centered,
        resizable: false,
        exit_on_close_request: true,
        ..Default::default()
    });

    open.map(|id| Message::WindowOpened(WindowKind::AccountSettings, id))
}

fn close_account_window(app: &mut App) -> Task<Message> {
    app.account_setup_visible = false;
    let Some(id) = app.account_window.take() else {
        return Task::none();
    };
    window::close(id)
}

fn account_settings_window(app: &App) -> Element<'_, Message> {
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

    container(crate::views::account_setup::view(
        crate::views::account_setup::AccountSetupViewState {
            identities: &app.identities,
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
        },
    ))
    .width(Length::Fill)
    .height(Length::Fill)
    .center(Length::Fill)
    .style(|_| container::Style {
        background: Some(iced::Background::Color(crate::theme::BACKGROUND)),
        ..container::Style::default()
    })
    .into()
}

fn start_view_transition(app: &mut App, label: &str) {
    app.transition_label = label.to_string();
    app.transition_ticks_remaining = 6;
}

fn transition_progress(app: &App) -> f32 {
    const TOTAL_TICKS: f32 = 6.0;
    ((TOTAL_TICKS - app.transition_ticks_remaining as f32) / TOTAL_TICKS).clamp(0.0, 1.0)
}

fn transition_strip(app: &App) -> Element<'_, Message> {
    let progress = transition_progress(app);
    container(
        column![
            row![
                text(&app.transition_label)
                    .size(crate::theme::FONT_CAPTION)
                    .color(crate::theme::ACCENT),
                iced::widget::horizontal_space(),
                text("view transition")
                    .size(crate::theme::FONT_CAPTION)
                    .color(crate::theme::TEXT_MUTED),
            ]
            .align_y(iced::Alignment::Center),
            progress_bar(0.0..=1.0, progress),
        ]
        .spacing(crate::theme::SPACE_XS),
    )
    .padding([6, 10])
    .width(Length::Fill)
    .style(|_| container::Style {
        background: Some(iced::Background::Color(crate::theme::SURFACE_ALT)),
        border: iced::Border {
            width: 1.0,
            radius: crate::theme::RADIUS_LG.into(),
            color: crate::theme::ACCENT_MUTED,
        },
        ..container::Style::default()
    })
    .into()
}

fn provider_name(provider: &ProviderKind) -> &'static str {
    match provider {
        ProviderKind::GenericImap => "IMAP",
        ProviderKind::Gmail => "Gmail",
        ProviderKind::Outlook => "Outlook",
        ProviderKind::Jmap => "JMAP",
    }
}

fn sidebar_accounts(app: &App) -> Element<'_, Message> {
    use iced::widget::button;

    let mut col =
        column![crate::components::list::section_label("ACCOUNTS")].spacing(crate::theme::SPACE_XS);

    if app.accounts.is_empty() {
        col = col.push(
            container(
                text("No accounts configured")
                    .size(12)
                    .color(crate::theme::TEXT_MUTED),
            )
            .padding(crate::theme::SPACE_SM)
            .width(Length::Fill),
        );
    } else {
        for account in &app.accounts {
            let provider_lbl = provider_name(&account.provider);
            let account_has_error = app.notifications.iter().any(|notification| {
                notification.kind == NotificationKind::Error
                    && notification.account_id.as_ref() == Some(&account.id)
            });
            let status_text = match (account.enabled, app.network_online, account_has_error) {
                (_, _, true) => format!("{provider_lbl} - Needs attention"),
                (false, _, _) => format!("{provider_lbl} - Disabled"),
                (true, false, _) => format!("{provider_lbl} - Offline"),
                (true, true, _) => format!("{provider_lbl} - Ready"),
            };

            let status_color = if account_has_error {
                crate::theme::DANGER
            } else if account.enabled && app.network_online {
                crate::theme::SUCCESS
            } else {
                crate::theme::TEXT_MUTED
            };

            let manage_btn = button(
                row![
                    Icon::Settings.view_styled(13.0, crate::theme::ACCENT),
                    text("Manage account").size(12).color(crate::theme::ACCENT),
                    iced::widget::horizontal_space(),
                ]
                .spacing(6)
                .align_y(iced::Alignment::Center),
            )
            .width(Length::Fill)
            .padding([6, 8])
            .style(|_, status| account_action_style(crate::theme::ACCENT, status))
            .on_press(Message::EditAccount(account.id.clone()));

            let mut actions = column![manage_btn].spacing(4).width(Length::Fill);
            if account.enabled {
                let (icon, label, color, message) = if app.network_online {
                    (
                        Icon::WifiOff,
                        "Work offline",
                        crate::theme::TEXT_MUTED,
                        Message::WorkOfflineRequested,
                    )
                } else {
                    (
                        Icon::Wifi,
                        "Reconnect",
                        crate::theme::ACCENT,
                        Message::ReconnectRequested,
                    )
                };

                actions = actions.push(
                    button(
                        row![
                            icon.view_styled(13.0, color),
                            text(label).size(12).color(color),
                            iced::widget::horizontal_space(),
                        ]
                        .spacing(6)
                        .align_y(iced::Alignment::Center),
                    )
                    .width(Length::Fill)
                    .padding([6, 8])
                    .style(move |_, status| account_action_style(color, status))
                    .on_press(message),
                );
            }

            let account_card = container(
                column![
                    text(&account.email).size(13).color(crate::theme::TEXT),
                    text(status_text).size(11).color(status_color),
                    crate::components::surface::divider(),
                    actions,
                ]
                .spacing(6),
            )
            .padding(crate::theme::SPACE_SM)
            .width(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(crate::theme::SURFACE_ALT)),
                border: iced::Border {
                    width: 1.0,
                    radius: crate::theme::RADIUS_MD.into(),
                    color: crate::theme::BORDER,
                },
                ..container::Style::default()
            });

            col = col.push(account_card);
        }
    }

    let add_account_btn = button(
        row![
            Icon::AccountAdd.view_styled(14.0, crate::theme::ACCENT),
            text("+ Add account").size(13).color(crate::theme::ACCENT)
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center),
    )
    .width(Length::Fill)
    .padding([8, 12])
    .on_press(Message::AddAccount)
    .style(|_, status| {
        let bg_color = match status {
            button::Status::Hovered => iced::Color {
                r: crate::theme::ACCENT_MUTED.r,
                g: crate::theme::ACCENT_MUTED.g,
                b: crate::theme::ACCENT_MUTED.b,
                a: 0.25,
            },
            button::Status::Pressed => iced::Color {
                r: crate::theme::ACCENT_MUTED.r,
                g: crate::theme::ACCENT_MUTED.g,
                b: crate::theme::ACCENT_MUTED.b,
                a: 0.35,
            },
            _ => iced::Color {
                r: crate::theme::ACCENT_MUTED.r,
                g: crate::theme::ACCENT_MUTED.g,
                b: crate::theme::ACCENT_MUTED.b,
                a: 0.15,
            },
        };

        button::Style {
            background: Some(iced::Background::Color(bg_color)),
            text_color: crate::theme::ACCENT,
            border: iced::Border {
                color: crate::theme::ACCENT,
                width: 1.0,
                radius: crate::theme::RADIUS_MD.into(),
            },
            shadow: iced::Shadow::default(),
        }
    });

    col = col.push(add_account_btn);

    col.into()
}

fn account_action_style(
    text_color: iced::Color,
    status: iced::widget::button::Status,
) -> iced::widget::button::Style {
    let background = match status {
        iced::widget::button::Status::Hovered => crate::theme::SURFACE_HOVER,
        iced::widget::button::Status::Pressed => crate::theme::ROW_SELECTED,
        _ => crate::theme::SURFACE,
    };

    iced::widget::button::Style {
        background: Some(iced::Background::Color(background)),
        text_color,
        border: iced::Border {
            color: crate::theme::BORDER,
            width: 1.0,
            radius: crate::theme::RADIUS_MD.into(),
        },
        shadow: iced::Shadow::default(),
    }
}

fn shortcut_hint(app: &App) -> &'static str {
    if app.shortcuts_help_visible {
        "Press Esc or click Close to return"
    } else {
        "Press ? for keyboard shortcuts"
    }
}

fn reader_action_bar(app: &App) -> Element<'_, Message> {
    let mut actions = row![].spacing(crate::theme::SPACE_XS);
    if app.selected_body.is_some() {
        let is_unread = app
            .selected_body
            .as_ref()
            .map(|body| {
                app.threads
                    .iter()
                    .any(|t| t.id == body.thread_id && t.unread)
            })
            .unwrap_or(false);
        let mark_label = if is_unread {
            "Mark read"
        } else {
            "Mark unread"
        };

        actions = actions
            .push(crate::components::action_bar::button_text_with_icon(
                "Reply",
                Icon::Reply,
                crate::theme::TEXT_MUTED,
                Message::ReplyInline,
            ))
            .push(crate::components::action_bar::button_text_with_icon(
                "Reply all",
                Icon::Reply,
                crate::theme::TEXT_MUTED,
                Message::ReplyInline,
            ))
            .push(crate::components::action_bar::button_text_with_icon(
                "Forward",
                Icon::Forward,
                crate::theme::TEXT_MUTED,
                Message::ReplyInline,
            ))
            .push(crate::components::action_bar::button_text_with_icon(
                "Archive",
                Icon::Archive,
                crate::theme::TEXT_MUTED,
                Message::ArchiveSelected,
            ))
            .push(crate::components::action_bar::button_text_with_icon(
                "Delete",
                Icon::Delete,
                crate::theme::TEXT_MUTED,
                Message::TrashSelected,
            ))
            .push(crate::components::action_bar::button_text_with_icon(
                mark_label,
                Icon::CheckCircle,
                crate::theme::TEXT_MUTED,
                Message::MarkReadSelected,
            ))
            .push(crate::components::action_bar::button_text_with_icon(
                "More",
                Icon::More,
                crate::theme::TEXT_MUTED,
                Message::ToggleShortcutsHelp,
            ));
    }

    let title = app
        .selected_body
        .as_ref()
        .map(|body| body.subject.as_str())
        .unwrap_or("Message");

    let mut left_content = row![]
        .spacing(crate::theme::SPACE_SM)
        .align_y(iced::Alignment::Center);
    if app.window_size.width <= 1200.0 && app.narrow_pane_view == NarrowPaneView::Detail {
        left_content = left_content.push(crate::components::action_bar::button_text(
            "❮ Back",
            Message::ShowNarrowList,
        ));
    }
    left_content = left_content.push(text(title).size(13).color(crate::theme::TEXT));

    let bar = row![left_content, iced::widget::horizontal_space(), actions,]
        .align_y(iced::Alignment::Center)
        .spacing(crate::theme::SPACE_SM)
        .padding(crate::theme::SPACE_SM);

    crate::components::surface::toolbar_surface(bar).into()
}

fn thread_context_menu<'a>(app: &'a App, thread_id: &'a ThreadId) -> Element<'a, Message> {
    let title = app
        .threads
        .iter()
        .find(|thread| thread.id == *thread_id)
        .map(|thread| thread.subject.as_str())
        .unwrap_or("Thread actions");

    container(
        column![
            row![
                text("Focused actions")
                    .size(crate::theme::FONT_CAPTION)
                    .color(crate::theme::ACCENT),
                iced::widget::horizontal_space(),
                crate::components::action_bar::button_text("Close", Message::CloseThreadContext),
            ]
            .align_y(iced::Alignment::Center),
            text(title).size(13).color(crate::theme::TEXT),
            row![
                crate::components::action_bar::button_text_with_icon(
                    "Reply",
                    Icon::Reply,
                    crate::theme::TEXT_MUTED,
                    Message::ReplyInline
                ),
                crate::components::action_bar::button_text_with_icon(
                    "Archive",
                    Icon::Archive,
                    crate::theme::TEXT_MUTED,
                    Message::ArchiveSelected
                ),
                crate::components::action_bar::button_text_with_icon(
                    "Mark read",
                    Icon::CheckCircle,
                    crate::theme::TEXT_MUTED,
                    Message::MarkReadSelected
                ),
                crate::components::action_bar::button_text_with_icon(
                    "Trash",
                    Icon::Delete,
                    crate::theme::TEXT_MUTED,
                    Message::TrashSelected
                ),
            ]
            .spacing(crate::theme::SPACE_XS),
            text("Keyboard: R reply · D trash · Esc close")
                .size(crate::theme::FONT_CAPTION)
                .color(crate::theme::TEXT_MUTED),
        ]
        .spacing(crate::theme::SPACE_XS)
        .padding(crate::theme::SPACE_SM),
    )
    .width(Length::Fill)
    .style(|_| container::Style {
        background: Some(iced::Background::Color(crate::theme::SURFACE_ALT)),
        border: iced::Border {
            width: 2.0,
            radius: crate::theme::RADIUS_LG.into(),
            color: crate::theme::ACCENT,
        },
        ..container::Style::default()
    })
    .into()
}

fn global_banners_view(app: &App) -> Element<'_, Message> {
    let mut banner_row = row![].spacing(16).align_y(iced::Alignment::Center);

    let pending_send = app
        .send_queue
        .iter()
        .find(|item| item.status == "pending" && item.retry_count == 0);
    if let Some(item) = pending_send {
        banner_row = banner_row.push(
            row![
                Icon::Send.view_styled(16.0, crate::theme::ACCENT),
                text("Sending message...")
                    .size(13)
                    .color(crate::theme::TEXT),
                crate::components::action_bar::button_text(
                    "Undo",
                    Message::CancelSend(item.draft_id.clone()),
                )
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
        );
    }

    if !app.conflicts.is_empty() {
        let text_lbl = if app.conflicts.len() == 1 {
            "1 sync conflict".to_string()
        } else {
            format!("{} sync conflicts", app.conflicts.len())
        };
        banner_row = banner_row.push(
            row![
                Icon::Warning.view_styled(16.0, crate::theme::WARNING),
                text(text_lbl).size(13).color(crate::theme::TEXT),
                crate::components::action_bar::button_text("Resolve", Message::SyncQueued) // In a real app we'd open a modal
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
        );
    }

    if !app.notifications.is_empty() {
        let account_issue = app
            .notifications
            .iter()
            .rev()
            .find(|notification| notification.kind == NotificationKind::Error);
        if let Some(notification) = account_issue {
            banner_row = banner_row.push(
                row![
                    Icon::Error.view_styled(16.0, crate::theme::DANGER),
                    text(&notification.body).size(13).color(crate::theme::TEXT),
                    crate::components::action_bar::button_text("Review", Message::AddAccount),
                    crate::components::action_bar::button_text(
                        "Clear",
                        Message::ClearNotifications
                    ),
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center),
            );
        } else if app.unread_notifications > 0 {
            banner_row = banner_row.push(
                row![
                    Icon::Bell.view_styled(16.0, crate::theme::ACCENT),
                    text("New account or mail activity")
                        .size(13)
                        .color(crate::theme::TEXT),
                    crate::components::action_bar::button_text(
                        "Clear",
                        Message::ClearNotifications
                    )
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center),
            );
        }
    }

    container(banner_row)
        .padding(8)
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(crate::theme::SURFACE_ALT)),
            border: iced::Border {
                width: 1.0,
                radius: 4.0.into(),
                color: crate::theme::BORDER,
            },
            ..container::Style::default()
        })
        .into()
}

#[allow(dead_code)]
fn conflicts_view<'a>(conflicts: &'a [ConflictSummary]) -> Element<'a, Message> {
    let mut content = column![
        row![
            crate::components::list::section_label("Sync conflicts"),
            iced::widget::horizontal_space(),
            crate::components::badge::count(conflicts.len().min(u32::MAX as usize) as u32),
        ]
        .align_y(iced::Alignment::Center)
    ]
    .spacing(6)
    .padding([8, 12]);

    for conflict in conflicts.iter().take(3) {
        content = content.push(
            row![
                column![
                    text(&conflict.subject).size(13).color(crate::theme::TEXT),
                    text(&conflict.reason)
                        .size(12)
                        .color(crate::theme::TEXT_MUTED),
                ]
                .spacing(2)
                .width(Length::Fill),
                crate::components::action_bar::button_text(
                    "Open",
                    Message::SelectThread(conflict.thread_id.clone()),
                ),
                crate::components::action_bar::button_text(
                    "Keep",
                    Message::ResolveConflict(
                        conflict.message_id.clone(),
                        ConflictResolution::KeepLocal,
                    ),
                ),
                crate::components::action_bar::button_text(
                    "Accept",
                    Message::ResolveConflict(
                        conflict.message_id.clone(),
                        ConflictResolution::AcceptRemote,
                    ),
                ),
                crate::components::action_bar::button_text(
                    "Requeue",
                    Message::ResolveConflict(
                        conflict.message_id.clone(),
                        ConflictResolution::RequeueLocal,
                    ),
                ),
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
        );
    }

    container(content)
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(crate::theme::SURFACE_ALT)),
            border: iced::Border {
                width: 1.0,
                radius: 4.0.into(),
                color: crate::theme::WARNING,
            },
            ..container::Style::default()
        })
        .into()
}

#[allow(dead_code)]
fn notification_sidebar_controls(app: &App) -> Element<'_, Message> {
    if app.notification_policy.quiet {
        return crate::components::action_bar::button_toolbar_with_icon(
            "Unmute",
            Icon::Bell,
            crate::theme::TEXT_MUTED,
            Message::SetNotificationsQuiet(false),
        );
    }

    row![
        crate::components::action_bar::button_toolbar_with_icon(
            "15m",
            Icon::BellOff,
            crate::theme::TEXT_MUTED,
            Message::SetNotificationsQuietFor(900)
        ),
        crate::components::action_bar::button_toolbar_with_icon(
            "1h",
            Icon::BellOff,
            crate::theme::TEXT_MUTED,
            Message::SetNotificationsQuietFor(60 * 60)
        ),
        crate::components::action_bar::button_toolbar_with_icon(
            "4h",
            Icon::BellOff,
            crate::theme::TEXT_MUTED,
            Message::SetNotificationsQuietFor(4 * 60 * 60)
        ),
    ]
    .spacing(crate::theme::SPACE_XS)
    .into()
}

fn quiet_duration_label(seconds: i64) -> String {
    let minutes = (seconds.max(60) + 59) / 60;
    if minutes < 60 {
        if minutes == 1 {
            "1 minute".to_string()
        } else {
            format!("{minutes} minutes")
        }
    } else {
        let hours = (minutes + 59) / 60;
        if hours == 1 {
            "1 hour".to_string()
        } else {
            format!("{hours} hours")
        }
    }
}

#[allow(dead_code)]
fn notifications_view<'a>(
    notifications: &'a [DesktopNotification],
    unread: u32,
    policy: &'a NotificationPolicyState,
) -> Element<'a, Message> {
    let mut content = column![
        row![
            crate::components::list::section_label("Notifications"),
            iced::widget::horizontal_space(),
            crate::components::badge::count(unread),
            crate::components::action_bar::button_text(
                if policy.quiet { "Notify" } else { "Quiet" },
                Message::SetNotificationsQuiet(!policy.quiet),
            ),
            crate::components::action_bar::button_text(
                "15m",
                Message::SetNotificationsQuietFor(900)
            ),
            crate::components::action_bar::button_text(
                "1h",
                Message::SetNotificationsQuietFor(60 * 60)
            ),
            crate::components::action_bar::button_text(
                "4h",
                Message::SetNotificationsQuietFor(4 * 60 * 60)
            ),
            crate::components::action_bar::button_text("Clear", Message::ClearNotifications),
        ]
        .align_y(iced::Alignment::Center)
    ]
    .spacing(6)
    .padding([8, 12]);

    if policy.quiet || policy.suppressed_count > 0 {
        content = content.push(
            text(&policy.reason)
                .size(crate::theme::FONT_CAPTION)
                .color(crate::theme::TEXT_MUTED),
        );
    }

    for notification in notifications.iter().rev().take(3) {
        content = content.push(
            row![
                crate::components::badge::pill(notification_kind_label(&notification.kind)),
                column![
                    text(&notification.title).size(13).color(crate::theme::TEXT),
                    text(&notification.body)
                        .size(12)
                        .color(crate::theme::TEXT_MUTED),
                ]
                .spacing(2)
                .width(Length::Fill),
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
        );
    }

    container(content)
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(crate::theme::SURFACE_ALT)),
            border: iced::Border {
                width: 1.0,
                radius: 4.0.into(),
                color: crate::theme::BORDER,
            },
            ..container::Style::default()
        })
        .into()
}

#[allow(dead_code)]
fn notification_kind_label(kind: &NotificationKind) -> &'static str {
    match kind {
        NotificationKind::NewMail => "MAIL",
        NotificationKind::Sync => "SYNC",
        NotificationKind::Send => "SEND",
        NotificationKind::Warning => "WARN",
        NotificationKind::Error => "ERR",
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
                |_| Message::SyncQueued,
            );
        }
        EngineEvent::AccountsUpdated(accounts) => {
            app.accounts = accounts;
            app.status = "Accounts loaded".to_string();
        }
        EngineEvent::IdentitiesUpdated(identities) => {
            app.identities = identities;
            app.status = "Identities loaded".to_string();
        }
        EngineEvent::TrustedSendersUpdated(senders) => {
            app.trusted_senders = senders.into_iter().collect();
            refresh_selected_render_tree(app);
        }
        EngineEvent::MailboxesUpdated(mailboxes) => {
            app.mailboxes = mailboxes;
            app.status = "Mailboxes loaded".to_string();
        }
        EngineEvent::AccountSaved(account) => {
            app.editing_account_id = None;
            app.view_mode = ViewMode::Reader;
            reset_account_form(app);
            app.status = format!("Account saved: {}", account.email);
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
                Err(error) => format!("OAuth2 setup failed: {error}"),
            };
        }
        EngineEvent::OAuth2Completed(result) => {
            app.status = match result {
                Ok(reference) => format!("OAuth2 credential stored: {}", reference.key),
                Err(error) => format!("OAuth2 incomplete: {error}"),
            };
        }
        EngineEvent::CredentialStoreChecked(status) => {
            app.status = if status.available {
                "Ready".to_string()
            } else {
                user_facing_error(&status.message)
            };
        }
        EngineEvent::CredentialSaved(result) => {
            app.status = match result {
                Ok(reference) => {
                    app.account_password.clear();
                    format!("Credential stored: {}", reference.key)
                }
                Err(error) => format!("Credential storage failed: {error}"),
            };
        }
        EngineEvent::IdentitySaved(identity) => {
            app.identity_name.clear();
            app.identity_email.clear();
            app.status = format!("Identity saved: {}", identity.email);
        }
        EngineEvent::SyncProgress { progress, .. } => {
            app.status = format!("Sync {:.0}%", progress * 100.0);
        }
        EngineEvent::NewMessages { messages, .. } => {
            app.status = format!("{} new message(s)", messages.len());
        }
        EngineEvent::ThreadsUpdated(threads) => {
            app.threads = threads;
            app.status = "Threads updated".to_string();
        }
        EngineEvent::MessageLoaded(body) => {
            app.pending_link_url = None;
            app.expanded_quotes.clear();
            let allow_remote = is_remote_images_allowed(app, &body);
            app.selected_render = Some(render_message_body(&body, allow_remote));
            app.selected_thread = Some(body.thread_id.clone());
            app.selected_body = Some(body);
            app.status = "Message loaded".to_string();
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
                app.status = format!("Opened attachment: {}", request.attachment.filename);
            }
            Err(error) => {
                app.status = user_facing_error(&format!("Attachment open failed: {error}"));
            }
        },
        EngineEvent::AttachmentTransfersUpdated(transfers) => {
            app.attachment_transfers = transfers;
            app.status = "Attachment transfer state updated".to_string();
        }
        EngineEvent::SendQueueUpdated(queue) => {
            app.send_queue = queue;
            app.status = "Send queue updated".to_string();
        }
        EngineEvent::NetworkStatusChanged(status) => {
            let was_offline = !app.network_online;
            app.network_online = status.online;
            app.status = status.reason;
            if was_offline && app.network_online {
                return network_resume_task(app);
            }
        }
        EngineEvent::ConflictsUpdated(conflicts) => {
            app.conflicts = conflicts;
            if !app.conflicts.is_empty() {
                app.status = format!("{} sync conflict(s)", app.conflicts.len());
            }
        }
        EngineEvent::NotificationRaised(mut notification) => {
            notification.body = user_facing_error(&notification.body);
            app.status = notification.title.clone();
            app.notifications.push(notification);
            app.unread_notifications = app.unread_notifications.saturating_add(1);
            if app.notifications.len() > 20 {
                let overflow = app.notifications.len() - 20;
                app.notifications.drain(0..overflow);
            }
        }
        EngineEvent::NotificationPolicyChanged(policy) => {
            app.status = policy.reason.clone();
            app.notification_policy = policy;
        }
        EngineEvent::SendResult { result, .. } => {
            app.status = match result {
                Ok(()) => {
                    app.draft_to.clear();
                    app.draft_subject.clear();
                    app.draft_body.clear();
                    app.view_mode = ViewMode::Reader;
                    "Message sent".to_string()
                }
                Err(error) => user_facing_error(&format!("Send failed: {error}")),
            };
        }
        EngineEvent::Error(error) => {
            app.status = user_facing_error(&error);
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
        |_| Message::SyncQueued,
    )
}

fn enabled_account_ids(app: &App) -> Vec<AccountId> {
    app.accounts
        .iter()
        .filter(|account| account.enabled)
        .map(|account| account.id.clone())
        .collect()
}

fn active_account_id(app: &App) -> AccountId {
    if let Some(mb_id) = &app.selected_mailbox_id
        && let Some(mb) = app.mailboxes.iter().find(|m| &m.id == mb_id)
    {
        return mb.account_id.clone();
    }
    if let Some(thread_id) = &app.selected_thread
        && let Some(thread) = app.threads.iter().find(|t| &t.id == thread_id)
    {
        return thread.account_id.clone();
    }
    if let Some(acc) = app.accounts.iter().find(|a| a.enabled) {
        return acc.id.clone();
    }
    if let Some(acc) = app.accounts.first() {
        return acc.id.clone();
    }
    AccountId("local-demo".to_string())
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

fn selected_action_status(app: &App, action: &str) -> String {
    match app.selected_thread.as_ref() {
        Some(_) => format!("{action} queued"),
        None => format!("Select a message to {action}"),
    }
}

fn keyboard_shortcut(key: Key, modifiers: Modifiers) -> Option<Message> {
    if modifiers.command() || modifiers.control() || modifiers.alt() {
        return None;
    }

    match key.as_ref() {
        Key::Character("j") | Key::Named(key::Named::ArrowDown) => Some(Message::SelectNextThread),
        Key::Character("k") | Key::Named(key::Named::ArrowUp) => {
            Some(Message::SelectPreviousThread)
        }
        Key::Character("m") => Some(Message::OpenSelectedThreadContext),
        Key::Character("e") => Some(Message::ArchiveSelected),
        Key::Character("r") => Some(Message::ReplyInline),
        Key::Character("d") | Key::Named(key::Named::Delete) => Some(Message::TrashSelected),
        Key::Character("?") => Some(Message::ToggleShortcutsHelp),
        Key::Named(key::Named::Escape) => Some(Message::CancelActivePanel),
        _ => None,
    }
}

fn select_relative_thread(app: &mut App, direction: isize) -> Task<Message> {
    if app.account_window.is_some() || app.view_mode != ViewMode::Reader || app.threads.is_empty() {
        return Task::none();
    }

    let current_index = app
        .selected_thread
        .as_ref()
        .and_then(|selected| app.threads.iter().position(|thread| thread.id == *selected));
    let next_index = match (current_index, direction.is_negative()) {
        (Some(index), true) => index.saturating_sub(1),
        (Some(index), false) => (index + 1).min(app.threads.len() - 1),
        (None, true) => app.threads.len() - 1,
        (None, false) => 0,
    };
    let thread_id = app.threads[next_index].id.clone();
    let engine = app.engine.clone();

    app.selected_thread = Some(thread_id.clone());
    app.inline_reply_open = false;
    app.context_thread = None;
    app.attachment_preview = None;
    app.attachment_open = None;
    app.status = "Loading message".to_string();

    Task::perform(
        async move {
            let _ = engine.send(EngineCommand::LoadThread(thread_id)).await;
        },
        |_| Message::SyncQueued,
    )
}

fn reply_subject(subject: &str) -> String {
    if subject.trim_start().to_ascii_lowercase().starts_with("re:") {
        subject.to_string()
    } else {
        format!("Re: {subject}")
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
            return Err("Enter the incoming mail server address".to_string());
        }
        if smtp_host.is_empty() {
            return Err("Enter the outgoing mail server address".to_string());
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
        .ok_or_else(|| "Edit an account before adding an identity".to_string())?;
    let name = app.identity_name.trim();
    let email = app.identity_email.trim();

    if name.is_empty() {
        return Err("Enter an identity display name".to_string());
    }
    if email.is_empty() || !email.contains('@') {
        return Err("Enter a valid identity email".to_string());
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
        "Secure sign-in is required for this mail provider. Start OAuth2 authorization from the account card".to_string()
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

fn shortcuts_help_modal<'a>() -> Element<'a, Message> {
    container(
        column![
            row![
                text("Keyboard Shortcuts")
                    .size(crate::theme::FONT_TITLE)
                    .color(crate::theme::TEXT),
                iced::widget::horizontal_space(),
                crate::components::action_bar::button_text_with_icon(
                    "Close",
                    Icon::Delete,
                    crate::theme::TEXT_MUTED,
                    Message::ToggleShortcutsHelp,
                ),
            ]
            .align_y(iced::Alignment::Center),
            crate::components::surface::divider(),
            column![
                shortcut_row("J / Arrow Down", "Move to next message"),
                shortcut_row("K / Arrow Up", "Move to previous message"),
                shortcut_row("R", "Reply to current message inline"),
                shortcut_row("D / Delete", "Move current message to trash"),
                shortcut_row("M", "Open context actions menu"),
                shortcut_row("Esc", "Close active panels, dialogs, or compose"),
                shortcut_row("?", "Toggle this shortcuts help dialog"),
            ]
            .spacing(12),
        ]
        .spacing(16)
        .padding(24),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .style(|_| container::Style {
        background: Some(iced::Background::Color(crate::theme::SURFACE_ALT)),
        border: iced::Border {
            width: 1.0,
            radius: crate::theme::RADIUS_LG.into(),
            color: crate::theme::BORDER,
        },
        ..container::Style::default()
    })
    .into()
}

fn shortcut_row<'a>(key: &'static str, description: &'static str) -> Element<'a, Message> {
    row![
        container(
            text(key)
                .size(12)
                .font(iced::Font::MONOSPACE)
                .color(crate::theme::TEXT)
        )
        .padding([4, 8])
        .style(|_| container::Style {
            background: Some(iced::Background::Color(crate::theme::SURFACE)),
            border: iced::Border {
                width: 1.0,
                radius: crate::theme::RADIUS_SM.into(),
                color: crate::theme::BORDER,
            },
            ..container::Style::default()
        }),
        text(description).size(13).color(crate::theme::TEXT_MUTED),
    ]
    .spacing(12)
    .align_y(iced::Alignment::Center)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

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
}
