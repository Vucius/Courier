use courier_mime::{BodyKind, Error, decode_transfer_encoding, parse_rfc822};

#[test]
fn decodes_gbk_shift_jis_iso2022jp_utf16le_and_windows1252_bodies() {
    // 1. GBK ("中文测试")
    let mut gbk = b"From: sender@example.test\r\nSubject: GBK\r\nContent-Type: text/plain; charset=gbk\r\n\r\n".to_vec();
    gbk.extend_from_slice(&[0xD6, 0xD0, 0xCE, 0xC4, 0xB2, 0xE2, 0xCA, 0xD4]);
    let parsed_gbk = parse_rfc822(&gbk).expect("parse gbk");
    assert_eq!(parsed_gbk.body.kind, BodyKind::PlainText);
    assert_eq!(parsed_gbk.body.content, "中文测试");

    // 2. Shift_JIS ("こんにちは")
    let mut sjis = b"From: jp@example.test\r\nSubject: Shift_JIS\r\nContent-Type: text/plain; charset=shift_jis\r\n\r\n".to_vec();
    sjis.extend_from_slice(&[0x82, 0xB1, 0x82, 0xF1, 0x82, 0xC9, 0x82, 0xBF, 0x82, 0xCD]);
    let parsed_sjis = parse_rfc822(&sjis).expect("parse shift_jis");
    assert_eq!(parsed_sjis.body.content, "こんにちは");

    // 3. ISO-2022-JP ("日本語")
    let mut iso2022 = b"From: jp@example.test\r\nSubject: ISO-2022-JP\r\nContent-Type: text/plain; charset=iso-2022-jp\r\n\r\n".to_vec();
    iso2022.extend_from_slice(&[
        0x1B, 0x24, 0x42, 0x46, 0x7C, 0x4B, 0x5C, 0x38, 0x6C, 0x1B, 0x28, 0x42,
    ]);
    let parsed_iso = parse_rfc822(&iso2022).expect("parse iso-2022-jp");
    assert_eq!(parsed_iso.body.content, "日本語");

    // 4. UTF-16LE with BOM ("Hi!")
    let mut utf16 = b"From: utf16@example.test\r\nSubject: UTF-16\r\nContent-Type: text/plain; charset=utf-16le\r\n\r\n".to_vec();
    utf16.extend_from_slice(&[0xFF, 0xFE, b'H', 0x00, b'i', 0x00, b'!', 0x00]);
    let parsed_utf16 = parse_rfc822(&utf16).expect("parse utf-16le");
    assert_eq!(parsed_utf16.body.content, "Hi!");

    // 5. Windows-1252 ("Price: €10 “ok”")
    let mut cp1252 = b"From: eu@example.test\r\nSubject: CP1252\r\nContent-Type: text/plain; charset=windows-1252\r\n\r\n".to_vec();
    cp1252.extend_from_slice(&[
        b'P', b'r', b'i', b'c', b'e', b':', b' ', 0x80, b'1', b'0', b' ', 0x93, b'o', b'k', 0x94,
    ]);
    let parsed_cp1252 = parse_rfc822(&cp1252).expect("parse windows-1252");
    assert_eq!(parsed_cp1252.body.content, "Price: €10 “ok”");
}

#[test]
fn decodes_multi_word_rfc2047_headers_and_rfc2231_continuation_filenames() {
    let raw = br#"From: =?UTF-8?B?5p2O5Zub?= <lisi@example.test>
To: =?UTF-8?Q?Alex_Chen?= <alex@example.test>
Subject: =?UTF-8?B?56ys5LiA5q61?=
 =?UTF-8?Q?_=E7=AC=AC=E4=BA=8C=E6=AE=B5?=
Content-Type: multipart/mixed; boundary="b2231"

--b2231
Content-Type: text/plain; charset=utf-8

Report attached.
--b2231
Content-Type: application/pdf
Content-Disposition: attachment;
 filename*0*=utf-8''%E6%B5%8B%E8%AF%95;
 filename*1*=%E6%8A%A5%E5%91%8A.pdf
Content-Transfer-Encoding: base64

JVBER
i0xLjQK
--b2231--
"#;

    let parsed = parse_rfc822(raw).expect("parse rfc2047 and rfc2231");
    assert_eq!(parsed.headers.from, "李四 <lisi@example.test>");
    assert_eq!(
        parsed.headers.to,
        vec!["Alex Chen <alex@example.test>".to_string()]
    );
    assert_eq!(parsed.headers.subject, "第一段 第二段");
    assert_eq!(parsed.attachments.len(), 1);
    assert_eq!(parsed.attachments[0].filename, "测试报告.pdf");
    assert_eq!(parsed.attachments[0].data, b"%PDF-1.4\n");
}

#[test]
fn handles_deeply_nested_mixed_related_alternative_multipart() {
    let raw = br#"From: digest@example.test
To: reader@example.test
Subject: Nested Digest
Date: not-a-valid-rfc2822-date
Content-Type: multipart/mixed; boundary="mix-outer"

--mix-outer
Content-Type: multipart/related; boundary="rel-mid"

--rel-mid
Content-Type: multipart/alternative; boundary="alt-inner"

--alt-inner
Content-Type: text/plain; charset=utf-8

Plain fallback text.
--alt-inner
Content-Type: text/html; charset=utf-8
Content-Transfer-Encoding: quoted-printable

<p>Hello=20=
World <img src=3D"cid:hero@example.test"></p>
--alt-inner--
--rel-mid
Content-Type: image/png; name="hero.png"
Content-Disposition: inline; filename="hero.png"
Content-ID: <hero@example.test>
Content-Transfer-Encoding: base64

iVBORw0KGgo=
--rel-mid--
--mix-outer
Content-Type: text/csv; name="metrics.csv"
Content-Disposition: attachment; filename="metrics.csv"

col1,col2
1,2
--mix-outer--
"#;

    let parsed = parse_rfc822(raw).expect("parse deeply nested multipart");
    assert_eq!(parsed.headers.timestamp, None);
    assert_eq!(parsed.body.kind, BodyKind::Html);
    assert!(parsed.body.content.contains("Hello World"));
    assert!(parsed.body.content.contains("cid:hero@example.test"));
    assert_eq!(parsed.attachments.len(), 2);
    assert!(
        parsed
            .attachments
            .iter()
            .any(|att| { att.inline && att.content_id.as_deref() == Some("hero@example.test") })
    );
    assert!(parsed.attachments.iter().any(|att| {
        !att.inline && att.filename == "metrics.csv" && att.data.starts_with(b"col1,col2")
    }));
}

#[test]
fn handles_malformed_truncated_boundaries_missing_bodies_and_unknown_charsets() {
    // 1. Truncated multipart (missing closing --outer--) should still parse gracefully without panicking.
    let truncated = br#"Subject: Truncated
Content-Type: multipart/mixed; boundary="outer"

--outer
Content-Type: text/plain; charset=x-unknown-legacy-charset

Partial payload before EOF"#;
    let parsed_truncated = parse_rfc822(truncated).expect("graceful truncated parse");
    assert_eq!(parsed_truncated.headers.subject, "Truncated");
    assert!(parsed_truncated.body.content.contains("Partial payload"));

    // 2. Empty multipart boundary is explicitly rejected.
    let empty_boundary =
        b"Subject: Bad\r\nContent-Type: multipart/mixed; boundary=\"\"\r\n\r\nbody";
    assert!(matches!(
        parse_rfc822(empty_boundary),
        Err(Error::InvalidBoundary(_))
    ));

    // 3. Header-only payload without blank line separator is rejected as MissingBody.
    let header_only = b"From: alice@example.test\r\nSubject: No body separator";
    assert!(matches!(parse_rfc822(header_only), Err(Error::MissingBody)));

    // 4. Transfer decoding tolerates whitespace in base64 and soft line breaks in quoted-printable.
    assert_eq!(
        decode_transfer_encoding(b"SGVs\r\n bG8=", "base64"),
        b"Hello"
    );
    assert_eq!(
        decode_transfer_encoding(b"line1=\r\nline2=21", "quoted-printable"),
        b"line1line2!"
    );
}
