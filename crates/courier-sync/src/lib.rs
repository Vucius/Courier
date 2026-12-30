#![allow(clippy::manual_async_fn)]

use std::collections::HashSet;

use courier_adapter::{
    MailRemote, NoopRemote, OutgoingMessage, RemoteAttachment, RemoteDelta, RemoteMailbox,
    RemoteMessage, RemoteOp,
};
use courier_proto::{
    AccountId, AttachmentSummary, DraftId, DraftMessage, MailboxId, MailboxSummary, MessageBody,
    MessageId, TaskId, ThreadSummary,
};
use courier_storage::{QueuedOp, Storage};
use serde::Deserialize;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("sync worker is not running for account {0}")]
    WorkerNotRunning(String),
    #[error("storage error: {0}")]
    Storage(#[from] courier_storage::Error),
    #[error("adapter error: {0}")]
    Adapter(#[from] courier_adapter::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported queued op type: {0}")]
    UnsupportedQueuedOp(String),
    #[error("draft not found: {0}")]
    DraftNotFound(String),
    #[error("failed to read attachment '{path}': {source}")]
    AttachmentIo {
        path: String,
        source: std::io::Error,
    },
}

#[derive(Debug, Clone)]
pub struct RetryPolicy {
    pub max_retries: u32,
    pub base_delay_ms: u64,
}

#[derive(Debug, Clone)]
pub struct SyncScheduler<R = NoopRemote> {
    storage: Storage,
    remote: R,
    retry_policy: RetryPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncReport {
    pub account_id: AccountId,
    pub pending_ops: usize,
    pub applied_ops: usize,
    pub remote_messages: usize,
    pub remote_deleted: usize,
    pub remote_moved: usize,
    pub reset_mailboxes: usize,
    pub conflicts: usize,
    pub mailbox_updates: Vec<MailboxSyncReport>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailboxSyncReport {
    pub mailbox_id: MailboxId,
    pub message_ids: Vec<MessageId>,
    pub deleted_messages: usize,
    pub moved_messages: usize,
    pub uidvalidity_reset: bool,
    pub conflicts: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendReport {
    pub task_id: TaskId,
    pub draft_id: DraftId,
    pub message_id: MessageId,
    pub remote_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendQueueRunReport {
    pub attempted: usize,
    pub sent: Vec<SendReport>,
    pub failed: Vec<(DraftId, String)>,
}

impl SyncScheduler<NoopRemote> {
    pub fn new(storage: Storage) -> Self {
        Self::with_remote(storage, NoopRemote::default())
    }
}

impl<R> SyncScheduler<R>
where
    R: MailRemote + Clone,
{
    pub fn with_remote(storage: Storage, remote: R) -> Self {
        Self {
            storage,
            remote,
            retry_policy: RetryPolicy {
                max_retries: 5,
                base_delay_ms: 500,
            },
        }
    }

    pub async fn sync_now(&self, account_id: AccountId) -> Result<SyncReport> {
        let pending_ops = self.storage.pending_ops_for_account(Some(&account_id))?;
        let remote_ops = pending_ops
            .iter()
            .map(remote_op_from_queued_op)
            .collect::<Result<Vec<_>>>()?;

        if !remote_ops.is_empty()
            && let Err(error) = self.remote.apply_ops(remote_ops).await
        {
            for op in &pending_ops {
                self.storage.mark_op_failed(op.id, &error.to_string())?;
            }

            return Err(error.into());
        }

        for op in &pending_ops {
            tracing::info!(
                op_id = op.id,
                op_type = %op.op_type,
                account_id = %op.account_id.0,
                "remote adapter acknowledged queued op"
            );
            self.storage.mark_op_completed(op.id)?;
        }

        let mailbox_updates = self.pull_remote_mailbox_deltas(&account_id).await?;
        let remote_messages = mailbox_updates
            .iter()
            .map(|mailbox| mailbox.message_ids.len())
            .sum::<usize>();
        let remote_deleted = mailbox_updates
            .iter()
            .map(|mailbox| mailbox.deleted_messages)
            .sum::<usize>();
        let remote_moved = mailbox_updates
            .iter()
            .map(|mailbox| mailbox.moved_messages)
            .sum::<usize>();
        let reset_mailboxes = mailbox_updates
            .iter()
            .filter(|mailbox| mailbox.uidvalidity_reset)
            .count();
        let conflicts = mailbox_updates
            .iter()
            .map(|mailbox| mailbox.conflicts)
            .sum::<usize>();

        tracing::info!(
            ?account_id,
            pending_ops = pending_ops.len(),
            applied_ops = pending_ops.len(),
            remote_messages,
            remote_deleted,
            remote_moved,
            reset_mailboxes,
            conflicts,
            db = %self.storage.db_path().display(),
            "sync requested"
        );

        Ok(SyncReport {
            account_id,
            pending_ops: pending_ops.len(),
            applied_ops: pending_ops.len(),
            remote_messages,
            remote_deleted,
            remote_moved,
            reset_mailboxes,
            conflicts,
            mailbox_updates,
        })
    }

    pub fn retry_policy(&self) -> &RetryPolicy {
        &self.retry_policy
    }

    pub async fn send_draft(&self, draft_id: DraftId) -> Result<SendReport> {
        let draft = self
            .storage
            .load_draft(&draft_id)?
            .ok_or_else(|| Error::DraftNotFound(draft_id.0.clone()))?;

        self.storage.mark_draft_sending(&draft_id)?;
        let sender = self
            .storage
            .list_accounts()?
            .into_iter()
            .find(|account| account.id == draft.account_id)
            .map(|account| account.email)
            .ok_or_else(|| Error::WorkerNotRunning(draft.account_id.0.clone()))?;
        let outgoing = match outgoing_message_from_draft(&draft, sender) {
            Ok(outgoing) => outgoing,
            Err(error) => {
                self.storage
                    .mark_draft_failed(&draft_id, &error.to_string())?;
                return Err(error);
            }
        };

        match self.remote.send_message(outgoing).await {
            Ok(result) => {
                let message_id = self
                    .storage
                    .persist_sent_draft(&draft, result.remote_id.as_deref())?;
                self.storage.mark_draft_sent(&draft_id)?;

                Ok(SendReport {
                    task_id: TaskId(format!("send:{}", draft_id.0)),
                    draft_id,
                    message_id,
                    remote_id: result.remote_id,
                })
            }
            Err(error) => {
                let retry_count = self
                    .storage
                    .draft_retry_count(&draft_id)?
                    .unwrap_or_default();
                let error_message = error.to_string();
                if retry_count + 1 >= self.retry_policy.max_retries {
                    self.storage.mark_draft_failed(&draft_id, &error_message)?;
                } else {
                    self.storage.mark_draft_retry(
                        &draft_id,
                        &error_message,
                        unix_timestamp() + self.retry_delay_seconds(retry_count),
                    )?;
                }
                Err(error.into())
            }
        }
    }

    pub async fn send_due_drafts(&self, now: i64, limit: usize) -> Result<SendQueueRunReport> {
        let draft_ids = self.storage.due_draft_ids(now, limit)?;
        let mut sent = Vec::new();
        let mut failed = Vec::new();

        for draft_id in draft_ids {
            match self.send_draft(draft_id.clone()).await {
                Ok(report) => sent.push(report),
                Err(error) => failed.push((draft_id, error.to_string())),
            }
        }

        Ok(SendQueueRunReport {
            attempted: sent.len() + failed.len(),
            sent,
            failed,
        })
    }

    async fn pull_remote_mailbox_deltas(
        &self,
        account_id: &AccountId,
    ) -> Result<Vec<MailboxSyncReport>> {
        let remote_mailboxes = self.remote.list_mailboxes().await?;
        let remote_summaries = remote_mailboxes
            .iter()
            .map(|mailbox| remote_mailbox_summary(account_id, mailbox))
            .collect::<Vec<_>>();
        let reconciled = self
            .storage
            .reconcile_remote_mailboxes(account_id, &remote_summaries)?;
        if reconciled > 0 {
            tracing::info!(
                account_id = %account_id.0,
                mailboxes = reconciled,
                "remote mailbox discovery reconciled into local storage"
            );
        }

        let mailboxes = if remote_summaries.is_empty() {
            self.storage
                .list_mailboxes()?
                .into_iter()
                .filter(|mailbox| mailbox.account_id == *account_id)
                .collect::<Vec<_>>()
        } else {
            remote_summaries
        };
        let mut mailbox_updates = Vec::new();

        for mailbox in mailboxes {
            let cursor = self.storage.mailbox_sync_cursor(&mailbox.id)?;
            let delta = self
                .remote
                .fetch_delta(mailbox.id.clone(), cursor.clone())
                .await?;
            let report = self.persist_remote_delta(account_id, &mailbox.id, cursor, delta)?;
            if report.has_changes() {
                mailbox_updates.push(MailboxSyncReport {
                    mailbox_id: mailbox.id,
                    message_ids: report.message_ids,
                    deleted_messages: report.deleted_messages,
                    moved_messages: report.moved_messages,
                    uidvalidity_reset: report.uidvalidity_reset,
                    conflicts: report.conflicts,
                });
            }
        }

        Ok(mailbox_updates)
    }

    fn persist_remote_delta(
        &self,
        account_id: &AccountId,
        mailbox_id: &MailboxId,
        previous_cursor: courier_domain::SyncCursor,
        delta: RemoteDelta,
    ) -> Result<DeltaPersistReport> {
        let mut report = DeltaPersistReport::default();
        if previous_cursor.validity_changed(delta.cursor.uid_validity) {
            let conflicted = self
                .storage
                .reset_mailbox_for_uidvalidity_change(mailbox_id)?;
            report.uidvalidity_reset = true;
            report.conflicts += conflicted.len();
            tracing::warn!(
                mailbox_id = %mailbox_id.0,
                old_uid_validity = previous_cursor.uid_validity,
                new_uid_validity = delta.cursor.uid_validity,
                conflicts = conflicted.len(),
                "mailbox uidvalidity changed; local mailbox view reset"
            );
        }

        if !previous_cursor.validity_changed(delta.cursor.uid_validity)
            && previous_cursor.last_uid > 0
            && let Some((uid_validity, present_uids)) = &delta.present_uids
        {
            let present_set: HashSet<u32> = present_uids.iter().copied().collect();
            let prefix = format!("imap:{}:{}:", account_id.0, uid_validity);
            for local_id in self.storage.list_mailbox_message_ids(mailbox_id)? {
                if let Some(uid) = local_id
                    .0
                    .strip_prefix(&prefix)
                    .and_then(|value| value.parse::<u32>().ok())
                    && uid <= previous_cursor.last_uid
                    && !present_set.contains(&uid)
                {
                    if self.storage.apply_remote_delete(mailbox_id, &local_id)? {
                        report.deleted_messages += 1;
                    } else {
                        report.conflicts += 1;
                    }
                }
            }
        }

        for message_id in &delta.deleted_messages {
            if self.storage.apply_remote_delete(mailbox_id, message_id)? {
                report.deleted_messages += 1;
            } else {
                report.conflicts += 1;
            }
        }

        for moved in &delta.moved_messages {
            if self.storage.apply_remote_move(
                mailbox_id,
                &moved.target_mailbox_id,
                &moved.message_id,
            )? {
                report.moved_messages += 1;
            } else {
                report.conflicts += 1;
            }
        }

        for flag_update in &delta.flag_updates {
            if self
                .storage
                .apply_remote_read_flag(&flag_update.message_id, flag_update.read)?
            {
                report.flag_updates += 1;
            }
        }

        let mut message_ids = Vec::with_capacity(delta.new_message_count());

        for message in delta.messages {
            let message_id = message.id.clone();
            if self.persist_remote_message(account_id, mailbox_id, message)? {
                message_ids.push(message_id);
            }
        }

        if !message_ids.is_empty() {
            self.storage.recount_threads()?;
        }

        self.storage
            .update_mailbox_sync_cursor(mailbox_id, &delta.cursor)?;

        report.message_ids = message_ids;
        Ok(report)
    }

    fn persist_remote_message(
        &self,
        account_id: &AccountId,
        mailbox_id: &MailboxId,
        message: RemoteMessage,
    ) -> Result<bool> {
        if self
            .storage
            .message_conflict_state(&message.id)?
            .is_some_and(|state| state == "local_pending")
        {
            tracing::warn!(
                message_id = %message.id.0,
                account_id = %account_id.0,
                "remote delta conflicted with pending local change"
            );
            self.storage.mark_message_conflicted(&message.id)?;
            return Ok(false);
        }

        let message_id = message.id.clone();
        let attachments = remote_attachment_summaries(message.attachments);
        let thread = ThreadSummary {
            id: message.thread_id.clone(),
            account_id: account_id.clone(),
            subject: message.subject.clone(),
            sender: message.from.clone(),
            snippet: message.snippet.clone(),
            unread: !message.read,
            last_message_ts: message.timestamp,
            has_attachment: !attachments.is_empty(),
            is_starred: false,
            to: message.to.clone(),
        };
        let body = MessageBody {
            id: message.id,
            thread_id: message.thread_id,
            subject: message.subject,
            from: message.from,
            to: message.to,
            content_type: message.content_type,
            body: message.body,
            attachments: Vec::new(),
        };

        self.storage.upsert_thread(&thread)?;
        self.storage.upsert_message(mailbox_id, &thread, &body)?;
        if let Some(raw) = message.raw.as_deref() {
            self.storage
                .persist_raw_message_for_existing(&body.id, raw)?;
        }
        self.storage
            .persist_attachment_metadata(&message_id, &attachments)?;

        Ok(true)
    }

    fn retry_delay_seconds(&self, retry_count: u32) -> i64 {
        let multiplier = 2_u64.saturating_pow(retry_count.min(16));
        let delay_ms = self.retry_policy.base_delay_ms.saturating_mul(multiplier);
        ((delay_ms.saturating_add(999)) / 1000).min(i64::MAX as u64) as i64
    }
}

#[derive(Debug, Default)]
struct DeltaPersistReport {
    message_ids: Vec<MessageId>,
    deleted_messages: usize,
    moved_messages: usize,
    flag_updates: usize,
    uidvalidity_reset: bool,
    conflicts: usize,
}

impl DeltaPersistReport {
    fn has_changes(&self) -> bool {
        !self.message_ids.is_empty()
            || self.deleted_messages > 0
            || self.moved_messages > 0
            || self.flag_updates > 0
            || self.uidvalidity_reset
            || self.conflicts > 0
    }
}

fn remote_attachment_summaries(attachments: Vec<RemoteAttachment>) -> Vec<AttachmentSummary> {
    attachments
        .into_iter()
        .map(|attachment| AttachmentSummary {
            id: attachment.id,
            filename: attachment.filename,
            mime_type: attachment.mime_type,
            size: attachment.size,
            blob_path: None,
            content_id: attachment.content_id,
            inline: attachment.inline,
        })
        .collect()
}

fn remote_mailbox_summary(account_id: &AccountId, mailbox: &RemoteMailbox) -> MailboxSummary {
    MailboxSummary {
        id: mailbox.id.clone(),
        account_id: account_id.clone(),
        name: mailbox.name.clone(),
        role: mailbox.role.clone(),
        unread_count: 0,
    }
}

#[derive(Debug, Deserialize)]
struct MarkReadPayload {
    message_id: String,
    read: bool,
}

#[derive(Debug, Deserialize)]
struct MovePayload {
    message_id: String,
    target_mailbox_id: String,
}

fn remote_op_from_queued_op(op: &QueuedOp) -> Result<RemoteOp> {
    match op.op_type.as_str() {
        "mark_read" => {
            let payload: MarkReadPayload = serde_json::from_str(&op.payload)?;
            Ok(RemoteOp::MarkRead {
                message_id: payload.message_id,
                read: payload.read,
            })
        }
        "move" => {
            let payload: MovePayload = serde_json::from_str(&op.payload)?;
            Ok(RemoteOp::Move {
                message_id: payload.message_id,
                mailbox_id: payload.target_mailbox_id,
            })
        }
        other => Err(Error::UnsupportedQueuedOp(other.to_string())),
    }
}

fn unix_timestamp() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
        .min(i64::MAX as u64) as i64
}

fn outgoing_message_from_draft(draft: &DraftMessage, from: String) -> Result<OutgoingMessage> {
    let now_secs = unix_timestamp();
    let now_nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let domain = sender_domain(&from);
    let safe_id: String = draft
        .id
        .0
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .take(32)
        .collect();
    let message_id = format!("<courier.{now_nanos}.{safe_id}@{domain}>");
    let date_header = format_rfc2822_utc(now_secs);
    let encoded_subject = encode_rfc2047_if_needed(&sanitize_header(&draft.subject));

    let mut headers = vec![
        format!("Date: {date_header}"),
        format!("Message-ID: {message_id}"),
        format!("From: {}", sanitize_header(&from)),
        format!("To: {}", sanitize_header_list(&draft.to)),
    ];

    if !draft.cc.is_empty() {
        headers.push(format!("Cc: {}", sanitize_header_list(&draft.cc)));
    }

    headers.push(format!("Subject: {encoded_subject}"));
    headers.push("MIME-Version: 1.0".to_string());

    let recipients = draft
        .to
        .iter()
        .chain(draft.cc.iter())
        .chain(draft.bcc.iter())
        .map(|recipient| sanitize_header(recipient))
        .filter(|recipient| !recipient.is_empty())
        .collect();
    let normalized_body = normalize_crlf(&draft.body);

    let rfc822 = if draft.files.is_empty() {
        headers.push("Content-Type: text/plain; charset=utf-8".to_string());
        headers.push("Content-Transfer-Encoding: 8bit".to_string());
        format!("{}\r\n\r\n{}", headers.join("\r\n"), normalized_body).into_bytes()
    } else {
        let boundary = format!("----=_CourierPart_{now_nanos}_{safe_id}");
        headers.push(format!(
            "Content-Type: multipart/mixed; boundary=\"{boundary}\""
        ));

        let mut payload = Vec::new();
        payload.extend_from_slice(headers.join("\r\n").as_bytes());
        payload.extend_from_slice(b"\r\n\r\n");

        // Primary plain-text body part.
        payload.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        payload.extend_from_slice(
            b"Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n",
        );
        payload.extend_from_slice(normalized_body.as_bytes());
        payload.extend_from_slice(b"\r\n");

        for file in &draft.files {
            let bytes = std::fs::read(&file.path).map_err(|source| Error::AttachmentIo {
                path: file.path.clone(),
                source,
            })?;
            let mime_type = sanitize_mime_type(&file.mime_type);
            let clean_name = sanitize_attachment_filename(&file.filename);
            let ascii_fallback = ascii_filename_fallback(&clean_name);
            let encoded_param = encode_rfc5987_value(&clean_name);
            let encoded_name = encode_rfc2047_if_needed(&clean_name);

            payload.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
            payload.extend_from_slice(
                format!(
                    "Content-Type: {mime_type}; name=\"{}\"\r\n",
                    escape_quoted_string(&encoded_name)
                )
                .as_bytes(),
            );
            payload.extend_from_slice(
                format!(
                    "Content-Disposition: attachment; filename=\"{}\"; filename*=UTF-8''{}\r\n",
                    escape_quoted_string(&ascii_fallback),
                    encoded_param
                )
                .as_bytes(),
            );
            payload.extend_from_slice(b"Content-Transfer-Encoding: base64\r\n\r\n");
            payload.extend_from_slice(base64_encode_wrapped(&bytes).as_bytes());
            payload.extend_from_slice(b"\r\n");
        }

        payload.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        payload
    };

    Ok(OutgoingMessage {
        rfc822,
        from,
        recipients,
    })
}

fn sanitize_mime_type(value: &str) -> String {
    let trimmed = sanitize_header(value);
    if trimmed.contains('/') && !trimmed.contains(';') {
        trimmed
    } else {
        "application/octet-stream".to_string()
    }
}

fn sanitize_attachment_filename(value: &str) -> String {
    let cleaned = sanitize_header(value)
        .replace(['/', '\\'], "_")
        .trim()
        .to_string();
    if cleaned.is_empty() {
        "attachment.bin".to_string()
    } else {
        cleaned
    }
}

fn ascii_filename_fallback(value: &str) -> String {
    let fallback: String = value
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && !matches!(c, '"' | '\\' | ';') {
                c
            } else if c == ' ' {
                ' '
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = fallback.trim();
    if trimmed.is_empty() || trimmed.chars().all(|c| c == '_') {
        "attachment.bin".to_string()
    } else {
        trimmed.to_string()
    }
}

fn escape_quoted_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn encode_rfc5987_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for &byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
            )
        {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn base64_encode_wrapped(input: &[u8]) -> String {
    let encoded = base64_encode(input);
    if encoded.len() <= 76 {
        return encoded;
    }
    let mut wrapped = String::with_capacity(encoded.len() + (encoded.len() / 76) * 2);
    for (idx, chunk) in encoded.as_bytes().chunks(76).enumerate() {
        if idx > 0 {
            wrapped.push_str("\r\n");
        }
        wrapped.push_str(std::str::from_utf8(chunk).unwrap_or_default());
    }
    wrapped
}

fn sender_domain(from: &str) -> String {
    let candidate = from
        .rfind('<')
        .and_then(|start| {
            from[start + 1..]
                .find('>')
                .map(|end| &from[start + 1..start + 1 + end])
        })
        .unwrap_or(from)
        .trim();
    candidate
        .rsplit_once('@')
        .map(|(_, domain)| {
            domain
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
                .collect::<String>()
        })
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| "courier.local".to_string())
}

fn format_rfc2822_utc(timestamp: i64) -> String {
    const SECS_PER_DAY: i64 = 86_400;
    const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];

    let days = timestamp.div_euclid(SECS_PER_DAY);
    let sod = timestamp.rem_euclid(SECS_PER_DAY);
    let hour = sod / 3_600;
    let minute = (sod % 3_600) / 60;
    let second = sod % 60;
    let weekday = WEEKDAYS[days.rem_euclid(7) as usize];

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if month <= 2 { 1 } else { 0 };
    let month_name = MONTHS[(month - 1).clamp(0, 11) as usize];

    format!("{weekday}, {day:02} {month_name} {year:04} {hour:02}:{minute:02}:{second:02} +0000")
}

fn encode_rfc2047_if_needed(value: &str) -> String {
    if value.is_ascii() {
        return value.to_string();
    }

    // Split on UTF-8 char boundaries into chunks <= 45 bytes so each encoded-word stays <= 75 chars.
    let mut words = Vec::new();
    let mut chunk_start = 0;
    for (idx, ch) in value.char_indices() {
        let next_end = idx + ch.len_utf8();
        if next_end - chunk_start > 45 && idx > chunk_start {
            words.push(format!(
                "=?UTF-8?B?{}?=",
                base64_encode(&value.as_bytes()[chunk_start..idx])
            ));
            chunk_start = idx;
        }
    }
    if chunk_start < value.len() {
        words.push(format!(
            "=?UTF-8?B?{}?=",
            base64_encode(&value.as_bytes()[chunk_start..])
        ));
    }
    words.join("\r\n ")
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn normalize_crlf(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut prev_cr = false;
    for ch in body.chars() {
        if ch == '\n' && !prev_cr {
            out.push('\r');
        }
        out.push(ch);
        prev_cr = ch == '\r';
    }
    out
}

fn sanitize_header(value: &str) -> String {
    value.replace(['\r', '\n'], " ").trim().to_string()
}

fn sanitize_header_list(values: &[String]) -> String {
    values
        .iter()
        .map(|value| sanitize_header(value))
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Debug, Clone)]
pub struct SyncWorker {
    pub account_id: AccountId,
}

#[derive(Debug, Clone)]
pub struct SendQueue;

#[derive(Debug, Clone)]
pub struct OpQueue;

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use courier_adapter::{
        AttachmentFetchRequest, AttachmentFetchResult, MailRemote, NoopRemote, OutgoingMessage,
        RemoteDelta, RemoteMessage, RemoteOp, SendResult,
    };
    use courier_domain::SyncCursor;
    use courier_proto::{
        AccountId, AccountSummary, DraftId, DraftMessage, MailboxId, MailboxRole, MailboxSummary,
        MessageBody, MessageId, ProviderKind, ThreadId, ThreadSummary,
    };

    use super::*;

    #[tokio::test]
    async fn sync_now_acknowledges_pending_local_ops() {
        let data_dir = test_data_dir("ack-pending-ops");
        let storage = Storage::open(&data_dir).expect("open storage");
        storage.initialize().expect("initialize storage");

        let account = AccountSummary {
            id: AccountId("account:sync".to_string()),
            email: "sync@example.test".to_string(),
            provider: ProviderKind::GenericImap,
        };
        let mailbox = MailboxSummary {
            id: MailboxId("account:sync:inbox".to_string()),
            account_id: account.id.clone(),
            name: "Inbox".to_string(),
            role: MailboxRole::Inbox,
            unread_count: 1,
        };
        let thread = ThreadSummary {
            id: ThreadId("thread:sync".to_string()),
            account_id: account.id.clone(),
            subject: "Pending op".to_string(),
            sender: "sender@example.test".to_string(),
            snippet: "A local op waits for sync.".to_string(),
            unread: true,
            last_message_ts: 7,
            has_attachment: false,
            is_starred: false,
            to: vec!["sync@example.test".to_string()],
        };
        let body = MessageBody {
            id: MessageId("message:sync".to_string()),
            thread_id: thread.id.clone(),
            subject: thread.subject.clone(),
            from: thread.sender.clone(),
            to: vec!["sync@example.test".to_string()],
            content_type: "text/plain".to_string(),
            body: "Local operation acknowledgement test.".to_string(),
            attachments: Vec::new(),
        };

        storage.upsert_account(&account).expect("upsert account");
        storage.upsert_mailbox(&mailbox).expect("upsert mailbox");
        storage.upsert_thread(&thread).expect("upsert thread");
        storage
            .upsert_message(&mailbox.id, &thread, &body)
            .expect("upsert message");
        storage
            .mark_message_read(&body.id, true)
            .expect("queue mark-read op");

        assert_eq!(storage.pending_ops().expect("pending before sync").len(), 1);

        let remote = NoopRemote::default();
        let scheduler = SyncScheduler::with_remote(storage.clone(), remote.clone());
        let report = scheduler
            .sync_now(account.id.clone())
            .await
            .expect("sync now");

        assert_eq!(report.pending_ops, 1);
        assert_eq!(report.applied_ops, 1);
        assert_eq!(report.remote_messages, 0);
        assert!(report.mailbox_updates.is_empty());
        assert!(
            storage
                .pending_ops()
                .expect("pending after sync")
                .is_empty()
        );
        assert_eq!(
            storage
                .message_conflict_state(&body.id)
                .expect("conflict state after sync"),
            Some("none".to_string())
        );
        assert_eq!(
            remote.applied_ops(),
            vec![RemoteOp::MarkRead {
                message_id: body.id.0.clone(),
                read: true,
            }]
        );

        std::fs::remove_dir_all(data_dir).expect("remove test data");
    }

    #[tokio::test]
    async fn sync_now_persists_remote_delta() {
        let data_dir = test_data_dir("remote-delta");
        let storage = Storage::open(&data_dir).expect("open storage");
        storage.initialize().expect("initialize storage");

        let account = AccountSummary {
            id: AccountId("account:remote".to_string()),
            email: "remote@example.test".to_string(),
            provider: ProviderKind::GenericImap,
        };
        let mailbox = MailboxSummary {
            id: MailboxId("account:remote:inbox".to_string()),
            account_id: account.id.clone(),
            name: "Inbox".to_string(),
            role: MailboxRole::Inbox,
            unread_count: 0,
        };

        storage.upsert_account(&account).expect("upsert account");
        storage.upsert_mailbox(&mailbox).expect("upsert mailbox");

        let remote = NoopRemote::with_delta(RemoteDelta {
            cursor: SyncCursor {
                uid_validity: 11,
                last_uid: 42,
                highest_modseq: Some(9001),
                sync_state: None,
            },
            messages: vec![RemoteMessage {
                id: MessageId("message:remote".to_string()),
                thread_id: ThreadId("thread:remote".to_string()),
                subject: "Remote delta".to_string(),
                from: "delta@example.test".to_string(),
                to: vec!["remote@example.test".to_string()],
                snippet: "A server message arrived.".to_string(),
                body: "This message was pulled through the adapter delta path.".to_string(),
                content_type: "text/plain".to_string(),
                timestamp: 1234,
                read: false,
                raw: None,
                attachments: Vec::new(),
            }],
            deleted_messages: Vec::new(),
            moved_messages: Vec::new(),
            flag_updates: Vec::new(),
            present_uids: None,
        });
        let scheduler = SyncScheduler::with_remote(storage.clone(), remote);
        let report = scheduler
            .sync_now(account.id.clone())
            .await
            .expect("sync now");

        assert_eq!(report.pending_ops, 0);
        assert_eq!(report.applied_ops, 0);
        assert_eq!(report.remote_messages, 1);
        assert_eq!(report.mailbox_updates.len(), 1);
        assert_eq!(report.mailbox_updates[0].mailbox_id, mailbox.id);
        assert_eq!(
            report.mailbox_updates[0].message_ids,
            vec![MessageId("message:remote".to_string())]
        );

        let threads = storage.list_threads().expect("list threads");
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].subject, "Remote delta");
        assert!(threads[0].unread);

        let body = storage
            .load_message_for_thread(&ThreadId("thread:remote".to_string()))
            .expect("load message")
            .expect("message body exists");
        assert_eq!(
            body.body,
            "This message was pulled through the adapter delta path."
        );

        let cursor = storage
            .mailbox_sync_cursor(&mailbox.id)
            .expect("mailbox cursor");
        assert_eq!(cursor.uid_validity, 11);
        assert_eq!(cursor.last_uid, 42);
        assert_eq!(cursor.highest_modseq, Some(9001));

        std::fs::remove_dir_all(data_dir).expect("remove test data");
    }

    #[tokio::test]
    async fn sync_now_marks_conflict_without_overwriting_local_pending_message() {
        let data_dir = test_data_dir("remote-conflict");
        let storage = Storage::open(&data_dir).expect("open storage");
        storage.initialize().expect("initialize storage");

        let account = AccountSummary {
            id: AccountId("account:conflict".to_string()),
            email: "conflict@example.test".to_string(),
            provider: ProviderKind::GenericImap,
        };
        let mailbox = MailboxSummary {
            id: MailboxId("account:conflict:inbox".to_string()),
            account_id: account.id.clone(),
            name: "Inbox".to_string(),
            role: MailboxRole::Inbox,
            unread_count: 1,
        };
        let thread = ThreadSummary {
            id: ThreadId("thread:conflict".to_string()),
            account_id: account.id.clone(),
            subject: "Local subject".to_string(),
            sender: "sender@example.test".to_string(),
            snippet: "Local snippet".to_string(),
            unread: true,
            last_message_ts: 7,
            has_attachment: false,
            is_starred: false,
            to: vec!["conflict@example.test".to_string()],
        };
        let body = MessageBody {
            id: MessageId("message:conflict".to_string()),
            thread_id: thread.id.clone(),
            subject: thread.subject.clone(),
            from: thread.sender.clone(),
            to: vec!["conflict@example.test".to_string()],
            content_type: "text/plain".to_string(),
            body: "Local body should remain.".to_string(),
            attachments: Vec::new(),
        };

        storage.upsert_account(&account).expect("upsert account");
        storage.upsert_mailbox(&mailbox).expect("upsert mailbox");
        storage.upsert_thread(&thread).expect("upsert thread");
        storage
            .upsert_message(&mailbox.id, &thread, &body)
            .expect("upsert message");
        storage
            .mark_message_read(&body.id, true)
            .expect("mark local pending");

        let scheduler = SyncScheduler::with_remote(storage.clone(), NoopRemote::default());
        let persisted = scheduler
            .persist_remote_message(
                &account.id,
                &mailbox.id,
                RemoteMessage {
                    id: body.id.clone(),
                    thread_id: thread.id.clone(),
                    subject: "Remote subject".to_string(),
                    from: "remote@example.test".to_string(),
                    to: vec!["conflict@example.test".to_string()],
                    snippet: "Remote snippet".to_string(),
                    body: "Remote body should not overwrite.".to_string(),
                    content_type: "text/plain".to_string(),
                    timestamp: 9,
                    read: false,
                    raw: None,
                    attachments: Vec::new(),
                },
            )
            .expect("persist remote message");

        assert!(!persisted);
        assert_eq!(
            storage
                .message_conflict_state(&body.id)
                .expect("conflict state"),
            Some("conflicted".to_string())
        );
        let loaded = storage
            .load_message_for_thread(&thread.id)
            .expect("load message")
            .expect("message exists");
        assert_eq!(loaded.body, "Local body should remain.");

        std::fs::remove_dir_all(data_dir).expect("remove test data");
    }

    #[tokio::test]
    async fn sync_now_applies_confirmed_remote_delta_after_clearing_local_pending() {
        let data_dir = test_data_dir("remote-confirmed-delta");
        let storage = Storage::open(&data_dir).expect("open storage");
        storage.initialize().expect("initialize storage");

        let account = AccountSummary {
            id: AccountId("account:confirmed".to_string()),
            email: "confirmed@example.test".to_string(),
            provider: ProviderKind::GenericImap,
        };
        let mailbox = MailboxSummary {
            id: MailboxId("account:confirmed:inbox".to_string()),
            account_id: account.id.clone(),
            name: "Inbox".to_string(),
            role: MailboxRole::Inbox,
            unread_count: 1,
        };
        let thread = ThreadSummary {
            id: ThreadId("thread:confirmed".to_string()),
            account_id: account.id.clone(),
            subject: "Local subject".to_string(),
            sender: "sender@example.test".to_string(),
            snippet: "Local snippet".to_string(),
            unread: true,
            last_message_ts: 7,
            has_attachment: false,
            is_starred: false,
            to: vec!["confirmed@example.test".to_string()],
        };
        let body = MessageBody {
            id: MessageId("message:confirmed".to_string()),
            thread_id: thread.id.clone(),
            subject: thread.subject.clone(),
            from: thread.sender.clone(),
            to: vec!["confirmed@example.test".to_string()],
            content_type: "text/plain".to_string(),
            body: "Local body should be replaced after writeback confirmation.".to_string(),
            attachments: Vec::new(),
        };

        storage.upsert_account(&account).expect("upsert account");
        storage.upsert_mailbox(&mailbox).expect("upsert mailbox");
        storage.upsert_thread(&thread).expect("upsert thread");
        storage
            .upsert_message(&mailbox.id, &thread, &body)
            .expect("upsert message");
        storage
            .mark_message_read(&body.id, true)
            .expect("mark local pending");

        let remote = NoopRemote::with_delta(RemoteDelta {
            cursor: SyncCursor {
                uid_validity: 1,
                last_uid: 2,
                highest_modseq: None,
                sync_state: None,
            },
            messages: vec![RemoteMessage {
                id: body.id.clone(),
                thread_id: thread.id.clone(),
                subject: "Remote subject".to_string(),
                from: "remote@example.test".to_string(),
                to: vec!["confirmed@example.test".to_string()],
                snippet: "Remote snippet".to_string(),
                body: "Remote body can update after writeback.".to_string(),
                content_type: "text/plain".to_string(),
                timestamp: 9,
                read: false,
                raw: None,
                attachments: Vec::new(),
            }],
            deleted_messages: Vec::new(),
            moved_messages: Vec::new(),
            flag_updates: Vec::new(),
            present_uids: None,
        });
        let scheduler = SyncScheduler::with_remote(storage.clone(), remote);
        let report = scheduler
            .sync_now(account.id.clone())
            .await
            .expect("sync now");

        assert_eq!(report.remote_messages, 1);
        assert_eq!(report.mailbox_updates.len(), 1);
        assert_eq!(
            storage
                .message_conflict_state(&body.id)
                .expect("conflict state"),
            Some("none".to_string())
        );
        let loaded = storage
            .load_message_for_thread(&thread.id)
            .expect("load message")
            .expect("message exists");
        assert_eq!(loaded.body, "Remote body can update after writeback.");

        std::fs::remove_dir_all(data_dir).expect("remove test data");
    }

    #[tokio::test]
    async fn send_draft_uses_remote_and_persists_sent_copy() {
        let data_dir = test_data_dir("send-draft");
        let storage = Storage::open(&data_dir).expect("open storage");
        storage.initialize().expect("initialize storage");

        let account = AccountSummary {
            id: AccountId("account:send".to_string()),
            email: "sender@example.test".to_string(),
            provider: ProviderKind::GenericImap,
        };
        let draft = DraftMessage {
            id: DraftId("draft:send".to_string()),
            account_id: account.id.clone(),
            to: vec!["receiver@example.test".to_string()],
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: "Send pipeline".to_string(),
            body: "Sending should go through MailRemote.".to_string(),
            attachments: Vec::new(),
            files: Vec::new(),
        };

        storage.upsert_account(&account).expect("upsert account");
        storage.save_draft(&draft).expect("save draft");

        let remote = NoopRemote::default();
        let scheduler = SyncScheduler::with_remote(storage.clone(), remote.clone());
        let report = scheduler
            .send_draft(draft.id.clone())
            .await
            .expect("send draft");

        assert_eq!(report.draft_id, draft.id);
        assert_eq!(report.message_id, MessageId("sent:draft:send".to_string()));
        assert_eq!(report.remote_id, Some("noop-sent-1".to_string()));
        assert_eq!(
            storage.draft_status(&draft.id).expect("draft status"),
            Some("done".to_string())
        );

        let sent_messages = remote.sent_messages();
        assert_eq!(sent_messages.len(), 1);
        let raw = String::from_utf8(sent_messages[0].rfc822.clone()).expect("utf8 rfc822");
        assert!(raw.contains("To: receiver@example.test"));
        assert!(raw.contains("Subject: Send pipeline"));
        assert!(raw.contains("Sending should go through MailRemote."));

        let sent_mailbox = MailboxId("account:send:sent".to_string());
        let sent_threads = storage
            .list_threads_for_mailbox(Some(&sent_mailbox))
            .expect("list sent threads");
        assert_eq!(sent_threads.len(), 1);
        assert_eq!(sent_threads[0].subject, "Send pipeline");
        assert!(!sent_threads[0].unread);

        std::fs::remove_dir_all(data_dir).expect("remove test data");
    }

    #[tokio::test]
    async fn send_draft_requeues_failures_until_retry_limit() {
        let data_dir = test_data_dir("send-retry");
        let storage = Storage::open(&data_dir).expect("open storage");
        storage.initialize().expect("initialize storage");

        let account = AccountSummary {
            id: AccountId("account:retry".to_string()),
            email: "retry@example.test".to_string(),
            provider: ProviderKind::GenericImap,
        };
        let draft = DraftMessage {
            id: DraftId("draft:retry".to_string()),
            account_id: account.id.clone(),
            to: vec!["receiver@example.test".to_string()],
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: "Retry pipeline".to_string(),
            body: "This send should be retried.".to_string(),
            attachments: Vec::new(),
            files: Vec::new(),
        };

        storage.upsert_account(&account).expect("upsert account");
        storage.save_draft(&draft).expect("save draft");

        let scheduler = SyncScheduler::with_remote(storage.clone(), FailingRemote);

        for attempt in 1..=scheduler.retry_policy().max_retries {
            let result = scheduler.send_draft(draft.id.clone()).await;
            assert!(result.is_err());

            let status = storage
                .draft_status(&draft.id)
                .expect("draft status")
                .expect("draft status exists");
            let retry_count = storage
                .draft_retry_count(&draft.id)
                .expect("draft retry count")
                .expect("draft retry count exists");

            if attempt < scheduler.retry_policy().max_retries {
                assert_eq!(status, "pending");
                assert_eq!(retry_count, attempt);
            } else {
                assert_eq!(status, "failed");
                assert_eq!(retry_count, scheduler.retry_policy().max_retries);
            }
        }

        std::fs::remove_dir_all(data_dir).expect("remove test data");
    }

    #[tokio::test]
    async fn sync_now_reconciles_expunged_uids_and_remote_read_flags() {
        let data_dir = test_data_dir("expunge-and-flags");
        let storage = Storage::open(&data_dir).expect("open storage");
        storage.initialize().expect("initialize storage");

        let account = AccountSummary {
            id: AccountId("acc:imap".to_string()),
            email: "imap@example.test".to_string(),
            provider: ProviderKind::GenericImap,
        };
        let mailbox = MailboxSummary {
            id: MailboxId("acc:imap:inbox".to_string()),
            account_id: account.id.clone(),
            name: "Inbox".to_string(),
            role: MailboxRole::Inbox,
            unread_count: 2,
        };
        storage.upsert_account(&account).expect("upsert account");
        storage.upsert_mailbox(&mailbox).expect("upsert mailbox");
        storage
            .update_mailbox_sync_cursor(
                &mailbox.id,
                &SyncCursor {
                    uid_validity: 7,
                    last_uid: 20,
                    highest_modseq: Some(100),
                    sync_state: None,
                },
            )
            .expect("seed cursor");

        let kept_id = MessageId("imap:acc:imap:7:10".to_string());
        let expunged_id = MessageId("imap:acc:imap:7:15".to_string());

        for (msg_id, thread_id, subject) in [
            (&kept_id, "thread:kept", "Kept message"),
            (&expunged_id, "thread:expunged", "Expunged message"),
        ] {
            let thread = ThreadSummary {
                id: ThreadId(thread_id.to_string()),
                account_id: account.id.clone(),
                subject: subject.to_string(),
                sender: "sender@example.test".to_string(),
                snippet: "Body".to_string(),
                unread: true,
                last_message_ts: 100,
                has_attachment: false,
                is_starred: false,
                to: vec!["imap@example.test".to_string()],
            };
            let body = MessageBody {
                id: msg_id.clone(),
                thread_id: thread.id.clone(),
                subject: subject.to_string(),
                from: "sender@example.test".to_string(),
                to: vec!["imap@example.test".to_string()],
                content_type: "text/plain".to_string(),
                body: "Body".to_string(),
                attachments: Vec::new(),
            };
            storage.upsert_thread(&thread).expect("upsert thread");
            storage
                .upsert_message(&mailbox.id, &thread, &body)
                .expect("upsert message");
        }

        let remote = NoopRemote::with_delta(RemoteDelta {
            cursor: SyncCursor {
                uid_validity: 7,
                last_uid: 20,
                highest_modseq: Some(105),
                sync_state: None,
            },
            messages: Vec::new(),
            deleted_messages: Vec::new(),
            moved_messages: Vec::new(),
            flag_updates: vec![courier_adapter::RemoteFlagUpdate {
                message_id: kept_id.clone(),
                read: true,
            }],
            present_uids: Some((7, vec![10])),
        });

        let scheduler = SyncScheduler::with_remote(storage.clone(), remote);
        let report = scheduler
            .sync_now(account.id.clone())
            .await
            .expect("sync expunge and flags");

        assert_eq!(report.remote_deleted, 1);
        let threads = storage
            .list_threads_for_mailbox(Some(&mailbox.id))
            .expect("list inbox threads");
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].id.0, "thread:kept");
        assert!(!threads[0].unread);

        std::fs::remove_dir_all(data_dir).expect("remove test data");
    }

    #[derive(Debug, Clone)]
    struct FailingRemote;

    impl MailRemote for FailingRemote {
        fn list_mailboxes(
            &self,
        ) -> impl std::future::Future<
            Output = courier_adapter::Result<Vec<courier_adapter::RemoteMailbox>>,
        > + Send {
            async { Ok(Vec::new()) }
        }

        fn fetch_delta(
            &self,
            _mailbox: MailboxId,
            cursor: SyncCursor,
        ) -> impl std::future::Future<Output = courier_adapter::Result<RemoteDelta>> + Send
        {
            async move { Ok(RemoteDelta::empty(cursor)) }
        }

        fn apply_ops(
            &self,
            _ops: Vec<RemoteOp>,
        ) -> impl std::future::Future<Output = courier_adapter::Result<()>> + Send {
            async { Ok(()) }
        }

        fn send_message(
            &self,
            _message: OutgoingMessage,
        ) -> impl std::future::Future<Output = courier_adapter::Result<SendResult>> + Send {
            async { Err(courier_adapter::Error::NotImplemented("smtp send_message")) }
        }

        fn fetch_attachment(
            &self,
            _request: AttachmentFetchRequest,
        ) -> impl std::future::Future<Output = courier_adapter::Result<AttachmentFetchResult>> + Send
        {
            async { Err(courier_adapter::Error::NotImplemented("attachment fetch")) }
        }
    }

    fn test_data_dir(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();

        std::env::current_dir()
            .expect("current dir")
            .join("target")
            .join("courier-sync-tests")
            .join(format!("{name}-{nonce}"))
    }

    #[test]
    fn outgoing_rfc822_includes_date_message_id_crlf_and_rfc2047_subject() {
        let draft = DraftMessage {
            id: DraftId("draft:123".to_string()),
            account_id: AccountId("acc:1".to_string()),
            to: vec!["bob@example.com".to_string()],
            cc: vec!["carol@example.com".to_string()],
            bcc: vec!["secret@example.com".to_string()],
            subject: "测试邮件：你好世界".to_string(),
            body: "第一行\n第二行\r\n第三行".to_string(),
            attachments: Vec::new(),
            files: Vec::new(),
        };

        let outgoing = outgoing_message_from_draft(&draft, "alice@example.com".to_string())
            .expect("build outgoing");
        let raw = String::from_utf8(outgoing.rfc822).expect("utf-8 rfc822");

        assert!(raw.contains("Date: "));
        assert!(raw.contains("+0000\r\n"));
        assert!(raw.contains("Message-ID: <courier."));
        assert!(raw.contains("@example.com>\r\n"));
        assert!(raw.contains("Subject: =?UTF-8?B?"));
        assert!(raw.contains("Cc: carol@example.com\r\n"));
        assert!(!raw.contains("secret@example.com"));
        assert_eq!(
            outgoing.recipients,
            vec!["bob@example.com", "carol@example.com", "secret@example.com"]
        );
        assert!(raw.ends_with("\r\n\r\n第一行\r\n第二行\r\n第三行"));
    }

    #[test]
    fn ascii_subject_stays_plain_and_rfc2822_date_formats_known_epoch() {
        assert_eq!(encode_rfc2047_if_needed("Hello Courier"), "Hello Courier");
        assert_eq!(format_rfc2822_utc(0), "Thu, 01 Jan 1970 00:00:00 +0000");
    }

    #[test]
    fn outgoing_rfc822_builds_multipart_mixed_with_attachments() {
        let dir = test_data_dir("outgoing-attachment");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let file_path = dir.join("报告 2026.txt");
        let content = b"Hello attachment content 1234567890!".repeat(4);
        std::fs::write(&file_path, &content).expect("write attachment");

        let draft = DraftMessage {
            id: DraftId("draft:att".to_string()),
            account_id: AccountId("acc:1".to_string()),
            to: vec!["bob@example.com".to_string()],
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: "With attachment".to_string(),
            body: "See attached file.".to_string(),
            attachments: Vec::new(),
            files: vec![courier_proto::DraftAttachment {
                path: file_path.to_string_lossy().to_string(),
                filename: "报告 2026.txt".to_string(),
                mime_type: "text/plain".to_string(),
                size: content.len() as u64,
            }],
        };

        let outgoing = outgoing_message_from_draft(&draft, "alice@example.com".to_string())
            .expect("build multipart");
        let raw = String::from_utf8(outgoing.rfc822).expect("utf-8 multipart");

        assert!(raw.contains("Content-Type: multipart/mixed; boundary=\"----=_CourierPart_"));
        assert!(raw.contains("Content-Type: text/plain; charset=utf-8\r\n"));
        assert!(raw.contains("See attached file.\r\n"));
        assert!(raw.contains("Content-Disposition: attachment;"));
        assert!(raw.contains("filename*=UTF-8''%E6%8A%A5%E5%91%8A%202026.txt"));
        assert!(raw.contains("Content-Transfer-Encoding: base64\r\n\r\n"));
        assert!(raw.contains(&base64_encode_wrapped(&content)));

        std::fs::remove_dir_all(dir).expect("cleanup temp dir");
    }
}
