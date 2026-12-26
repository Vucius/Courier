use courier_render::{
    ImageSource, RenderNode, render_tree_from_html, render_tree_from_html_with_policy,
};

#[test]
fn renders_complex_receipt_table_with_headers_spans_and_inline_images() {
    let html = r#"
    <div aria-hidden="true">Hidden preheader text</div>
    <div class="preheader">Another hidden preheader</div>
    <p hidden>Explicitly hidden paragraph</p>
    <h1>Order Confirmation</h1>
    <img src="cid:brand@example.test" alt="Brand">
    <img src="https://tracker.example.test/pixel.gif" alt="Pixel">
    <table>
        <thead>
            <tr><th colspan="2">Summary</th></tr>
        </thead>
        <tbody>
            <tr><td rowspan="2">Plan</td><td>Courier Pro</td></tr>
            <tr><td>$0</td></tr>
        </tbody>
        <tfoot>
            <tr><td colspan="2"><a href="https://billing.example.test/receipt">View Receipt</a></td></tr>
        </tfoot>
    </table>
    "#;

    let tree = render_tree_from_html(html);
    assert!(tree.blocked_remote_images);

    let serialized = format!("{:?}", tree.nodes);
    assert!(!serialized.contains("Hidden preheader"));
    assert!(!serialized.contains("Another hidden preheader"));
    assert!(!serialized.contains("Explicitly hidden"));
    assert!(serialized.contains("Order Confirmation"));
    assert!(serialized.contains("https://billing.example.test/receipt"));

    assert!(contains_image(&tree.nodes, &|src| {
        matches!(src, ImageSource::Cid(cid) if cid == "brand@example.test")
    }));
    assert!(contains_image(&tree.nodes, &|src| {
        matches!(src, ImageSource::RemoteUrl(url) if url == "blocked")
    }));
    assert!(!serialized.contains("tracker.example.test"));

    let table = tree
        .nodes
        .iter()
        .find_map(|node| match node {
            RenderNode::Table { rows } => Some(rows),
            _ => None,
        })
        .expect("table node present");

    assert_eq!(table.len(), 4);
    assert!(table[0].cells[0].header);
    assert_eq!(table[0].cells[0].colspan, 2);
    assert_eq!(table[1].cells[0].rowspan, 2);
}

#[test]
fn collapses_nested_reply_quotes_and_tolerates_malformed_html() {
    let html = r#"
    <p>Sounds great, let's ship it.</p>
    <div class="gmail_quote">
        <p>Earlier reply</p>
        <blockquote>
            <p>Original thread message</p>
            <blockquote><p>Very old quoted context</p></blockquote>
        </blockquote>
    </div>
    "#;

    let tree = render_tree_from_html(html);
    let has_collapsed_quote = contains_collapsed_blockquote(&tree.nodes);
    assert!(
        has_collapsed_quote,
        "deeply nested quote should default to collapsed"
    );

    // Malformed unclosed HTML must never panic and should still yield readable text.
    let malformed = "<p>Unclosed <b>bold <table><tr><td>cell one<td>cell two";
    let malformed_tree = render_tree_from_html(malformed);
    let debug = format!("{:?}", malformed_tree.nodes);
    assert!(debug.contains("Unclosed"));
    assert!(debug.contains("cell one"));
    assert!(debug.contains("cell two"));

    // Explicit allow_remote_images preserves RemoteUrl nodes cleanly.
    let allowed = render_tree_from_html_with_policy(
        r#"<p>Banner:</p><img src="https://cdn.example.test/banner.png">"#,
        true,
    );
    assert!(!allowed.blocked_remote_images);
    assert!(contains_image(&allowed.nodes, &|src| {
        matches!(
            src,
            ImageSource::RemoteUrl(url) if url == "https://cdn.example.test/banner.png"
        )
    }));
}

fn contains_image(nodes: &[RenderNode], predicate: &dyn Fn(&ImageSource) -> bool) -> bool {
    nodes.iter().any(|node| match node {
        RenderNode::Image(src) => predicate(src),
        RenderNode::BlockQuote { children, .. }
        | RenderNode::Paragraph(children)
        | RenderNode::Heading { children, .. }
        | RenderNode::Link { children, .. }
        | RenderNode::Strong(children)
        | RenderNode::Emphasis(children) => contains_image(children, predicate),
        RenderNode::List { items, .. } => items.iter().any(|item| contains_image(item, predicate)),
        RenderNode::Table { rows } => rows.iter().any(|row| {
            row.cells
                .iter()
                .any(|cell| contains_image(&cell.nodes, predicate))
        }),
        _ => false,
    })
}

fn contains_collapsed_blockquote(nodes: &[RenderNode]) -> bool {
    nodes.iter().any(|node| match node {
        RenderNode::BlockQuote {
            collapsed,
            children,
            ..
        } => *collapsed || contains_collapsed_blockquote(children),
        RenderNode::Paragraph(children)
        | RenderNode::Heading { children, .. }
        | RenderNode::Link { children, .. }
        | RenderNode::Strong(children)
        | RenderNode::Emphasis(children) => contains_collapsed_blockquote(children),
        RenderNode::List { items, .. } => {
            items.iter().any(|item| contains_collapsed_blockquote(item))
        }
        RenderNode::Table { rows } => rows.iter().any(|row| {
            row.cells
                .iter()
                .any(|cell| contains_collapsed_blockquote(&cell.nodes))
        }),
        _ => false,
    })
}
