use std::sync::{Arc, OnceLock};

pub(crate) fn shared_rustls_connector() -> tokio_rustls::TlsConnector {
    static TLS_CONFIG: OnceLock<Arc<tokio_rustls::rustls::ClientConfig>> = OnceLock::new();

    let config = TLS_CONFIG.get_or_init(|| {
        let mut root_store = tokio_rustls::rustls::RootCertStore::empty();
        let native_certs = rustls_native_certs::load_native_certs();
        for error in native_certs.errors {
            tracing::debug!(
                error = %error,
                "failed to load native root certificate entry"
            );
        }
        let (valid_native, invalid_native) =
            root_store.add_parsable_certificates(native_certs.certs);
        tracing::debug!(
            valid_native,
            invalid_native,
            "loaded platform root certificates into rustls store"
        );
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

        let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
        let client_config = tokio_rustls::rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("ring supports default TLS 1.2 and 1.3 protocol versions")
            .with_root_certificates(root_store)
            .with_no_client_auth();
        Arc::new(client_config)
    });

    tokio_rustls::TlsConnector::from(Arc::clone(config))
}

pub(crate) fn parse_tls_server_name(
    host: &str,
) -> std::result::Result<tokio_rustls::rustls::pki_types::ServerName<'static>, String> {
    let normalized = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_string();
    tokio_rustls::rustls::pki_types::ServerName::try_from(normalized)
        .map_err(|error| format!("invalid TLS server name '{host}': {error}"))
}

pub(crate) async fn connect_rustls_stream(
    host: &str,
    tcp: tokio::net::TcpStream,
) -> std::result::Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>, String> {
    let server_name = parse_tls_server_name(host)?;
    shared_rustls_connector()
        .connect(server_name, tcp)
        .await
        .map_err(|error| error.to_string())
}
