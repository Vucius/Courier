use courier_security::{
    AttachmentRisk, build_offline_sanitized_html_document, classify_attachment,
    sanitize_email_html, sanitize_email_html_with_policy, validate_external_link,
};

#[test]
fn strips_active_xss_vectors_and_dangerous_elements() {
    let payloads = [
        r#"<script>alert('xss')</script><p>safe</p>"#,
        r#"<SCRIPT SRC="https://evil.example.test/x.js"></SCRIPT><p>safe</p>"#,
        r#"<scr<script>ipt>alert(1)</script><p>safe</p>"#,
        r#"<svg onload="alert(1)"><script>alert(2)</script><text>x</text></svg><p>safe</p>"#,
        r#"<math><mtext><script>alert(1)</script></mtext></math><p>safe</p>"#,
        r#"<img src="x" onerror="alert(1)"><p>safe</p>"#,
        r#"<details open ontoggle="alert(1)"><summary>more</summary>body</details><p>safe</p>"#,
        r#"<iframe srcdoc="<script>alert(1)</script>"></iframe><p>safe</p>"#,
        r#"<meta http-equiv="refresh" content="0;url=https://phish.example.test"><p>safe</p>"#,
        r#"<base href="https://phish.example.test/"><p>safe</p>"#,
        r#"<style>body{background:url(https://tracker.example.test/bg.png)}</style><p>safe</p>"#,
        r#"<link rel="stylesheet" href="https://tracker.example.test/a.css"><p>safe</p>"#,
        r#"<form action="https://phish.example.test/steal"><input type="password"></form><p>safe</p>"#,
        r#"<object data="https://evil.example.test/a.swf"></object><embed src="https://evil.example.test/b.swf"><p>safe</p>"#,
    ];

    for payload in payloads {
        let sanitized = sanitize_email_html(payload);
        let lower = sanitized.html.to_ascii_lowercase();
        assert!(!lower.contains("<script"), "script survived in {payload}");
        assert!(!lower.contains("onerror"), "onerror survived in {payload}");
        assert!(!lower.contains("onload"), "onload survived in {payload}");
        assert!(
            !lower.contains("ontoggle"),
            "ontoggle survived in {payload}"
        );
        assert!(!lower.contains("<iframe"), "iframe survived in {payload}");
        assert!(!lower.contains("<svg"), "svg survived in {payload}");
        assert!(!lower.contains("<meta"), "meta survived in {payload}");
        assert!(!lower.contains("<base"), "base survived in {payload}");
        assert!(!lower.contains("<style"), "style survived in {payload}");
        assert!(!lower.contains("<link"), "link survived in {payload}");
        assert!(!lower.contains("<form"), "form survived in {payload}");
        assert!(!lower.contains("<object"), "object survived in {payload}");
        assert!(!lower.contains("<embed"), "embed survived in {payload}");
        assert!(
            !lower.contains("phish.example.test") && !lower.contains("tracker.example.test"),
            "active external resource leaked in {payload}: {}",
            sanitized.html
        );
        assert!(lower.contains("safe"), "safe content lost for {payload}");
    }
}

#[test]
fn strips_obfuscated_javascript_links_and_blocks_all_remote_image_variants() {
    let input = concat!(
        r#"<a href="jav&#x09;ascript:alert(1)">obf1</a>"#,
        r#"<a href="JAVASCRIPT:alert(2)">obf2</a>"#,
        r#"<a href="vbscript:msgbox(1)">obf3</a>"#,
        r#"<a href="data:text/html;base64,PHNjcmlwdD4=">obf4</a>"#,
        r#"<a href="https://docs.example.test/guide">valid</a>"#,
        r#"<img src="&#104;ttps://tracker.example.test/entity.gif">"#,
        r#"<img src="//tracker.example.test/proto-rel.gif">"#,
        r#"<img src="HTTPS://tracker.example.test/upper.gif">"#,
        r#"<img srcset="https://tracker.example.test/1x.png 1x" src="cid:inline-1@example.test">"#,
    );

    let sanitized = sanitize_email_html(input);
    let lower = sanitized.html.to_ascii_lowercase();
    assert!(!lower.contains("javascript:"));
    assert!(!lower.contains("vbscript:"));
    assert!(!lower.contains("data:text/html"));
    assert!(!lower.contains("tracker.example.test"));
    assert!(!lower.contains("srcset"));
    assert!(sanitized.html.contains("https://docs.example.test/guide"));
    assert!(sanitized.html.contains("cid:inline-1@example.test"));
    assert!(sanitized.blocked_remote_images);

    let allowed = sanitize_email_html_with_policy(
        r#"<img src="//cdn.example.test/logo.png"><img src="https://cdn.example.test/hero.png">"#,
        true,
    );
    assert!(!allowed.blocked_remote_images);
    assert!(allowed.html.contains("https://cdn.example.test/logo.png"));
    assert!(allowed.html.contains("https://cdn.example.test/hero.png"));
}

#[test]
fn blocks_local_path_traversal_and_unsafe_external_links() {
    let traversal = sanitize_email_html(
        r#"<img src="/SANDBOX_TARGET/secret.png"><img src="../../SANDBOX_TARGET/a.png"><img src="file:///SANDBOX_TARGET/a.png"><img src="\\server\share\x.png"><img src="attachment:1:photo.png">"#,
    );
    assert!(!traversal.html.contains("SANDBOX_TARGET"));
    assert!(!traversal.html.contains("file:///"));
    assert!(!traversal.html.contains("\\\\server"));
    assert!(traversal.html.contains("attachment:1:photo.png"));
    assert!(!traversal.blocked_remote_images);

    assert!(validate_external_link("https://example.test/path?q=1").is_ok());
    assert!(validate_external_link("http://example.test").is_ok());
    assert!(validate_external_link("mailto:support@example.test").is_ok());
    assert!(validate_external_link("javascript:alert(1)").is_err());
    assert!(validate_external_link("file:///SANDBOX_TARGET/secret.txt").is_err());
    assert!(validate_external_link("https://example.test/\r\ninjected").is_err());
    assert!(validate_external_link("   ").is_err());
}

#[test]
fn offline_safe_html_preview_enforces_csp_and_escapes_title() {
    let html = build_offline_sanitized_html_document(
        "</title><script>alert(1)</script>",
        r#"<script>alert(2)</script><form action="https://phish.example.test"></form><img src="https://tracker.example.test/p.gif"><p>Invoice #42</p>"#,
    );

    assert!(html.contains("Content-Security-Policy"));
    assert!(html.contains("default-src 'none'"));
    assert!(html.contains("base-uri 'none'"));
    assert!(html.contains("form-action 'none'"));
    assert!(html.contains("&lt;/title&gt;&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert!(!html.contains("<script>"));
    assert!(!html.contains("tracker.example.test"));
    assert!(!html.contains("phish.example.test"));
    assert!(html.contains("Invoice #42"));
    assert!(html.contains("data-courier-remote-image=\"blocked\""));
}

#[test]
fn attachment_classifier_enforces_blocked_caution_and_low_risk_tiers() {
    assert_eq!(
        classify_attachment("payload.ps1", "text/plain", 64).risk,
        AttachmentRisk::Blocked
    );
    assert_eq!(
        classify_attachment("installer.dmg", "application/octet-stream", 1024).risk,
        AttachmentRisk::Blocked
    );
    assert_eq!(
        classify_attachment(
            "budget.xlsm",
            "application/vnd.ms-excel.sheet.macroEnabled.12",
            500
        )
        .risk,
        AttachmentRisk::Caution
    );
    let pdf = classify_attachment("statement.pdf", "application/pdf", 2048);
    assert_eq!(pdf.risk, AttachmentRisk::Low);
    assert!(pdf.can_preview);
}
