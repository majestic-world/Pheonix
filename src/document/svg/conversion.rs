use std::collections::HashMap;

use resvg::usvg::roxmltree::{Document, Node};

use super::{MAX_SOURCE_BYTES, SVG_NS, TOO_COMPLEX};

const XLINK: &str = "http://www.w3.org/1999/xlink";
const MAX_STYLESHEET_BYTES: usize = 64 * 1024;
const MAX_EXPANDED_NODES: usize = 32_768;
const MAX_CONVERSION_WORK: usize = 16 * 1024 * 1024;

struct Conversion<'a, 'input> {
    ids: HashMap<&'a str, Node<'a, 'input>>,
    nodes: usize,
    work: usize,
    css_work: usize,
    expanded_bytes: usize,
    marker_nodes: usize,
}

impl<'a, 'input> Conversion<'a, 'input> {
    fn visit(&mut self, node: Node<'a, 'input>, depth: usize, marker: bool) -> Result<(), &'static str> {
        if depth > 64 { return Err(TOO_COMPLEX); }
        self.nodes = self.nodes.checked_sub(1).ok_or(TOO_COMPLEX)?;
        let svg = matches!(node.tag_name().namespace(), None | Some(SVG_NS));
        let marker = marker || (svg && node.has_tag_name("marker"));
        self.marker_nodes += usize::from(marker);
        let bytes = if node.is_element() {
            node.attributes().map(|attr| attr.value().len() + attr.name().len() + 1).sum()
        } else { node.text().map_or(0, str::len) };
        self.expanded_bytes += bytes;
        self.work = self.work.checked_sub(bytes + if node.is_element() { self.css_work } else { 0 }).ok_or(TOO_COMPLEX)?;
        if svg && node.has_tag_name("use") {
            let href = node.attributes().find(|a| a.name() == "href" && a.namespace().is_none())
                .or_else(|| node.attributes().find(|a| a.name() == "href" && a.namespace() == Some(XLINK)));
            if let Some(target) = href.and_then(|attr| attr.value().trim_start().strip_prefix('#'))
                .and_then(|fragment| self.ids.get(fragment.split(' ').next().unwrap_or_default())).copied() {
                self.visit(target, depth + 1, marker)?;
            }
        }
        for child in node.children() { self.visit(child, depth + 1, marker)?; }
        Ok(())
    }
}

// Stylesheet text is parsed once; selectors and declarations are applied to
// each element. Do not multiply formatting trivia by the expanded node count.
fn css_rule_work(text: &str) -> usize {
    let mut bytes = text.bytes().peekable();
    let mut quote = None;
    let mut work = 0;
    while let Some(byte) = bytes.next() {
        if byte == b'\\' {
            work += 1 + usize::from(bytes.next().is_some());
        } else if let Some(end) = quote {
            work += 1;
            if byte == end { quote = None; }
        } else if matches!(byte, b'\'' | b'"') {
            quote = Some(byte);
            work += 1;
        } else if byte == b'/' && bytes.next_if_eq(&b'*').is_some() {
            while let Some(byte) = bytes.next() {
                if byte == b'*' && bytes.next_if_eq(&b'/').is_some() { break; }
            }
        } else if !byte.is_ascii_whitespace() {
            work += 1;
        }
    }
    work
}

pub(super) fn preflight(doc: &Document<'_>, source_bytes: usize) -> Result<bool, &'static str> {
    inspect(doc, source_bytes, MAX_EXPANDED_NODES, MAX_CONVERSION_WORK)
}

fn inspect(doc: &Document<'_>, source_bytes: usize, nodes: usize, work: usize) -> Result<bool, &'static str> {
    let mut cost = Conversion { ids: HashMap::new(), nodes, work, css_work: 0, expanded_bytes: 0, marker_nodes: 0 };
    let mut css_bytes = 0;
    let mut fonts = false;
    for node in doc.descendants().filter(Node::is_element) {
        if node.ancestors().nth(48).is_some() { return Err(TOO_COMPLEX); }
        if let Some(id) = node.attribute("id") { cost.ids.entry(id).or_insert(node); }
        if node.has_tag_name("style") && matches!(node.attribute("type"), None | Some("text/css")) {
            let text = node.text().unwrap_or_default();
            css_bytes += text.len();
            if css_bytes > MAX_STYLESHEET_BYTES { return Err(TOO_COMPLEX); }
            cost.css_work += css_rule_work(text);
        }
        fonts |= node.has_tag_name("text") && matches!(node.tag_name().namespace(), None | Some(SVG_NS));
    }
    cost.visit(doc.root_element(), 0, false)?;
    if cost.marker_nodes > 128 || cost.marker_nodes.saturating_mul(source_bytes.max(cost.expanded_bytes)) > 2 * MAX_SOURCE_BYTES {
        return Err(TOO_COMPLEX);
    }
    Ok(fonts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatted_css_comments_do_not_multiply_per_shape() {
        let source = "<svg><style>/* Shared palette for all shapes in this illustration. */\n  rect {\n    fill: red;\n  }\n</style><rect/><rect/><rect/><rect/></svg>";
        let doc = Document::parse(source).unwrap();
        assert!(inspect(&doc, source.len(), 20, 200).is_ok());
        assert_eq!(inspect(&doc, source.len(), 20, 100), Err(TOO_COMPLEX));
    }

    #[test]
    fn conversion_counts_reused_symbols_and_styles_for_each_instance() {
        let doc = Document::parse(r##"<svg xmlns:xlink="http://www.w3.org/1999/xlink"><style>rect {fill:red}</style><g id="dot"><rect/></g><use xlink:href="#dot"/><use href="#dot"/></svg>"##).unwrap();
        assert!(inspect(&doc, 150, 11, 1024).is_ok());
        assert_eq!(inspect(&doc, 150, 8, 1024), Err(TOO_COMPLEX));
        assert_eq!(inspect(&doc, 150, 11, 135), Err(TOO_COMPLEX));
    }
}
