use std::time::Duration;

use async_imap::extensions::idle::IdleResponse;
use async_imap::imap_proto::types::{BodyStructure, ContentEncoding, SectionPath};
use async_imap::types::NameAttribute;
use courier_domain::SyncCursor;
use courier_mime::{BodyKind, ParsedHeaders, decode_transfer_encoding, parse_rfc822};
use courier_proto::{AccountConfig, MailboxId, MailboxRole, MessageId, ThreadId};
use courier_provider::TransportSecurity;
use futures_util::TryStreamExt;

use crate::tls::connect_rustls_stream;
use crate::{
    AttachmentFetchRequest, AttachmentFetchResult, CredentialSecretResolver, Error, ImapAuthSecret,
    ProtocolConnectionPlan, RemoteAttachment, RemoteDelta, RemoteFlagUpdate, RemoteMailbox,
    RemoteMessage, RemoteOp, Result, attachment_matches_request, imap_message_ref_from_message_id,
    imap_uid_from_message_id, remote_mailbox_id, remote_mailbox_name, remote_mailbox_role,
    resolve_imap_auth_secret, sanitize_remote_id, snippet_from_body, unix_timestamp,
};

pub(crate) const INITIAL_IMAP_SYNC_WINDOW: usize = 100;
pub(crate) const IMAP_FETCH_BATCH_SIZE: usize = 50;
const IMAP_FLAG_SYNC_WINDOW: usize = 500;
const IMAP_FLAG_BATCH_SIZE: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImapIdleOutcome {
    Changed,
    Timeout,
    Unsupported,
}

struct Xoauth2Authenticator {
    user: String,
    access_token: String,
}

impl async_imap::Authenticator for &Xoauth2Authenticator {
    type Response = String;

    fn process(&mut self, _challenge: &[u8]) -> Self::Response {
        format!(
            "user={}\x01auth=Bearer {}\x01\x01",
            self.user, self.access_token
        )
    }
}

pub(crate) type TlsImapSession =
    async_imap::Session<tokio_rustls::client::TlsStream<tokio::net::TcpStream>>;

pub(crate) async fn open_tls_imap_session(
    account: &AccountConfig,
    plan: &ProtocolConnectionPlan,
    secret_resolver: Option<&CredentialSecretResolver>,
) -> Result<TlsImapSession> {
    let endpoint = plan
        .imap_endpoint
        .as_ref()
        .ok_or(Error::MissingEndpoint("imap"))?;
    let auth_secret = resolve_imap_auth_secret(account, plan, secret_resolver)?;

    let client = match endpoint.security {
        TransportSecurity::Tls => {
            let tcp = tokio::net::TcpStream::connect((endpoint.host.as_str(), endpoint.port))
                .await
                .map_err(|error| Error::Imap(error.to_string()))?;
            let tls = connect_rustls_stream(endpoint.host.as_str(), tcp)
                .await
                .map_err(Error::Imap)?;
            let mut client = async_imap::Client::new(tls);
            client
                .read_response()
                .await
                .map_err(|error| Error::Imap(error.to_string()))?
                .ok_or_else(|| Error::Imap("imap server closed before greeting".to_string()))?;
            client
        }
        TransportSecurity::StartTls => {
            let tcp = tokio::net::TcpStream::connect((endpoint.host.as_str(), endpoint.port))
                .await
                .map_err(|error| Error::Imap(error.to_string()))?;
            let mut plain_client = async_imap::Client::new(tcp);
            plain_client
                .read_response()
                .await
                .map_err(|error| Error::Imap(error.to_string()))?
                .ok_or_else(|| Error::Imap("imap server closed before greeting".to_string()))?;
            plain_client
                .run_command_and_check_ok("STARTTLS", None)
                .await
                .map_err(|error| Error::Imap(error.to_string()))?;
            let tcp = plain_client.into_inner();
            let tls = connect_rustls_stream(endpoint.host.as_str(), tcp)
                .await
                .map_err(Error::Imap)?;
            async_imap::Client::new(tls)
        }
        TransportSecurity::Plain => {
            return Err(Error::NotImplemented(
                "imap plain transport without STARTTLS",
            ));
        }
    };

    let mut session = match auth_secret {
        ImapAuthSecret::Password(password) => client
            .login(&account.email, password)
            .await
            .map_err(|(error, _)| Error::Imap(error.to_string()))?,
        ImapAuthSecret::OAuthAccessToken(access_token) => {
            let auth = Xoauth2Authenticator {
                user: account.email.clone(),
                access_token,
            };
            client
                .authenticate("XOAUTH2", &auth)
                .await
                .map_err(|(error, _)| Error::Imap(error.to_string()))?
        }
    };

    // RFC 2971 IMAP ID: required by providers such as NetEase 163/126 before SELECT INBOX;
    // safely ignored when a server does not implement the ID extension.
    if let Err(error) = session
        .id([
            ("name", Some("Courier")),
            ("version", Some(env!("CARGO_PKG_VERSION"))),
            ("vendor", Some("Hephaestus")),
        ])
        .await
    {
        tracing::debug!(
            host = %endpoint.host,
            error = %error,
            "imap server did not accept RFC 2971 ID command; continuing"
        );
    }

    Ok(session)
}

pub(crate) async fn list_imap_mailboxes(
    account: AccountConfig,
    plan: ProtocolConnectionPlan,
    secret_resolver: Option<CredentialSecretResolver>,
) -> Result<Vec<RemoteMailbox>> {
    let mut session = open_tls_imap_session(&account, &plan, secret_resolver.as_ref()).await?;
    let names = session
        .list(None, Some("*"))
        .await
        .map_err(|error| Error::Imap(error.to_string()))?
        .try_collect::<Vec<_>>()
        .await
        .map_err(|error| Error::Imap(error.to_string()))?;
    let _ = session.logout().await;

    Ok(names
        .into_iter()
        .filter(|name| {
            !name
                .attributes()
                .iter()
                .any(|attribute| matches!(attribute, NameAttribute::NoSelect))
        })
        .map(|name| {
            let remote_name = name.name().to_string();
            let role = remote_mailbox_role(&remote_name, name.attributes());
            RemoteMailbox {
                id: remote_mailbox_id(&account.id.0, &remote_name),
                name: remote_name,
                role,
            }
        })
        .collect())
}

pub(crate) async fn fetch_imap_delta(
    account: AccountConfig,
    plan: ProtocolConnectionPlan,
    secret_resolver: Option<CredentialSecretResolver>,
    mailbox: MailboxId,
    cursor: SyncCursor,
) -> Result<RemoteDelta> {
    let mut session = open_tls_imap_session(&account, &plan, secret_resolver.as_ref()).await?;
    let remote_mailbox = remote_mailbox_name(&account, &mailbox.0);
    let selected = session
        .select(&remote_mailbox)
        .await
        .map_err(|error| Error::Imap(error.to_string()))?;
    let uid_validity = selected.uid_validity.unwrap_or_default();
    let uid_next = selected
        .uid_next
        .unwrap_or(cursor.last_uid.saturating_add(1));
    let mut highest_modseq = selected.highest_modseq.or(cursor.highest_modseq);

    let mut all_uids = session
        .uid_search("ALL")
        .await
        .map_err(|error| Error::Imap(error.to_string()))?
        .into_iter()
        .collect::<Vec<_>>();
    all_uids.sort_unstable();
    all_uids.dedup();

    let is_incremental = cursor.uid_validity == uid_validity && cursor.last_uid > 0;
    let uids_to_fetch =
        select_uids_to_fetch(&all_uids, &cursor, uid_validity, INITIAL_IMAP_SYNC_WINDOW);

    let mut present_uids = None;
    let mut flag_updates = Vec::new();
    if is_incremental {
        let existing_uids: Vec<u32> = all_uids
            .iter()
            .copied()
            .filter(|uid| *uid <= cursor.last_uid)
            .collect();
        let flag_sync_slice = if existing_uids.len() > IMAP_FLAG_SYNC_WINDOW {
            &existing_uids[existing_uids.len() - IMAP_FLAG_SYNC_WINDOW..]
        } else {
            &existing_uids[..]
        };

        for chunk in flag_sync_slice.chunks(IMAP_FLAG_BATCH_SIZE) {
            let uid_set = format_uid_sequence_set(chunk);
            if uid_set.is_empty() {
                continue;
            }
            let fetches = session
                .uid_fetch(uid_set, "(UID FLAGS)")
                .await
                .map_err(|error| Error::Imap(error.to_string()))?
                .try_collect::<Vec<_>>()
                .await
                .map_err(|error| Error::Imap(error.to_string()))?;

            for fetch in fetches {
                let Some(uid) = fetch.uid else {
                    continue;
                };
                highest_modseq = match (highest_modseq, fetch.modseq) {
                    (Some(current), Some(next)) => Some(current.max(next)),
                    (None, Some(next)) => Some(next),
                    (current, None) => current,
                };
                let read = fetch
                    .flags()
                    .any(|flag| matches!(flag, async_imap::types::Flag::Seen));
                flag_updates.push(RemoteFlagUpdate {
                    message_id: MessageId(format!(
                        "imap:{}:{}:{}",
                        account.id.0, uid_validity, uid
                    )),
                    read,
                });
            }
        }

        present_uids = Some((uid_validity, existing_uids));
    }

    let mut messages = Vec::new();
    let mut last_uid = if is_incremental { cursor.last_uid } else { 0 };

    for chunk in uids_to_fetch.chunks(IMAP_FETCH_BATCH_SIZE) {
        let uid_set = format_uid_sequence_set(chunk);
        if uid_set.is_empty() {
            continue;
        }
        let fetches = session
            .uid_fetch(uid_set, "(UID FLAGS INTERNALDATE BODY.PEEK[])")
            .await
            .map_err(|error| Error::Imap(error.to_string()))?
            .try_collect::<Vec<_>>()
            .await
            .map_err(|error| Error::Imap(error.to_string()))?;

        for fetch in fetches {
            let uid = fetch.uid.ok_or_else(|| {
                Error::InvalidRemoteMessage("fetch result missing UID".to_string())
            })?;
            last_uid = last_uid.max(uid);
            highest_modseq = match (highest_modseq, fetch.modseq) {
                (Some(current), Some(next)) => Some(current.max(next)),
                (None, Some(next)) => Some(next),
                (current, None) => current,
            };

            let raw = fetch.body().ok_or_else(|| {
                Error::InvalidRemoteMessage("fetch result missing RFC822 body".to_string())
            })?;
            let raw_message = raw.to_vec();
            let parsed = parse_rfc822(raw)
                .map_err(|error| Error::InvalidRemoteMessage(error.to_string()))?;
            let message_id = MessageId(format!("imap:{}:{}:{}", account.id.0, uid_validity, uid));
            let thread_id =
                derive_imap_thread_id(&account.id.0, &parsed.headers, message_id.0.as_str());
            let body = parsed.body.content;
            let snippet = snippet_from_body(&body);
            let content_type = match parsed.body.kind {
                BodyKind::Html => "text/html",
                BodyKind::PlainText => "text/plain",
            }
            .to_string();
            let read = fetch
                .flags()
                .any(|flag| matches!(flag, async_imap::types::Flag::Seen));
            let timestamp = extract_message_timestamp(
                fetch.internal_date().map(|dt| dt.timestamp()),
                parsed.headers.timestamp,
            );

            let attachments = parsed
                .attachments
                .into_iter()
                .map(|att| RemoteAttachment {
                    id: att.id,
                    filename: att.filename,
                    mime_type: att.mime_type,
                    size: att.size,
                    content_id: att.content_id,
                    inline: att.inline,
                })
                .collect();

            messages.push(RemoteMessage {
                id: message_id,
                thread_id,
                subject: parsed.headers.subject,
                from: parsed.headers.from,
                to: parsed.headers.to,
                snippet,
                body,
                content_type,
                timestamp,
                read,
                raw: Some(raw_message),
                attachments,
            });
        }
    }

    let _ = session.logout().await;

    let highest_seen_uid = all_uids
        .last()
        .copied()
        .unwrap_or_else(|| uid_next.saturating_sub(1));

    Ok(RemoteDelta {
        cursor: SyncCursor {
            uid_validity,
            last_uid: last_uid.max(highest_seen_uid),
            highest_modseq,
            sync_state: cursor.sync_state,
        },
        messages,
        deleted_messages: Vec::new(),
        moved_messages: Vec::new(),
        flag_updates,
        present_uids,
    })
}

pub(crate) async fn apply_imap_ops(
    account: AccountConfig,
    plan: ProtocolConnectionPlan,
    secret_resolver: Option<CredentialSecretResolver>,
    ops: Vec<RemoteOp>,
) -> Result<()> {
    if ops.is_empty() {
        return Ok(());
    }

    let mut session = open_tls_imap_session(&account, &plan, secret_resolver.as_ref()).await?;
    session
        .select("INBOX")
        .await
        .map_err(|error| Error::Imap(error.to_string()))?;

    for op in ops {
        match op {
            RemoteOp::MarkRead { message_id, read } => {
                let uid = imap_uid_from_message_id(&message_id)?;
                let query = if read {
                    "+FLAGS.SILENT (\\Seen)"
                } else {
                    "-FLAGS.SILENT (\\Seen)"
                };
                session
                    .uid_store(uid.to_string(), query)
                    .await
                    .map_err(|error| Error::Imap(error.to_string()))?
                    .try_collect::<Vec<_>>()
                    .await
                    .map_err(|error| Error::Imap(error.to_string()))?;
            }
            RemoteOp::Move {
                message_id,
                mailbox_id,
            } => {
                let uid = imap_uid_from_message_id(&message_id)?;
                let target = remote_mailbox_name(&account, &mailbox_id);
                if let Err(error) = session.uid_mv(uid.to_string(), &target).await {
                    tracing::warn!(
                        uid,
                        target = %target,
                        error = %error,
                        "imap UID MOVE failed; falling back to UID COPY plus delete"
                    );
                    session
                        .uid_copy(uid.to_string(), &target)
                        .await
                        .map_err(|error| Error::Imap(error.to_string()))?;
                    mark_imap_uid_deleted(&mut session, uid).await?;
                }
            }
            RemoteOp::Delete { message_id } => {
                let uid = imap_uid_from_message_id(&message_id)?;
                mark_imap_uid_deleted(&mut session, uid).await?;
            }
        }
    }

    let _ = session.logout().await;
    Ok(())
}

pub(crate) async fn fetch_imap_attachment(
    account: AccountConfig,
    plan: ProtocolConnectionPlan,
    secret_resolver: Option<CredentialSecretResolver>,
    request: AttachmentFetchRequest,
) -> Result<AttachmentFetchResult> {
    let message_ref = imap_message_ref_from_message_id(&request.message_id.0)?;
    let mut session = open_tls_imap_session(&account, &plan, secret_resolver.as_ref()).await?;
    let mailboxes = session
        .list(None, Some("*"))
        .await
        .map_err(|error| Error::Imap(error.to_string()))?
        .try_collect::<Vec<_>>()
        .await
        .map_err(|error| Error::Imap(error.to_string()))?;

    for mailbox in mailboxes {
        let remote_name = mailbox.name().to_string();
        let selected = match session.select(&remote_name).await {
            Ok(selected) => selected,
            Err(error) => {
                tracing::debug!(
                    mailbox = %remote_name,
                    error = %error,
                    "imap attachment fetch skipped unselectable mailbox"
                );
                continue;
            }
        };
        if selected.uid_validity.unwrap_or_default() != message_ref.uid_validity {
            continue;
        }

        // First try part-level BODYSTRUCTURE fetch to avoid downloading the whole message.
        let matched_part = {
            match session
                .uid_fetch(message_ref.uid.to_string(), "(UID BODYSTRUCTURE)")
                .await
            {
                Ok(bs_stream) => {
                    bs_stream
                        .try_collect::<Vec<_>>()
                        .await
                        .ok()
                        .and_then(|bs_fetches| {
                            bs_fetches.iter().find_map(|fetch| {
                                fetch.bodystructure().and_then(|bs| {
                                    find_matching_bodystructure_part(
                                        bs,
                                        &request.filename,
                                        request.expected_size,
                                    )
                                })
                            })
                        })
                }
                Err(_) => None,
            }
        };

        if let Some(matched) = matched_part {
            let section_spec = matched.section_spec();
            let query = format!("(UID BODY.PEEK[{section_spec}])");
            let decoded_bytes = match session.uid_fetch(message_ref.uid.to_string(), query).await {
                Ok(part_stream) => {
                    part_stream
                        .try_collect::<Vec<_>>()
                        .await
                        .ok()
                        .and_then(|part_fetches| {
                            part_fetches
                                .iter()
                                .find_map(|fetch| fetch.section(&matched.section_path()))
                                .map(|raw_part| {
                                    decode_transfer_encoding(raw_part, &matched.transfer_encoding)
                                })
                        })
                }
                Err(_) => None,
            };

            if let Some(bytes) = decoded_bytes {
                let _ = session.logout().await;
                return Ok(AttachmentFetchResult {
                    attachment_id: request.attachment_id,
                    bytes,
                });
            }
        }

        // Fallback: fetch full message via BODY.PEEK[] and parse with mail-parser.
        let fetches = session
            .uid_fetch(message_ref.uid.to_string(), "(BODY.PEEK[])")
            .await
            .map_err(|error| Error::Imap(error.to_string()))?
            .try_collect::<Vec<_>>()
            .await
            .map_err(|error| Error::Imap(error.to_string()))?;

        for fetch in fetches {
            let Some(raw) = fetch.body() else {
                continue;
            };
            let parsed = parse_rfc822(raw)
                .map_err(|error| Error::InvalidRemoteMessage(error.to_string()))?;
            if let Some(attachment) = parsed.attachments.into_iter().find(|attachment| {
                attachment_matches_request(
                    &request.message_id,
                    &request.attachment_id,
                    &request.filename,
                    request.expected_size,
                    &attachment.id,
                    &attachment.filename,
                    attachment.size,
                )
            }) {
                let _ = session.logout().await;
                return Ok(AttachmentFetchResult {
                    attachment_id: request.attachment_id,
                    bytes: attachment.data,
                });
            }
        }
    }

    let _ = session.logout().await;
    Err(Error::InvalidRemoteMessage(format!(
        "attachment {} was not found in remote message {}",
        request.attachment_id.0, request.message_id.0
    )))
}

pub(crate) async fn wait_for_imap_mailbox_change(
    account: AccountConfig,
    plan: ProtocolConnectionPlan,
    secret_resolver: Option<CredentialSecretResolver>,
    mailbox_name: &str,
    timeout: Duration,
) -> Result<ImapIdleOutcome> {
    let mut session = open_tls_imap_session(&account, &plan, secret_resolver.as_ref()).await?;
    let supports_idle = session
        .capabilities()
        .await
        .map(|caps| caps.has_str("IDLE"))
        .unwrap_or(false);
    if !supports_idle {
        let _ = session.logout().await;
        return Ok(ImapIdleOutcome::Unsupported);
    }

    session
        .select(mailbox_name)
        .await
        .map_err(|error| Error::Imap(error.to_string()))?;

    let mut idle = session.idle();
    if let Err(error) = idle.init().await {
        tracing::debug!(error = %error, "imap IDLE init rejected; falling back to polling");
        return Ok(ImapIdleOutcome::Unsupported);
    }

    let (wait_future, _stop_source) = idle.wait_with_timeout(timeout);
    let outcome = match wait_future.await {
        Ok(IdleResponse::NewData(_)) => ImapIdleOutcome::Changed,
        Ok(IdleResponse::Timeout | IdleResponse::ManualInterrupt) => ImapIdleOutcome::Timeout,
        Err(error) => {
            return Err(Error::Imap(error.to_string()));
        }
    };

    if let Ok(mut session) = idle.done().await {
        let _ = session.logout().await;
    }

    Ok(outcome)
}

pub(crate) async fn append_imap_sent_message(
    account: AccountConfig,
    plan: ProtocolConnectionPlan,
    secret_resolver: Option<CredentialSecretResolver>,
    rfc822: Vec<u8>,
) -> Result<String> {
    let mut session = open_tls_imap_session(&account, &plan, secret_resolver.as_ref()).await?;
    let names = session
        .list(None, Some("*"))
        .await
        .map_err(|error| Error::Imap(error.to_string()))?
        .try_collect::<Vec<_>>()
        .await
        .map_err(|error| Error::Imap(error.to_string()))?;

    let candidates: Vec<(String, MailboxRole)> = names
        .into_iter()
        .filter(|name| {
            !name
                .attributes()
                .iter()
                .any(|attribute| matches!(attribute, NameAttribute::NoSelect))
        })
        .map(|name| {
            let remote_name = name.name().to_string();
            let role = remote_mailbox_role(&remote_name, name.attributes());
            (remote_name, role)
        })
        .collect();
    let sent_mailbox = select_sent_mailbox_name(&candidates);

    session
        .append(&sent_mailbox, Some("(\\Seen)"), None, &rfc822)
        .await
        .map_err(|error| Error::Imap(error.to_string()))?;
    let _ = session.logout().await;

    Ok(sent_mailbox)
}

pub(crate) fn select_sent_mailbox_name(mailboxes: &[(String, MailboxRole)]) -> String {
    mailboxes
        .iter()
        .find(|(_, role)| matches!(role, MailboxRole::Sent))
        .map(|(name, _)| name.clone())
        .unwrap_or_else(|| "Sent".to_string())
}

async fn mark_imap_uid_deleted(session: &mut TlsImapSession, uid: u32) -> Result<()> {
    session
        .uid_store(uid.to_string(), "+FLAGS.SILENT (\\Deleted)")
        .await
        .map_err(|error| Error::Imap(error.to_string()))?
        .try_collect::<Vec<_>>()
        .await
        .map_err(|error| Error::Imap(error.to_string()))?;

    let uid_expunge = async {
        session
            .uid_expunge(uid.to_string())
            .await?
            .try_collect::<Vec<_>>()
            .await?;
        Ok::<(), async_imap::error::Error>(())
    }
    .await;

    if let Err(error) = uid_expunge {
        tracing::warn!(
            uid,
            error = %error,
            "imap UID EXPUNGE failed; falling back to EXPUNGE for selected mailbox"
        );
        session
            .expunge()
            .await
            .map_err(|error| Error::Imap(error.to_string()))?
            .try_collect::<Vec<_>>()
            .await
            .map_err(|error| Error::Imap(error.to_string()))?;
    }

    Ok(())
}

pub(crate) fn select_uids_to_fetch(
    all_uids: &[u32],
    cursor: &SyncCursor,
    uid_validity: u32,
    initial_window: usize,
) -> Vec<u32> {
    let mut sorted = all_uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();

    if cursor.uid_validity == uid_validity && cursor.last_uid > 0 {
        return sorted
            .into_iter()
            .filter(|uid| *uid > cursor.last_uid)
            .collect();
    }

    if sorted.len() > initial_window {
        sorted.split_off(sorted.len() - initial_window)
    } else {
        sorted
    }
}

pub(crate) fn format_uid_sequence_set(uids: &[u32]) -> String {
    if uids.is_empty() {
        return String::new();
    }

    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();

    let mut ranges = Vec::new();
    let mut range_start = sorted[0];
    let mut range_end = sorted[0];

    for uid in sorted.into_iter().skip(1) {
        if uid == range_end.saturating_add(1) {
            range_end = uid;
        } else {
            ranges.push(format_uid_range(range_start, range_end));
            range_start = uid;
            range_end = uid;
        }
    }
    ranges.push(format_uid_range(range_start, range_end));
    ranges.join(",")
}

fn format_uid_range(start: u32, end: u32) -> String {
    if start == end {
        start.to_string()
    } else {
        format!("{start}:{end}")
    }
}

pub(crate) fn extract_message_timestamp(
    internal_date_ts: Option<i64>,
    header_date_ts: Option<i64>,
) -> i64 {
    internal_date_ts
        .filter(|ts| *ts > 0)
        .or_else(|| header_date_ts.filter(|ts| *ts > 0))
        .unwrap_or_else(unix_timestamp)
}

pub(crate) fn derive_imap_thread_id(
    account_id: &str,
    headers: &ParsedHeaders,
    fallback_message_id: &str,
) -> ThreadId {
    let root_id = headers
        .references
        .first()
        .map(String::as_str)
        .or(headers.in_reply_to.as_deref())
        .or(headers.message_id.as_deref())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(fallback_message_id);

    ThreadId(format!(
        "thread:imap:{account_id}:{}",
        sanitize_remote_id(root_id)
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MatchedBodyPart {
    pub(crate) path: Vec<u32>,
    pub(crate) transfer_encoding: String,
    pub(crate) filename: Option<String>,
    pub(crate) octets: u32,
}

impl MatchedBodyPart {
    pub(crate) fn section_spec(&self) -> String {
        self.path
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(".")
    }

    pub(crate) fn section_path(&self) -> SectionPath {
        SectionPath::Part(self.path.clone(), None)
    }
}

pub(crate) fn find_matching_bodystructure_part(
    structure: &BodyStructure<'_>,
    requested_filename: &str,
    expected_size: u64,
) -> Option<MatchedBodyPart> {
    let mut parts = Vec::new();
    collect_bodystructure_parts(structure, &mut Vec::new(), &mut parts);

    let filename_matches: Vec<MatchedBodyPart> = parts
        .iter()
        .filter(|part| {
            part.filename
                .as_deref()
                .is_some_and(|name| name.eq_ignore_ascii_case(requested_filename))
        })
        .cloned()
        .collect();

    if filename_matches.len() == 1 {
        return filename_matches.into_iter().next();
    }

    if filename_matches.len() > 1 && expected_size > 0 {
        return filename_matches.into_iter().min_by_key(|part| {
            let estimated = decoded_octet_estimate(part.octets, &part.transfer_encoding);
            estimated.abs_diff(expected_size)
        });
    }

    None
}

fn collect_bodystructure_parts(
    structure: &BodyStructure<'_>,
    prefix: &mut Vec<u32>,
    out: &mut Vec<MatchedBodyPart>,
) {
    match structure {
        BodyStructure::Multipart { bodies, .. } => {
            for (index, child) in bodies.iter().enumerate() {
                prefix.push((index + 1) as u32);
                collect_bodystructure_parts(child, prefix, out);
                prefix.pop();
            }
        }
        BodyStructure::Basic { common, other, .. }
        | BodyStructure::Text { common, other, .. }
        | BodyStructure::Message { common, other, .. } => {
            let path = if prefix.is_empty() {
                vec![1]
            } else {
                prefix.clone()
            };
            let filename = bodystructure_param(
                common
                    .disposition
                    .as_ref()
                    .and_then(|disposition| disposition.params.as_deref()),
                "filename",
            )
            .or_else(|| bodystructure_param(common.ty.params.as_deref(), "name"));

            out.push(MatchedBodyPart {
                path,
                transfer_encoding: content_encoding_label(&other.transfer_encoding).to_string(),
                filename,
                octets: other.octets,
            });
        }
    }
}

fn bodystructure_param(
    params: Option<&[(std::borrow::Cow<'_, str>, std::borrow::Cow<'_, str>)]>,
    needle: &str,
) -> Option<String> {
    let params = params?;
    params
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(needle))
        .map(|(_, value)| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn content_encoding_label(encoding: &ContentEncoding<'_>) -> String {
    match encoding {
        ContentEncoding::SevenBit => "7bit".to_string(),
        ContentEncoding::EightBit => "8bit".to_string(),
        ContentEncoding::Binary => "binary".to_string(),
        ContentEncoding::Base64 => "base64".to_string(),
        ContentEncoding::QuotedPrintable => "quoted-printable".to_string(),
        ContentEncoding::Other(other) => other.to_string(),
    }
}

fn decoded_octet_estimate(octets: u32, transfer_encoding: &str) -> u64 {
    if transfer_encoding.eq_ignore_ascii_case("base64") {
        (u64::from(octets) * 3) / 4
    } else {
        u64::from(octets)
    }
}
