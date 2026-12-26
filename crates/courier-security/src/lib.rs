use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ammonia::{Builder, UrlRelative};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageLoadPolicy {
    BlockRemoteByDefault,
    LoadForMessage,
    TrustSender,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkClickPolicy {
    OpenSystemBrowser,
    ConfirmBeforeOpen,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AttachmentRisk {
    Low,
    Caution,
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentDecision {
    pub risk: AttachmentRisk,
    pub can_preview: bool,
    pub can_open: bool,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SanitizedHtml {
    pub html: String,
    pub blocked_remote_images: bool,
}

const BLOCKED_SENTINEL_PREFIX: &str = "__courier_blocked_remote_image_";

pub fn sanitize_email_html(input: &str) -> SanitizedHtml {
    sanitize_email_html_with_policy(input, false)
}

pub fn sanitize_email_html_with_policy(input: &str, allow_remote_images: bool) -> SanitizedHtml {
    let blocked_remote_images = Arc::new(AtomicBool::new(false));
    let blocked_flag = Arc::clone(&blocked_remote_images);

    let sentinel_token = unique_blocked_sentinel(input);
    let sentinel_url = Arc::new(format!("cid:{sentinel_token}"));
    let filter_sentinel_url = Arc::clone(&sentinel_url);

    let allowed_schemes: HashSet<&str> =
        HashSet::from(["http", "https", "mailto", "cid", "attachment"]);

    let mut builder = Builder::default();
    builder
        .add_tags(&["label", "main", "section", "tfoot"])
        .rm_tags(&["area", "map"])
        .add_clean_content_tags(&["embed", "iframe", "noscript", "object", "svg"])
        .add_generic_attributes(&["aria-hidden", "class", "hidden", "id"])
        .add_tag_attributes("img", &["data-courier-remote-image"])
        .add_tag_attributes("td", &["colspan", "rowspan"])
        .add_tag_attributes("th", &["colspan", "rowspan"])
        .rm_tag_attributes("blockquote", &["cite"])
        .rm_tag_attributes("del", &["cite"])
        .rm_tag_attributes("ins", &["cite"])
        .rm_tag_attributes("q", &["cite"])
        .url_schemes(allowed_schemes)
        .url_relative(UrlRelative::PassThrough)
        .attribute_filter(move |element, attribute, value| {
            filter_html_attribute(
                element,
                attribute,
                value,
                allow_remote_images,
                &blocked_flag,
                &filter_sentinel_url,
            )
        });

    let cleaned = builder.clean(input).to_string();
    let sentinel_attr = format!("src=\"{}\"", sentinel_url.as_str());
    let html = if blocked_remote_images.load(Ordering::Relaxed) {
        cleaned.replace(&sentinel_attr, "data-courier-remote-image=\"blocked\"")
    } else {
        cleaned
    };

    SanitizedHtml {
        html,
        blocked_remote_images: blocked_remote_images.load(Ordering::Relaxed),
    }
}

pub fn validate_external_link(url: &str) -> std::result::Result<String, String> {
    let trimmed = trim_ascii_controls_and_space(url);
    if trimmed.is_empty() {
        return Err("Link URL is empty".to_string());
    }
    if trimmed.chars().any(char::is_control) {
        return Err("Link URL contains invalid control characters".to_string());
    }
    if has_scheme_ignore_ascii_case(trimmed, "http://")
        || has_scheme_ignore_ascii_case(trimmed, "https://")
        || has_scheme_ignore_ascii_case(trimmed, "mailto:")
    {
        Ok(trimmed.to_string())
    } else {
        Err("Only http://, https://, and mailto: links can be opened externally".to_string())
    }
}

pub fn build_offline_sanitized_html_document(subject: &str, raw_html: &str) -> String {
    let sanitized = sanitize_email_html(raw_html);
    let safe_title = escape_html_text(if subject.trim().is_empty() {
        "Courier Safe Preview"
    } else {
        subject.trim()
    });
    let remote_banner = if sanitized.blocked_remote_images {
        "<div class=\"courier-banner\">Offline safe view: scripts and remote images are blocked.</div>"
    } else {
        "<div class=\"courier-banner\">Offline safe view: scripts and network requests are blocked.</div>"
    };

    format!(
        "<!DOCTYPE html>\n\
<html lang=\"en\">\n\
<head>\n\
<meta charset=\"utf-8\">\n\
<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none';\">\n\
<title>{safe_title}</title>\n\
<style>\n\
body {{ font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', sans-serif; line-height: 1.55; max-width: 860px; margin: 24px auto; padding: 0 20px; color: #1f2328; background: #ffffff; }}\n\
.courier-banner {{ font-size: 12px; color: #57606a; background: #f6f8fa; border: 1px solid #d0d7de; border-radius: 6px; padding: 8px 12px; margin-bottom: 16px; }}\n\
table {{ border-collapse: collapse; max-width: 100%; }}\n\
th, td {{ border: 1px solid #d0d7de; padding: 6px 10px; text-align: left; vertical-align: top; }}\n\
th {{ background: #f6f8fa; }}\n\
blockquote {{ margin: 8px 0; padding: 6px 12px; border-left: 3px solid #d0d7de; color: #57606a; }}\n\
pre, code {{ font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; background: #f6f8fa; border-radius: 4px; }}\n\
pre {{ padding: 10px 12px; overflow-x: auto; }}\n\
img[data-courier-remote-image=\"blocked\"] {{ display: inline-block; padding: 2px 6px; border: 1px dashed #d0d7de; color: #57606a; font-size: 12px; }}\n\
</style>\n\
</head>\n\
<body>\n\
{remote_banner}\n\
{}\n\
</body>\n\
</html>\n",
        sanitized.html
    )
}

fn escape_html_text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn redact_email(value: &str) -> String {
    match value.split_once('@') {
        Some((local, domain)) if !local.is_empty() => {
            let first = local.chars().next().unwrap_or('*');
            format!("{first}***@{domain}")
        }
        _ => "[redacted]".to_string(),
    }
}

pub fn redact_token(_: &str) -> &'static str {
    "[redacted-token]"
}

pub fn classify_attachment(filename: &str, mime_type: &str, size: u64) -> AttachmentDecision {
    let extension = filename
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    let mime_type = mime_type.to_ascii_lowercase();

    if is_blocked_extension(&extension) {
        return AttachmentDecision {
            risk: AttachmentRisk::Blocked,
            can_preview: false,
            can_open: false,
            reason: "Executable attachment blocked".to_string(),
        };
    }

    if is_caution_extension(&extension) || is_caution_mime(&mime_type) {
        return AttachmentDecision {
            risk: AttachmentRisk::Caution,
            can_preview: false,
            can_open: true,
            reason: "Review before opening".to_string(),
        };
    }

    let can_preview = is_previewable_mime(&mime_type) && size <= 10 * 1024 * 1024;
    AttachmentDecision {
        risk: AttachmentRisk::Low,
        can_preview,
        can_open: true,
        reason: if can_preview {
            "Preview available".to_string()
        } else {
            "Open with system app".to_string()
        },
    }
}

fn unique_blocked_sentinel(input: &str) -> String {
    let mut nonce = 0u64;
    loop {
        let candidate = format!("{BLOCKED_SENTINEL_PREFIX}{nonce}__");
        if !input.contains(&candidate) {
            return candidate;
        }
        nonce = nonce.saturating_add(1);
    }
}

fn filter_html_attribute<'u>(
    element: &str,
    attribute: &str,
    value: &'u str,
    allow_remote_images: bool,
    blocked_remote_images: &AtomicBool,
    sentinel_url: &str,
) -> Option<Cow<'u, str>> {
    match (element, attribute) {
        ("a", "href") => {
            let trimmed = trim_ascii_controls_and_space(value);
            if has_scheme_ignore_ascii_case(trimmed, "http://")
                || has_scheme_ignore_ascii_case(trimmed, "https://")
                || has_scheme_ignore_ascii_case(trimmed, "mailto:")
            {
                Some(Cow::Borrowed(trimmed))
            } else {
                None
            }
        }
        ("img", "src") => {
            let trimmed = trim_ascii_controls_and_space(value);
            if trimmed.contains(BLOCKED_SENTINEL_PREFIX) {
                return None;
            }
            if is_remote_image_url(trimmed) {
                if allow_remote_images {
                    if let Some(rest) = trimmed.strip_prefix("//") {
                        return Some(Cow::Owned(format!("https://{rest}")));
                    }
                    return Some(Cow::Borrowed(trimmed));
                }
                blocked_remote_images.store(true, Ordering::Relaxed);
                return Some(Cow::Owned(sentinel_url.to_string()));
            }
            if has_scheme_ignore_ascii_case(trimmed, "cid:")
                || has_scheme_ignore_ascii_case(trimmed, "attachment:")
                || is_safe_attachment_filename(trimmed)
            {
                Some(Cow::Borrowed(trimmed))
            } else {
                None
            }
        }
        ("img", "data-courier-remote-image") => {
            if value == "blocked" {
                Some(Cow::Borrowed(value))
            } else {
                None
            }
        }
        _ => Some(Cow::Borrowed(value)),
    }
}

fn trim_ascii_controls_and_space(value: &str) -> &str {
    value.trim_matches(|ch: char| ch.is_ascii_whitespace() || ch.is_ascii_control())
}

fn has_scheme_ignore_ascii_case(value: &str, prefix: &str) -> bool {
    value
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn is_remote_image_url(value: &str) -> bool {
    has_scheme_ignore_ascii_case(value, "http://")
        || has_scheme_ignore_ascii_case(value, "https://")
        || value.starts_with("//")
}

fn is_safe_attachment_filename(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('.')
        && !value.contains("..")
        && !value.contains('/')
        && !value.contains('\\')
        && !value.contains(':')
}

fn is_blocked_extension(extension: &str) -> bool {
    matches!(
        extension,
        "exe"
            | "msi"
            | "bat"
            | "cmd"
            | "com"
            | "scr"
            | "ps1"
            | "vbs"
            | "js"
            | "jar"
            | "sh"
            | "app"
            | "dmg"
    )
}

fn is_caution_extension(extension: &str) -> bool {
    matches!(
        extension,
        "zip" | "rar" | "7z" | "tar" | "gz" | "docm" | "xlsm" | "pptm"
    )
}

fn is_caution_mime(mime_type: &str) -> bool {
    mime_type.contains("application/zip")
        || mime_type.contains("application/x-7z")
        || mime_type.contains("application/x-rar")
        || mime_type.contains("application/vnd.ms-excel.sheet.macroenabled")
        || mime_type.contains("application/vnd.ms-word.document.macroenabled")
}

fn is_previewable_mime(mime_type: &str) -> bool {
    mime_type.starts_with("text/")
        || mime_type == "application/pdf"
        || mime_type == "image/png"
        || mime_type == "image/jpeg"
        || mime_type == "image/gif"
        || mime_type == "image/webp"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizer_removes_active_content_and_blocks_remote_images() {
        let sanitized = sanitize_email_html(
            r#"<p onclick="x()">Hi</p><script>alert(1)</script><img src="https://example.test/a.png">"#,
        );

        assert!(!sanitized.html.contains("script"));
        assert!(!sanitized.html.contains("onclick"));
        assert!(!sanitized.html.contains("https://example.test/a.png"));
        assert!(
            sanitized
                .html
                .contains("data-courier-remote-image=\"blocked\"")
        );
        assert!(sanitized.blocked_remote_images);
    }

    #[test]
    fn sanitizer_blocks_obfuscated_xss_and_protocol_relative_images() {
        let sanitized = sanitize_email_html(
            r#"<scr<script>ipt>alert(1)</script><svg onload="alert(1)"><text>x</text></svg><img src="&#104;ttps://example.test/entity.png"><img src="//example.test/proto.png"><img src="cid:inline-1@example.test">"#,
        );

        assert!(!sanitized.html.to_ascii_lowercase().contains("<script"));
        assert!(!sanitized.html.to_ascii_lowercase().contains("onload"));
        assert!(!sanitized.html.contains("<svg"));
        assert!(!sanitized.html.contains("example.test/entity.png"));
        assert!(!sanitized.html.contains("example.test/proto.png"));
        assert!(sanitized.html.contains("cid:inline-1@example.test"));
        assert!(sanitized.blocked_remote_images);
    }

    #[test]
    fn sanitizer_preserves_table_spans_and_quote_markers() {
        let sanitized = sanitize_email_html(
            r#"<div class="gmail_quote" id="q1"><table><thead><tr><th colspan="2">Summary</th></tr></thead><tbody><tr><td rowspan="3">Item</td><td>Value</td></tr></tbody><tfoot><tr><td colspan="2">End</td></tr></tfoot></table></div>"#,
        );

        assert!(sanitized.html.contains("class=\"gmail_quote\""));
        assert!(sanitized.html.contains("colspan=\"2\""));
        assert!(sanitized.html.contains("rowspan=\"3\""));
        assert!(sanitized.html.contains("<tfoot>"));
    }

    #[test]
    fn sanitizer_keeps_safe_links_and_removes_javascript_links() {
        let sanitized = sanitize_email_html(
            r#"<a href="https://example.test">ok</a><a href="javascript:alert(1)">bad</a><a href="data:text/html,bad">data</a>"#,
        );

        assert!(sanitized.html.contains("https://example.test"));
        assert!(!sanitized.html.contains("javascript:"));
        assert!(!sanitized.html.contains("data:text/html"));
    }

    #[test]
    fn sanitizer_handles_quoted_attributes_with_spaces() {
        let sanitized = sanitize_email_html(
            r#"<p style="color: red" onclick="alert with spaces" title="safe title">Hi</p>"#,
        );

        assert!(sanitized.html.contains("title=\"safe title\""));
        assert!(!sanitized.html.contains("style"));
        assert!(!sanitized.html.contains("onclick"));
        assert!(!sanitized.html.contains("alert with spaces"));
    }

    #[test]
    fn sanitizer_rejects_local_path_traversal_images() {
        let sanitized = sanitize_email_html(
            r#"<img src="/SANDBOX_TARGET/secret.png"><img src="../secret.png"><img src="logo.png">"#,
        );

        assert!(!sanitized.html.contains("/SANDBOX_TARGET/secret.png"));
        assert!(!sanitized.html.contains("../secret.png"));
        assert!(sanitized.html.contains("src=\"logo.png\""));
        assert!(!sanitized.blocked_remote_images);
    }

    #[test]
    fn attachment_policy_blocks_executables() {
        let decision = classify_attachment("invoice.exe", "application/octet-stream", 42);

        assert_eq!(decision.risk, AttachmentRisk::Blocked);
        assert!(!decision.can_open);
        assert!(!decision.can_preview);
    }

    #[test]
    fn attachment_policy_allows_safe_previewable_files() {
        let decision = classify_attachment("note.txt", "text/plain", 42);

        assert_eq!(decision.risk, AttachmentRisk::Low);
        assert!(decision.can_open);
        assert!(decision.can_preview);
    }

    #[test]
    fn sanitizer_policy_allows_remote_images_when_explicitly_enabled() {
        let allowed = sanitize_email_html_with_policy(
            r#"<script>alert(1)</script><img src="https://example.test/banner.png">"#,
            true,
        );

        assert!(!allowed.blocked_remote_images);
        assert!(!allowed.html.contains("script"));
        assert!(allowed.html.contains("https://example.test/banner.png"));
    }

    #[test]
    fn external_link_validation_and_offline_html_document() {
        assert_eq!(
            validate_external_link("  https://example.test/path  ").expect("https valid"),
            "https://example.test/path"
        );
        assert!(validate_external_link("mailto:team@example.test").is_ok());
        assert!(validate_external_link("javascript:alert(1)").is_err());
        assert!(validate_external_link("file:///etc/hosts").is_err());

        let doc = build_offline_sanitized_html_document(
            "Invoice <2026>",
            r#"<script>alert(1)</script><p>Total: $10</p><img src="https://example.test/t.gif">"#,
        );
        assert!(doc.contains("Content-Security-Policy"));
        assert!(doc.contains("default-src 'none'"));
        assert!(doc.contains("<title>Invoice &lt;2026&gt;</title>"));
        assert!(!doc.contains("<script"));
        assert!(!doc.contains("https://example.test/t.gif"));
        assert!(doc.contains("data-courier-remote-image=\"blocked\""));
    }

    #[test]
    fn attachment_policy_marks_archives_for_review() {
        let decision = classify_attachment("payload.zip", "application/zip", 42);

        assert_eq!(decision.risk, AttachmentRisk::Caution);
        assert!(decision.can_open);
        assert!(!decision.can_preview);
    }
}
