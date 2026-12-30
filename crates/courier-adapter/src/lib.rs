#![allow(clippy::manual_async_fn)]

mod imap;
mod jmap;
mod tls;

use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_imap::types::NameAttribute;
use courier_domain::SyncCursor;
use courier_proto::{
    AccountConfig, AttachmentId, AuthType, CredentialKind, CredentialRef, MailboxId, MailboxRole,
    MessageId, ProviderKind, ThreadId,
};
use courier_provider::{
    AuthMechanism, ProviderCapabilities, ProviderEndpoint, TransportSecurity, capabilities_for,
};
use futures_util::TryStreamExt;
use lettre::address::Envelope;
use lettre::transport::smtp::authentication::{Credentials, Mechanism};
use lettre::{Address, AsyncSmtpTransport, AsyncTransport, Tokio1Executor};

pub use imap::ImapIdleOutcome;
use imap::{
    apply_imap_ops, fetch_imap_attachment, fetch_imap_delta, list_imap_mailboxes,
    open_tls_imap_session, wait_for_imap_mailbox_change,
};
use jmap::{
    apply_jmap_ops, fetch_jmap_attachment, fetch_jmap_delta, list_jmap_mailboxes,
    send_jmap_message, test_jmap_account_connection,
};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("remote capability is not implemented: {0}")]
    NotImplemented(&'static str),
    #[error("provider endpoint is missing: {0}")]
    MissingEndpoint(&'static str),
    #[error("account auth is not supported by provider: {0}")]
    UnsupportedAuth(&'static str),
    #[error("credential is missing: {0}")]
    MissingCredential(&'static str),
    #[error("credential backend error: {0}")]
    Credential(String),
    #[error("smtp transport error: {0}")]
    Smtp(String),
    #[error("imap transport error: {0}")]
    Imap(String),
    #[error("jmap transport error: {0}")]
    Jmap(String),
    #[error("message envelope is invalid: {0}")]
    InvalidEnvelope(String),
    #[error("remote message is invalid: {0}")]
    InvalidRemoteMessage(String),
}

#[derive(Debug, Clone)]
pub struct RemoteMailbox {
    pub id: MailboxId,
    pub name: String,
    pub role: MailboxRole,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFlagUpdate {
    pub message_id: MessageId,
    pub read: bool,
}

#[derive(Debug, Clone)]
pub struct RemoteDelta {
    pub cursor: SyncCursor,
    pub messages: Vec<RemoteMessage>,
    pub deleted_messages: Vec<MessageId>,
    pub moved_messages: Vec<RemoteMove>,
    pub flag_updates: Vec<RemoteFlagUpdate>,
    pub present_uids: Option<(u32, Vec<u32>)>,
}

impl RemoteDelta {
    pub fn empty(cursor: SyncCursor) -> Self {
        Self {
            cursor,
            messages: Vec::new(),
            deleted_messages: Vec::new(),
            moved_messages: Vec::new(),
            flag_updates: Vec::new(),
            present_uids: None,
        }
    }

    pub fn new_message_count(&self) -> usize {
        self.messages.len()
    }

    pub fn deleted_message_count(&self) -> usize {
        self.deleted_messages.len()
    }

    pub fn moved_message_count(&self) -> usize {
        self.moved_messages.len()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteMessage {
    pub id: MessageId,
    pub thread_id: ThreadId,
    pub subject: String,
    pub from: String,
    pub to: Vec<String>,
    pub snippet: String,
    pub body: String,
    pub content_type: String,
    pub timestamp: i64,
    pub read: bool,
    pub raw: Option<Vec<u8>>,
    pub attachments: Vec<RemoteAttachment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteAttachment {
    pub id: AttachmentId,
    pub filename: String,
    pub mime_type: String,
    pub size: u64,
    pub content_id: Option<String>,
    pub inline: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteMove {
    pub message_id: MessageId,
    pub target_mailbox_id: MailboxId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteOp {
    MarkRead {
        message_id: String,
        read: bool,
    },
    Move {
        message_id: String,
        mailbox_id: String,
    },
    Delete {
        message_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingMessage {
    pub rfc822: Vec<u8>,
    pub from: String,
    pub recipients: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendResult {
    pub remote_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentFetchRequest {
    pub message_id: MessageId,
    pub attachment_id: AttachmentId,
    pub filename: String,
    pub expected_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentFetchResult {
    pub attachment_id: AttachmentId,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountConnectionCheck {
    pub imap: EndpointConnectionCheck,
    pub smtp: EndpointConnectionCheck,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointConnectionCheck {
    pub host: String,
    pub port: u16,
    pub ok: bool,
    pub message: String,
}

pub trait MailRemote {
    fn list_mailboxes(&self) -> impl Future<Output = Result<Vec<RemoteMailbox>>> + Send;
    fn fetch_delta(
        &self,
        mailbox: MailboxId,
        cursor: SyncCursor,
    ) -> impl Future<Output = Result<RemoteDelta>> + Send;
    fn apply_ops(&self, ops: Vec<RemoteOp>) -> impl Future<Output = Result<()>> + Send;
    fn send_message(
        &self,
        message: OutgoingMessage,
    ) -> impl Future<Output = Result<SendResult>> + Send;
    fn fetch_attachment(
        &self,
        request: AttachmentFetchRequest,
    ) -> impl Future<Output = Result<AttachmentFetchResult>> + Send;
}

#[derive(Debug, Clone)]
pub struct ImapSmtpRemote {
    account: AccountConfig,
    plan: ProtocolConnectionPlan,
    secret_resolver: Option<CredentialSecretResolver>,
}

#[derive(Debug, Clone)]
pub struct GmailRemote {
    account: AccountConfig,
    plan: ProtocolConnectionPlan,
    secret_resolver: Option<CredentialSecretResolver>,
}

#[derive(Debug, Clone)]
pub struct OutlookRemote {
    account: AccountConfig,
    plan: ProtocolConnectionPlan,
    secret_resolver: Option<CredentialSecretResolver>,
}

#[derive(Debug, Clone)]
pub struct JmapRemote {
    account: AccountConfig,
    plan: ProtocolConnectionPlan,
    secret_resolver: Option<CredentialSecretResolver>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolTransport {
    ImapSmtp,
    GmailImapSmtp,
    OutlookImapSmtp,
    Jmap,
}

#[derive(Debug, Clone)]
pub struct ProtocolConnectionPlan {
    pub provider: ProviderKind,
    pub transport: ProtocolTransport,
    pub capabilities: ProviderCapabilities,
    pub imap_endpoint: Option<ProviderEndpoint>,
    pub smtp_endpoint: Option<ProviderEndpoint>,
    pub jmap_endpoint: Option<ProviderEndpoint>,
    pub auth_mechanisms: Vec<AuthMechanism>,
    pub credential_refs: Vec<CredentialRef>,
}

type SecretReader =
    dyn Fn(&CredentialRef) -> std::result::Result<Option<String>, String> + Send + Sync;

#[derive(Clone)]
pub struct CredentialSecretResolver {
    read_secret: Arc<SecretReader>,
}

impl CredentialSecretResolver {
    pub fn new(
        read_secret: impl Fn(&CredentialRef) -> std::result::Result<Option<String>, String>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            read_secret: Arc::new(read_secret),
        }
    }

    fn get_secret(&self, reference: &CredentialRef) -> Result<Option<String>> {
        (self.read_secret)(reference).map_err(Error::Credential)
    }
}

impl fmt::Debug for CredentialSecretResolver {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CredentialSecretResolver")
            .field("read_secret", &"<redacted>")
            .finish()
    }
}

fn auth_supported(account: &AccountConfig, auth_mechanisms: &[AuthMechanism]) -> bool {
    match &account.auth_type {
        AuthType::Password => auth_mechanisms.contains(&AuthMechanism::Password),
        AuthType::OAuth2 => auth_mechanisms
            .iter()
            .any(|mechanism| !matches!(mechanism, AuthMechanism::Password)),
    }
}

fn endpoint_from_account_imap(account: &AccountConfig) -> Result<Option<ProviderEndpoint>> {
    if account.imap_host.trim().is_empty() {
        return Err(Error::MissingEndpoint("imap"));
    }

    Ok(Some(ProviderEndpoint {
        host: account.imap_host.trim().to_string(),
        port: account.imap_port,
        security: if account.imap_port == 143 {
            TransportSecurity::StartTls
        } else {
            TransportSecurity::Tls
        },
    }))
}

fn endpoint_from_account_smtp(account: &AccountConfig) -> Result<Option<ProviderEndpoint>> {
    if account.smtp_host.trim().is_empty() {
        return Err(Error::MissingEndpoint("smtp"));
    }

    Ok(Some(ProviderEndpoint {
        host: account.smtp_host.trim().to_string(),
        port: account.smtp_port,
        security: if account.smtp_port == 465 {
            TransportSecurity::Tls
        } else {
            TransportSecurity::StartTls
        },
    }))
}

fn endpoint_from_account_jmap(account: &AccountConfig) -> Result<Option<ProviderEndpoint>> {
    let host = account.imap_host.trim();
    if host.is_empty() {
        return Err(Error::MissingEndpoint("jmap"));
    }

    Ok(Some(ProviderEndpoint {
        host: host.to_string(),
        port: account.imap_port,
        security: if account.imap_port == 80 {
            TransportSecurity::Plain
        } else {
            TransportSecurity::Tls
        },
    }))
}

fn fallback_plan(account: &AccountConfig, transport: ProtocolTransport) -> ProtocolConnectionPlan {
    let capabilities = capabilities_for(&account.provider);
    ProtocolConnectionPlan {
        provider: account.provider.clone(),
        transport,
        imap_endpoint: capabilities.imap_endpoint.clone(),
        smtp_endpoint: capabilities.smtp_endpoint.clone(),
        jmap_endpoint: if matches!(account.provider, ProviderKind::Jmap) {
            endpoint_from_account_jmap(account)
                .ok()
                .flatten()
                .or_else(|| capabilities.jmap_endpoint.clone())
        } else {
            capabilities.jmap_endpoint.clone()
        },
        auth_mechanisms: capabilities.auth_mechanisms.clone(),
        credential_refs: credential_refs_for_account(account),
        capabilities,
    }
}

impl ProtocolConnectionPlan {
    pub fn from_account(account: &AccountConfig) -> Result<Self> {
        let capabilities = capabilities_for(&account.provider);
        let auth_mechanisms = capabilities.auth_mechanisms.clone();
        if !auth_supported(account, &auth_mechanisms) {
            return Err(Error::UnsupportedAuth(match account.provider {
                ProviderKind::GenericImap => "generic imap",
                ProviderKind::Gmail => "gmail",
                ProviderKind::Outlook => "outlook",
                ProviderKind::Jmap => "jmap",
            }));
        }

        let imap_endpoint = match account.provider {
            ProviderKind::GenericImap => endpoint_from_account_imap(account)?,
            _ => capabilities.imap_endpoint.clone(),
        };
        let smtp_endpoint = match account.provider {
            ProviderKind::GenericImap => endpoint_from_account_smtp(account)?,
            _ => capabilities.smtp_endpoint.clone(),
        };
        let jmap_endpoint = match account.provider {
            ProviderKind::Jmap => endpoint_from_account_jmap(account)?,
            _ => capabilities.jmap_endpoint.clone(),
        };
        let transport = match account.provider {
            ProviderKind::GenericImap => ProtocolTransport::ImapSmtp,
            ProviderKind::Gmail => ProtocolTransport::GmailImapSmtp,
            ProviderKind::Outlook => ProtocolTransport::OutlookImapSmtp,
            ProviderKind::Jmap => ProtocolTransport::Jmap,
        };

        Ok(Self {
            provider: account.provider.clone(),
            transport,
            capabilities,
            imap_endpoint,
            smtp_endpoint,
            jmap_endpoint,
            auth_mechanisms,
            credential_refs: credential_refs_for_account(account),
        })
    }

    pub fn requires_oauth2(&self) -> bool {
        self.credential_refs
            .iter()
            .any(|reference| matches!(reference.kind, CredentialKind::OAuthAccessToken))
            || (!self.capabilities.supports_password && self.capabilities.supports_oauth2)
    }
}

fn credential_refs_for_account(account: &AccountConfig) -> Vec<CredentialRef> {
    match &account.auth_type {
        AuthType::Password => vec![protocol_credential_ref(
            account,
            CredentialKind::Password,
            "dev.hephaestus.courier.password",
            "password",
        )],
        AuthType::OAuth2 => vec![
            protocol_credential_ref(
                account,
                CredentialKind::OAuthAccessToken,
                "dev.hephaestus.courier.oauth2",
                "oauth-access-token",
            ),
            protocol_credential_ref(
                account,
                CredentialKind::OAuthRefreshToken,
                "dev.hephaestus.courier.oauth2",
                "oauth-refresh-token",
            ),
        ],
    }
}

fn protocol_credential_ref(
    account: &AccountConfig,
    kind: CredentialKind,
    service: &str,
    key_kind: &str,
) -> CredentialRef {
    CredentialRef {
        account_id: account.id.clone(),
        kind,
        service: service.to_string(),
        key: format!("{}:{key_kind}", account.id.0),
    }
}

#[derive(Debug, Clone)]
pub enum ConfiguredRemote {
    LocalNoop(NoopRemote),
    ImapSmtp(ImapSmtpRemote),
    Gmail(GmailRemote),
    Outlook(OutlookRemote),
    Jmap(JmapRemote),
}

impl ConfiguredRemote {
    pub fn local_noop() -> Self {
        Self::LocalNoop(NoopRemote::default())
    }

    pub fn from_account_config(account: AccountConfig) -> Self {
        Self::from_account_config_with_secret_resolver(account, None)
    }

    pub fn from_account_config_with_secret_resolver(
        account: AccountConfig,
        secret_resolver: Option<CredentialSecretResolver>,
    ) -> Self {
        match account.provider {
            ProviderKind::GenericImap => Self::ImapSmtp(ImapSmtpRemote::new_with_secret_resolver(
                account,
                secret_resolver,
            )),
            ProviderKind::Gmail => Self::Gmail(GmailRemote::new(account, secret_resolver)),
            ProviderKind::Outlook => Self::Outlook(OutlookRemote::new(account, secret_resolver)),
            ProviderKind::Jmap => Self::Jmap(JmapRemote::new(account, secret_resolver)),
        }
    }

    pub async fn test_account_connection(&self) -> AccountConnectionCheck {
        match self {
            ConfiguredRemote::LocalNoop(_) => AccountConnectionCheck {
                imap: EndpointConnectionCheck {
                    host: "local".to_string(),
                    port: 0,
                    ok: true,
                    message: "Connection verified".to_string(),
                },
                smtp: EndpointConnectionCheck {
                    host: "local".to_string(),
                    port: 0,
                    ok: true,
                    message: "Connection verified".to_string(),
                },
            },
            ConfiguredRemote::ImapSmtp(remote) => {
                test_imap_smtp_account_connection(
                    remote.account.clone(),
                    remote.plan.clone(),
                    remote.secret_resolver.clone(),
                )
                .await
            }
            ConfiguredRemote::Gmail(remote) => {
                test_imap_smtp_account_connection(
                    remote.account.clone(),
                    remote.plan.clone(),
                    remote.secret_resolver.clone(),
                )
                .await
            }
            ConfiguredRemote::Outlook(remote) => {
                test_imap_smtp_account_connection(
                    remote.account.clone(),
                    remote.plan.clone(),
                    remote.secret_resolver.clone(),
                )
                .await
            }
            ConfiguredRemote::Jmap(remote) => {
                test_jmap_account_connection(
                    remote.account.clone(),
                    remote.plan.clone(),
                    remote.secret_resolver.clone(),
                )
                .await
            }
        }
    }

    pub async fn wait_for_imap_mailbox_change(
        &self,
        mailbox_name: &str,
        timeout: Duration,
    ) -> Result<ImapIdleOutcome> {
        match self {
            ConfiguredRemote::ImapSmtp(remote) => {
                wait_for_imap_mailbox_change(
                    remote.account.clone(),
                    remote.plan.clone(),
                    remote.secret_resolver.clone(),
                    mailbox_name,
                    timeout,
                )
                .await
            }
            ConfiguredRemote::Gmail(remote) => {
                wait_for_imap_mailbox_change(
                    remote.account.clone(),
                    remote.plan.clone(),
                    remote.secret_resolver.clone(),
                    mailbox_name,
                    timeout,
                )
                .await
            }
            ConfiguredRemote::Outlook(remote) => {
                wait_for_imap_mailbox_change(
                    remote.account.clone(),
                    remote.plan.clone(),
                    remote.secret_resolver.clone(),
                    mailbox_name,
                    timeout,
                )
                .await
            }
            ConfiguredRemote::LocalNoop(_) | ConfiguredRemote::Jmap(_) => {
                Ok(ImapIdleOutcome::Unsupported)
            }
        }
    }
}

impl ImapSmtpRemote {
    pub fn new(account: AccountConfig) -> Self {
        Self::new_with_secret_resolver(account, None)
    }

    pub fn new_with_secret_resolver(
        account: AccountConfig,
        secret_resolver: Option<CredentialSecretResolver>,
    ) -> Self {
        let plan = ProtocolConnectionPlan::from_account(&account)
            .unwrap_or_else(|_| fallback_plan(&account, ProtocolTransport::ImapSmtp));
        Self {
            account,
            plan,
            secret_resolver,
        }
    }

    pub fn account(&self) -> &AccountConfig {
        &self.account
    }

    pub fn plan(&self) -> &ProtocolConnectionPlan {
        &self.plan
    }
}

impl GmailRemote {
    pub fn new(account: AccountConfig, secret_resolver: Option<CredentialSecretResolver>) -> Self {
        let plan = ProtocolConnectionPlan::from_account(&account)
            .unwrap_or_else(|_| fallback_plan(&account, ProtocolTransport::GmailImapSmtp));
        Self {
            account,
            plan,
            secret_resolver,
        }
    }

    pub fn account(&self) -> &AccountConfig {
        &self.account
    }

    pub fn plan(&self) -> &ProtocolConnectionPlan {
        &self.plan
    }
}

impl OutlookRemote {
    pub fn new(account: AccountConfig, secret_resolver: Option<CredentialSecretResolver>) -> Self {
        let plan = ProtocolConnectionPlan::from_account(&account)
            .unwrap_or_else(|_| fallback_plan(&account, ProtocolTransport::OutlookImapSmtp));
        Self {
            account,
            plan,
            secret_resolver,
        }
    }

    pub fn account(&self) -> &AccountConfig {
        &self.account
    }

    pub fn plan(&self) -> &ProtocolConnectionPlan {
        &self.plan
    }
}

impl JmapRemote {
    pub fn new(account: AccountConfig, secret_resolver: Option<CredentialSecretResolver>) -> Self {
        let plan = ProtocolConnectionPlan::from_account(&account)
            .unwrap_or_else(|_| fallback_plan(&account, ProtocolTransport::Jmap));
        Self {
            account,
            plan,
            secret_resolver,
        }
    }

    pub fn account(&self) -> &AccountConfig {
        &self.account
    }

    pub fn plan(&self) -> &ProtocolConnectionPlan {
        &self.plan
    }
}

#[derive(Debug, Clone, Default)]
pub struct NoopRemote {
    applied_ops: Arc<Mutex<Vec<RemoteOp>>>,
    deltas: Arc<Mutex<VecDeque<RemoteDelta>>>,
    sent_messages: Arc<Mutex<Vec<OutgoingMessage>>>,
}

impl NoopRemote {
    pub fn with_delta(delta: RemoteDelta) -> Self {
        let remote = Self::default();
        remote.push_delta(delta);
        remote
    }

    pub fn push_delta(&self, delta: RemoteDelta) {
        if let Ok(mut deltas) = self.deltas.lock() {
            deltas.push_back(delta);
        }
    }

    pub fn applied_ops(&self) -> Vec<RemoteOp> {
        self.applied_ops
            .lock()
            .map(|ops| ops.clone())
            .unwrap_or_default()
    }

    pub fn sent_messages(&self) -> Vec<OutgoingMessage> {
        self.sent_messages
            .lock()
            .map(|messages| messages.clone())
            .unwrap_or_default()
    }
}

impl MailRemote for NoopRemote {
    fn list_mailboxes(&self) -> impl Future<Output = Result<Vec<RemoteMailbox>>> + Send {
        async { Ok(Vec::new()) }
    }

    fn fetch_delta(
        &self,
        _mailbox: MailboxId,
        cursor: SyncCursor,
    ) -> impl Future<Output = Result<RemoteDelta>> + Send {
        let deltas = self.deltas.clone();

        async move {
            if let Ok(mut deltas) = deltas.lock()
                && let Some(delta) = deltas.pop_front()
            {
                return Ok(delta);
            }

            Ok(RemoteDelta::empty(cursor))
        }
    }

    fn apply_ops(&self, ops: Vec<RemoteOp>) -> impl Future<Output = Result<()>> + Send {
        let applied_ops = self.applied_ops.clone();

        async move {
            if let Ok(mut applied) = applied_ops.lock() {
                applied.extend(ops);
            }
            Ok(())
        }
    }

    fn send_message(
        &self,
        message: OutgoingMessage,
    ) -> impl Future<Output = Result<SendResult>> + Send {
        let sent_messages = self.sent_messages.clone();

        async move {
            let remote_id = if let Ok(mut sent) = sent_messages.lock() {
                sent.push(message);
                Some(format!("noop-sent-{}", sent.len()))
            } else {
                None
            };

            Ok(SendResult { remote_id })
        }
    }

    fn fetch_attachment(
        &self,
        request: AttachmentFetchRequest,
    ) -> impl Future<Output = Result<AttachmentFetchResult>> + Send {
        async move {
            let _ = request;
            Err(Error::NotImplemented("noop fetch_attachment"))
        }
    }
}

impl MailRemote for ConfiguredRemote {
    fn list_mailboxes(&self) -> impl Future<Output = Result<Vec<RemoteMailbox>>> + Send {
        let remote = self.clone();
        async move {
            match remote {
                ConfiguredRemote::LocalNoop(remote) => remote.list_mailboxes().await,
                ConfiguredRemote::ImapSmtp(remote) => remote.list_mailboxes().await,
                ConfiguredRemote::Gmail(remote) => remote.list_mailboxes().await,
                ConfiguredRemote::Outlook(remote) => remote.list_mailboxes().await,
                ConfiguredRemote::Jmap(remote) => remote.list_mailboxes().await,
            }
        }
    }

    fn fetch_delta(
        &self,
        mailbox: MailboxId,
        cursor: SyncCursor,
    ) -> impl Future<Output = Result<RemoteDelta>> + Send {
        let remote = self.clone();
        async move {
            match remote {
                ConfiguredRemote::LocalNoop(remote) => remote.fetch_delta(mailbox, cursor).await,
                ConfiguredRemote::ImapSmtp(remote) => remote.fetch_delta(mailbox, cursor).await,
                ConfiguredRemote::Gmail(remote) => remote.fetch_delta(mailbox, cursor).await,
                ConfiguredRemote::Outlook(remote) => remote.fetch_delta(mailbox, cursor).await,
                ConfiguredRemote::Jmap(remote) => remote.fetch_delta(mailbox, cursor).await,
            }
        }
    }

    fn apply_ops(&self, ops: Vec<RemoteOp>) -> impl Future<Output = Result<()>> + Send {
        let remote = self.clone();
        async move {
            match remote {
                ConfiguredRemote::LocalNoop(remote) => remote.apply_ops(ops).await,
                ConfiguredRemote::ImapSmtp(remote) => remote.apply_ops(ops).await,
                ConfiguredRemote::Gmail(remote) => remote.apply_ops(ops).await,
                ConfiguredRemote::Outlook(remote) => remote.apply_ops(ops).await,
                ConfiguredRemote::Jmap(remote) => remote.apply_ops(ops).await,
            }
        }
    }

    fn send_message(
        &self,
        message: OutgoingMessage,
    ) -> impl Future<Output = Result<SendResult>> + Send {
        let remote = self.clone();
        async move {
            match remote {
                ConfiguredRemote::LocalNoop(remote) => remote.send_message(message).await,
                ConfiguredRemote::ImapSmtp(remote) => remote.send_message(message).await,
                ConfiguredRemote::Gmail(remote) => remote.send_message(message).await,
                ConfiguredRemote::Outlook(remote) => remote.send_message(message).await,
                ConfiguredRemote::Jmap(remote) => remote.send_message(message).await,
            }
        }
    }

    fn fetch_attachment(
        &self,
        request: AttachmentFetchRequest,
    ) -> impl Future<Output = Result<AttachmentFetchResult>> + Send {
        let remote = self.clone();
        async move {
            match remote {
                ConfiguredRemote::LocalNoop(remote) => remote.fetch_attachment(request).await,
                ConfiguredRemote::ImapSmtp(remote) => remote.fetch_attachment(request).await,
                ConfiguredRemote::Gmail(remote) => remote.fetch_attachment(request).await,
                ConfiguredRemote::Outlook(remote) => remote.fetch_attachment(request).await,
                ConfiguredRemote::Jmap(remote) => remote.fetch_attachment(request).await,
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SmtpAuthSecret {
    Password(String),
    OAuthAccessToken(String),
}

async fn send_smtp_message(
    account: AccountConfig,
    plan: ProtocolConnectionPlan,
    secret_resolver: Option<CredentialSecretResolver>,
    message: OutgoingMessage,
) -> Result<SendResult> {
    let endpoint = plan
        .smtp_endpoint
        .as_ref()
        .ok_or(Error::MissingEndpoint("smtp"))?;
    if !plan.capabilities.supports_smtp {
        return Err(Error::NotImplemented("provider smtp send_message"));
    }

    let auth_secret = resolve_smtp_auth_secret(&account, &plan, secret_resolver.as_ref())?;
    let envelope = smtp_envelope(&message)?;
    let mailer = smtp_transport(endpoint, &account, auth_secret)?;
    mailer
        .send_raw(&envelope, &message.rfc822)
        .await
        .map_err(|error| Error::Smtp(error.to_string()))?;

    let remote_id = Some(format!("smtp:{}:{}", endpoint.host, unix_timestamp()));

    if should_append_sent_copy_via_imap(&account, &plan) {
        match imap::append_imap_sent_message(
            account.clone(),
            plan.clone(),
            secret_resolver,
            message.rfc822,
        )
        .await
        {
            Ok(mailbox) => {
                tracing::info!(
                    account_id = %account.id.0,
                    mailbox = %mailbox,
                    "appended sent message copy to remote IMAP Sent mailbox"
                );
            }
            Err(error) => {
                tracing::warn!(
                    account_id = %account.id.0,
                    error = %error,
                    "SMTP send succeeded, but IMAP APPEND to Sent mailbox failed; continuing"
                );
            }
        }
    }

    Ok(SendResult { remote_id })
}

pub(crate) fn should_append_sent_copy_via_imap(
    account: &AccountConfig,
    plan: &ProtocolConnectionPlan,
) -> bool {
    let Some(imap_endpoint) = plan.imap_endpoint.as_ref() else {
        return false;
    };
    if matches!(
        account.provider,
        ProviderKind::Gmail | ProviderKind::Outlook | ProviderKind::Jmap
    ) {
        return false;
    }
    let host = imap_endpoint.host.to_ascii_lowercase();
    !host.contains("gmail.com")
        && !host.contains("googlemail.com")
        && !host.contains("office365.com")
        && !host.contains("outlook.com")
        && !host.contains("live.com")
        && !host.contains("hotmail.com")
}

fn resolve_smtp_auth_secret(
    account: &AccountConfig,
    plan: &ProtocolConnectionPlan,
    secret_resolver: Option<&CredentialSecretResolver>,
) -> Result<Option<SmtpAuthSecret>> {
    let Some(secret_resolver) = secret_resolver else {
        if plan.credential_refs.is_empty() {
            return Ok(None);
        }
        return Err(Error::MissingCredential("credential resolver"));
    };

    match &account.auth_type {
        AuthType::Password => {
            let reference = plan
                .credential_refs
                .iter()
                .find(|reference| matches!(reference.kind, CredentialKind::Password))
                .ok_or(Error::MissingCredential("password reference"))?;
            let secret = secret_resolver
                .get_secret(reference)?
                .ok_or(Error::MissingCredential("password"))?;
            Ok(Some(SmtpAuthSecret::Password(secret)))
        }
        AuthType::OAuth2 => {
            let reference = plan
                .credential_refs
                .iter()
                .find(|reference| matches!(reference.kind, CredentialKind::OAuthAccessToken))
                .ok_or(Error::MissingCredential("oauth access token reference"))?;
            let secret = secret_resolver
                .get_secret(reference)?
                .ok_or(Error::MissingCredential("oauth access token"))?;
            Ok(Some(SmtpAuthSecret::OAuthAccessToken(secret)))
        }
    }
}

fn smtp_transport(
    endpoint: &ProviderEndpoint,
    account: &AccountConfig,
    auth_secret: Option<SmtpAuthSecret>,
) -> Result<AsyncSmtpTransport<Tokio1Executor>> {
    let mut builder = match endpoint.security {
        TransportSecurity::Tls => AsyncSmtpTransport::<Tokio1Executor>::relay(&endpoint.host)
            .map_err(|error| Error::Smtp(error.to_string()))?,
        TransportSecurity::StartTls => {
            AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&endpoint.host)
                .map_err(|error| Error::Smtp(error.to_string()))?
        }
        TransportSecurity::Plain => {
            AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&endpoint.host)
        }
    }
    .port(endpoint.port);

    if let Some(auth_secret) = auth_secret {
        let (secret, mechanisms) = match auth_secret {
            SmtpAuthSecret::Password(secret) => (secret, vec![Mechanism::Plain, Mechanism::Login]),
            SmtpAuthSecret::OAuthAccessToken(secret) => (secret, vec![Mechanism::Xoauth2]),
        };
        builder = builder
            .credentials(Credentials::new(account.email.clone(), secret))
            .authentication(mechanisms);
    }

    Ok(builder.build())
}

async fn test_imap_smtp_account_connection(
    account: AccountConfig,
    plan: ProtocolConnectionPlan,
    secret_resolver: Option<CredentialSecretResolver>,
) -> AccountConnectionCheck {
    let imap = test_imap_connection(&account, &plan, secret_resolver.clone()).await;
    let smtp = test_smtp_connection(&account, &plan, secret_resolver).await;
    AccountConnectionCheck { imap, smtp }
}

async fn test_imap_connection(
    account: &AccountConfig,
    plan: &ProtocolConnectionPlan,
    secret_resolver: Option<CredentialSecretResolver>,
) -> EndpointConnectionCheck {
    let Some(endpoint) = plan.imap_endpoint.as_ref() else {
        return endpoint_missing("IMAP", "imap");
    };
    let host = endpoint.host.clone();
    let port = endpoint.port;

    let result = tokio::time::timeout(Duration::from_secs(20), async {
        let mut session = open_tls_imap_session(account, plan, secret_resolver.as_ref()).await?;
        session
            .list(None, Some("*"))
            .await
            .map_err(|error| Error::Imap(error.to_string()))?
            .try_collect::<Vec<_>>()
            .await
            .map_err(|error| Error::Imap(error.to_string()))?;
        session
            .select("INBOX")
            .await
            .map_err(|error| Error::Imap(format!("Cannot select INBOX: {error}")))?;
        let _ = session.logout().await;
        Ok(())
    })
    .await;

    endpoint_check_from_result("IMAP", host, port, result)
}

async fn test_smtp_connection(
    account: &AccountConfig,
    plan: &ProtocolConnectionPlan,
    secret_resolver: Option<CredentialSecretResolver>,
) -> EndpointConnectionCheck {
    let Some(endpoint) = plan.smtp_endpoint.as_ref() else {
        return endpoint_missing("SMTP", "smtp");
    };
    let host = endpoint.host.clone();
    let port = endpoint.port;

    let result = tokio::time::timeout(Duration::from_secs(20), async {
        let auth_secret = resolve_smtp_auth_secret(account, plan, secret_resolver.as_ref())?;
        let mailer = smtp_transport(endpoint, account, auth_secret)?;
        match mailer.test_connection().await {
            Ok(true) => Ok(()),
            Ok(false) => Err(Error::Smtp("SMTP NOOP failed".to_string())),
            Err(error) => Err(Error::Smtp(error.to_string())),
        }
    })
    .await;

    endpoint_check_from_result("SMTP", host, port, result)
}

fn endpoint_check_from_result(
    label: &str,
    host: String,
    port: u16,
    result: std::result::Result<Result<()>, tokio::time::error::Elapsed>,
) -> EndpointConnectionCheck {
    match result {
        Ok(Ok(())) => EndpointConnectionCheck {
            host,
            port,
            ok: true,
            message: "Connection verified".to_string(),
        },
        Ok(Err(error)) => EndpointConnectionCheck {
            host,
            port,
            ok: false,
            message: classify_connection_error(label, &error),
        },
        Err(_) => EndpointConnectionCheck {
            host,
            port,
            ok: false,
            message: "Network timeout".to_string(),
        },
    }
}

fn endpoint_missing(label: &str, endpoint: &'static str) -> EndpointConnectionCheck {
    EndpointConnectionCheck {
        host: label.to_string(),
        port: 0,
        ok: false,
        message: format!("Invalid {endpoint} server"),
    }
}

fn endpoint_not_applicable(
    label: &str,
    endpoint: Option<&ProviderEndpoint>,
) -> EndpointConnectionCheck {
    EndpointConnectionCheck {
        host: endpoint
            .map(|endpoint| endpoint.host.clone())
            .unwrap_or_else(|| label.to_string()),
        port: endpoint.map(|endpoint| endpoint.port).unwrap_or_default(),
        ok: false,
        message: "OAuth2 required".to_string(),
    }
}

fn classify_connection_error(label: &str, error: &Error) -> String {
    match error {
        Error::UnsupportedAuth(_) | Error::MissingCredential("oauth access token") => {
            "OAuth2 required".to_string()
        }
        Error::MissingCredential(_) | Error::Credential(_) => "Authentication failed".to_string(),
        Error::MissingEndpoint(endpoint) => format!("Invalid {endpoint} server"),
        Error::Imap(message) | Error::Smtp(message) => classify_transport_error(label, message),
        other => other.to_string(),
    }
}

fn classify_transport_error(label: &str, message: &str) -> String {
    let lower = message.to_ascii_lowercase();
    if lower.contains("cannot select inbox") {
        "Cannot select INBOX".to_string()
    } else if lower.contains("auth")
        || lower.contains("login")
        || lower.contains("credentials")
        || lower.contains("password")
        || lower.contains("invalid user")
        || lower.contains("invalid login")
    {
        "Authentication failed".to_string()
    } else if lower.contains("tls")
        || lower.contains("ssl")
        || lower.contains("certificate")
        || lower.contains("handshake")
    {
        "TLS handshake failed".to_string()
    } else if lower.contains("timed out") || lower.contains("timeout") {
        "Network timeout".to_string()
    } else if lower.contains("name or service not known")
        || lower.contains("nodename")
        || lower.contains("dns")
        || lower.contains("connection refused")
        || lower.contains("failed to lookup")
    {
        format!("Invalid {label} server")
    } else {
        message.to_string()
    }
}

fn smtp_envelope(message: &OutgoingMessage) -> Result<Envelope> {
    let from = parse_smtp_address(&message.from)?;
    let recipients = message
        .recipients
        .iter()
        .map(|recipient| parse_smtp_address(recipient))
        .collect::<Result<Vec<_>>>()?;

    Envelope::new(Some(from), recipients).map_err(|error| Error::InvalidEnvelope(error.to_string()))
}

fn parse_smtp_address(value: &str) -> Result<Address> {
    let trimmed = value.trim();
    let address = if let Some(start) = trimmed.rfind('<') {
        if let Some(end) = trimmed[start + 1..].find('>') {
            &trimmed[start + 1..start + 1 + end]
        } else {
            trimmed
        }
    } else {
        trimmed
    };

    address
        .parse::<Address>()
        .map_err(|error| Error::InvalidEnvelope(format!("{address}: {error}")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ImapMessageRef {
    uid_validity: u32,
    uid: u32,
}

fn unix_timestamp() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
        .min(i64::MAX as u64) as i64
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ImapAuthSecret {
    Password(String),
    OAuthAccessToken(String),
}

pub(crate) fn resolve_imap_auth_secret(
    account: &AccountConfig,
    plan: &ProtocolConnectionPlan,
    secret_resolver: Option<&CredentialSecretResolver>,
) -> Result<ImapAuthSecret> {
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
            let secret = secret_resolver
                .get_secret(reference)?
                .ok_or(Error::MissingCredential("password"))?;
            Ok(ImapAuthSecret::Password(secret))
        }
        AuthType::OAuth2 => {
            let reference = plan
                .credential_refs
                .iter()
                .find(|reference| matches!(reference.kind, CredentialKind::OAuthAccessToken))
                .ok_or(Error::MissingCredential("oauth access token reference"))?;
            let secret = secret_resolver
                .get_secret(reference)?
                .ok_or(Error::MissingCredential("oauth access token"))?;
            Ok(ImapAuthSecret::OAuthAccessToken(secret))
        }
    }
}

pub(crate) fn imap_uid_from_message_id(message_id: &str) -> Result<u32> {
    message_id
        .rsplit(':')
        .next()
        .and_then(|value| value.parse::<u32>().ok())
        .ok_or_else(|| {
            Error::InvalidRemoteMessage(format!("message id has no IMAP UID: {message_id}"))
        })
}

fn imap_message_ref_from_message_id(message_id: &str) -> Result<ImapMessageRef> {
    let mut parts = message_id.rsplit(':');
    let uid = parts
        .next()
        .and_then(|value| value.parse::<u32>().ok())
        .ok_or_else(|| {
            Error::InvalidRemoteMessage(format!("message id has no IMAP UID: {message_id}"))
        })?;
    let uid_validity = parts
        .next()
        .and_then(|value| value.parse::<u32>().ok())
        .ok_or_else(|| {
            Error::InvalidRemoteMessage(format!("message id has no IMAP UIDVALIDITY: {message_id}"))
        })?;

    Ok(ImapMessageRef { uid_validity, uid })
}

fn attachment_matches_request(
    message_id: &MessageId,
    requested_id: &AttachmentId,
    requested_filename: &str,
    expected_size: u64,
    parsed_id: &AttachmentId,
    parsed_filename: &str,
    parsed_size: u64,
) -> bool {
    let namespaced_parsed_id = format!("{}:{}", message_id.0, parsed_id.0);
    requested_id.0 == parsed_id.0
        || requested_id.0 == namespaced_parsed_id
        || (parsed_filename.eq_ignore_ascii_case(requested_filename)
            && (expected_size == 0 || expected_size == parsed_size))
}

fn remote_mailbox_id(account_id: &str, remote_name: &str) -> MailboxId {
    MailboxId(format!("{account_id}:remote:{}", hex_encode(remote_name)))
}

fn remote_mailbox_name(account: &AccountConfig, mailbox_id: &str) -> String {
    if let Some(remote) = mailbox_id.strip_prefix(&format!("{}:remote:", account.id.0)) {
        return hex_decode(remote).unwrap_or_else(|| remote.replace('-', "/"));
    }

    let role = mailbox_id
        .rsplit(':')
        .next()
        .unwrap_or(mailbox_id)
        .to_ascii_lowercase();

    match account.provider {
        ProviderKind::Gmail => match role.as_str() {
            "inbox" => "INBOX".to_string(),
            "sent" => "[Gmail]/Sent Mail".to_string(),
            "drafts" => "[Gmail]/Drafts".to_string(),
            "archive" => "[Gmail]/All Mail".to_string(),
            "trash" => "[Gmail]/Trash".to_string(),
            "spam" | "junk" => "[Gmail]/Spam".to_string(),
            other => other.to_string(),
        },
        ProviderKind::Outlook => match role.as_str() {
            "inbox" => "INBOX".to_string(),
            "sent" => "Sent Items".to_string(),
            "drafts" => "Drafts".to_string(),
            "archive" => "Archive".to_string(),
            "trash" => "Deleted Items".to_string(),
            "spam" | "junk" => "Junk Email".to_string(),
            other => other.to_string(),
        },
        _ => match role.as_str() {
            "inbox" => "INBOX".to_string(),
            "sent" => "Sent".to_string(),
            "drafts" => "Drafts".to_string(),
            "archive" => "Archive".to_string(),
            "trash" => "Trash".to_string(),
            "spam" | "junk" => "Spam".to_string(),
            other => other.to_string(),
        },
    }
}

fn remote_mailbox_role(remote_name: &str, attributes: &[NameAttribute<'_>]) -> MailboxRole {
    if attributes
        .iter()
        .any(|attribute| matches!(attribute, NameAttribute::Sent))
    {
        return MailboxRole::Sent;
    }
    if attributes
        .iter()
        .any(|attribute| matches!(attribute, NameAttribute::Drafts))
    {
        return MailboxRole::Drafts;
    }
    if attributes
        .iter()
        .any(|attribute| matches!(attribute, NameAttribute::Trash))
    {
        return MailboxRole::Trash;
    }
    if attributes
        .iter()
        .any(|attribute| matches!(attribute, NameAttribute::Junk))
    {
        return MailboxRole::Spam;
    }
    if attributes
        .iter()
        .any(|attribute| matches!(attribute, NameAttribute::Archive))
    {
        return MailboxRole::Archive;
    }

    for attribute in attributes {
        if let NameAttribute::Extension(value) = attribute {
            match normalized_mailbox_token(value).as_str() {
                "sent" | "sentmail" | "sentitems" => return MailboxRole::Sent,
                "draft" | "drafts" => return MailboxRole::Drafts,
                "trash" | "bin" | "deleted" | "deleteditems" => return MailboxRole::Trash,
                "junk" | "spam" => return MailboxRole::Spam,
                "archive" | "archives" => return MailboxRole::Archive,
                _ => {}
            }
        }
    }

    match normalized_mailbox_token(
        remote_name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(remote_name),
    )
    .as_str()
    {
        "inbox" => MailboxRole::Inbox,
        "sent" | "sentmail" | "sentitems" => MailboxRole::Sent,
        "draft" | "drafts" => MailboxRole::Drafts,
        "trash" | "bin" | "deleted" | "deleteditems" => MailboxRole::Trash,
        "junk" | "spam" => MailboxRole::Spam,
        "archive" | "archives" | "allmail" => MailboxRole::Archive,
        _ => MailboxRole::Custom,
    }
}

fn normalized_mailbox_token(value: &str) -> String {
    value
        .trim_start_matches('\\')
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn hex_encode(value: &str) -> String {
    value
        .as_bytes()
        .iter()
        .fold(String::new(), |mut out, byte| {
            out.push_str(&format!("{byte:02x}"));
            out
        })
}

fn hex_decode(value: &str) -> Option<String> {
    if !value.len().is_multiple_of(2) {
        return None;
    }

    let bytes = (0..value.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&value[index..index + 2], 16))
        .collect::<std::result::Result<Vec<_>, _>>()
        .ok()?;

    String::from_utf8(bytes).ok()
}

fn snippet_from_body(body: &str) -> String {
    body.split_whitespace()
        .take(32)
        .collect::<Vec<_>>()
        .join(" ")
}

fn sanitize_remote_id(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
                ch
            } else {
                '-'
            }
        })
        .collect()
}

impl MailRemote for ImapSmtpRemote {
    fn list_mailboxes(&self) -> impl Future<Output = Result<Vec<RemoteMailbox>>> + Send {
        let account = self.account.clone();
        let plan = self.plan.clone();
        let secret_resolver = self.secret_resolver.clone();
        async move { list_imap_mailboxes(account, plan, secret_resolver).await }
    }

    fn fetch_delta(
        &self,
        mailbox: MailboxId,
        cursor: SyncCursor,
    ) -> impl Future<Output = Result<RemoteDelta>> + Send {
        let account = self.account.clone();
        let plan = self.plan.clone();
        let secret_resolver = self.secret_resolver.clone();
        async move { fetch_imap_delta(account, plan, secret_resolver, mailbox, cursor).await }
    }

    fn apply_ops(&self, ops: Vec<RemoteOp>) -> impl Future<Output = Result<()>> + Send {
        let account = self.account.clone();
        let plan = self.plan.clone();
        let secret_resolver = self.secret_resolver.clone();
        async move { apply_imap_ops(account, plan, secret_resolver, ops).await }
    }

    fn send_message(
        &self,
        message: OutgoingMessage,
    ) -> impl Future<Output = Result<SendResult>> + Send {
        let account = self.account.clone();
        let plan = self.plan.clone();
        let secret_resolver = self.secret_resolver.clone();
        async move { send_smtp_message(account, plan, secret_resolver, message).await }
    }

    fn fetch_attachment(
        &self,
        request: AttachmentFetchRequest,
    ) -> impl Future<Output = Result<AttachmentFetchResult>> + Send {
        let account = self.account.clone();
        let plan = self.plan.clone();
        let secret_resolver = self.secret_resolver.clone();
        async move { fetch_imap_attachment(account, plan, secret_resolver, request).await }
    }
}

impl MailRemote for GmailRemote {
    fn list_mailboxes(&self) -> impl Future<Output = Result<Vec<RemoteMailbox>>> + Send {
        let account = self.account.clone();
        let plan = self.plan.clone();
        let secret_resolver = self.secret_resolver.clone();
        async move { list_imap_mailboxes(account, plan, secret_resolver).await }
    }

    fn fetch_delta(
        &self,
        mailbox: MailboxId,
        cursor: SyncCursor,
    ) -> impl Future<Output = Result<RemoteDelta>> + Send {
        let account = self.account.clone();
        let plan = self.plan.clone();
        let secret_resolver = self.secret_resolver.clone();
        async move { fetch_imap_delta(account, plan, secret_resolver, mailbox, cursor).await }
    }

    fn apply_ops(&self, ops: Vec<RemoteOp>) -> impl Future<Output = Result<()>> + Send {
        let account = self.account.clone();
        let plan = self.plan.clone();
        let secret_resolver = self.secret_resolver.clone();
        async move { apply_imap_ops(account, plan, secret_resolver, ops).await }
    }

    fn send_message(
        &self,
        message: OutgoingMessage,
    ) -> impl Future<Output = Result<SendResult>> + Send {
        let account = self.account.clone();
        let plan = self.plan.clone();
        let secret_resolver = self.secret_resolver.clone();
        async move { send_smtp_message(account, plan, secret_resolver, message).await }
    }

    fn fetch_attachment(
        &self,
        request: AttachmentFetchRequest,
    ) -> impl Future<Output = Result<AttachmentFetchResult>> + Send {
        let account = self.account.clone();
        let plan = self.plan.clone();
        let secret_resolver = self.secret_resolver.clone();
        async move { fetch_imap_attachment(account, plan, secret_resolver, request).await }
    }
}

impl MailRemote for OutlookRemote {
    fn list_mailboxes(&self) -> impl Future<Output = Result<Vec<RemoteMailbox>>> + Send {
        let account = self.account.clone();
        let plan = self.plan.clone();
        let secret_resolver = self.secret_resolver.clone();
        async move { list_imap_mailboxes(account, plan, secret_resolver).await }
    }

    fn fetch_delta(
        &self,
        mailbox: MailboxId,
        cursor: SyncCursor,
    ) -> impl Future<Output = Result<RemoteDelta>> + Send {
        let account = self.account.clone();
        let plan = self.plan.clone();
        let secret_resolver = self.secret_resolver.clone();
        async move { fetch_imap_delta(account, plan, secret_resolver, mailbox, cursor).await }
    }

    fn apply_ops(&self, ops: Vec<RemoteOp>) -> impl Future<Output = Result<()>> + Send {
        let account = self.account.clone();
        let plan = self.plan.clone();
        let secret_resolver = self.secret_resolver.clone();
        async move { apply_imap_ops(account, plan, secret_resolver, ops).await }
    }

    fn send_message(
        &self,
        message: OutgoingMessage,
    ) -> impl Future<Output = Result<SendResult>> + Send {
        let account = self.account.clone();
        let plan = self.plan.clone();
        let secret_resolver = self.secret_resolver.clone();
        async move { send_smtp_message(account, plan, secret_resolver, message).await }
    }

    fn fetch_attachment(
        &self,
        request: AttachmentFetchRequest,
    ) -> impl Future<Output = Result<AttachmentFetchResult>> + Send {
        let account = self.account.clone();
        let plan = self.plan.clone();
        let secret_resolver = self.secret_resolver.clone();
        async move { fetch_imap_attachment(account, plan, secret_resolver, request).await }
    }
}

impl MailRemote for JmapRemote {
    fn list_mailboxes(&self) -> impl Future<Output = Result<Vec<RemoteMailbox>>> + Send {
        let account = self.account.clone();
        let plan = self.plan.clone();
        let secret_resolver = self.secret_resolver.clone();
        async move { list_jmap_mailboxes(account, plan, secret_resolver).await }
    }

    fn fetch_delta(
        &self,
        mailbox: MailboxId,
        cursor: SyncCursor,
    ) -> impl Future<Output = Result<RemoteDelta>> + Send {
        let account = self.account.clone();
        let plan = self.plan.clone();
        let secret_resolver = self.secret_resolver.clone();
        async move { fetch_jmap_delta(account, plan, secret_resolver, mailbox, cursor).await }
    }

    fn apply_ops(&self, ops: Vec<RemoteOp>) -> impl Future<Output = Result<()>> + Send {
        let account = self.account.clone();
        let plan = self.plan.clone();
        let secret_resolver = self.secret_resolver.clone();
        async move { apply_jmap_ops(account, plan, secret_resolver, ops).await }
    }

    fn send_message(
        &self,
        message: OutgoingMessage,
    ) -> impl Future<Output = Result<SendResult>> + Send {
        let account = self.account.clone();
        let plan = self.plan.clone();
        let secret_resolver = self.secret_resolver.clone();
        async move { send_jmap_message(account, plan, secret_resolver, message).await }
    }

    fn fetch_attachment(
        &self,
        request: AttachmentFetchRequest,
    ) -> impl Future<Output = Result<AttachmentFetchResult>> + Send {
        let account = self.account.clone();
        let plan = self.plan.clone();
        let secret_resolver = self.secret_resolver.clone();
        async move { fetch_jmap_attachment(account, plan, secret_resolver, request).await }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use courier_proto::{AccountId, AuthType};

    #[test]
    fn configured_remote_selects_generic_imap() {
        let account = account_config(ProviderKind::GenericImap);
        let remote = ConfiguredRemote::from_account_config(account.clone());

        match remote {
            ConfiguredRemote::ImapSmtp(remote) => {
                assert_eq!(remote.account().id, account.id);
                assert_eq!(remote.account().imap_host, "imap.example.test");
                assert_eq!(remote.account().smtp_host, "smtp.example.test");
            }
            other => panic!("expected imap/smtp remote, got {other:?}"),
        }
    }

    #[test]
    fn configured_remote_selects_provider_specific_variants() {
        assert!(matches!(
            ConfiguredRemote::from_account_config(account_config(ProviderKind::Gmail)),
            ConfiguredRemote::Gmail(_)
        ));
        assert!(matches!(
            ConfiguredRemote::from_account_config(account_config(ProviderKind::Outlook)),
            ConfiguredRemote::Outlook(_)
        ));
        assert!(matches!(
            ConfiguredRemote::from_account_config(account_config(ProviderKind::Jmap)),
            ConfiguredRemote::Jmap(_)
        ));
    }

    #[test]
    fn generic_imap_plan_uses_account_endpoints() {
        let account = account_config(ProviderKind::GenericImap);
        let plan = ProtocolConnectionPlan::from_account(&account).expect("connection plan");

        assert!(matches!(plan.transport, ProtocolTransport::ImapSmtp));
        assert_eq!(
            plan.imap_endpoint.as_ref().expect("imap endpoint").host,
            "imap.example.test"
        );
        assert_eq!(
            plan.smtp_endpoint.as_ref().expect("smtp endpoint").host,
            "smtp.example.test"
        );
        assert!(!plan.requires_oauth2());
    }

    #[test]
    fn gmail_plan_supports_app_password_and_oauth2() {
        let mut oauth_account = account_config(ProviderKind::Gmail);
        oauth_account.auth_type = AuthType::OAuth2;
        let oauth_plan = ProtocolConnectionPlan::from_account(&oauth_account).expect("gmail oauth");

        assert!(matches!(
            oauth_plan.transport,
            ProtocolTransport::GmailImapSmtp
        ));
        assert!(oauth_plan.requires_oauth2());
        assert_eq!(
            oauth_plan.imap_endpoint.as_ref().expect("gmail imap").host,
            "imap.gmail.com"
        );

        let mut app_password_account = account_config(ProviderKind::Gmail);
        app_password_account.auth_type = AuthType::Password;
        let pw_plan =
            ProtocolConnectionPlan::from_account(&app_password_account).expect("gmail app pw");
        assert!(matches!(
            pw_plan.transport,
            ProtocolTransport::GmailImapSmtp
        ));
        assert!(!pw_plan.requires_oauth2());
    }

    #[test]
    fn rustls_connector_initializes_and_parses_server_names() {
        let _connector = tls::shared_rustls_connector();
        assert!(tls::parse_tls_server_name("imap.example.test").is_ok());
        assert!(tls::parse_tls_server_name("imap.example.test.").is_ok());
        assert!(tls::parse_tls_server_name("127.0.0.1").is_ok());
        assert!(tls::parse_tls_server_name("[::1]").is_ok());
        assert!(tls::parse_tls_server_name("").is_err());
    }

    #[test]
    fn imap_windowed_uid_selection_and_sequence_formatting() {
        let all_uids: Vec<u32> = (1..=250).collect();
        let initial = SyncCursor::default();
        let initial_selected = imap::select_uids_to_fetch(&all_uids, &initial, 7, 100);
        assert_eq!(initial_selected.len(), 100);
        assert_eq!(initial_selected.first(), Some(&151));
        assert_eq!(initial_selected.last(), Some(&250));

        let incremental = SyncCursor {
            uid_validity: 7,
            last_uid: 245,
            highest_modseq: None,
            sync_state: None,
        };
        let next_selected = imap::select_uids_to_fetch(&all_uids, &incremental, 7, 100);
        assert_eq!(next_selected, vec![246, 247, 248, 249, 250]);

        assert_eq!(
            imap::format_uid_sequence_set(&[1, 2, 3, 5, 8, 9, 10, 12]),
            "1:3,5,8:10,12"
        );
    }

    #[test]
    fn imap_threading_and_timestamp_prefer_rfc5322_references_and_internal_date() {
        let root_headers = courier_mime::ParsedHeaders {
            subject: "Q1 Plan".to_string(),
            from: "a@example.test".to_string(),
            to: vec!["b@example.test".to_string()],
            message_id: Some("root-msg@example.test".to_string()),
            in_reply_to: None,
            references: Vec::new(),
            date: None,
            timestamp: Some(1_700_000_100),
        };
        let reply_headers = courier_mime::ParsedHeaders {
            subject: "Re: Q1 Plan".to_string(),
            from: "b@example.test".to_string(),
            to: vec!["a@example.test".to_string()],
            message_id: Some("reply-2@example.test".to_string()),
            in_reply_to: Some("reply-1@example.test".to_string()),
            references: vec![
                "root-msg@example.test".to_string(),
                "reply-1@example.test".to_string(),
            ],
            date: None,
            timestamp: Some(1_700_000_200),
        };

        let root_thread = imap::derive_imap_thread_id("acc1", &root_headers, "imap:acc1:1:1");
        let reply_thread = imap::derive_imap_thread_id("acc1", &reply_headers, "imap:acc1:1:2");
        assert_eq!(root_thread, reply_thread);

        assert_eq!(
            imap::extract_message_timestamp(Some(1_700_000_500), Some(1_700_000_200)),
            1_700_000_500
        );
        assert_eq!(
            imap::extract_message_timestamp(None, Some(1_700_000_200)),
            1_700_000_200
        );
    }

    #[test]
    fn bodystructure_locates_nested_attachment_part_section() {
        use async_imap::imap_proto::types::{
            BodyContentCommon, BodyContentSinglePart, BodyStructure, ContentDisposition,
            ContentEncoding, ContentType,
        };
        use std::borrow::Cow;

        let structure = BodyStructure::Multipart {
            common: BodyContentCommon {
                ty: ContentType {
                    ty: Cow::Borrowed("multipart"),
                    subtype: Cow::Borrowed("mixed"),
                    params: None,
                },
                disposition: None,
                language: None,
                location: None,
            },
            bodies: vec![
                BodyStructure::Text {
                    common: BodyContentCommon {
                        ty: ContentType {
                            ty: Cow::Borrowed("text"),
                            subtype: Cow::Borrowed("plain"),
                            params: None,
                        },
                        disposition: None,
                        language: None,
                        location: None,
                    },
                    other: BodyContentSinglePart {
                        id: None,
                        md5: None,
                        description: None,
                        transfer_encoding: ContentEncoding::SevenBit,
                        octets: 42,
                    },
                    lines: 2,
                    extension: None,
                },
                BodyStructure::Basic {
                    common: BodyContentCommon {
                        ty: ContentType {
                            ty: Cow::Borrowed("application"),
                            subtype: Cow::Borrowed("pdf"),
                            params: Some(vec![(
                                Cow::Borrowed("name"),
                                Cow::Borrowed("invoice.pdf"),
                            )]),
                        },
                        disposition: Some(ContentDisposition {
                            ty: Cow::Borrowed("attachment"),
                            params: Some(vec![(
                                Cow::Borrowed("filename"),
                                Cow::Borrowed("invoice.pdf"),
                            )]),
                        }),
                        language: None,
                        location: None,
                    },
                    other: BodyContentSinglePart {
                        id: None,
                        md5: None,
                        description: None,
                        transfer_encoding: ContentEncoding::Base64,
                        octets: 1200,
                    },
                    extension: None,
                },
            ],
            extension: None,
        };

        let matched = imap::find_matching_bodystructure_part(&structure, "invoice.pdf", 900)
            .expect("matching pdf part");
        assert_eq!(matched.section_spec(), "2");
        assert_eq!(matched.transfer_encoding, "base64");
    }

    #[test]
    fn imap_append_sent_policy_skips_auto_saving_providers_and_selects_sent_mailbox() {
        let generic = account_config(ProviderKind::GenericImap);
        let generic_plan = ProtocolConnectionPlan::from_account(&generic).expect("generic plan");
        assert!(should_append_sent_copy_via_imap(&generic, &generic_plan));

        let gmail = account_config(ProviderKind::Gmail);
        let gmail_plan = ProtocolConnectionPlan::from_account(&gmail).expect("gmail plan");
        assert!(!should_append_sent_copy_via_imap(&gmail, &gmail_plan));

        let mut manual_gmail = account_config(ProviderKind::GenericImap);
        manual_gmail.imap_host = "imap.gmail.com".to_string();
        let manual_gmail_plan =
            ProtocolConnectionPlan::from_account(&manual_gmail).expect("manual gmail plan");
        assert!(!should_append_sent_copy_via_imap(
            &manual_gmail,
            &manual_gmail_plan
        ));

        let mailboxes = vec![
            ("INBOX".to_string(), MailboxRole::Inbox),
            ("Sent Messages".to_string(), MailboxRole::Sent),
            ("Trash".to_string(), MailboxRole::Trash),
        ];
        assert_eq!(imap::select_sent_mailbox_name(&mailboxes), "Sent Messages");
        assert_eq!(imap::select_sent_mailbox_name(&[]), "Sent");
    }

    fn account_config(provider: ProviderKind) -> AccountConfig {
        AccountConfig {
            id: AccountId("account:test".to_string()),
            email: "test@example.test".to_string(),
            provider,
            imap_host: "imap.example.test".to_string(),
            imap_port: 993,
            smtp_host: "smtp.example.test".to_string(),
            smtp_port: 587,
            auth_type: AuthType::Password,
            oauth_client_id: None,
        }
    }
}
