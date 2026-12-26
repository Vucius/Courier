use courier_proto::ProviderKind;

pub const PLACEHOLDER_CLIENT_ID: &str = "configure-client-id";

pub struct OAuthProviderConfig {
    pub client_id: &'static str,
}

fn get_default_config(provider: &ProviderKind) -> Option<OAuthProviderConfig> {
    match provider {
        ProviderKind::Outlook => Some(OAuthProviderConfig {
            client_id: "81f526cb-b874-4663-a95a-41d5f48bb950",
        }),
        ProviderKind::Gmail => Some(OAuthProviderConfig {
            client_id: PLACEHOLDER_CLIENT_ID,
        }),
        _ => None,
    }
}

pub fn env_var_name(provider: &ProviderKind) -> &'static str {
    match provider {
        ProviderKind::Outlook => "COURIER_OUTLOOK_CLIENT_ID",
        ProviderKind::Gmail => "COURIER_GMAIL_CLIENT_ID",
        _ => "COURIER_OAUTH_CLIENT_ID",
    }
}

pub fn is_usable_client_id(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case(PLACEHOLDER_CLIENT_ID)
}

pub fn get_client_id(provider: &ProviderKind) -> String {
    std::env::var(env_var_name(provider))
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| is_usable_client_id(value))
        .or_else(|| get_default_config(provider).map(|cfg| cfg.client_id.to_string()))
        .unwrap_or_else(|| PLACEHOLDER_CLIENT_ID.to_string())
}

pub fn resolve_client_id(
    provider: &ProviderKind,
    configured_client_id: Option<&str>,
) -> Result<String, String> {
    if let Some(configured) = configured_client_id
        .map(str::trim)
        .filter(|value| is_usable_client_id(value))
    {
        return Ok(configured.to_string());
    }

    let candidate = get_client_id(provider);
    if is_usable_client_id(&candidate) {
        return Ok(candidate);
    }

    match provider {
        ProviderKind::Gmail => Err(
            "Gmail OAuth2 requires your own OAuth2 Client ID (BYOC) in Account Settings (or COURIER_GMAIL_CLIENT_ID), or switch Gmail auth to App Password."
                .to_string(),
        ),
        ProviderKind::Outlook => Err(
            "Outlook OAuth2 requires a valid OAuth2 Client ID in Account Settings (or COURIER_OUTLOOK_CLIENT_ID)."
                .to_string(),
        ),
        _ => Err(format!(
            "OAuth2 requires a valid Client ID in Account Settings (or {}).",
            env_var_name(provider)
        )),
    }
}
