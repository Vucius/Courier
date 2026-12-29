use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use courier_adapter::{
    AccountConnectionCheck, AttachmentFetchRequest, ConfiguredRemote, CredentialSecretResolver,
    ImapIdleOutcome, MailRemote,
};
use courier_credential::{
    CredentialStore, OsCredentialStore, account_credential_refs, credential_ref,
};
use courier_proto::{
    AccountConfig, AccountConnectionTestResult, AccountId, AccountState, AccountSummary,
    AttachmentId, AttachmentOpenRequest, AttachmentSummary, AttachmentTransfer,
    AttachmentTransferStatus, AuthType, CredentialKind, CredentialSecret, DesktopNotification,
    EndpointCheckResult, EngineCommand, EngineEvent, MailboxId, MailboxRole, MailboxSummary,
    MessageBody, MessageId, NetworkStatus, NotificationKind, NotificationPolicyState,
    OAuth2AuthorizationRequest, OAuth2Callback, OAuth2ClientConfig, ProviderKind, TaskId, ThreadId,
    ThreadSummary,
};
use courier_provider::oauth2_client_config;
use courier_search::SearchIndex;
use courier_security::{
    build_offline_sanitized_html_document, classify_attachment, validate_external_link,
};
use courier_storage::Storage;
use courier_sync::{SyncReport, SyncScheduler};
use oauth2::{
    AuthUrl, AuthorizationCode, ClientId, CsrfToken, EndpointNotSet, EndpointSet,
    PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, RefreshToken, Scope, TokenResponse, TokenUrl,
    basic::BasicClient,
};
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;

pub type Result<T> = std::result::Result<T, Error>;
type ReadyOAuth2Client =
    BasicClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("engine command channel is closed")]
    CommandChannelClosed,
    #[error("storage error: {0}")]
    Storage(#[from] courier_storage::Error),
}

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub data_dir: PathBuf,
}

#[derive(Clone)]
pub struct EngineHandle {
    command_tx: mpsc::Sender<EngineCommand>,
    event_tx: broadcast::Sender<EngineEvent>,
}

impl EngineHandle {
    pub async fn send(&self, command: EngineCommand) -> Result<()> {
        self.command_tx
            .send(command)
            .await
            .map_err(|_| Error::CommandChannelClosed)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<EngineEvent> {
        self.event_tx.subscribe()
    }
}

pub fn spawn_engine(config: EngineConfig) -> (EngineHandle, JoinHandle<Result<()>>) {
    let (command_tx, command_rx) = mpsc::channel(128);
    let (event_tx, _) = broadcast::channel(256);
    let (sync_result_tx, sync_result_rx) = mpsc::channel(64);
    let (idle_wakeup_tx, idle_wakeup_rx) = mpsc::channel(64);
    let handle = EngineHandle {
        command_tx: command_tx.clone(),
        event_tx: event_tx.clone(),
    };

    let runtime = EngineRuntime {
        config,
        event_tx,
        command_tx: command_tx.clone(),
        command_rx,
        sync_result_tx,
        sync_result_rx,
        idle_wakeup_tx,
        idle_wakeup_rx,
        in_flight_syncs: HashSet::new(),
        idle_watchers: HashMap::new(),
        notifications: NotificationPolicy::default(),
        attachment_transfers: HashMap::new(),
        pending_oauth2: HashMap::new(),
        network_online: true,
        active_mailbox_id: None,
        active_query: String::new(),
    };
    let join = tokio::spawn(async move {
        let result = runtime.run().await;
        if let Err(ref error) = result {
            tracing::error!(error = %error, "engine runtime exited with error");
        }
        result
    });

    (handle, join)
}

pub struct MailService;
pub struct InboxService;
pub struct DraftService;
pub struct AccountService;
pub struct AttachmentService;

struct SyncCompletion {
    account_id: AccountId,
    result: std::result::Result<SyncReport, String>,
}

struct EngineRuntime {
    config: EngineConfig,
    event_tx: broadcast::Sender<EngineEvent>,
    command_tx: mpsc::Sender<EngineCommand>,
    command_rx: mpsc::Receiver<EngineCommand>,
    sync_result_tx: mpsc::Sender<SyncCompletion>,
    sync_result_rx: mpsc::Receiver<SyncCompletion>,
    idle_wakeup_tx: mpsc::Sender<AccountId>,
    idle_wakeup_rx: mpsc::Receiver<AccountId>,
    in_flight_syncs: HashSet<AccountId>,
    idle_watchers: HashMap<AccountId, JoinHandle<()>>,
    notifications: NotificationPolicy,
    attachment_transfers: HashMap<String, AttachmentTransfer>,
    pending_oauth2: HashMap<String, PendingOAuth2>,
    network_online: bool,
    active_mailbox_id: Option<MailboxId>,
    active_query: String,
}

struct PendingOAuth2 {
    config: OAuth2ClientConfig,
    state: String,
    pkce_verifier: PkceCodeVerifier,
}

#[derive(Default)]
struct NotificationPolicy {
    recent: Vec<NotificationRecord>,
    quiet: bool,
    quiet_until: Option<i64>,
    suppressed_count: u32,
    last_suppressed_at: Option<i64>,
}

struct NotificationRecord {
    key: String,
    created_at: i64,
}

impl NotificationPolicy {
    const DEDUPE_WINDOW_SECONDS: i64 = 30;
    const MAX_RECENT: usize = 64;

    fn should_publish(&mut self, notification: &DesktopNotification) -> bool {
        let now = notification.created_at;
        self.expire_quiet(now);
        if self.is_quiet(now) && notification.kind != NotificationKind::Error {
            self.suppressed_count = self.suppressed_count.saturating_add(1);
            self.last_suppressed_at = Some(now);
            return false;
        }

        self.recent
            .retain(|record| now.saturating_sub(record.created_at) <= Self::DEDUPE_WINDOW_SECONDS);

        let key = notification_key(notification);
        if self.recent.iter().any(|record| record.key == key) {
            return false;
        }

        self.recent.push(NotificationRecord {
            key,
            created_at: now,
        });
        if self.recent.len() > Self::MAX_RECENT {
            let overflow = self.recent.len() - Self::MAX_RECENT;
            self.recent.drain(0..overflow);
        }

        true
    }

    fn set_quiet(&mut self, quiet: bool) {
        self.quiet = quiet;
        self.quiet_until = None;
        if !quiet {
            self.suppressed_count = 0;
            self.last_suppressed_at = None;
        }
    }

    fn set_quiet_for(&mut self, seconds: i64, now: i64) {
        self.quiet = false;
        self.quiet_until = Some(now.saturating_add(seconds.max(0)));
    }

    fn expire_quiet(&mut self, now: i64) {
        if self.quiet_until.is_some_and(|until| until <= now) {
            self.quiet_until = None;
            self.suppressed_count = 0;
            self.last_suppressed_at = None;
        }
    }

    fn is_quiet(&self, now: i64) -> bool {
        self.quiet || self.quiet_until.is_some_and(|until| until > now)
    }

    fn state(&self) -> NotificationPolicyState {
        let now = unix_timestamp();
        let quiet = self.is_quiet(now);
        NotificationPolicyState {
            quiet,
            quiet_until: self.quiet_until.filter(|until| *until > now),
            suppressed_count: self.suppressed_count,
            last_suppressed_at: self.last_suppressed_at,
            reason: if quiet {
                if self.suppressed_count == 0 {
                    match self.quiet_until.filter(|until| *until > now) {
                        Some(until) => format!(
                            "Quiet notifications enabled for {}",
                            quiet_remaining_label(until, now)
                        ),
                        None => "Quiet notifications enabled".to_string(),
                    }
                } else {
                    format!(
                        "Quiet notifications enabled; {} notification(s) suppressed",
                        self.suppressed_count
                    )
                }
            } else {
                "Notifications enabled".to_string()
            },
        }
    }
}

impl EngineRuntime {
    async fn run(mut self) -> Result<()> {
        let storage = Storage::open(self.config.data_dir.clone())?;
        let migration_report = storage.initialize_with_report()?;
        tracing::info!(
            db_path = %migration_report.db_path.display(),
            migrations = ?migration_report.sql_migrations,
            compatibility_steps = ?migration_report.compatibility_steps,
            "storage migration runner completed"
        );
        seed_demo_data(&storage)?;

        let search = SearchIndex::new(storage.clone());
        let mut send_queue_tick = tokio::time::interval(Duration::from_secs(5));
        let mut sync_tick = tokio::time::interval(Duration::from_secs(120));

        let _ = self.event_tx.send(EngineEvent::Ready);
        self.publish_notification_policy();
        self.publish_snapshot(&storage, &search).await;
        self.reconcile_idle_watchers(&storage);

        loop {
            tokio::select! {
                command = self.command_rx.recv() => {
                    let Some(command) = command else {
                        break;
                    };
                    self.handle_command(command, &storage, &search).await;
                }
                Some(completion) = self.sync_result_rx.recv() => {
                    self.handle_sync_completed(&storage, &search, completion).await;
                }
                Some(account_id) = self.idle_wakeup_rx.recv() => {
                    if self.network_online {
                        self.spawn_account_sync(&storage, account_id);
                    }
                }
                _ = send_queue_tick.tick() => {
                    self.run_due_send_queue(&storage, &search).await;
                }
                _ = sync_tick.tick() => {
                    self.reconcile_idle_watchers(&storage);
                    if self.network_online
                        && let Ok(accounts) = storage.list_accounts()
                    {
                        for account in accounts {
                            if account.enabled && account.id.0 != "local-demo" {
                                self.spawn_account_sync(&storage, account.id);
                            }
                        }
                    }
                }
            }
        }

        for (_, handle) in self.idle_watchers.drain() {
            handle.abort();
        }

        Ok(())
    }

    fn spawn_account_sync(&mut self, storage: &Storage, account_id: AccountId) {
        if !self.network_online {
            self.publish_network_paused("Sync skipped because Courier is offline");
            let _ = self.event_tx.send(EngineEvent::Error(
                "Network is offline; sync is paused".to_string(),
            ));
            return;
        }

        if !self.in_flight_syncs.insert(account_id.clone()) {
            tracing::debug!(
                account_id = %account_id.0,
                "skipping duplicate sync while previous sync is still in flight"
            );
            return;
        }

        let _ = self.event_tx.send(EngineEvent::SyncProgress {
            account_id: account_id.clone(),
            progress: 0.25,
        });

        let storage_clone = storage.clone();
        let sync_result_tx = self.sync_result_tx.clone();
        tokio::spawn(async move {
            if let Err(error) =
                refresh_oauth2_if_needed_for_storage(&storage_clone, &account_id).await
            {
                tracing::warn!(
                    account_id = %account_id.0,
                    error = %error,
                    "oauth2 token refresh failed before sync"
                );
            }

            let result = match scheduler_for_account(&storage_clone, &account_id) {
                Ok(sync) => sync
                    .sync_now(account_id.clone())
                    .await
                    .map_err(|error| error.to_string()),
                Err(error) => Err(error),
            };

            let _ = sync_result_tx
                .send(SyncCompletion { account_id, result })
                .await;
        });
    }

    async fn handle_sync_completed(
        &mut self,
        storage: &Storage,
        search: &SearchIndex,
        completion: SyncCompletion,
    ) {
        let account_id = completion.account_id;
        self.in_flight_syncs.remove(&account_id);

        match completion.result {
            Ok(report) => {
                tracing::info!(
                    account_id = %report.account_id.0,
                    pending_ops = report.pending_ops,
                    applied_ops = report.applied_ops,
                    remote_messages = report.remote_messages,
                    remote_deleted = report.remote_deleted,
                    "sync queue flushed"
                );
                self.publish_snapshot(storage, search).await;
                self.publish_conflicts(storage);
                for update in report.mailbox_updates {
                    let _ = self.event_tx.send(EngineEvent::NewMessages {
                        mailbox_id: update.mailbox_id.clone(),
                        messages: update.message_ids.clone(),
                    });
                    if !update.message_ids.is_empty() {
                        self.publish_notification(DesktopNotification {
                            id: format!("new-mail:{}:{}", update.mailbox_id.0, unix_timestamp()),
                            kind: NotificationKind::NewMail,
                            title: "New mail".to_string(),
                            body: format!("{} new message(s) arrived", update.message_ids.len()),
                            account_id: Some(account_id.clone()),
                            message_ids: update.message_ids,
                            created_at: unix_timestamp(),
                        });
                    }
                }
                let _ = self.event_tx.send(EngineEvent::SyncProgress {
                    account_id,
                    progress: 1.0,
                });
            }
            Err(error) => {
                let message = sync_error_message(&error);
                self.publish_notification(DesktopNotification {
                    id: format!("sync-error:{}", unix_timestamp()),
                    kind: NotificationKind::Error,
                    title: "Sync failed".to_string(),
                    body: message.clone(),
                    account_id: Some(account_id),
                    message_ids: Vec::new(),
                    created_at: unix_timestamp(),
                });
                let _ = self
                    .event_tx
                    .send(EngineEvent::Error(format!("Sync failed: {message}")));
            }
        }
    }

    fn reconcile_idle_watchers(&mut self, storage: &Storage) {
        if !self.network_online {
            for (_, handle) in self.idle_watchers.drain() {
                handle.abort();
            }
            return;
        }

        let Ok(accounts) = storage.list_accounts() else {
            return;
        };

        let active_imap_accounts: HashSet<AccountId> = accounts
            .into_iter()
            .filter(|account| {
                account.enabled
                    && account.id.0 != "local-demo"
                    && matches!(
                        account.provider,
                        ProviderKind::GenericImap | ProviderKind::Gmail | ProviderKind::Outlook
                    )
            })
            .map(|account| account.id)
            .collect();

        self.idle_watchers.retain(|account_id, handle| {
            let keep = active_imap_accounts.contains(account_id) && !handle.is_finished();
            if !keep {
                handle.abort();
            }
            keep
        });

        for account_id in active_imap_accounts {
            if self.idle_watchers.contains_key(&account_id) {
                continue;
            }
            let storage_clone = storage.clone();
            let wakeup_tx = self.idle_wakeup_tx.clone();
            let watched_account = account_id.clone();
            let handle = tokio::spawn(async move {
                let mut backoff_secs = 5u64;
                loop {
                    let remote = match remote_for_account(&storage_clone, &watched_account) {
                        Ok(remote) => remote,
                        Err(_) => break,
                    };

                    match remote
                        .wait_for_imap_mailbox_change("INBOX", Duration::from_secs(10 * 60))
                        .await
                    {
                        Ok(ImapIdleOutcome::Changed) => {
                            backoff_secs = 5;
                            if wakeup_tx.send(watched_account.clone()).await.is_err() {
                                break;
                            }
                            tokio::time::sleep(Duration::from_secs(2)).await;
                        }
                        Ok(ImapIdleOutcome::Timeout) => {
                            backoff_secs = 5;
                        }
                        Ok(ImapIdleOutcome::Unsupported) => {
                            tracing::info!(
                                account_id = %watched_account.0,
                                "imap server does not support IDLE; using periodic polling"
                            );
                            break;
                        }
                        Err(error) => {
                            tracing::debug!(
                                account_id = %watched_account.0,
                                error = %error,
                                backoff_secs,
                                "imap IDLE session ended; retrying after backoff"
                            );
                            tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                            backoff_secs = (backoff_secs.saturating_mul(2)).min(60);
                        }
                    }
                }
            });
            self.idle_watchers.insert(account_id, handle);
        }
    }

    async fn handle_command(
        &mut self,
        command: EngineCommand,
        storage: &Storage,
        search: &SearchIndex,
    ) {
        match command {
            EngineCommand::SyncNow(account_id) => {
                self.reconcile_idle_watchers(storage);
                self.spawn_account_sync(storage, account_id);
            }
            EngineCommand::ListThreads { mailbox_id, query } => {
                self.active_mailbox_id = mailbox_id.clone();
                self.active_query = query.clone();
                let results = if query.trim().is_empty() {
                    storage.list_threads_for_mailbox(mailbox_id.as_ref())
                } else {
                    search.query_in_mailbox(&query, mailbox_id.as_ref()).await
                };

                match results {
                    Ok(threads) => {
                        let _ = self.event_tx.send(EngineEvent::ThreadsUpdated(threads));
                    }
                    Err(error) => {
                        let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
                    }
                }
            }
            EngineCommand::LoadThread(thread_id) => {
                match storage.load_message_for_thread(&thread_id) {
                    Ok(Some(body)) => {
                        self.publish_attachment_transfers_for_message(storage, &body.id);
                        let _ = self.event_tx.send(EngineEvent::MessageLoaded(body));
                    }
                    Ok(None) => {
                        let _ = self.event_tx.send(EngineEvent::Error(format!(
                            "No message body found for thread {}",
                            thread_id.0
                        )));
                    }
                    Err(error) => {
                        let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
                    }
                }
            }
            EngineCommand::MarkRead(message_id, read) => {
                match storage.mark_message_read(&message_id, read) {
                    Ok(()) => {
                        tracing::info!(?message_id, read, "queued local-first mark-read op");
                        self.publish_snapshot(storage, search).await;
                    }
                    Err(error) => {
                        let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
                    }
                }
            }
            EngineCommand::ArchiveMessage(message_id) => {
                match storage.move_message_to_mailbox_role(&message_id, MailboxRole::Archive) {
                    Ok(()) => {
                        tracing::info!(?message_id, "queued local-first archive op");
                        self.publish_snapshot(storage, search).await;
                    }
                    Err(error) => {
                        let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
                    }
                }
            }
            EngineCommand::MoveToTrash(message_id) => {
                match storage.move_message_to_mailbox_role(&message_id, MailboxRole::Trash) {
                    Ok(()) => {
                        tracing::info!(?message_id, "queued local-first trash op");
                        self.publish_snapshot(storage, search).await;
                    }
                    Err(error) => {
                        let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
                    }
                }
            }
            EngineCommand::SaveAccount(account) => match storage.upsert_account_config(&account) {
                Ok(()) => {
                    tracing::info!(
                        account_id = %account.id.0,
                        email = %account.email,
                        "saved account configuration"
                    );
                    if account.id.0 != "local-demo" {
                        let _ = storage
                            .set_account_enabled(&AccountId("local-demo".to_string()), false);
                    }
                    self.publish_snapshot(storage, search).await;
                    let _ = self
                        .event_tx
                        .send(EngineEvent::AccountSaved(AccountSummary {
                            id: account.id.clone(),
                            email: account.email.clone(),
                            provider: account.provider.clone(),
                        }));

                    let check = test_stored_account_connection(storage, &account).await;
                    let imap_ok = check.imap.ok;
                    let smtp_ok = check.smtp.ok;
                    let imap_message = check
                        .imap
                        .error
                        .clone()
                        .unwrap_or_else(|| "IMAP connection failed".to_string());
                    let _ = self
                        .event_tx
                        .send(EngineEvent::AccountConnectionTested(check));

                    if !imap_ok {
                        self.publish_notification(DesktopNotification {
                            id: format!("account-test-error:{}", unix_timestamp()),
                            kind: NotificationKind::Error,
                            title: "Account saved but sync blocked".to_string(),
                            body: imap_message,
                            account_id: Some(account.id),
                            message_ids: Vec::new(),
                            created_at: unix_timestamp(),
                        });
                        return;
                    }

                    if !smtp_ok {
                        self.publish_notification(DesktopNotification {
                            id: format!("account-smtp-warning:{}", unix_timestamp()),
                            kind: NotificationKind::Warning,
                            title: "SMTP not verified".to_string(),
                            body:
                                "Account saved; sending may fail until SMTP authentication succeeds"
                                    .to_string(),
                            account_id: Some(account.id.clone()),
                            message_ids: Vec::new(),
                            created_at: unix_timestamp(),
                        });
                    }

                    self.reconcile_idle_watchers(storage);
                    if self.network_online {
                        self.spawn_account_sync(storage, account.id);
                    }
                }
                Err(error) => {
                    let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
                }
            },
            EngineCommand::SetAccountEnabled(account_id, enabled) => {
                match storage.set_account_enabled(&account_id, enabled) {
                    Ok(()) => {
                        tracing::info!(
                            account_id = %account_id.0,
                            enabled,
                            "updated account enabled state"
                        );
                        self.reconcile_idle_watchers(storage);
                        self.publish_snapshot(storage, search).await;
                    }
                    Err(error) => {
                        let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
                    }
                }
            }
            EngineCommand::DeleteAccount(account_id) => match storage.delete_account(&account_id) {
                Ok(()) => {
                    let store = OsCredentialStore::new();
                    for reference in account_credential_refs(account_id.clone()) {
                        if let Err(error) = store.delete_secret(&reference) {
                            tracing::warn!(
                                account_id = %account_id.0,
                                credential_key = %reference.key,
                                error = %error,
                                "failed to delete account credential"
                            );
                        }
                    }
                    tracing::info!(account_id = %account_id.0, "deleted account");
                    self.publish_snapshot(storage, search).await;
                }
                Err(error) => {
                    let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
                }
            },
            EngineCommand::TestAccountConnection { account, secret } => {
                let result = test_account_connection(account, secret).await;
                tracing::info!(
                    account_id = %result.account_id.0,
                    imap_ok = result.imap.ok,
                    smtp_ok = result.smtp.ok,
                    "tested account authenticated connectivity"
                );
                let _ = self
                    .event_tx
                    .send(EngineEvent::AccountConnectionTested(result));
            }
            EngineCommand::BeginOAuth2(account_id) => {
                let result = self.begin_oauth2(storage, account_id);
                if let Ok(request) = result.as_ref() {
                    start_oauth2_loopback_listener(
                        request.clone(),
                        self.command_tx.clone(),
                        self.event_tx.clone(),
                    );
                }
                let _ = self
                    .event_tx
                    .send(EngineEvent::OAuth2AuthorizationStarted(result));
            }
            EngineCommand::CompleteOAuth2(callback) => {
                let account_id = callback.account_id.clone();
                let result = self.complete_oauth2(callback).await;
                let succeeded = result.is_ok();
                let _ = self.event_tx.send(EngineEvent::OAuth2Completed(result));
                if succeeded {
                    self.reconcile_idle_watchers(storage);
                    if self.network_online {
                        self.spawn_account_sync(storage, account_id);
                    }
                }
            }
            EngineCommand::CredentialStatus => {
                let store = OsCredentialStore::new();
                let _ = self
                    .event_tx
                    .send(EngineEvent::CredentialStoreChecked(store.status()));
            }
            EngineCommand::SaveCredentialSecret(secret) => {
                let result = save_credential_secret(secret);
                let _ = self.event_tx.send(EngineEvent::CredentialSaved(result));
            }
            EngineCommand::SaveIdentity(identity) => match storage.upsert_identity(&identity) {
                Ok(()) => {
                    tracing::info!(
                        identity_id = %identity.id.0,
                        account_id = %identity.account_id.0,
                        "saved sending identity"
                    );
                    self.publish_snapshot(storage, search).await;
                    let _ = self.event_tx.send(EngineEvent::IdentitySaved(
                        courier_proto::IdentitySummary {
                            id: identity.id,
                            account_id: identity.account_id,
                            name: identity.name,
                            email: identity.email,
                            reply_to: identity.reply_to,
                        },
                    ));
                }
                Err(error) => {
                    let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
                }
            },
            EngineCommand::DeleteIdentity(identity_id) => {
                match storage.delete_identity(&identity_id) {
                    Ok(()) => {
                        tracing::info!(identity_id = %identity_id.0, "deleted sending identity");
                        self.publish_snapshot(storage, search).await;
                    }
                    Err(error) => {
                        let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
                    }
                }
            }
            EngineCommand::SendMessage(draft_id) => {
                let task_id = TaskId(format!("send:{}", draft_id.0));
                if !self.network_online {
                    self.publish_send_queue(storage);
                    self.publish_network_paused("Send queued until network is online");
                    let _ = self.event_tx.send(EngineEvent::SendResult {
                        task_id,
                        result: Err("Network is offline; send remains queued".to_string()),
                    });
                    return;
                }

                if let Ok(Some(draft)) = storage.load_draft(&draft_id) {
                    let _ = refresh_oauth2_if_needed_for_storage(storage, &draft.account_id).await;
                }

                let sync = match scheduler_for_draft(storage, &draft_id) {
                    Ok(sync) => sync,
                    Err(error) => {
                        self.publish_send_queue(storage);
                        let _ = self.event_tx.send(EngineEvent::SendResult {
                            task_id,
                            result: Err(error),
                        });
                        return;
                    }
                };

                match sync.send_draft(draft_id).await {
                    Ok(report) => {
                        tracing::info!(
                            task_id = %report.task_id.0,
                            message_id = %report.message_id.0,
                            remote_id = ?report.remote_id,
                            "draft sent through sync scheduler"
                        );
                        self.publish_snapshot(storage, search).await;
                        self.publish_send_queue(storage);
                        let _ = self.event_tx.send(EngineEvent::SendResult {
                            task_id: report.task_id,
                            result: Ok(()),
                        });
                    }
                    Err(error) => {
                        self.publish_send_queue(storage);
                        let _ = self.event_tx.send(EngineEvent::SendResult {
                            task_id,
                            result: Err(error.to_string()),
                        });
                    }
                }
            }
            EngineCommand::SaveDraft(draft) => match storage.save_draft(&draft) {
                Ok(()) => {
                    tracing::info!(draft_id = ?draft.id, "queued draft save");
                    self.publish_send_queue(storage);
                    self.run_due_send_queue(storage, search).await;
                }
                Err(error) => {
                    let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
                }
            },
            EngineCommand::ListSendQueue => {
                self.publish_send_queue(storage);
            }
            EngineCommand::ListConflicts => {
                self.publish_conflicts(storage);
            }
            EngineCommand::ResolveConflict(message_id, resolution) => {
                match storage.resolve_conflict(&message_id, resolution.clone()) {
                    Ok(()) => {
                        tracing::info!(
                            message_id = %message_id.0,
                            ?resolution,
                            "resolved sync conflict"
                        );
                        self.publish_snapshot(storage, search).await;
                        self.publish_conflicts(storage);
                    }
                    Err(error) => {
                        let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
                    }
                }
            }
            EngineCommand::RetrySend(draft_id) => {
                if let Err(error) = storage.mark_draft_pending_now(&draft_id) {
                    let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
                    return;
                }
                self.publish_send_queue(storage);
                let task_id = TaskId(format!("send:{}", draft_id.0));
                if !self.network_online {
                    self.publish_network_paused("Retry queued until network is online");
                    let _ = self.event_tx.send(EngineEvent::SendResult {
                        task_id,
                        result: Err("Network is offline; retry remains queued".to_string()),
                    });
                    return;
                }

                if let Ok(Some(draft)) = storage.load_draft(&draft_id) {
                    let _ = refresh_oauth2_if_needed_for_storage(storage, &draft.account_id).await;
                }

                let sync = match scheduler_for_draft(storage, &draft_id) {
                    Ok(sync) => sync,
                    Err(error) => {
                        self.publish_send_queue(storage);
                        let _ = self.event_tx.send(EngineEvent::SendResult {
                            task_id,
                            result: Err(error),
                        });
                        return;
                    }
                };

                match sync.send_draft(draft_id).await {
                    Ok(report) => {
                        self.publish_snapshot(storage, search).await;
                        self.publish_send_queue(storage);
                        self.publish_notification(DesktopNotification {
                            id: format!("send-ok:{}", report.task_id.0),
                            kind: NotificationKind::Send,
                            title: "Message sent".to_string(),
                            body: format!("Draft {} was sent", report.draft_id.0),
                            account_id: None,
                            message_ids: vec![report.message_id.clone()],
                            created_at: unix_timestamp(),
                        });
                        let _ = self.event_tx.send(EngineEvent::SendResult {
                            task_id: report.task_id,
                            result: Ok(()),
                        });
                    }
                    Err(error) => {
                        self.publish_send_queue(storage);
                        self.publish_notification(DesktopNotification {
                            id: format!("send-error:{}", task_id.0),
                            kind: NotificationKind::Error,
                            title: "Send failed".to_string(),
                            body: error.to_string(),
                            account_id: None,
                            message_ids: Vec::new(),
                            created_at: unix_timestamp(),
                        });
                        let _ = self.event_tx.send(EngineEvent::SendResult {
                            task_id,
                            result: Err(error.to_string()),
                        });
                    }
                }
            }
            EngineCommand::CancelSend(draft_id) => match storage.cancel_draft_send(&draft_id) {
                Ok(()) => {
                    tracing::info!(draft_id = %draft_id.0, "cancelled draft send");
                    self.publish_send_queue(storage);
                }
                Err(error) => {
                    let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
                }
            },
            EngineCommand::RunDueSendQueue => {
                self.run_due_send_queue(storage, search).await;
            }
            EngineCommand::ProbeNetwork => {
                let status = match storage.list_accounts() {
                    Ok(accounts) => probe_network_status(&accounts).await,
                    Err(error) => NetworkStatus {
                        online: false,
                        reason: format!("Network probe failed: {error}"),
                        checked_at: unix_timestamp(),
                    },
                };
                let was_online = self.network_online;
                self.network_online = status.online;
                let _ = self
                    .event_tx
                    .send(EngineEvent::NetworkStatusChanged(status.clone()));
                if was_online != status.online {
                    self.publish_notification(DesktopNotification {
                        id: format!("network:{}:{}", status.online, status.checked_at),
                        kind: NotificationKind::Warning,
                        title: if status.online {
                            "Network restored".to_string()
                        } else {
                            "Network unavailable".to_string()
                        },
                        body: status.reason,
                        account_id: None,
                        message_ids: Vec::new(),
                        created_at: status.checked_at,
                    });
                }
            }
            EngineCommand::SetNetworkOnline(online) => {
                self.network_online = online;
                self.reconcile_idle_watchers(storage);
                let status = NetworkStatus {
                    online,
                    reason: if online {
                        "Network sends and sync are enabled".to_string()
                    } else {
                        "Network sends and sync are paused".to_string()
                    },
                    checked_at: unix_timestamp(),
                };
                let _ = self
                    .event_tx
                    .send(EngineEvent::NetworkStatusChanged(status.clone()));
                self.publish_notification(DesktopNotification {
                    id: format!("network:{}", if online { "online" } else { "offline" }),
                    kind: if online {
                        NotificationKind::Sync
                    } else {
                        NotificationKind::Warning
                    },
                    title: if online {
                        "Network online".to_string()
                    } else {
                        "Network offline".to_string()
                    },
                    body: status.reason,
                    account_id: None,
                    message_ids: Vec::new(),
                    created_at: unix_timestamp(),
                });
            }
            EngineCommand::SetNotificationsQuiet(quiet) => {
                self.notifications.set_quiet(quiet);
                self.publish_notification_policy();
                if quiet {
                    let _ = self.event_tx.send(EngineEvent::Error(
                        "Quiet notifications enabled; errors will still appear".to_string(),
                    ));
                }
            }
            EngineCommand::SetNotificationsQuietFor(seconds) => {
                self.notifications.set_quiet_for(seconds, unix_timestamp());
                self.publish_notification_policy();
            }
            EngineCommand::PreviewAttachment(attachment_id) => {
                match storage.attachment_preview(&attachment_id, 64 * 1024) {
                    Ok(Some(preview)) => {
                        let _ = self
                            .event_tx
                            .send(EngineEvent::AttachmentPreviewLoaded(Ok(preview)));
                    }
                    Ok(None) => {
                        let _ =
                            self.event_tx
                                .send(EngineEvent::AttachmentPreviewLoaded(Err(format!(
                                    "Attachment not found: {}",
                                    attachment_id.0
                                ))));
                    }
                    Err(error) => {
                        let _ = self
                            .event_tx
                            .send(EngineEvent::AttachmentPreviewLoaded(Err(error.to_string())));
                    }
                }
            }
            EngineCommand::OpenAttachment(attachment_id) => {
                match attachment_open_request(storage, &attachment_id) {
                    Ok(Some(request)) => {
                        let _ = self
                            .event_tx
                            .send(EngineEvent::AttachmentOpenPrepared(request));
                    }
                    Ok(None) => publish_attachment_missing(&self.event_tx, &attachment_id),
                    Err(error) => {
                        let _ = self.event_tx.send(EngineEvent::Error(error));
                    }
                }
            }
            EngineCommand::ConfirmOpenAttachment(attachment_id) => {
                match attachment_open_request(storage, &attachment_id) {
                    Ok(Some(request)) if request.allowed => {
                        if let Some(path) = request.path.as_deref() {
                            match open_with_system_default(path) {
                                Ok(()) => {
                                    let _ = self
                                        .event_tx
                                        .send(EngineEvent::AttachmentOpenExecuted(Ok(request)));
                                }
                                Err(error) => {
                                    let _ = self.event_tx.send(
                                        EngineEvent::AttachmentOpenExecuted(Err(error.to_string())),
                                    );
                                }
                            }
                        } else {
                            let _ = self.event_tx.send(EngineEvent::AttachmentOpenExecuted(Err(
                                format!(
                                    "{} has no local file to open",
                                    request.attachment.filename
                                ),
                            )));
                        }
                    }
                    Ok(Some(request)) => {
                        let _ = self
                            .event_tx
                            .send(EngineEvent::AttachmentOpenExecuted(Err(request.reason)));
                    }
                    Ok(None) => publish_attachment_missing(&self.event_tx, &attachment_id),
                    Err(error) => {
                        let _ = self
                            .event_tx
                            .send(EngineEvent::AttachmentOpenExecuted(Err(error)));
                    }
                }
            }
            EngineCommand::DownloadAttachment(attachment_id) => {
                self.mark_attachment_downloading(storage, &attachment_id);
                self.fetch_attachment(storage, &attachment_id).await;
            }
            EngineCommand::CancelAttachmentDownload(attachment_id) => {
                match storage.attachment_transfer(&attachment_id) {
                    Ok(Some(mut transfer)) => {
                        transfer.status = AttachmentTransferStatus::Cancelled;
                        transfer.progress = 0.0;
                        transfer.message = "Attachment download cancelled".to_string();
                        self.upsert_attachment_transfer(transfer);
                    }
                    Ok(None) => publish_attachment_missing(&self.event_tx, &attachment_id),
                    Err(error) => {
                        let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
                    }
                }
            }
            EngineCommand::RetryAttachmentDownload(attachment_id) => {
                self.mark_attachment_downloading(storage, &attachment_id);
                self.fetch_attachment(storage, &attachment_id).await;
            }
            EngineCommand::OpenMessageInBrowser(message_id) => {
                match storage.load_message_body(&message_id) {
                    Ok(Some(body)) => {
                        let html = build_offline_sanitized_html_document(&body.subject, &body.body);
                        let previews_dir = self.config.data_dir.join("previews");
                        let safe_name: String = message_id
                            .0
                            .chars()
                            .map(|ch| {
                                if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                                    ch
                                } else {
                                    '-'
                                }
                            })
                            .collect();
                        let preview_path = previews_dir.join(format!("{safe_name}.html"));
                        if let Err(error) = std::fs::create_dir_all(&previews_dir)
                            .and_then(|_| std::fs::write(&preview_path, html))
                        {
                            let _ = self.event_tx.send(EngineEvent::Error(format!(
                                "Failed to prepare safe HTML preview: {error}"
                            )));
                        } else if let Err(error) =
                            open_with_system_default(&preview_path.to_string_lossy())
                        {
                            let _ = self.event_tx.send(EngineEvent::Error(format!(
                                "Failed to open safe HTML preview in browser: {error}"
                            )));
                        }
                    }
                    Ok(None) => {
                        let _ = self.event_tx.send(EngineEvent::Error(format!(
                            "Message not found: {}",
                            message_id.0
                        )));
                    }
                    Err(error) => {
                        let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
                    }
                }
            }
            EngineCommand::OpenExternalLink(url) => match validate_external_link(&url) {
                Ok(safe_url) => {
                    if let Err(error) = open_with_system_default(&safe_url) {
                        let _ = self.event_tx.send(EngineEvent::Error(format!(
                            "Failed to open link in browser: {error}"
                        )));
                    }
                }
                Err(reason) => {
                    let _ = self.event_tx.send(EngineEvent::Error(reason));
                }
            },
            EngineCommand::SetSenderTrusted { sender, trusted } => {
                match storage.set_sender_trusted(&sender, trusted) {
                    Ok(_) => match storage.list_trusted_senders() {
                        Ok(senders) => {
                            let _ = self
                                .event_tx
                                .send(EngineEvent::TrustedSendersUpdated(senders));
                        }
                        Err(error) => {
                            let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
                        }
                    },
                    Err(error) => {
                        let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
                    }
                }
            }
            EngineCommand::Search(query) => {
                self.active_mailbox_id = None;
                self.active_query = query.clone();
                let results = if query.trim().is_empty() {
                    storage.list_threads().unwrap_or_default()
                } else {
                    search.query(&query).await
                };
                let _ = self.event_tx.send(EngineEvent::ThreadsUpdated(results));
            }
        }
    }

    fn publish_send_queue(&self, storage: &Storage) {
        match storage.list_send_queue() {
            Ok(queue) => {
                let _ = self.event_tx.send(EngineEvent::SendQueueUpdated(queue));
            }
            Err(error) => {
                let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
            }
        }
    }

    fn publish_attachment_transfers_for_message(
        &mut self,
        storage: &Storage,
        message_id: &MessageId,
    ) {
        match storage.attachment_transfers_for_message(message_id) {
            Ok(transfers) => {
                for transfer in transfers {
                    self.attachment_transfers
                        .insert(transfer.attachment.id.0.clone(), transfer);
                }
                self.publish_attachment_transfers();
            }
            Err(error) => {
                let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
            }
        }
    }

    fn mark_attachment_downloading(&mut self, storage: &Storage, attachment_id: &AttachmentId) {
        match storage.attachment_transfer(attachment_id) {
            Ok(Some(mut transfer)) => {
                transfer.status = AttachmentTransferStatus::Downloading;
                transfer.progress = 0.25;
                transfer.message = "Preparing remote attachment fetch".to_string();
                self.upsert_attachment_transfer(transfer);
            }
            Ok(None) => publish_attachment_missing(&self.event_tx, attachment_id),
            Err(error) => {
                let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
            }
        }
    }

    async fn fetch_attachment(&mut self, storage: &Storage, attachment_id: &AttachmentId) {
        let transfer = match storage.attachment_transfer(attachment_id) {
            Ok(Some(transfer)) => transfer,
            Ok(None) => {
                publish_attachment_missing(&self.event_tx, attachment_id);
                return;
            }
            Err(error) => {
                let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
                return;
            }
        };

        let message_id = match storage.attachment_message_id(&transfer.attachment.id) {
            Ok(Some(message_id)) => message_id,
            Ok(None) => {
                publish_attachment_missing(&self.event_tx, attachment_id);
                return;
            }
            Err(error) => {
                let mut failed = transfer;
                failed.status = AttachmentTransferStatus::Failed;
                failed.progress = 0.0;
                failed.message = error.to_string();
                self.upsert_attachment_transfer(failed);
                return;
            }
        };
        let request = AttachmentFetchRequest {
            message_id,
            attachment_id: transfer.attachment.id.clone(),
            filename: transfer.attachment.filename.clone(),
            expected_size: transfer.attachment.size,
        };
        let remote = match remote_for_attachment(storage, &transfer.attachment.id) {
            Ok(remote) => remote,
            Err(error) => {
                let mut failed = transfer;
                failed.status = AttachmentTransferStatus::Failed;
                failed.progress = 0.0;
                failed.message = error;
                self.upsert_attachment_transfer(failed);
                return;
            }
        };

        match remote.fetch_attachment(request).await {
            Ok(result) => {
                let mut completed =
                    match storage.store_attachment_blob(&result.attachment_id, &result.bytes) {
                        Ok(Some(_)) => storage
                            .attachment_transfer(&result.attachment_id)
                            .ok()
                            .flatten()
                            .unwrap_or(transfer),
                        Ok(None) => transfer,
                        Err(error) => {
                            let mut failed = transfer;
                            failed.status = AttachmentTransferStatus::Failed;
                            failed.progress = 0.0;
                            failed.message = error.to_string();
                            self.upsert_attachment_transfer(failed);
                            return;
                        }
                    };
                completed.status = AttachmentTransferStatus::Ready;
                completed.progress = 1.0;
                completed.message = format!(
                    "Fetched {} byte(s) from remote attachment worker",
                    result.bytes.len()
                );
                self.upsert_attachment_transfer(completed);
            }
            Err(error) => {
                let mut failed = transfer;
                failed.status = AttachmentTransferStatus::Failed;
                failed.progress = 0.0;
                failed.message = error.to_string();
                self.upsert_attachment_transfer(failed);
            }
        }
    }

    fn upsert_attachment_transfer(&mut self, transfer: AttachmentTransfer) {
        self.attachment_transfers
            .insert(transfer.attachment.id.0.clone(), transfer);
        self.publish_attachment_transfers();
    }

    fn publish_attachment_transfers(&self) {
        let transfers = self
            .attachment_transfers
            .values()
            .cloned()
            .collect::<Vec<_>>();
        let _ = self
            .event_tx
            .send(EngineEvent::AttachmentTransfersUpdated(transfers));
    }

    async fn run_due_send_queue(&mut self, storage: &Storage, search: &SearchIndex) {
        if !self.network_online {
            self.publish_network_paused("Due send queue paused while Courier is offline");
            self.publish_send_queue(storage);
            return;
        }

        match storage.due_draft_ids(unix_timestamp(), 8) {
            Ok(draft_ids) if !draft_ids.is_empty() => {
                let mut sent = Vec::new();
                let mut failed = Vec::new();

                for draft_id in draft_ids {
                    if let Ok(Some(draft)) = storage.load_draft(&draft_id) {
                        let _ =
                            refresh_oauth2_if_needed_for_storage(storage, &draft.account_id).await;
                    }
                    match scheduler_for_draft(storage, &draft_id) {
                        Ok(sync) => match sync.send_draft(draft_id.clone()).await {
                            Ok(report) => sent.push(report),
                            Err(error) => failed.push((draft_id, error.to_string())),
                        },
                        Err(error) => {
                            let _ = storage.mark_draft_failed(&draft_id, &error);
                            failed.push((draft_id, error));
                        }
                    }
                }

                tracing::info!(
                    attempted = sent.len() + failed.len(),
                    sent = sent.len(),
                    failed = failed.len(),
                    "drained due send queue"
                );
                self.publish_snapshot(storage, search).await;
                self.publish_send_queue(storage);
                for sent in sent {
                    let task_id = sent.task_id.clone();
                    self.publish_notification(DesktopNotification {
                        id: format!("send-ok:{}", sent.task_id.0),
                        kind: NotificationKind::Send,
                        title: "Message sent".to_string(),
                        body: format!("Draft {} was sent", sent.draft_id.0),
                        account_id: None,
                        message_ids: vec![sent.message_id],
                        created_at: unix_timestamp(),
                    });
                    let _ = self.event_tx.send(EngineEvent::SendResult {
                        task_id,
                        result: Ok(()),
                    });
                }
                for (draft_id, error) in failed {
                    let task_id = TaskId(format!("send:{}", draft_id.0));
                    self.publish_notification(DesktopNotification {
                        id: format!("send-error:{}", draft_id.0),
                        kind: NotificationKind::Error,
                        title: "Send failed".to_string(),
                        body: error.clone(),
                        account_id: None,
                        message_ids: Vec::new(),
                        created_at: unix_timestamp(),
                    });
                    let _ = self.event_tx.send(EngineEvent::SendResult {
                        task_id,
                        result: Err(error),
                    });
                }
            }
            Ok(_) => {}
            Err(error) => {
                let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
            }
        }
    }

    fn begin_oauth2(
        &mut self,
        storage: &Storage,
        account_id: AccountId,
    ) -> std::result::Result<OAuth2AuthorizationRequest, String> {
        let account = storage
            .list_accounts()
            .map_err(|error| error.to_string())?
            .into_iter()
            .find(|account| account.id == account_id)
            .ok_or_else(|| format!("Account not found: {}", account_id.0))?;
        let redirect_uri = "http://127.0.0.1:48176/oauth/callback";
        let client_id = courier_provider::oauth_providers::resolve_client_id(
            &account.provider,
            account.oauth_client_id.as_deref(),
        )?;
        let config = oauth2_client_config(&account.provider, client_id, redirect_uri)
            .ok_or_else(|| "OAuth2 is not configured for this provider".to_string())?;
        if config.auth_url.is_empty() {
            return Err("OAuth2 authorization URL is not configured for this provider".to_string());
        }
        let state = format!("{}:{}", account.id.0, unix_timestamp());
        let client = oauth2_client_from_config(&config)?;
        let (pkce_challenge, pkce_verifier) = PkceCodeChallenge::new_random_sha256();
        let mut authorization = client
            .authorize_url(|| CsrfToken::new(state.clone()))
            .set_pkce_challenge(pkce_challenge);
        if matches!(account.provider, ProviderKind::Gmail) {
            authorization = authorization
                .add_extra_param("access_type", "offline")
                .add_extra_param("prompt", "consent");
        }
        for scope in &config.scopes {
            authorization = authorization.add_scope(Scope::new(scope.clone()));
        }
        let (auth_url, csrf_token) = authorization.url();
        self.pending_oauth2.insert(
            account.id.0.clone(),
            PendingOAuth2 {
                config: config.clone(),
                state: csrf_token.secret().clone(),
                pkce_verifier,
            },
        );

        Ok(OAuth2AuthorizationRequest {
            account_id: account.id,
            provider: account.provider,
            auth_url: auth_url.to_string(),
            redirect_uri: redirect_uri.to_string(),
            state: csrf_token.secret().clone(),
            scopes: config.scopes,
        })
    }

    async fn complete_oauth2(
        &mut self,
        callback: OAuth2Callback,
    ) -> std::result::Result<courier_proto::CredentialRef, String> {
        let Some(pending) = self.pending_oauth2.remove(&callback.account_id.0) else {
            return Err(format!(
                "No pending OAuth2 authorization for account {}",
                callback.account_id.0
            ));
        };

        if callback.state != pending.state {
            return Err("OAuth2 callback state did not match the pending request".to_string());
        }

        let client = oauth2_client_from_config(&pending.config)?;
        let http_client = oauth2::reqwest::ClientBuilder::new()
            .redirect(oauth2::reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| format!("OAuth2 HTTP client setup failed: {error}"))?;
        let token = client
            .exchange_code(AuthorizationCode::new(callback.code))
            .set_pkce_verifier(pending.pkce_verifier)
            .request_async(&http_client)
            .await
            .map_err(|error| format!("OAuth2 token exchange failed: {error}"))?;

        let store = OsCredentialStore::new();
        let access_ref = credential_ref(
            callback.account_id.clone(),
            CredentialKind::OAuthAccessToken,
            "dev.hephaestus.courier.oauth2",
        );
        store
            .put_secret(&access_ref, token.access_token().secret())
            .map_err(|error| format!("OAuth2 access token storage failed: {error}"))?;

        let refresh_ref = credential_ref(
            callback.account_id,
            CredentialKind::OAuthRefreshToken,
            "dev.hephaestus.courier.oauth2",
        );
        let refresh_token = token
            .refresh_token()
            .ok_or_else(|| "OAuth2 provider did not return a refresh token".to_string())?;
        store
            .put_secret(&refresh_ref, refresh_token.secret())
            .map_err(|error| format!("OAuth2 refresh token storage failed: {error}"))?;

        Ok(refresh_ref)
    }

    fn publish_conflicts(&mut self, storage: &Storage) {
        match storage.list_conflicts() {
            Ok(conflicts) => {
                let conflict_count = conflicts.len();
                let _ = self.event_tx.send(EngineEvent::ConflictsUpdated(conflicts));
                if conflict_count > 0 {
                    self.publish_notification(DesktopNotification {
                        id: format!("conflicts:{}", unix_timestamp()),
                        kind: NotificationKind::Warning,
                        title: "Sync conflicts need review".to_string(),
                        body: format!("{conflict_count} message conflict(s) are waiting"),
                        account_id: None,
                        message_ids: Vec::new(),
                        created_at: unix_timestamp(),
                    });
                }
            }
            Err(error) => {
                let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
            }
        }
    }

    fn publish_notification(&mut self, notification: DesktopNotification) {
        if self.notifications.should_publish(&notification) {
            let _ = self
                .event_tx
                .send(EngineEvent::NotificationRaised(notification));
        } else {
            self.publish_notification_policy();
        }
    }

    fn publish_notification_policy(&self) {
        let _ = self.event_tx.send(EngineEvent::NotificationPolicyChanged(
            self.notifications.state(),
        ));
    }

    fn publish_network_paused(&mut self, message: &str) {
        let status = NetworkStatus {
            online: false,
            reason: message.to_string(),
            checked_at: unix_timestamp(),
        };
        let _ = self
            .event_tx
            .send(EngineEvent::NetworkStatusChanged(status.clone()));
        self.publish_notification(DesktopNotification {
            id: format!("network-paused:{}", unix_timestamp()),
            kind: NotificationKind::Warning,
            title: "Network paused".to_string(),
            body: status.reason,
            account_id: None,
            message_ids: Vec::new(),
            created_at: status.checked_at,
        });
    }

    async fn publish_snapshot(&self, storage: &Storage, search: &SearchIndex) {
        match storage.list_accounts() {
            Ok(accounts) => {
                let _ = self.event_tx.send(EngineEvent::AccountsUpdated(accounts));
            }
            Err(error) => {
                let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
            }
        }

        match storage.list_identities() {
            Ok(identities) => {
                let _ = self
                    .event_tx
                    .send(EngineEvent::IdentitiesUpdated(identities));
            }
            Err(error) => {
                let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
            }
        }

        match storage.list_trusted_senders() {
            Ok(senders) => {
                let _ = self
                    .event_tx
                    .send(EngineEvent::TrustedSendersUpdated(senders));
            }
            Err(error) => {
                let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
            }
        }

        match storage.list_mailboxes() {
            Ok(mailboxes) => {
                let _ = self.event_tx.send(EngineEvent::MailboxesUpdated(mailboxes));
            }
            Err(error) => {
                let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
            }
        }

        let threads = if self.active_query.trim().is_empty() {
            storage.list_threads_for_mailbox(self.active_mailbox_id.as_ref())
        } else {
            search
                .query_in_mailbox(&self.active_query, self.active_mailbox_id.as_ref())
                .await
        };

        match threads {
            Ok(threads) => {
                let _ = self.event_tx.send(EngineEvent::ThreadsUpdated(threads));
            }
            Err(error) => {
                let _ = self.event_tx.send(EngineEvent::Error(error.to_string()));
            }
        }
    }
}

async fn refresh_oauth2_if_needed_for_storage(
    storage: &Storage,
    account_id: &AccountId,
) -> std::result::Result<Option<courier_proto::CredentialRef>, String> {
    let Some(account) = storage
        .list_accounts()
        .map_err(|error| error.to_string())?
        .into_iter()
        .find(|account| account.id == *account_id)
    else {
        return Ok(None);
    };

    if !matches!(account.auth_type, AuthType::OAuth2) {
        return Ok(None);
    }

    let redirect_uri = "http://127.0.0.1:48176/oauth/callback";
    let client_id = courier_provider::oauth_providers::resolve_client_id(
        &account.provider,
        account.oauth_client_id.as_deref(),
    )?;
    let config = oauth2_client_config(&account.provider, client_id, redirect_uri)
        .ok_or_else(|| "OAuth2 is not configured for this provider".to_string())?;
    if config.token_url.is_empty() {
        return Err("OAuth2 token URL is not configured for this provider".to_string());
    }

    let store = OsCredentialStore::new();
    let refresh_ref = credential_ref(
        account.id.clone(),
        CredentialKind::OAuthRefreshToken,
        "dev.hephaestus.courier.oauth2",
    );
    let Some(refresh_token) = store
        .get_secret(&refresh_ref)
        .map_err(|error| format!("OAuth2 refresh token lookup failed: {error}"))?
    else {
        return Ok(None);
    };

    let client = oauth2_client_from_config(&config)?;
    let http_client = oauth2::reqwest::ClientBuilder::new()
        .redirect(oauth2::reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| format!("OAuth2 HTTP client setup failed: {error}"))?;
    let token = client
        .exchange_refresh_token(&RefreshToken::new(refresh_token))
        .request_async(&http_client)
        .await
        .map_err(|error| format!("OAuth2 token refresh failed: {error}"))?;

    let access_ref = credential_ref(
        account.id.clone(),
        CredentialKind::OAuthAccessToken,
        "dev.hephaestus.courier.oauth2",
    );
    store
        .put_secret(&access_ref, token.access_token().secret())
        .map_err(|error| format!("OAuth2 access token storage failed: {error}"))?;

    if let Some(new_refresh_token) = token.refresh_token() {
        store
            .put_secret(&refresh_ref, new_refresh_token.secret())
            .map_err(|error| format!("OAuth2 refresh token rotation failed: {error}"))?;
    }

    Ok(Some(access_ref))
}

fn scheduler_for_account(
    storage: &Storage,
    account_id: &AccountId,
) -> std::result::Result<SyncScheduler<ConfiguredRemote>, String> {
    Ok(SyncScheduler::with_remote(
        storage.clone(),
        remote_for_account(storage, account_id)?,
    ))
}

fn scheduler_for_draft(
    storage: &Storage,
    draft_id: &courier_proto::DraftId,
) -> std::result::Result<SyncScheduler<ConfiguredRemote>, String> {
    let draft = storage
        .load_draft(draft_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("Draft not found: {}", draft_id.0))?;

    scheduler_for_account(storage, &draft.account_id)
}

fn remote_for_attachment(
    storage: &Storage,
    attachment_id: &AttachmentId,
) -> std::result::Result<ConfiguredRemote, String> {
    let account_id = storage
        .attachment_account_id(attachment_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| {
            format!(
                "Attachment {} is not linked to a stored message account",
                attachment_id.0
            )
        })?;

    remote_for_account(storage, &account_id)
}

fn remote_for_account(
    storage: &Storage,
    account_id: &AccountId,
) -> std::result::Result<ConfiguredRemote, String> {
    let account = storage
        .list_accounts()
        .map_err(|error| error.to_string())?
        .into_iter()
        .find(|account| account.id == *account_id)
        .ok_or_else(|| format!("Account not found: {}", account_id.0))?;

    if !account.enabled {
        return Err(format!("Account {} is disabled", account.email));
    }

    let store = std::sync::Arc::new(OsCredentialStore::new());
    let resolver_store = store.clone();
    let resolver = CredentialSecretResolver::new(move |reference| {
        resolver_store
            .get_secret(reference)
            .map_err(|error| error.to_string())
    });

    Ok(ConfiguredRemote::from_account_config_with_secret_resolver(
        account_config(account),
        Some(resolver),
    ))
}

fn account_config(account: AccountState) -> AccountConfig {
    AccountConfig {
        id: account.id,
        email: account.email,
        provider: account.provider,
        imap_host: account.imap_host,
        imap_port: account.imap_port,
        smtp_host: account.smtp_host,
        smtp_port: account.smtp_port,
        auth_type: account.auth_type,
        oauth_client_id: account.oauth_client_id,
    }
}

async fn test_account_connection(
    account: courier_proto::AccountConfig,
    secret: Option<CredentialSecret>,
) -> AccountConnectionTestResult {
    let account_id = account.id.clone();
    let remote = ConfiguredRemote::from_account_config_with_secret_resolver(
        account,
        Some(credential_secret_resolver(secret)),
    );
    account_connection_result(account_id, remote.test_account_connection().await)
}

async fn test_stored_account_connection(
    storage: &Storage,
    account: &AccountConfig,
) -> AccountConnectionTestResult {
    match remote_for_account(storage, &account.id) {
        Ok(remote) => {
            account_connection_result(account.id.clone(), remote.test_account_connection().await)
        }
        Err(error) => AccountConnectionTestResult {
            account_id: account.id.clone(),
            imap: EndpointCheckResult {
                host: account.imap_host.clone(),
                port: account.imap_port,
                ok: false,
                error: Some(sync_error_message(&error)),
            },
            smtp: EndpointCheckResult {
                host: account.smtp_host.clone(),
                port: account.smtp_port,
                ok: false,
                error: Some(sync_error_message(&error)),
            },
        },
    }
}

fn account_connection_result(
    account_id: AccountId,
    check: AccountConnectionCheck,
) -> AccountConnectionTestResult {
    AccountConnectionTestResult {
        account_id,
        imap: EndpointCheckResult {
            host: check.imap.host,
            port: check.imap.port,
            ok: check.imap.ok,
            error: (!check.imap.ok).then_some(check.imap.message),
        },
        smtp: EndpointCheckResult {
            host: check.smtp.host,
            port: check.smtp.port,
            ok: check.smtp.ok,
            error: (!check.smtp.ok).then_some(check.smtp.message),
        },
    }
}

fn credential_secret_resolver(secret: Option<CredentialSecret>) -> CredentialSecretResolver {
    let store = std::sync::Arc::new(OsCredentialStore::new());
    CredentialSecretResolver::new(move |reference| {
        if let Some(secret) = secret.as_ref()
            && secret.reference.account_id == reference.account_id
            && secret.reference.kind == reference.kind
        {
            return Ok(Some(secret.secret.clone()));
        }
        store
            .get_secret(reference)
            .map_err(|error| error.to_string())
    })
}

async fn probe_network_status(accounts: &[AccountState]) -> NetworkStatus {
    let enabled = accounts
        .iter()
        .filter(|account| account.enabled)
        .collect::<Vec<_>>();

    if enabled.is_empty() {
        return NetworkStatus {
            online: true,
            reason: "No enabled accounts; network probe idle".to_string(),
            checked_at: unix_timestamp(),
        };
    }

    let mut reachable = 0usize;
    let mut checked = 0usize;
    let mut failures = Vec::new();

    for account in enabled {
        let imap = test_endpoint(&account.imap_host, account.imap_port).await;
        let smtp = test_endpoint(&account.smtp_host, account.smtp_port).await;
        checked += 2;
        if imap.ok || smtp.ok {
            reachable += 1;
        } else {
            failures.push(format!(
                "{} IMAP {} SMTP {}",
                account.email,
                endpoint_probe_label(&imap),
                endpoint_probe_label(&smtp)
            ));
        }
    }

    let online = reachable > 0;
    let reason = if online {
        format!("Network probe reachable for {reachable} enabled account(s)")
    } else {
        format!(
            "Network probe found no reachable endpoints across {checked} check(s): {}",
            failures.join("; ")
        )
    };

    NetworkStatus {
        online,
        reason,
        checked_at: unix_timestamp(),
    }
}

fn endpoint_probe_label(endpoint: &EndpointCheckResult) -> String {
    if endpoint.ok {
        format!("{}:{} ok", endpoint.host, endpoint.port)
    } else {
        format!(
            "{}:{} {}",
            endpoint.host,
            endpoint.port,
            endpoint.error.as_deref().unwrap_or("failed")
        )
    }
}

fn sync_error_message(message: &str) -> String {
    let lower = message.to_ascii_lowercase();
    if lower.contains("invalid_grant")
        || lower.contains("refresh token")
        || (lower.contains("oauth") && lower.contains("expired"))
    {
        "OAuth2 authorization expired; sign in again from Account Settings".to_string()
    } else if lower.contains("client id")
        || lower.contains("configure-client-id")
        || lower.contains("byoc")
    {
        "OAuth2 Client ID required; configure it in Account Settings or use an App Password"
            .to_string()
    } else if lower.contains("application-specific password") || lower.contains("app password") {
        "Gmail requires an App Password (or OAuth2 sign-in)".to_string()
    } else if lower.contains("oauth") {
        "OAuth2 required; sign in from Account Settings".to_string()
    } else if lower.contains("auth")
        || lower.contains("login")
        || lower.contains("credential")
        || lower.contains("password")
        || lower.contains("invalid user")
        || lower.contains("invalid login")
    {
        "Authentication failed".to_string()
    } else if lower.contains("cannot select inbox") {
        "Cannot select INBOX".to_string()
    } else if lower.contains("tls")
        || lower.contains("ssl")
        || lower.contains("certificate")
        || lower.contains("handshake")
    {
        "TLS handshake failed".to_string()
    } else if lower.contains("timeout") || lower.contains("timed out") {
        "Network timeout".to_string()
    } else if lower.contains("missing endpoint")
        || lower.contains("no such host")
        || lower.contains("dns")
        || lower.contains("connection refused")
        || lower.contains("failed to lookup")
    {
        "Invalid IMAP server".to_string()
    } else {
        message.to_string()
    }
}

async fn test_endpoint(host: &str, port: u16) -> EndpointCheckResult {
    let address = format!("{host}:{port}");
    match tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::TcpStream::connect(&address),
    )
    .await
    {
        Ok(Ok(_stream)) => EndpointCheckResult {
            host: host.to_string(),
            port,
            ok: true,
            error: None,
        },
        Ok(Err(error)) => EndpointCheckResult {
            host: host.to_string(),
            port,
            ok: false,
            error: Some(error.to_string()),
        },
        Err(_) => EndpointCheckResult {
            host: host.to_string(),
            port,
            ok: false,
            error: Some("connection timed out".to_string()),
        },
    }
}

fn oauth2_client_from_config(
    config: &OAuth2ClientConfig,
) -> std::result::Result<ReadyOAuth2Client, String> {
    Ok(BasicClient::new(ClientId::new(config.client_id.clone()))
        .set_auth_uri(AuthUrl::new(config.auth_url.clone()).map_err(|error| error.to_string())?)
        .set_token_uri(TokenUrl::new(config.token_url.clone()).map_err(|error| error.to_string())?)
        .set_redirect_uri(
            RedirectUrl::new(config.redirect_uri.clone()).map_err(|error| error.to_string())?,
        ))
}

fn save_credential_secret(
    secret: CredentialSecret,
) -> std::result::Result<courier_proto::CredentialRef, String> {
    if secret.secret.trim().is_empty() {
        return Err("Credential secret is empty".to_string());
    }

    let store = OsCredentialStore::new();
    store
        .put_secret(&secret.reference, &secret.secret)
        .map_err(|error| format!("Credential storage failed: {error}"))?;

    Ok(secret.reference)
}

fn start_oauth2_loopback_listener(
    request: OAuth2AuthorizationRequest,
    command_tx: mpsc::Sender<EngineCommand>,
    event_tx: broadcast::Sender<EngineEvent>,
) {
    tokio::spawn(async move {
        match listen_for_oauth2_callback(request).await {
            Ok(callback) => {
                let account_id = callback.account_id.clone();
                if command_tx
                    .send(EngineCommand::CompleteOAuth2(callback))
                    .await
                    .is_err()
                {
                    let _ = event_tx.send(EngineEvent::OAuth2Completed(Err(format!(
                        "Authorization code received for {}, but the engine command channel is closed",
                        account_id.0
                    ))));
                }
            }
            Err(error) => {
                let _ = event_tx.send(EngineEvent::OAuth2Completed(Err(error)));
            }
        }
    });
}

async fn listen_for_oauth2_callback(
    request: OAuth2AuthorizationRequest,
) -> std::result::Result<OAuth2Callback, String> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:48176")
        .await
        .map_err(|error| format!("OAuth2 loopback listener failed: {error}"))?;
    let (socket, _) = listener
        .accept()
        .await
        .map_err(|error| format!("OAuth2 callback accept failed: {error}"))?;

    socket
        .readable()
        .await
        .map_err(|error| format!("OAuth2 callback read failed: {error}"))?;
    let mut buffer = [0_u8; 4096];
    let bytes = socket
        .try_read(&mut buffer)
        .map_err(|error| format!("OAuth2 callback read failed: {error}"))?;
    let request_line = std::str::from_utf8(&buffer[..bytes])
        .map_err(|error| format!("OAuth2 callback was not UTF-8: {error}"))?
        .lines()
        .next()
        .unwrap_or_default();
    let callback = parse_oauth2_callback_request(&request, request_line)?;
    write_oauth2_callback_response(socket, true).await?;

    Ok(callback)
}

fn parse_oauth2_callback_request(
    expected: &OAuth2AuthorizationRequest,
    request_line: &str,
) -> std::result::Result<OAuth2Callback, String> {
    let target = request_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| "OAuth2 callback request target was missing".to_string())?;
    let query = target
        .split_once('?')
        .map(|(_, query)| query)
        .ok_or_else(|| "OAuth2 callback did not include a query string".to_string())?;
    let code = query_value(query, "code")
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "OAuth2 callback did not include an authorization code".to_string())?;
    let state = query_value(query, "state")
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "OAuth2 callback did not include state".to_string())?;

    if state != expected.state {
        return Err("OAuth2 callback state did not match the pending request".to_string());
    }

    Ok(OAuth2Callback {
        account_id: expected.account_id.clone(),
        code,
        state,
    })
}

fn query_value(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name == key).then(|| percent_decode(value))
    })
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut output = String::new();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                output.push(' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = &value[index + 1..index + 3];
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    output.push(byte as char);
                    index += 3;
                } else {
                    output.push('%');
                    index += 1;
                }
            }
            byte => {
                output.push(byte as char);
                index += 1;
            }
        }
    }
    output
}

async fn write_oauth2_callback_response(
    socket: tokio::net::TcpStream,
    success: bool,
) -> std::result::Result<(), String> {
    let body = if success {
        "Courier received the authorization response. You can return to the app."
    } else {
        "Courier could not process the authorization response."
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        body
    );
    socket
        .writable()
        .await
        .map_err(|error| format!("OAuth2 callback response failed: {error}"))?;
    socket
        .try_write(response.as_bytes())
        .map_err(|error| format!("OAuth2 callback response failed: {error}"))?;
    Ok(())
}

fn attachment_open_request(
    storage: &Storage,
    attachment_id: &AttachmentId,
) -> std::result::Result<Option<AttachmentOpenRequest>, String> {
    storage
        .attachment_by_id(attachment_id)
        .map_err(|error| error.to_string())
        .map(|attachment| {
            attachment.map(|attachment| {
                let summary = AttachmentSummary::from(attachment.clone());
                let decision =
                    classify_attachment(&summary.filename, &summary.mime_type, summary.size);
                let path = attachment
                    .blob_path
                    .map(|path| storage.data_dir().join(path).to_string_lossy().into_owned());
                AttachmentOpenRequest {
                    attachment: summary,
                    path,
                    allowed: decision.can_open,
                    reason: decision.reason,
                }
            })
        })
}

fn publish_attachment_missing(
    event_tx: &broadcast::Sender<EngineEvent>,
    attachment_id: &AttachmentId,
) {
    let _ = event_tx.send(EngineEvent::Error(format!(
        "Attachment not found: {}",
        attachment_id.0
    )));
}

pub fn open_with_system_default(path: &str) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", path])
            .spawn()?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(path).spawn()?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(path).spawn()?;
    }
    Ok(())
}

fn unix_timestamp() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
        .min(i64::MAX as u64) as i64
}

fn quiet_remaining_label(until: i64, now: i64) -> String {
    let minutes = until.saturating_sub(now).div_euclid(60).max(1);
    if minutes < 60 {
        if minutes == 1 {
            "1 more minute".to_string()
        } else {
            format!("{minutes} more minutes")
        }
    } else {
        let hours = (minutes + 59) / 60;
        if hours == 1 {
            "1 more hour".to_string()
        } else {
            format!("{hours} more hours")
        }
    }
}

fn notification_key(notification: &DesktopNotification) -> String {
    format!(
        "{:?}|{}|{}|{}",
        notification.kind,
        notification.title,
        notification.body,
        notification
            .account_id
            .as_ref()
            .map(|account_id| account_id.0.as_str())
            .unwrap_or_default()
    )
}

fn seed_demo_data(storage: &Storage) -> Result<()> {
    let accounts = storage.list_accounts()?;
    if accounts.iter().any(|a| a.id.0 != "local-demo") {
        return Ok(());
    }

    let account = AccountSummary {
        id: AccountId("local-demo".to_string()),
        email: "you@example.test".to_string(),
        provider: ProviderKind::GenericImap,
    };

    storage.upsert_account(&account)?;

    let mailboxes = [
        MailboxSummary {
            id: MailboxId("local-demo:inbox".to_string()),
            account_id: account.id.clone(),
            name: "Inbox".to_string(),
            role: MailboxRole::Inbox,
            unread_count: 0,
        },
        MailboxSummary {
            id: MailboxId("local-demo:sent".to_string()),
            account_id: account.id.clone(),
            name: "Sent".to_string(),
            role: MailboxRole::Sent,
            unread_count: 0,
        },
        MailboxSummary {
            id: MailboxId("local-demo:drafts".to_string()),
            account_id: account.id.clone(),
            name: "Drafts".to_string(),
            role: MailboxRole::Drafts,
            unread_count: 0,
        },
        MailboxSummary {
            id: MailboxId("local-demo:archive".to_string()),
            account_id: account.id.clone(),
            name: "Archive".to_string(),
            role: MailboxRole::Archive,
            unread_count: 0,
        },
        MailboxSummary {
            id: MailboxId("local-demo:trash".to_string()),
            account_id: account.id.clone(),
            name: "Trash".to_string(),
            role: MailboxRole::Trash,
            unread_count: 0,
        },
    ];

    for mailbox in &mailboxes {
        storage.upsert_mailbox(mailbox)?;
    }

    let inbox = MailboxId("local-demo:inbox".to_string());
    let threads = demo_threads(account.id.clone());
    for (thread, body) in threads {
        storage.upsert_thread(&thread)?;
        storage.upsert_message(&inbox, &thread, &body)?;
    }

    Ok(())
}

fn demo_threads(account_id: AccountId) -> Vec<(ThreadSummary, MessageBody)> {
    let rows = [
        (
            "thread:roadmap",
            "message:roadmap",
            "Courier local-first roadmap",
            "Design Notes",
            "Storage, search, and event delivery are now wired through the engine.",
            "The UI can render this message from local SQLite-backed storage. Search uses the FTS table, and sync commands publish engine events back into the desktop shell.",
            "text/plain",
            true,
            1_780_214_400,
        ),
        (
            "thread:sync",
            "message:sync",
            "Sync engine status",
            "Local Demo",
            "The engine booted and is ready for local-first commands.",
            "This message is seeded through courier-app on startup so the UI has a realistic local snapshot before any remote account is configured.",
            "text/plain",
            false,
            1_780_210_800,
        ),
        (
            "thread:security",
            "message:security",
            "Attachment policy review",
            "Security",
            "Keep attachment and remote content decisions visible inside the reader surface.",
            r#"<p>Courier keeps the render path native.</p><p><a href="https://example.test/policy">Review policy</a></p><img src="https://example.test/pixel.png"><script>alert("blocked")</script>"#,
            "text/html",
            false,
            1_780_124_400,
        ),
    ];

    rows.into_iter()
        .map(
            |(
                thread_id,
                message_id,
                subject,
                sender,
                snippet,
                body,
                content_type,
                unread,
                timestamp,
            )| {
                let thread = ThreadSummary {
                    id: ThreadId(thread_id.to_string()),
                    account_id: account_id.clone(),
                    subject: subject.to_string(),
                    sender: sender.to_string(),
                    snippet: snippet.to_string(),
                    unread,
                    last_message_ts: timestamp,
                    has_attachment: false,
                    is_starred: false,
                    to: vec!["you@example.test".to_string()],
                };
                let body = MessageBody {
                    id: MessageId(message_id.to_string()),
                    thread_id: thread.id.clone(),
                    subject: subject.to_string(),
                    from: sender.to_string(),
                    to: vec!["you@example.test".to_string()],
                    content_type: content_type.to_string(),
                    body: body.to_string(),
                    attachments: Vec::new(),
                };
                (thread, body)
            },
        )
        .collect()
}
