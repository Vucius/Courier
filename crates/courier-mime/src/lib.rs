use courier_proto::AttachmentId;
use mail_parser::{HeaderName, Mailbox, MessageParser, MessagePart, PartFlags, PartKind, PartRole};
use serde::{Deserialize, Serialize};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("message is missing a MIME body")]
    MissingBody,
    #[error("invalid multipart boundary: {0}")]
    InvalidBoundary(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BodyKind {
    PlainText,
    Html,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedBody {
    pub kind: BodyKind,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedAttachment {
    pub id: AttachmentId,
    pub filename: String,
    pub mime_type: String,
    pub content_id: Option<String>,
    pub inline: bool,
    pub size: u64,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedMessage {
    pub headers: ParsedHeaders,
    pub body: ParsedBody,
    pub attachments: Vec<ParsedAttachment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedHeaders {
    pub subject: String,
    pub from: String,
    pub to: Vec<String>,
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub date: Option<String>,
    pub timestamp: Option<i64>,
}

pub fn parse_rfc822(raw: &[u8]) -> Result<ParsedMessage> {
    let message = MessageParser::new().parse(raw).ok_or(Error::MissingBody)?;
    let root = message.root();

    if root.root_part().flags().contains(PartFlags::NO_BLANK_LINE) {
        return Err(Error::MissingBody);
    }

    if let Some(empty_multipart) = root.parts().find(|part| {
        let is_multipart_ct = part
            .content_type()
            .is_some_and(|ct| ct.ctype().eq_ignore_ascii_case("multipart"));
        (part.is_multipart() || is_multipart_ct)
            && part
                .boundary()
                .is_none_or(|boundary| boundary.trim().is_empty())
    }) {
        let media_type = part_mime_type(empty_multipart);
        return Err(Error::InvalidBoundary(media_type));
    }

    let headers = extract_headers(&root);
    let plain = collect_body_text(
        root.text_body()
            .filter(|part| matches!(part.kind(), PartKind::Text) && !part.is_attachment()),
    );
    let html = collect_body_text(
        root.html_body()
            .filter(|part| matches!(part.kind(), PartKind::Html) && !part.is_attachment()),
    );

    let mut attachments = Vec::new();
    for part in root.parts() {
        if part.is_multipart() {
            continue;
        }
        if !(part.is_attachment() || matches!(part.role(), PartRole::MediaBody)) {
            continue;
        }

        let index = attachments.len().saturating_add(1);
        let filename = extract_attachment_filename(part, index);
        let id = AttachmentId(format!(
            "attachment:{index}:{}",
            sanitize_attachment_id(&filename)
        ));
        let data = part.decoded().into_owned();
        let size = data.len() as u64;

        attachments.push(ParsedAttachment {
            id,
            filename,
            mime_type: part_mime_type(part),
            content_id: part
                .content_id()
                .map(|cid| cid.trim().trim_matches(['<', '>']).to_string())
                .filter(|cid| !cid.is_empty()),
            inline: part.is_inline(),
            size,
            data,
        });
    }

    Ok(ParsedMessage {
        headers,
        body: choose_display_body(plain, html),
        attachments,
    })
}

pub fn choose_display_body(plain: Option<String>, html: Option<String>) -> ParsedBody {
    if let Some(html) = html {
        ParsedBody {
            kind: BodyKind::Html,
            content: html,
        }
    } else {
        ParsedBody {
            kind: BodyKind::PlainText,
            content: plain.unwrap_or_default(),
        }
    }
}

pub fn decode_transfer_encoding(raw: &[u8], transfer_encoding: &str) -> Vec<u8> {
    let encoding = transfer_encoding.trim();
    if encoding.is_empty()
        || encoding.eq_ignore_ascii_case("7bit")
        || encoding.eq_ignore_ascii_case("8bit")
        || encoding.eq_ignore_ascii_case("binary")
    {
        return raw.to_vec();
    }

    let mut synthetic = Vec::with_capacity(encoding.len() + raw.len() + 32);
    synthetic.extend_from_slice(b"Content-Transfer-Encoding: ");
    synthetic.extend_from_slice(encoding.as_bytes());
    synthetic.extend_from_slice(b"\r\n\r\n");
    synthetic.extend_from_slice(raw);

    MessageParser::new()
        .parse(&synthetic)
        .map(|message| message.root_part().decoded().into_owned())
        .unwrap_or_else(|| raw.to_vec())
}

fn extract_headers(root: &mail_parser::MessageRef<'_>) -> ParsedHeaders {
    let subject = root.subject().unwrap_or_default().to_string();

    let from = root
        .from()
        .map(|list| {
            list.mailboxes()
                .filter_map(format_mailbox)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|formatted| !formatted.is_empty())
        .or_else(|| raw_header_fallback(root, HeaderName::From))
        .unwrap_or_default();

    let mut to = root
        .to()
        .map(|list| {
            list.mailboxes()
                .filter_map(format_mailbox)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if to.is_empty()
        && let Some(raw_to) = raw_header_fallback(root, HeaderName::To)
    {
        to.push(raw_to);
    }

    let message_id = root
        .message_id()
        .map(|value| value.trim().trim_matches(['<', '>']).to_string())
        .filter(|value| !value.is_empty());

    let in_reply_to = root.in_reply_to().and_then(|list| {
        list.iter()
            .map(|value| value.trim().trim_matches(['<', '>']).to_string())
            .find(|value| !value.is_empty())
    });

    let references = root
        .references()
        .map(|list| {
            list.iter()
                .map(|value| value.trim().trim_matches(['<', '>']).to_string())
                .filter(|value| !value.is_empty())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let parsed_date = root.date();
    let timestamp = parsed_date.map(|dt| dt.to_timestamp());
    let date = parsed_date
        .map(|dt| dt.to_rfc822())
        .or_else(|| raw_header_fallback(root, HeaderName::Date));

    ParsedHeaders {
        subject,
        from,
        to,
        message_id,
        in_reply_to,
        references,
        date,
        timestamp,
    }
}

fn raw_header_fallback(
    root: &mail_parser::MessageRef<'_>,
    header_name: HeaderName,
) -> Option<String> {
    let raw = root.headers().get(header_name)?.raw_value();
    let text = String::from_utf8_lossy(raw).trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn format_mailbox(mailbox: Mailbox<'_>) -> Option<String> {
    let name = mailbox
        .name()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let address = mailbox
        .address()
        .map(str::trim)
        .filter(|value| !value.is_empty());

    match (name, address) {
        (Some(name), Some(address)) => Some(format!("{name} <{address}>")),
        (None, Some(address)) => Some(address.to_string()),
        (Some(name), None) => Some(name.to_string()),
        (None, None) => None,
    }
}

fn collect_body_text<'m>(parts: impl Iterator<Item = MessagePart<'m>>) -> Option<String> {
    let mut collected = Vec::new();
    for part in parts {
        if let Some(text) = part.text() {
            collected.push(
                text.trim_start_matches('\u{feff}')
                    .trim_end_matches(['\r', '\n'])
                    .to_string(),
            );
        }
    }

    if collected.is_empty() {
        None
    } else {
        Some(collected.join("\n"))
    }
}

fn extract_attachment_filename(part: MessagePart<'_>, index: usize) -> String {
    part.attachment_name()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            part.nested()
                .and_then(|nested| nested.subject())
                .map(str::trim)
                .filter(|subject| !subject.is_empty())
                .map(|subject| format!("{subject}.eml"))
        })
        .unwrap_or_else(|| match part.kind() {
            PartKind::Message(_) => format!("message-{index}.eml"),
            _ => format!("attachment-{index}"),
        })
}

fn part_mime_type(part: MessagePart<'_>) -> String {
    if let Some(content_type) = part.content_type() {
        let ctype = content_type.ctype().trim();
        if !ctype.is_empty() {
            return match content_type
                .subtype()
                .map(str::trim)
                .filter(|subtype| !subtype.is_empty())
            {
                Some(subtype) => format!(
                    "{}/{}",
                    ctype.to_ascii_lowercase(),
                    subtype.to_ascii_lowercase()
                ),
                None => ctype.to_ascii_lowercase(),
            };
        }
    }

    match part.kind() {
        PartKind::Html => "text/html".to_string(),
        PartKind::Text => "text/plain".to_string(),
        PartKind::Message(_) => "message/rfc822".to_string(),
        _ => "application/octet-stream".to_string(),
    }
}

fn sanitize_attachment_id(value: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_simple_quoted_printable_text() {
        let parsed = parse_rfc822(
            b"Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nHello=2C Courier=21\r\n",
        )
        .expect("parse message");

        assert_eq!(parsed.body.kind, BodyKind::PlainText);
        assert_eq!(parsed.headers.subject, "");
        assert_eq!(parsed.body.content, "Hello, Courier!");
        assert!(parsed.attachments.is_empty());
    }

    #[test]
    fn prefers_html_from_multipart_alternative() {
        let raw = br#"Subject: Alternative
Message-ID: <alt@example.test>
To: you@example.test, team@example.test
Content-Type: multipart/alternative; boundary="alt"

--alt
Content-Type: text/plain

Plain body
--alt
Content-Type: text/html

<p>HTML body</p>
--alt--
"#;

        let parsed = parse_rfc822(raw).expect("parse message");

        assert_eq!(parsed.body.kind, BodyKind::Html);
        assert_eq!(parsed.body.content, "<p>HTML body</p>");
        assert_eq!(parsed.headers.subject, "Alternative");
        assert_eq!(
            parsed.headers.message_id,
            Some("alt@example.test".to_string())
        );
        assert_eq!(
            parsed.headers.to,
            vec![
                "you@example.test".to_string(),
                "team@example.test".to_string()
            ]
        );
    }

    #[test]
    fn extracts_attachment_metadata_and_data() {
        let raw = br#"Content-Type: multipart/mixed; boundary="mix"

--mix
Content-Type: text/plain

See attached.
--mix
Content-Type: application/pdf; name="report.pdf"
Content-Disposition: attachment; filename="report.pdf"
Content-Transfer-Encoding: base64

JVBERg==
--mix--
"#;

        let parsed = parse_rfc822(raw).expect("parse message");

        assert_eq!(parsed.body.content, "See attached.");
        assert_eq!(parsed.attachments.len(), 1);
        assert_eq!(parsed.attachments[0].filename, "report.pdf");
        assert_eq!(parsed.attachments[0].mime_type, "application/pdf");
        assert_eq!(parsed.attachments[0].size, 4);
        assert_eq!(parsed.attachments[0].data, b"%PDF");
    }

    #[test]
    fn handles_folded_headers_and_rfc5987_filename() {
        let raw = br#"Content-Type: application/octet-stream
Content-Disposition: attachment;
 filename*=utf-8''report%20final.txt
Content-Transfer-Encoding: base64

SGVsbG8=
"#;

        let parsed = parse_rfc822(raw).expect("parse message");

        assert_eq!(parsed.body.content, "");
        assert_eq!(parsed.attachments.len(), 1);
        assert_eq!(parsed.attachments[0].filename, "report final.txt");
        assert_eq!(parsed.attachments[0].data, b"Hello");
    }

    #[test]
    fn decodes_rfc2047_headers_gbk_charset_and_inline_cid_images() {
        let mut raw = Vec::new();
        raw.extend_from_slice(
            b"From: =?UTF-8?B?5byg5LiJ?= <zhangsan@example.test>\r\n\
              To: \"Doe, Jane\" <jane@example.test>\r\n\
              Subject: =?UTF-8?B?5rWL6K+V6YKu5Lu2?=\r\n\
              Content-Type: multipart/related; boundary=\"rel\"\r\n\r\n\
              --rel\r\n\
              Content-Type: text/plain; charset=gbk\r\n\r\n",
        );
        // "你好" in GBK: 0xC4, 0xE3, 0xBA, 0xC3
        raw.extend_from_slice(&[0xC4, 0xE3, 0xBA, 0xC3]);
        raw.extend_from_slice(
            b"\r\n--rel\r\n\
              Content-Type: image/png; name=\"logo.png\"\r\n\
              Content-Disposition: inline; filename=\"logo.png\"\r\n\
              Content-ID: <logo@example.test>\r\n\
              Content-Transfer-Encoding: base64\r\n\r\n\
              iVBORw==\r\n\
              --rel--\r\n",
        );

        let parsed = parse_rfc822(&raw).expect("parse gbk and cid message");

        assert_eq!(parsed.headers.from, "张三 <zhangsan@example.test>");
        assert_eq!(
            parsed.headers.to,
            vec!["Doe, Jane <jane@example.test>".to_string()]
        );
        assert_eq!(parsed.headers.subject, "测试邮件");
        assert_eq!(parsed.body.kind, BodyKind::PlainText);
        assert_eq!(parsed.body.content, "你好");
        assert_eq!(parsed.attachments.len(), 1);
        assert!(parsed.attachments[0].inline);
        assert_eq!(
            parsed.attachments[0].content_id.as_deref(),
            Some("logo@example.test")
        );
    }

    #[test]
    fn extracts_nested_rfc822_forwarded_message_as_attachment() {
        let raw = br#"Subject: Fwd: Quarterly update
Content-Type: multipart/mixed; boundary="outer"

--outer
Content-Type: text/plain

Forwarded below.
--outer
Content-Type: message/rfc822

From: inner@example.test
Subject: Quarterly update
Content-Type: text/plain

Inner content
--outer--
"#;

        let parsed = parse_rfc822(raw).expect("parse nested rfc822");

        assert_eq!(parsed.body.content, "Forwarded below.");
        assert_eq!(parsed.attachments.len(), 1);
        assert_eq!(parsed.attachments[0].mime_type, "message/rfc822");
        assert_eq!(parsed.attachments[0].filename, "Quarterly update.eml");
    }

    #[test]
    fn extracts_threading_headers_timestamp_and_decodes_parts() {
        let raw = b"From: alice@example.test\r\n\
            Date: Fri, 25 Dec 2026 09:00:00 +0000\r\n\
            Message-ID: <reply-2@example.test>\r\n\
            In-Reply-To: <reply-1@example.test>\r\n\
            References: <root@example.test> <reply-1@example.test>\r\n\
            Subject: Re: Roadmap\r\n\r\n\
            Sounds good.\r\n";

        let parsed = parse_rfc822(raw).expect("parse threading headers");

        assert_eq!(
            parsed.headers.message_id.as_deref(),
            Some("reply-2@example.test")
        );
        assert_eq!(
            parsed.headers.in_reply_to.as_deref(),
            Some("reply-1@example.test")
        );
        assert_eq!(
            parsed.headers.references,
            vec![
                "root@example.test".to_string(),
                "reply-1@example.test".to_string()
            ]
        );
        assert_eq!(parsed.headers.timestamp, Some(1_798_189_200));

        assert_eq!(decode_transfer_encoding(b"JVBERg==", "base64"), b"%PDF");
        assert_eq!(
            decode_transfer_encoding(b"Hello=2C=20world=21", "quoted-printable"),
            b"Hello, world!"
        );
        assert_eq!(decode_transfer_encoding(b"raw-bytes", "8bit"), b"raw-bytes");
    }
}
