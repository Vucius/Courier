use std::collections::{BTreeMap, HashSet};

use courier_domain::SyncCursor;
use courier_proto::{
    AccountConfig, AttachmentId, AuthType, CredentialKind, MailboxId, MailboxRole, MessageId,
    ThreadId,
};
use courier_provider::{ProviderEndpoint, TransportSecurity};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::tls::connect_rustls_stream;
use crate::{
    AccountConnectionCheck, AttachmentFetchRequest, AttachmentFetchResult,
    CredentialSecretResolver, EndpointConnectionCheck, Error, OutgoingMessage,
    ProtocolConnectionPlan, RemoteAttachment, RemoteDelta, RemoteFlagUpdate, RemoteMailbox,
    RemoteMessage, RemoteOp, Result, SendResult, endpoint_not_applicable, hex_decode, hex_encode,
    remote_mailbox_id, remote_mailbox_name, snippet_from_body, unix_timestamp,
};

const INITIAL_JMAP_QUERY_LIMIT: usize = 50;
const JMAP_MAX_CHANGES: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
enum JmapAuthSecret {
    Basic { username: String, password: String },
    Bearer(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct JmapSyncState {
    pub query_state: Option<String>,
    pub email_state: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmapSession {
    api_url: String,
    download_url: String,
    upload_url: String,
    accounts: BTreeMap<String, JmapSessionAccount>,
    primary_accounts: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmapSessionAccount {
    account_capabilities: Option<BTreeMap<String, Value>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmapMailbox {
    id: String,
    name: String,
    role: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmapEmail {
    id: String,
    thread_id: Option<String>,
    keywords: Option<BTreeMap<String, Value>>,
    subject: Option<String>,
    from: Option<Vec<JmapEmailAddress>>,
    to: Option<Vec<JmapEmailAddress>>,
    received_at: Option<String>,
    preview: Option<String>,
    text_body: Option<Vec<JmapBodyPart>>,
    html_body: Option<Vec<JmapBodyPart>>,
    body_values: Option<BTreeMap<String, JmapBodyValue>>,
    attachments: Option<Vec<JmapBodyPart>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmapEmailFlags {
    id: String,
    keywords: Option<BTreeMap<String, Value>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmapEmailAddress {
    name: Option<String>,
    email: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmapBodyPart {
    part_id: Option<String>,
    blob_id: Option<String>,
    name: Option<String>,
    #[serde(rename = "type")]
    mime_type: Option<String>,
    size: Option<u64>,
    cid: Option<String>,
    disposition: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct JmapBodyValue {
    value: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmapQueryResponse {
    ids: Vec<String>,
    query_state: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmapAddedItem {
    id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmapQueryChangesResponse {
    new_query_state: Option<String>,
    #[serde(default)]
    removed: Vec<String>,
    #[serde(default)]
    added: Vec<JmapAddedItem>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmapChangesResponse {
    new_state: Option<String>,
    #[serde(default)]
    updated: Vec<String>,
    #[serde(default)]
    destroyed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct JmapIncrementalPlan {
    new_query_state: Option<String>,
    new_email_state: Option<String>,
    fetch_new_ids: Vec<String>,
    fetch_flag_ids: Vec<String>,
    deleted_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum JmapIncrementalOutcome {
    Changes(JmapIncrementalPlan),
    NeedsFullResync,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HttpTarget {
    https: bool,
    host: String,
    port: u16,
    path: String,
}

pub(crate) async fn test_jmap_account_connection(
    account: AccountConfig,
    plan: ProtocolConnectionPlan,
    secret_resolver: Option<CredentialSecretResolver>,
) -> AccountConnectionCheck {
    let host = plan
        .jmap_endpoint
        .as_ref()
        .map(|endpoint| endpoint.host.clone())
        .unwrap_or_default();
    let port = plan
        .jmap_endpoint
        .as_ref()
        .map(|endpoint| endpoint.port)
        .unwrap_or(443);

    let check = async {
        let auth = resolve_jmap_auth_secret(&account, &plan, secret_resolver.as_ref())?;
        let session = fetch_jmap_session(&plan, &auth).await?;
        let _account_id = jmap_mail_account_id(&session)?;
        Ok::<(), Error>(())
    }
    .await;

    let jmap_status = match check {
        Ok(()) => EndpointConnectionCheck {
            host: host.clone(),
            port,
            ok: true,
            message: "JMAP session verified".to_string(),
        },
        Err(error) => EndpointConnectionCheck {
            host: host.clone(),
            port,
            ok: false,
            message: error.to_string(),
        },
    };

    let smtp_status = if jmap_status.ok {
        EndpointConnectionCheck {
            host,
            port,
            ok: true,
            message: "JMAP submission uses verified session".to_string(),
        }
    } else {
        endpoint_not_applicable("SMTP", plan.smtp_endpoint.as_ref())
    };

    AccountConnectionCheck {
        imap: jmap_status,
        smtp: smtp_status,
    }
}

pub(crate) async fn list_jmap_mailboxes(
    account: AccountConfig,
    plan: ProtocolConnectionPlan,
    secret_resolver: Option<CredentialSecretResolver>,
) -> Result<Vec<RemoteMailbox>> {
    let auth = resolve_jmap_auth_secret(&account, &plan, secret_resolver.as_ref())?;
    let session = fetch_jmap_session(&plan, &auth).await?;
    let account_id = jmap_mail_account_id(&session)?;
    let list = fetch_jmap_mailbox_list(&session.api_url, &auth, account_id).await?;

    Ok(list
        .into_iter()
        .map(|mailbox| RemoteMailbox {
            id: remote_mailbox_id(&account.id.0, &mailbox.id),
            name: mailbox.name,
            role: jmap_mailbox_role(mailbox.role.as_deref()),
        })
        .collect())
}

pub(crate) async fn fetch_jmap_delta(
    account: AccountConfig,
    plan: ProtocolConnectionPlan,
    secret_resolver: Option<CredentialSecretResolver>,
    mailbox: MailboxId,
    cursor: SyncCursor,
) -> Result<RemoteDelta> {
    let auth = resolve_jmap_auth_secret(&account, &plan, secret_resolver.as_ref())?;
    let session = fetch_jmap_session(&plan, &auth).await?;
    let account_id = jmap_mail_account_id(&session)?;
    let jmap_mailbox_id = remote_mailbox_name(&account, &mailbox.0);
    let previous_state = parse_jmap_sync_state(&cursor);

    if let Some(since_query_state) = previous_state.query_state.as_deref() {
        let mut method_calls = vec![json!([
            "Email/queryChanges",
            {
                "accountId": account_id,
                "filter": { "inMailbox": jmap_mailbox_id },
                "sort": [{ "property": "receivedAt", "isAscending": false }],
                "sinceQueryState": since_query_state,
                "maxChanges": JMAP_MAX_CHANGES
            },
            "qc0"
        ])];

        if let Some(since_email_state) = previous_state.email_state.as_deref() {
            method_calls.push(json!([
                "Email/changes",
                {
                    "accountId": account_id,
                    "sinceState": since_email_state,
                    "maxChanges": JMAP_MAX_CHANGES
                },
                "ec0"
            ]));
        }

        let response = jmap_method_call(
            &session.api_url,
            &auth,
            json!({
                "using": jmap_using(),
                "methodCalls": method_calls
            }),
        )
        .await?;

        match parse_jmap_incremental_response(&response)? {
            JmapIncrementalOutcome::NeedsFullResync => {
                tracing::info!(
                    mailbox_id = %mailbox.0,
                    "JMAP server returned cannotCalculateChanges; falling back to full Email/query"
                );
            }
            JmapIncrementalOutcome::Changes(plan) => {
                let mut messages = Vec::new();
                let mut flag_updates = Vec::new();
                let mut resolved_email_state = plan
                    .new_email_state
                    .or_else(|| previous_state.email_state.clone());

                if !plan.fetch_new_ids.is_empty() || !plan.fetch_flag_ids.is_empty() {
                    let mut get_calls = Vec::new();
                    if !plan.fetch_new_ids.is_empty() {
                        get_calls.push(jmap_email_get_call(account_id, &plan.fetch_new_ids, "g0"));
                    }
                    if !plan.fetch_flag_ids.is_empty() {
                        get_calls.push(json!([
                            "Email/get",
                            {
                                "accountId": account_id,
                                "ids": plan.fetch_flag_ids,
                                "properties": ["id", "keywords"]
                            },
                            "f0"
                        ]));
                    }

                    let fetched = jmap_method_call(
                        &session.api_url,
                        &auth,
                        json!({
                            "using": jmap_using(),
                            "methodCalls": get_calls
                        }),
                    )
                    .await?;

                    if !plan.fetch_new_ids.is_empty() {
                        let (list, state) =
                            jmap_response_list_and_state::<JmapEmail>(&fetched, "Email/get", "g0")?;
                        if resolved_email_state.is_none() {
                            resolved_email_state = state;
                        }
                        messages = list
                            .into_iter()
                            .map(|email| remote_message_from_jmap(&account, email))
                            .collect();
                    }

                    if !plan.fetch_flag_ids.is_empty() {
                        let (list, state) = jmap_response_list_and_state::<JmapEmailFlags>(
                            &fetched,
                            "Email/get",
                            "f0",
                        )?;
                        if resolved_email_state.is_none() {
                            resolved_email_state = state;
                        }
                        flag_updates = list
                            .into_iter()
                            .map(|email| RemoteFlagUpdate {
                                message_id: jmap_message_id(&account.id.0, &email.id),
                                read: email
                                    .keywords
                                    .as_ref()
                                    .is_some_and(|keywords| keywords.contains_key("$seen")),
                            })
                            .collect();
                    }
                }

                let next_state = JmapSyncState {
                    query_state: plan.new_query_state.or(previous_state.query_state),
                    email_state: resolved_email_state,
                };
                let next_cursor = SyncCursor {
                    sync_state: encode_jmap_sync_state(&next_state),
                    ..cursor
                };
                let deleted_messages = plan
                    .deleted_ids
                    .into_iter()
                    .map(|id| jmap_message_id(&account.id.0, &id))
                    .collect();

                return Ok(RemoteDelta {
                    cursor: next_cursor,
                    messages,
                    deleted_messages,
                    moved_messages: Vec::new(),
                    flag_updates,
                    present_uids: None,
                });
            }
        }
    }

    fetch_jmap_full_delta(
        &account,
        &session,
        &auth,
        account_id,
        &jmap_mailbox_id,
        cursor,
    )
    .await
}

async fn fetch_jmap_full_delta(
    account: &AccountConfig,
    session: &JmapSession,
    auth: &JmapAuthSecret,
    account_id: &str,
    jmap_mailbox_id: &str,
    cursor: SyncCursor,
) -> Result<RemoteDelta> {
    let query_response = jmap_method_call(
        &session.api_url,
        auth,
        json!({
            "using": jmap_using(),
            "methodCalls": [[
                "Email/query",
                {
                    "accountId": account_id,
                    "filter": { "inMailbox": jmap_mailbox_id },
                    "sort": [{ "property": "receivedAt", "isAscending": false }],
                    "limit": INITIAL_JMAP_QUERY_LIMIT
                },
                "q0"
            ]]
        }),
    )
    .await?;
    let query = parse_jmap_query_response(&query_response)?;

    if query.ids.is_empty() {
        let next_state = JmapSyncState {
            query_state: query.query_state,
            email_state: parse_jmap_sync_state(&cursor).email_state,
        };
        return Ok(RemoteDelta::empty(SyncCursor {
            sync_state: encode_jmap_sync_state(&next_state),
            ..cursor
        }));
    }

    let emails = jmap_method_call(
        &session.api_url,
        auth,
        json!({
            "using": jmap_using(),
            "methodCalls": [jmap_email_get_call(account_id, &query.ids, "g0")]
        }),
    )
    .await?;
    let (list, email_state) =
        jmap_response_list_and_state::<JmapEmail>(&emails, "Email/get", "g0")?;
    let messages = list
        .into_iter()
        .map(|email| remote_message_from_jmap(account, email))
        .collect();

    let next_state = JmapSyncState {
        query_state: query.query_state,
        email_state,
    };

    Ok(RemoteDelta {
        cursor: SyncCursor {
            sync_state: encode_jmap_sync_state(&next_state),
            ..cursor
        },
        messages,
        deleted_messages: Vec::new(),
        moved_messages: Vec::new(),
        flag_updates: Vec::new(),
        present_uids: None,
    })
}

pub(crate) async fn apply_jmap_ops(
    account: AccountConfig,
    plan: ProtocolConnectionPlan,
    secret_resolver: Option<CredentialSecretResolver>,
    ops: Vec<RemoteOp>,
) -> Result<()> {
    if ops.is_empty() {
        return Ok(());
    }

    let auth = resolve_jmap_auth_secret(&account, &plan, secret_resolver.as_ref())?;
    let session = fetch_jmap_session(&plan, &auth).await?;
    let account_id = jmap_mail_account_id(&session)?;
    let email_set = build_jmap_email_set_args(&account, account_id, &ops)?;

    let response = jmap_method_call(
        &session.api_url,
        &auth,
        json!({
            "using": jmap_using(),
            "methodCalls": [[
                "Email/set",
                email_set,
                "s0"
            ]]
        }),
    )
    .await?;

    validate_jmap_set_response(&response, "Email/set", "s0")
}

pub(crate) async fn send_jmap_message(
    account: AccountConfig,
    plan: ProtocolConnectionPlan,
    secret_resolver: Option<CredentialSecretResolver>,
    message: OutgoingMessage,
) -> Result<SendResult> {
    let auth = resolve_jmap_auth_secret(&account, &plan, secret_resolver.as_ref())?;
    let session = fetch_jmap_session(&plan, &auth).await?;
    let account_id = jmap_mail_account_id(&session)?;

    let mailboxes = fetch_jmap_mailbox_list(&session.api_url, &auth, account_id).await?;
    let (import_mailbox_id, sent_mailbox_id) = select_jmap_send_mailboxes(&mailboxes)?;

    let blob_id = jmap_upload(
        &session,
        &auth,
        account_id,
        message.rfc822,
        "message/rfc822",
    )
    .await?;

    let rcpt_to = message
        .recipients
        .into_iter()
        .map(|email| json!({ "email": email }))
        .collect::<Vec<_>>();

    let envelope = json!({
        "mailFrom": { "email": message.from },
        "rcptTo": rcpt_to
    });

    let mut submission_args = json!({
        "accountId": account_id,
        "create": {
            "s1": {
                "emailId": "#m1",
                "envelope": envelope
            }
        }
    });

    if let Some(sent_id) = sent_mailbox_id {
        let mut update_patch = Map::new();
        update_patch.insert("mailboxIds".to_string(), json!({ sent_id: true }));
        update_patch.insert("keywords/$draft".to_string(), Value::Null);
        update_patch.insert("keywords/$seen".to_string(), Value::Bool(true));
        submission_args
            .as_object_mut()
            .expect("submission_args is object")
            .insert(
                "onSuccessUpdateEmail".to_string(),
                json!({ "#s1": update_patch }),
            );
    }

    let response = jmap_method_call(
        &session.api_url,
        &auth,
        json!({
            "using": [
                "urn:ietf:params:jmap:core",
                "urn:ietf:params:jmap:mail",
                "urn:ietf:params:jmap:submission"
            ],
            "methodCalls": [
                [
                    "Email/import",
                    {
                        "accountId": account_id,
                        "emails": {
                            "m1": {
                                "blobId": blob_id,
                                "mailboxIds": { import_mailbox_id: true },
                                "keywords": { "$draft": true, "$seen": true }
                            }
                        }
                    },
                    "0"
                ],
                [
                    "EmailSubmission/set",
                    submission_args,
                    "1"
                ]
            ]
        }),
    )
    .await?;

    let email_id = parse_jmap_import_created_id(&response, "m1")?;
    validate_jmap_set_response(&response, "EmailSubmission/set", "1")?;

    Ok(SendResult {
        remote_id: email_id,
    })
}

pub(crate) async fn fetch_jmap_attachment(
    account: AccountConfig,
    plan: ProtocolConnectionPlan,
    secret_resolver: Option<CredentialSecretResolver>,
    request: AttachmentFetchRequest,
) -> Result<AttachmentFetchResult> {
    let auth = resolve_jmap_auth_secret(&account, &plan, secret_resolver.as_ref())?;
    let session = fetch_jmap_session(&plan, &auth).await?;
    let account_id = jmap_mail_account_id(&session)?;
    let blob_id = jmap_blob_id_from_attachment_id(&account.id.0, &request.attachment_id)?;
    let url = jmap_download_url(
        &session.download_url,
        account_id,
        &blob_id,
        &request.filename,
        "application/octet-stream",
    );
    let bytes = http_get_bytes(&url, &auth).await?;
    Ok(AttachmentFetchResult {
        attachment_id: request.attachment_id,
        bytes,
    })
}

async fn fetch_jmap_mailbox_list(
    api_url: &str,
    auth: &JmapAuthSecret,
    account_id: &str,
) -> Result<Vec<JmapMailbox>> {
    let response = jmap_method_call(
        api_url,
        auth,
        json!({
            "using": jmap_using(),
            "methodCalls": [[
                "Mailbox/get",
                {
                    "accountId": account_id,
                    "ids": null,
                    "properties": ["id", "name", "role"]
                },
                "m0"
            ]]
        }),
    )
    .await?;
    let (list, _) = jmap_response_list_and_state::<JmapMailbox>(&response, "Mailbox/get", "m0")?;
    Ok(list)
}

fn select_jmap_send_mailboxes(mailboxes: &[JmapMailbox]) -> Result<(String, Option<String>)> {
    let drafts = mailboxes
        .iter()
        .find(|mailbox| {
            matches!(
                jmap_mailbox_role(mailbox.role.as_deref()),
                MailboxRole::Drafts
            )
        })
        .map(|mailbox| mailbox.id.clone());
    let sent = mailboxes
        .iter()
        .find(|mailbox| {
            matches!(
                jmap_mailbox_role(mailbox.role.as_deref()),
                MailboxRole::Sent
            )
        })
        .map(|mailbox| mailbox.id.clone());
    let inbox = mailboxes
        .iter()
        .find(|mailbox| {
            matches!(
                jmap_mailbox_role(mailbox.role.as_deref()),
                MailboxRole::Inbox
            )
        })
        .map(|mailbox| mailbox.id.clone());
    let fallback = mailboxes.first().map(|mailbox| mailbox.id.clone());

    let import_mailbox = drafts
        .or_else(|| sent.clone())
        .or(inbox)
        .or(fallback)
        .ok_or_else(|| {
            Error::Jmap("JMAP account has no mailboxes available for Email/import".to_string())
        })?;

    Ok((import_mailbox, sent))
}

fn jmap_email_get_call(account_id: &str, ids: &[String], call_id: &str) -> Value {
    json!([
        "Email/get",
        {
            "accountId": account_id,
            "ids": ids,
            "properties": [
                "id", "blobId", "threadId", "keywords", "subject", "from", "to",
                "receivedAt", "preview", "textBody", "htmlBody", "bodyValues",
                "attachments"
            ],
            "bodyProperties": [
                "partId", "blobId", "name", "type", "size", "cid", "disposition"
            ],
            "fetchTextBodyValues": true,
            "fetchHTMLBodyValues": true
        },
        call_id
    ])
}

pub(crate) fn parse_jmap_sync_state(cursor: &SyncCursor) -> JmapSyncState {
    cursor
        .sync_state
        .as_deref()
        .and_then(|raw| serde_json::from_str::<JmapSyncState>(raw).ok())
        .unwrap_or_default()
}

pub(crate) fn encode_jmap_sync_state(state: &JmapSyncState) -> Option<String> {
    if state.query_state.is_none() && state.email_state.is_none() {
        return None;
    }
    serde_json::to_string(state).ok()
}

fn build_jmap_email_set_args(
    account: &AccountConfig,
    account_id: &str,
    ops: &[RemoteOp],
) -> Result<Value> {
    let mut update: Map<String, Value> = Map::new();
    let mut destroy: Vec<String> = Vec::new();
    let mut destroyed_set: HashSet<String> = HashSet::new();

    for op in ops {
        match op {
            RemoteOp::MarkRead { message_id, read } => {
                let id = jmap_id_from_message_id(&account.id.0, &MessageId(message_id.clone()))?;
                if destroyed_set.contains(&id) {
                    continue;
                }
                let patch = update
                    .entry(id)
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .expect("Email/set update entry is object");
                patch.insert(
                    "keywords/$seen".to_string(),
                    if *read {
                        Value::Bool(true)
                    } else {
                        Value::Null
                    },
                );
            }
            RemoteOp::Move {
                message_id,
                mailbox_id,
            } => {
                let id = jmap_id_from_message_id(&account.id.0, &MessageId(message_id.clone()))?;
                if destroyed_set.contains(&id) {
                    continue;
                }
                let target = remote_mailbox_name(account, mailbox_id);
                let patch = update
                    .entry(id)
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .expect("Email/set update entry is object");
                patch.insert("mailboxIds".to_string(), json!({ target: true }));
            }
            RemoteOp::Delete { message_id } => {
                let id = jmap_id_from_message_id(&account.id.0, &MessageId(message_id.clone()))?;
                update.remove(&id);
                if destroyed_set.insert(id.clone()) {
                    destroy.push(id);
                }
            }
        }
    }

    let mut email_set = Map::new();
    email_set.insert(
        "accountId".to_string(),
        Value::String(account_id.to_string()),
    );
    if !update.is_empty() {
        email_set.insert("update".to_string(), Value::Object(update));
    }
    if !destroy.is_empty() {
        email_set.insert("destroy".to_string(), json!(destroy));
    }
    Ok(Value::Object(email_set))
}

fn parse_jmap_query_response(response: &Value) -> Result<JmapQueryResponse> {
    let value = jmap_method_response(response, "Email/query", Some("q0"))?;
    serde_json::from_value(value.clone()).map_err(|error| Error::Jmap(error.to_string()))
}

fn parse_jmap_incremental_response(response: &Value) -> Result<JmapIncrementalOutcome> {
    let qc_value = match jmap_method_response_by_call_id(response, "Email/queryChanges", "qc0") {
        Ok(value) => value,
        Err(JmapMethodError::CannotCalculateChanges) => {
            return Ok(JmapIncrementalOutcome::NeedsFullResync);
        }
        Err(JmapMethodError::Other(err)) => return Err(err),
    };

    let query_changes: JmapQueryChangesResponse =
        serde_json::from_value(qc_value.clone()).map_err(|error| Error::Jmap(error.to_string()))?;

    let mut new_email_state = None;
    let mut updated_ids = Vec::new();
    let mut destroyed_ids = Vec::new();

    if has_call_id(response, "ec0") {
        match jmap_method_response_by_call_id(response, "Email/changes", "ec0") {
            Ok(ec_value) => {
                let changes: JmapChangesResponse = serde_json::from_value(ec_value.clone())
                    .map_err(|error| Error::Jmap(error.to_string()))?;
                new_email_state = changes.new_state;
                updated_ids = changes.updated;
                destroyed_ids = changes.destroyed;
            }
            Err(JmapMethodError::CannotCalculateChanges) => {
                return Ok(JmapIncrementalOutcome::NeedsFullResync);
            }
            Err(JmapMethodError::Other(err)) => return Err(err),
        }
    }

    let mut deleted_set = HashSet::new();
    let mut deleted_ids = Vec::new();
    for id in query_changes.removed.into_iter().chain(destroyed_ids) {
        if deleted_set.insert(id.clone()) {
            deleted_ids.push(id);
        }
    }

    let mut added_set = HashSet::new();
    let mut fetch_new_ids = Vec::new();
    for item in query_changes.added {
        if !deleted_set.contains(&item.id) && added_set.insert(item.id.clone()) {
            fetch_new_ids.push(item.id);
        }
    }

    let mut flag_set = HashSet::new();
    let mut fetch_flag_ids = Vec::new();
    for id in updated_ids {
        if !deleted_set.contains(&id) && !added_set.contains(&id) && flag_set.insert(id.clone()) {
            fetch_flag_ids.push(id);
        }
    }

    Ok(JmapIncrementalOutcome::Changes(JmapIncrementalPlan {
        new_query_state: query_changes.new_query_state,
        new_email_state,
        fetch_new_ids,
        fetch_flag_ids,
        deleted_ids,
    }))
}

fn parse_jmap_import_created_id(response: &Value, client_id: &str) -> Result<Option<String>> {
    let value = jmap_method_response(response, "Email/import", Some("0"))?;
    if let Some(not_created) = value
        .get("notCreated")
        .and_then(Value::as_object)
        .and_then(|map| map.get(client_id))
    {
        return Err(Error::Jmap(format!(
            "Email/import rejected {client_id}: {not_created}"
        )));
    }
    let created_id = value
        .get("created")
        .and_then(Value::as_object)
        .and_then(|map| map.get(client_id))
        .and_then(Value::as_object)
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    Ok(created_id)
}

fn validate_jmap_set_response(response: &Value, method: &str, call_id: &str) -> Result<()> {
    let value = jmap_method_response(response, method, Some(call_id))?;
    for key in ["notCreated", "notUpdated", "notDestroyed"] {
        if let Some(errors) = value.get(key).and_then(Value::as_object)
            && !errors.is_empty()
        {
            return Err(Error::Jmap(format!(
                "{method} returned {key}: {}",
                Value::Object(errors.clone())
            )));
        }
    }
    Ok(())
}

fn resolve_jmap_auth_secret(
    account: &AccountConfig,
    plan: &ProtocolConnectionPlan,
    secret_resolver: Option<&CredentialSecretResolver>,
) -> Result<JmapAuthSecret> {
    let Some(secret_resolver) = secret_resolver else {
        return Err(Error::MissingCredential("credential resolver"));
    };

    match &account.auth_type {
        AuthType::Password => {
            let reference = plan
                .credential_refs
                .iter()
                .find(|reference| matches!(reference.kind, CredentialKind::Password))
                .ok_or(Error::MissingCredential("password reference"))?;
            let password = secret_resolver
                .get_secret(reference)?
                .ok_or(Error::MissingCredential("password"))?;
            Ok(JmapAuthSecret::Basic {
                username: account.email.clone(),
                password,
            })
        }
        AuthType::OAuth2 => {
            let reference = plan
                .credential_refs
                .iter()
                .find(|reference| matches!(reference.kind, CredentialKind::OAuthAccessToken))
                .ok_or(Error::MissingCredential("oauth access token reference"))?;
            let token = secret_resolver
                .get_secret(reference)?
                .ok_or(Error::MissingCredential("oauth access token"))?;
            Ok(JmapAuthSecret::Bearer(token))
        }
    }
}

async fn fetch_jmap_session(
    plan: &ProtocolConnectionPlan,
    auth: &JmapAuthSecret,
) -> Result<JmapSession> {
    let endpoint = plan
        .jmap_endpoint
        .as_ref()
        .ok_or(Error::MissingEndpoint("jmap"))?;
    let url = jmap_session_url(endpoint);
    let body = http_get_bytes(&url, auth).await?;
    serde_json::from_slice(&body).map_err(|error| Error::Jmap(error.to_string()))
}

async fn jmap_method_call(url: &str, auth: &JmapAuthSecret, body: Value) -> Result<Value> {
    let response = http_request_bytes(
        "POST",
        url,
        auth,
        Some(serde_json::to_vec(&body).map_err(|error| Error::Jmap(error.to_string()))?),
        Some("application/json"),
    )
    .await?;
    serde_json::from_slice(&response).map_err(|error| Error::Jmap(error.to_string()))
}

fn jmap_response_list_and_state<T>(
    response: &Value,
    method: &str,
    call_id: &str,
) -> Result<(Vec<T>, Option<String>)>
where
    T: for<'de> Deserialize<'de>,
{
    let value = jmap_method_response(response, method, Some(call_id))?;
    let state = value
        .get("state")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let list = value
        .get("list")
        .cloned()
        .ok_or_else(|| Error::Jmap(format!("{method} response is missing list")))?;
    let parsed = serde_json::from_value(list).map_err(|error| Error::Jmap(error.to_string()))?;
    Ok((parsed, state))
}

enum JmapMethodError {
    CannotCalculateChanges,
    Other(Error),
}

fn has_call_id(response: &Value, call_id: &str) -> bool {
    response
        .get("methodResponses")
        .and_then(Value::as_array)
        .is_some_and(|responses| {
            responses.iter().any(|item| {
                item.as_array()
                    .and_then(|tuple| tuple.get(2))
                    .and_then(Value::as_str)
                    == Some(call_id)
            })
        })
}

fn jmap_method_response_by_call_id<'a>(
    response: &'a Value,
    method: &str,
    call_id: &str,
) -> std::result::Result<&'a Value, JmapMethodError> {
    let responses = response
        .get("methodResponses")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            JmapMethodError::Other(Error::Jmap(
                "JMAP response is missing methodResponses".to_string(),
            ))
        })?;

    for item in responses {
        let Some(tuple) = item.as_array() else {
            continue;
        };
        if tuple.len() < 3 || tuple[2].as_str() != Some(call_id) {
            continue;
        }
        if tuple[0].as_str() == Some(method) {
            return Ok(&tuple[1]);
        }
        if tuple[0].as_str() == Some("error") {
            if tuple[1].get("type").and_then(Value::as_str) == Some("cannotCalculateChanges") {
                return Err(JmapMethodError::CannotCalculateChanges);
            }
            return Err(JmapMethodError::Other(Error::Jmap(tuple[1].to_string())));
        }
    }

    Err(JmapMethodError::Other(Error::Jmap(format!(
        "{method} response for call id {call_id} was not returned"
    ))))
}

fn jmap_method_response<'a>(
    response: &'a Value,
    method: &str,
    call_id: Option<&str>,
) -> Result<&'a Value> {
    if let Some(call_id) = call_id
        && has_call_id(response, call_id)
    {
        return match jmap_method_response_by_call_id(response, method, call_id) {
            Ok(value) => Ok(value),
            Err(JmapMethodError::CannotCalculateChanges) => {
                Err(Error::Jmap("cannotCalculateChanges".to_string()))
            }
            Err(JmapMethodError::Other(error)) => Err(error),
        };
    }

    let responses = response
        .get("methodResponses")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::Jmap("JMAP response is missing methodResponses".to_string()))?;

    for item in responses {
        let Some(tuple) = item.as_array() else {
            continue;
        };
        if tuple.len() < 2 {
            continue;
        }
        if tuple[0].as_str() == Some(method) {
            return Ok(&tuple[1]);
        }
        if tuple[0].as_str() == Some("error") {
            return Err(Error::Jmap(tuple[1].to_string()));
        }
    }

    Err(Error::Jmap(format!("{method} response was not returned")))
}

fn jmap_using() -> Vec<&'static str> {
    vec!["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"]
}

fn jmap_mail_account_id(session: &JmapSession) -> Result<&str> {
    if let Some(accounts) = &session.primary_accounts
        && let Some(account_id) = accounts.get("urn:ietf:params:jmap:mail")
    {
        return Ok(account_id);
    }

    session
        .accounts
        .iter()
        .find(|(_, account)| {
            account
                .account_capabilities
                .as_ref()
                .is_some_and(|capabilities| capabilities.contains_key("urn:ietf:params:jmap:mail"))
        })
        .map(|(account_id, _)| account_id.as_str())
        .or_else(|| session.accounts.keys().next().map(String::as_str))
        .ok_or_else(|| Error::Jmap("JMAP session has no mail account".to_string()))
}

fn remote_message_from_jmap(account: &AccountConfig, email: JmapEmail) -> RemoteMessage {
    let (body, content_type) = jmap_body(&email);
    let snippet = email
        .preview
        .clone()
        .filter(|preview| !preview.trim().is_empty())
        .unwrap_or_else(|| snippet_from_body(&body));
    let subject = email.subject.unwrap_or_default();
    let from = email
        .from
        .as_deref()
        .and_then(|addresses| addresses.first())
        .map(jmap_address_label)
        .unwrap_or_default();
    let to = email
        .to
        .unwrap_or_default()
        .iter()
        .map(jmap_address_label)
        .collect::<Vec<_>>();
    let read = email
        .keywords
        .as_ref()
        .is_some_and(|keywords| keywords.contains_key("$seen"));
    let timestamp = email
        .received_at
        .as_deref()
        .and_then(parse_rfc3339_timestamp)
        .unwrap_or_else(unix_timestamp);
    let attachments = email
        .attachments
        .unwrap_or_default()
        .into_iter()
        .filter_map(|attachment| remote_attachment_from_jmap(account, attachment))
        .collect();
    let message_id = jmap_message_id(&account.id.0, &email.id);

    RemoteMessage {
        id: message_id,
        thread_id: ThreadId(format!(
            "thread:jmap:{}:{}",
            account.id.0,
            hex_encode(email.thread_id.as_deref().unwrap_or(&email.id))
        )),
        subject,
        from,
        to,
        snippet,
        body,
        content_type,
        timestamp,
        read,
        raw: None,
        attachments,
    }
}

fn remote_attachment_from_jmap(
    account: &AccountConfig,
    attachment: JmapBodyPart,
) -> Option<RemoteAttachment> {
    let blob_id = attachment.blob_id?;
    Some(RemoteAttachment {
        id: jmap_attachment_id(&account.id.0, &blob_id),
        filename: attachment.name.unwrap_or_else(|| "attachment".to_string()),
        mime_type: attachment
            .mime_type
            .unwrap_or_else(|| "application/octet-stream".to_string()),
        size: attachment.size.unwrap_or_default(),
        content_id: attachment.cid,
        inline: attachment
            .disposition
            .as_deref()
            .is_some_and(|value| value.eq_ignore_ascii_case("inline")),
    })
}

fn jmap_body(email: &JmapEmail) -> (String, String) {
    if let Some(body) = jmap_body_value(email.html_body.as_deref(), email.body_values.as_ref()) {
        return (body, "text/html".to_string());
    }
    if let Some(body) = jmap_body_value(email.text_body.as_deref(), email.body_values.as_ref()) {
        return (body, "text/plain".to_string());
    }
    (String::new(), "text/plain".to_string())
}

fn jmap_body_value(
    parts: Option<&[JmapBodyPart]>,
    values: Option<&BTreeMap<String, JmapBodyValue>>,
) -> Option<String> {
    let values = values?;
    parts?
        .iter()
        .filter_map(|part| part.part_id.as_ref())
        .find_map(|part_id| values.get(part_id).and_then(|body| body.value.clone()))
}

fn jmap_address_label(address: &JmapEmailAddress) -> String {
    match (
        address.name.as_deref().filter(|name| !name.is_empty()),
        address.email.as_deref().filter(|email| !email.is_empty()),
    ) {
        (Some(name), Some(email)) => format!("{name} <{email}>"),
        (Some(name), None) => name.to_string(),
        (None, Some(email)) => email.to_string(),
        (None, None) => String::new(),
    }
}

fn jmap_mailbox_role(role: Option<&str>) -> MailboxRole {
    match role.unwrap_or_default().to_ascii_lowercase().as_str() {
        "inbox" => MailboxRole::Inbox,
        "sent" => MailboxRole::Sent,
        "drafts" => MailboxRole::Drafts,
        "trash" => MailboxRole::Trash,
        "junk" | "spam" => MailboxRole::Spam,
        "archive" => MailboxRole::Archive,
        _ => MailboxRole::Custom,
    }
}

fn jmap_session_url(endpoint: &ProviderEndpoint) -> String {
    if endpoint.host.starts_with("http://") || endpoint.host.starts_with("https://") {
        let base = endpoint.host.trim_end_matches('/');
        return format!("{base}/.well-known/jmap");
    }

    let scheme = match endpoint.security {
        TransportSecurity::Plain => "http",
        TransportSecurity::Tls | TransportSecurity::StartTls => "https",
    };
    let default_port = if scheme == "https" { 443 } else { 80 };
    let port = if endpoint.port == default_port {
        String::new()
    } else {
        format!(":{}", endpoint.port)
    };
    format!("{scheme}://{}{port}/.well-known/jmap", endpoint.host)
}

fn jmap_download_url(
    template: &str,
    account_id: &str,
    blob_id: &str,
    name: &str,
    mime_type: &str,
) -> String {
    template
        .replace("{accountId}", &encode_path_component(account_id))
        .replace("{blobId}", &encode_path_component(blob_id))
        .replace("{name}", &encode_path_component(name))
        .replace("{type}", &encode_query_component(mime_type))
}

fn jmap_message_id(account_id: &str, remote_id: &str) -> MessageId {
    MessageId(format!("{account_id}:jmap:email:{}", hex_encode(remote_id)))
}

fn jmap_attachment_id(account_id: &str, blob_id: &str) -> AttachmentId {
    AttachmentId(format!("{account_id}:jmap:blob:{}", hex_encode(blob_id)))
}

fn jmap_id_from_message_id(account_id: &str, message_id: &MessageId) -> Result<String> {
    let prefix = format!("{account_id}:jmap:email:");
    let Some(encoded) = message_id.0.strip_prefix(&prefix) else {
        return Err(Error::InvalidRemoteMessage(format!(
            "message id has no JMAP email id: {}",
            message_id.0
        )));
    };
    hex_decode(encoded).ok_or_else(|| {
        Error::InvalidRemoteMessage(format!(
            "message id has invalid JMAP email id: {}",
            message_id.0
        ))
    })
}

fn jmap_blob_id_from_attachment_id(
    account_id: &str,
    attachment_id: &AttachmentId,
) -> Result<String> {
    let prefix = format!("{account_id}:jmap:blob:");
    let Some(encoded) = attachment_id.0.strip_prefix(&prefix) else {
        return Err(Error::InvalidRemoteMessage(format!(
            "attachment id has no JMAP blob id: {}",
            attachment_id.0
        )));
    };
    hex_decode(encoded).ok_or_else(|| {
        Error::InvalidRemoteMessage(format!(
            "attachment id has invalid JMAP blob id: {}",
            attachment_id.0
        ))
    })
}

pub(crate) fn parse_rfc3339_timestamp(input: &str) -> Option<i64> {
    let trimmed = input.trim();
    if trimmed.len() < 20 {
        return None;
    }

    let bytes = trimmed.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }

    let year: i64 = trimmed.get(0..4)?.parse().ok()?;
    let month: u32 = trimmed.get(5..7)?.parse().ok()?;
    let day: u32 = trimmed.get(8..10)?.parse().ok()?;
    let hour: u32 = trimmed.get(11..13)?.parse().ok()?;
    let minute: u32 = trimmed.get(14..16)?.parse().ok()?;
    let second: u32 = trimmed.get(17..19)?.parse().ok()?;

    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut rest = trimmed.get(19..)?;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot
            .bytes()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if digits == 0 {
            return None;
        }
        rest = after_dot.get(digits..)?;
    }

    let offset_seconds: i64 = if rest.eq_ignore_ascii_case("Z") {
        0
    } else if rest.len() == 6 && rest.as_bytes()[3] == b':' {
        let sign = match rest.as_bytes()[0] {
            b'+' => 1i64,
            b'-' => -1i64,
            _ => return None,
        };
        let tz_hour: i64 = rest.get(1..3)?.parse().ok()?;
        let tz_min: i64 = rest.get(4..6)?.parse().ok()?;
        if tz_hour > 23 || tz_min > 59 {
            return None;
        }
        sign * (tz_hour * 3600 + tz_min * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let secs = days * 86_400
        + i64::from(hour) * 3_600
        + i64::from(minute) * 60
        + i64::from(second.min(59))
        - offset_seconds;
    Some(secs)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let adjusted_year = year - i64::from(month <= 2);
    let era = if adjusted_year >= 0 {
        adjusted_year
    } else {
        adjusted_year - 399
    } / 400;
    let yoe = adjusted_year - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

async fn http_get_bytes(url: &str, auth: &JmapAuthSecret) -> Result<Vec<u8>> {
    http_request_bytes("GET", url, auth, None, None).await
}

async fn http_request_bytes(
    method: &str,
    url: &str,
    auth: &JmapAuthSecret,
    body: Option<Vec<u8>>,
    content_type: Option<&str>,
) -> Result<Vec<u8>> {
    let target = parse_http_url(url)?;
    let request = http_request(method, &target, auth, body.as_deref(), content_type);

    match target.https {
        true => {
            let tcp = tokio::net::TcpStream::connect((target.host.as_str(), target.port))
                .await
                .map_err(|error| Error::Jmap(error.to_string()))?;
            let mut tls = connect_rustls_stream(target.host.as_str(), tcp)
                .await
                .map_err(Error::Jmap)?;
            http_round_trip(&mut tls, &request).await
        }
        false => {
            let mut tcp = tokio::net::TcpStream::connect((target.host.as_str(), target.port))
                .await
                .map_err(|error| Error::Jmap(error.to_string()))?;
            http_round_trip(&mut tcp, &request).await
        }
    }
}

async fn jmap_upload(
    session: &JmapSession,
    auth: &JmapAuthSecret,
    account_id: &str,
    data: Vec<u8>,
    mime_type: &str,
) -> Result<String> {
    let url = session
        .upload_url
        .replace("{accountId}", &encode_path_component(account_id));
    let response = http_request_bytes("POST", &url, auth, Some(data), Some(mime_type)).await?;
    let json: Value = serde_json::from_slice(&response)
        .map_err(|error| Error::Jmap(format!("upload response is not json: {error}")))?;
    json.get("blobId")
        .and_then(|value| value.as_str())
        .map(ToOwned::to_owned)
        .ok_or_else(|| Error::Jmap("upload response is missing blobId".to_string()))
}

async fn http_round_trip<S>(stream: &mut S, request: &[u8]) -> Result<Vec<u8>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    stream
        .write_all(request)
        .await
        .map_err(|error| Error::Jmap(error.to_string()))?;
    stream
        .flush()
        .await
        .map_err(|error| Error::Jmap(error.to_string()))?;
    stream
        .shutdown()
        .await
        .map_err(|error| Error::Jmap(error.to_string()))?;
    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .await
        .map_err(|error| Error::Jmap(error.to_string()))?;
    parse_http_response(response)
}

fn parse_http_url(url: &str) -> Result<HttpTarget> {
    let (https, rest, default_port) = if let Some(rest) = url.strip_prefix("https://") {
        (true, rest, 443)
    } else if let Some(rest) = url.strip_prefix("http://") {
        (false, rest, 80)
    } else {
        return Err(Error::Jmap(format!("unsupported URL: {url}")));
    };
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (host, port) = authority
        .rsplit_once(':')
        .and_then(|(host, port)| port.parse::<u16>().ok().map(|port| (host, port)))
        .unwrap_or((authority, default_port));

    if host.is_empty() {
        return Err(Error::Jmap(format!("URL is missing host: {url}")));
    }

    Ok(HttpTarget {
        https,
        host: host.to_string(),
        port,
        path: format!("/{path}"),
    })
}

fn http_request(
    method: &str,
    target: &HttpTarget,
    auth: &JmapAuthSecret,
    body: Option<&[u8]>,
    content_type: Option<&str>,
) -> Vec<u8> {
    let body_len = body.map_or(0, <[u8]>::len);
    let mut request = format!(
        "{method} {} HTTP/1.1\r\nHost: {}\r\nAccept: application/json, application/octet-stream\r\nAuthorization: {}\r\nConnection: close\r\nContent-Length: {body_len}\r\n",
        target.path,
        target.host,
        authorization_header(auth),
    );
    if let Some(content_type) = content_type {
        request.push_str(&format!("Content-Type: {content_type}\r\n"));
    }
    request.push_str("\r\n");

    let mut bytes = request.into_bytes();
    if let Some(body) = body {
        bytes.extend_from_slice(body);
    }
    bytes
}

fn parse_http_response(response: Vec<u8>) -> Result<Vec<u8>> {
    let Some(header_end) = response.windows(4).position(|window| window == b"\r\n\r\n") else {
        return Err(Error::Jmap("HTTP response is missing headers".to_string()));
    };
    let headers = String::from_utf8_lossy(&response[..header_end]);
    let mut lines = headers.lines();
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse::<u16>().ok())
        .ok_or_else(|| Error::Jmap("HTTP response is missing status".to_string()))?;
    let body = response[header_end + 4..].to_vec();
    if !(200..300).contains(&status) {
        return Err(Error::Jmap(format!(
            "HTTP {status}: {}",
            String::from_utf8_lossy(&body)
        )));
    }

    if headers
        .lines()
        .any(|line| line.eq_ignore_ascii_case("transfer-encoding: chunked"))
    {
        return decode_chunked_body(&body);
    }

    Ok(body)
}

fn decode_chunked_body(body: &[u8]) -> Result<Vec<u8>> {
    let mut decoded = Vec::new();
    let mut index = 0;
    loop {
        let Some(line_end) = body[index..]
            .windows(2)
            .position(|window| window == b"\r\n")
            .map(|offset| index + offset)
        else {
            return Err(Error::Jmap("chunked body is truncated".to_string()));
        };
        let line = String::from_utf8_lossy(&body[index..line_end]);
        let size = usize::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|error| Error::Jmap(error.to_string()))?;
        index = line_end + 2;
        if size == 0 {
            return Ok(decoded);
        }
        let chunk_end = index.saturating_add(size);
        if chunk_end > body.len() {
            return Err(Error::Jmap("chunked body chunk is truncated".to_string()));
        }
        decoded.extend_from_slice(&body[index..chunk_end]);
        index = chunk_end.saturating_add(2);
    }
}

fn authorization_header(auth: &JmapAuthSecret) -> String {
    match auth {
        JmapAuthSecret::Basic { username, password } => {
            format!(
                "Basic {}",
                base64_encode(format!("{username}:{password}").as_bytes())
            )
        }
        JmapAuthSecret::Bearer(token) => format!("Bearer {token}"),
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0b0000_0011) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0b0000_1111) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0b0011_1111) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn encode_path_component(value: &str) -> String {
    value.bytes().fold(String::new(), |mut encoded, byte| {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char)
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
        encoded
    })
}

fn encode_query_component(value: &str) -> String {
    encode_path_component(value).replace("%20", "+")
}

#[cfg(test)]
mod tests {
    use super::*;
    use courier_proto::{AccountId, ProviderKind};

    fn test_jmap_account() -> AccountConfig {
        AccountConfig {
            id: AccountId("acc:jmap".to_string()),
            email: "user@example.test".to_string(),
            provider: ProviderKind::Jmap,
            imap_host: "jmap.example.test".to_string(),
            imap_port: 443,
            smtp_host: "jmap.example.test".to_string(),
            smtp_port: 443,
            auth_type: AuthType::OAuth2,
            oauth_client_id: None,
        }
    }

    #[test]
    fn parses_rfc3339_timestamps_across_offsets() {
        assert_eq!(parse_rfc3339_timestamp("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_timestamp("2026-12-25T09:00:00Z"),
            Some(1_798_189_200)
        );
        assert_eq!(
            parse_rfc3339_timestamp("2026-12-25T17:00:00.789+08:00"),
            Some(1_798_189_200)
        );
        assert_eq!(
            parse_rfc3339_timestamp("2026-12-25T04:00:00-05:00"),
            Some(1_798_189_200)
        );
        assert_eq!(parse_rfc3339_timestamp("not-a-timestamp"), None);
    }

    #[test]
    fn builds_rfc8621_keyword_patch_without_clobbering_other_keywords() {
        let account = test_jmap_account();
        let msg_a = jmap_message_id(&account.id.0, "M-1").0;
        let msg_b = jmap_message_id(&account.id.0, "M-2").0;
        let archive_id = remote_mailbox_id(&account.id.0, "mb-archive").0;

        let args = build_jmap_email_set_args(
            &account,
            "u123",
            &[
                RemoteOp::MarkRead {
                    message_id: msg_a.clone(),
                    read: true,
                },
                RemoteOp::Move {
                    message_id: msg_a,
                    mailbox_id: archive_id,
                },
                RemoteOp::MarkRead {
                    message_id: msg_b.clone(),
                    read: false,
                },
                RemoteOp::Delete { message_id: msg_b },
            ],
        )
        .expect("build email/set args");

        assert_eq!(args["accountId"], "u123");
        assert_eq!(args["update"]["M-1"]["keywords/$seen"], json!(true));
        assert!(args["update"]["M-1"].get("keywords").is_none());
        assert_eq!(
            args["update"]["M-1"]["mailboxIds"],
            json!({ "mb-archive": true })
        );
        assert!(args["update"].get("M-2").is_none());
        assert_eq!(args["destroy"], json!(["M-2"]));
    }

    #[test]
    fn parses_incremental_query_changes_and_email_changes() {
        let response = json!({
            "methodResponses": [
                [
                    "Email/queryChanges",
                    {
                        "newQueryState": "q-state-2",
                        "removed": ["M-old", "M-gone"],
                        "added": [
                            { "id": "M-new", "index": 0 },
                            { "id": "M-old", "index": 1 }
                        ]
                    },
                    "qc0"
                ],
                [
                    "Email/changes",
                    {
                        "newState": "e-state-2",
                        "updated": ["M-flag", "M-new", "M-gone"],
                        "destroyed": ["M-gone", "M-destroyed"]
                    },
                    "ec0"
                ]
            ]
        });

        let outcome = parse_jmap_incremental_response(&response).expect("parse incremental");
        assert_eq!(
            outcome,
            JmapIncrementalOutcome::Changes(JmapIncrementalPlan {
                new_query_state: Some("q-state-2".to_string()),
                new_email_state: Some("e-state-2".to_string()),
                fetch_new_ids: vec!["M-new".to_string()],
                fetch_flag_ids: vec!["M-flag".to_string()],
                deleted_ids: vec![
                    "M-old".to_string(),
                    "M-gone".to_string(),
                    "M-destroyed".to_string(),
                ],
            })
        );
    }

    #[test]
    fn detects_cannot_calculate_changes_and_requests_full_resync() {
        let response = json!({
            "methodResponses": [[
                "error",
                { "type": "cannotCalculateChanges" },
                "qc0"
            ]]
        });

        let outcome = parse_jmap_incremental_response(&response).expect("parse fallback");
        assert_eq!(outcome, JmapIncrementalOutcome::NeedsFullResync);
    }

    #[test]
    fn parses_email_import_created_id_and_rejects_not_created() {
        let ok_response = json!({
            "methodResponses": [
                [
                    "Email/import",
                    {
                        "accountId": "u1",
                        "created": {
                            "m1": { "id": "M-imported-1", "blobId": "B1", "threadId": "T1", "size": 120 }
                        }
                    },
                    "0"
                ],
                [
                    "EmailSubmission/set",
                    {
                        "accountId": "u1",
                        "created": { "s1": { "id": "S-1" } }
                    },
                    "1"
                ]
            ]
        });

        assert_eq!(
            parse_jmap_import_created_id(&ok_response, "m1").expect("created id"),
            Some("M-imported-1".to_string())
        );
        assert!(validate_jmap_set_response(&ok_response, "EmailSubmission/set", "1").is_ok());

        let err_response = json!({
            "methodResponses": [[
                "Email/import",
                {
                    "accountId": "u1",
                    "notCreated": {
                        "m1": { "type": "invalidEmail", "description": "bad header" }
                    }
                },
                "0"
            ]]
        });
        assert!(parse_jmap_import_created_id(&err_response, "m1").is_err());
    }

    #[test]
    fn maps_jmap_email_with_real_received_at_timestamp() {
        let account = test_jmap_account();
        let email: JmapEmail = serde_json::from_value(json!({
            "id": "M-42",
            "threadId": "T-9",
            "keywords": { "$seen": true, "$flagged": true },
            "subject": "Quarterly Review",
            "from": [{ "name": "Alice", "email": "alice@example.test" }],
            "to": [{ "email": "user@example.test" }],
            "receivedAt": "2026-12-25T09:00:00Z",
            "preview": "Agenda attached",
            "textBody": [{ "partId": "p1" }],
            "bodyValues": { "p1": { "value": "Agenda attached." } }
        }))
        .expect("deserialize jmap email");

        let mapped = remote_message_from_jmap(&account, email);
        assert_eq!(mapped.timestamp, 1_798_189_200);
        assert!(mapped.read);
        assert_eq!(mapped.subject, "Quarterly Review");
        assert_eq!(mapped.from, "Alice <alice@example.test>");
        assert_eq!(mapped.body, "Agenda attached.");
    }
}
