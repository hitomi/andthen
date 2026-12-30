use markdown::{ParseOptions, mdast::Node, to_mdast};

// Kit reflows soft breaks. Promote only those in Markdown text nodes, leaving
// existing hard breaks, fences, inline code and block boundaries intact.
pub fn preserve_breaks(source: &str) -> String {
    if !source.contains(['\r', '\n']) {
        return source.to_owned();
    }
    // Match Kit's fallback for parser panics (markdown-rs#275).
    let Ok(Ok(root)) = std::panic::catch_unwind(|| {
        let mut options = ParseOptions::gfm();
        options.constructs.math_text = true;
        options.constructs.math_flow = true;
        to_mdast(source, &options)
    }) else {
        return source.to_owned();
    };

    let mut out = String::with_capacity(source.len());
    let mut start = 0;
    // Pop children in source order so neither walking nor dropping recurses.
    let mut pending = vec![root];
    while let Some(mut node) = pending.pop() {
        if let Some(children) = node.children_mut() {
            pending.extend(children.drain(..).rev());
        } else if let Node::Text(text) = node
            && let Some(pos) = text.position
        {
            let raw = &source[pos.start.offset..pos.end.offset];
            for (index, ch) in raw.match_indices(['\r', '\n']) {
                let offset = pos.start.offset + index;
                let before = &source[..offset];
                if ch == "\n" && before.ends_with('\r') {
                    continue;
                }
                if before.ends_with('>')
                    && let Some((_, tag)) = before.rsplit_once('<')
                    && ["br>", "br/>", "br />"]
                        .iter()
                        .any(|br| tag.eq_ignore_ascii_case(br))
                {
                    continue;
                }
                out.push_str(&source[start..offset]);
                out.push_str("  ");
                start = offset;
            }
        }
    }

    out.push_str(&source[start..]);
    out
}
