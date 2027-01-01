//! What a Markdown text consists of. Text that grows at its end, as an
//! agent's answer does, is only read again from where it can still change.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use gpui::SharedString;
use markdown::mdast::{AlignKind, Node};
use markdown::{Constructs, ParseOptions, to_mdast};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub struck: bool,
    pub code: bool,
    pub link: Option<Arc<str>>,
}

/// Text that is laid out as one: a paragraph, a table's cell.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Leaf {
    pub text: SharedString,
    /// The parts that are not plain, in order.
    pub spans: Vec<(Range<usize>, Style)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Of a list of things to do: whether it is done.
    pub done: Option<bool>,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Text(Leaf),
    Heading(u8, Leaf),
    Code {
        lang: Option<String>,
        code: Leaf,
    },
    List {
        /// The first number, if it has numbers.
        from: Option<u32>,
        items: Vec<Item>,
    },
    Quote(Vec<Block>),
    Table {
        align: Vec<Align>,
        /// The first one is the heading.
        rows: Vec<Vec<Leaf>>,
    },
    Rule,
}

impl Block {
    /// Every text in it, in order, with what goes between it and the one
    /// before when they are copied.
    pub fn leaves<'a>(&'a self, between: &str, each: &mut dyn FnMut(String, &'a Leaf)) {
        match self {
            Block::Text(leaf) | Block::Heading(_, leaf) | Block::Code { code: leaf, .. } => {
                each(between.into(), leaf);
            }
            Block::List { from, items } => {
                for (ix, item) in items.iter().enumerate() {
                    let mark = match (item.done, from) {
                        (Some(true), _) => "[x] ".into(),
                        (Some(false), _) => "[ ] ".into(),
                        (None, Some(from)) => format!("{}. ", *from as usize + ix),
                        (None, None) => "- ".into(),
                    };
                    for (nth, block) in item.blocks.iter().enumerate() {
                        let line = if ix == 0 && nth == 0 { between } else { "\n" };
                        let mark = if nth == 0 { mark.as_str() } else { "" };
                        block.leaves(&format!("{line}{mark}"), each);
                    }
                }
            }
            Block::Quote(blocks) => {
                for (ix, block) in blocks.iter().enumerate() {
                    block.leaves(if ix == 0 { between } else { "\n\n" }, each);
                }
            }
            Block::Table { rows, .. } => {
                for (row, cells) in rows.iter().enumerate() {
                    for (column, leaf) in cells.iter().enumerate() {
                        let between = match (row, column) {
                            (0, 0) => between,
                            (_, 0) => "\n",
                            _ => "\t",
                        };
                        each(between.into(), leaf);
                    }
                }
            }
            Block::Rule => {}
        }
    }
}

type Links = HashMap<String, Arc<str>>;

#[derive(Default)]
pub struct Doc {
    source: String,
    pub blocks: Vec<Arc<Block>>,
    /// Up to here in `source`, and in `blocks`, more text changes nothing.
    settled: (usize, usize),
    /// It names links in one place for use in another: read it all, always.
    has_links: bool,
}

fn options() -> ParseOptions {
    ParseOptions {
        constructs: Constructs {
            // (The footnotes would need a place to be shown.)
            gfm_footnote_definition: false,
            gfm_label_start_footnote: false,
            ..Constructs::gfm()
        },
        ..ParseOptions::gfm()
    }
}

impl Doc {
    pub fn of(source: String) -> Self {
        let mut doc = Self {
            source,
            ..Self::default()
        };
        doc.read();
        doc
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    /// (Call `read` before the blocks are used.)
    pub fn push(&mut self, more: &str) {
        self.source.push_str(more);
    }

    pub fn read(&mut self) {
        if self.has_links {
            self.settled = (0, 0);
        }
        let (from, kept) = self.settled;
        let text = &self.source[from..];
        let nodes = match to_mdast(text, &options()) {
            Ok(Node::Root(root)) => root.children,
            _ => Vec::new(),
        };
        let mut links = Links::new();
        named_links(&nodes, &mut links);
        if !links.is_empty() && from > 0 {
            self.has_links = true;
            return self.read();
        }
        self.has_links = !links.is_empty();
        self.blocks.truncate(kept);
        for (ix, node) in nodes.iter().enumerate() {
            // What comes after an empty line changes nothing before it.
            // Only a list may go on.
            let apart = ix > 0 && !matches!(nodes[ix - 1], Node::List(_));
            let start = node.position().map_or(0, |p| p.start.offset);
            let line = text[..start].rfind('\n').map_or(0, |ix| ix + 1);
            let before = text[..line].strip_suffix('\n').unwrap_or_default();
            if apart && before.rsplit('\n').next().is_some_and(blank) {
                self.settled = (from + line, self.blocks.len());
            }
            let mut blocks = Vec::new();
            block(node, &links, &mut blocks);
            self.blocks.extend(blocks.into_iter().map(Arc::new));
        }
    }
}

fn blank(line: &str) -> bool {
    line.trim().is_empty()
}

fn named_links(nodes: &[Node], links: &mut Links) {
    for node in nodes {
        if let Node::Definition(d) = node {
            let url = d.url.as_str().into();
            links.entry(d.identifier.clone()).or_insert(url);
        }
        if let Some(inside) = node.children() {
            named_links(inside, links);
        }
    }
}

fn blocks(nodes: &[Node], links: &Links) -> Vec<Block> {
    let mut out = Vec::new();
    for node in nodes {
        block(node, links, &mut out);
    }
    out
}

fn block(node: &Node, links: &Links, out: &mut Vec<Block>) {
    match node {
        Node::Heading(h) => out.push(Block::Heading(h.depth, leaf(&h.children, links))),
        Node::Code(code) => out.push(Block::Code {
            lang: code.lang.clone(),
            code: Leaf {
                text: code.value.clone().into(),
                spans: Vec::new(),
            },
        }),
        Node::Blockquote(quote) => out.push(Block::Quote(blocks(&quote.children, links))),
        Node::ThematicBreak(_) => out.push(Block::Rule),
        Node::List(list) => {
            let items = list.children.iter().filter_map(|item| match item {
                Node::ListItem(item) => Some(Item {
                    done: item.checked,
                    blocks: match blocks(&item.children, links) {
                        // (Its mark stands beside something.)
                        empty if empty.is_empty() => vec![Block::Text(Leaf::default())],
                        blocks => blocks,
                    },
                }),
                _ => None,
            });
            out.push(Block::List {
                from: list.ordered.then(|| list.start.unwrap_or(1)),
                items: items.collect(),
            });
        }
        Node::Table(table) => {
            let align = table.align.iter().map(|align| match align {
                AlignKind::Right => Align::Right,
                AlignKind::Center => Align::Center,
                _ => Align::Left,
            });
            let align: Vec<_> = align.collect();
            let row = |row: &Node| {
                let cells = row.children().into_iter().flatten();
                let mut cells: Vec<_> = cells
                    .map(|cell| leaf(cell.children().map_or(&[], Vec::as_slice), links))
                    .collect();
                cells.resize(align.len(), Leaf::default());
                cells
            };
            out.push(Block::Table {
                rows: table.children.iter().map(row).collect(),
                align,
            });
        }
        Node::Html(html) => {
            let mut inline = Inline::new(links);
            inline.page(&html.value, out);
        }
        Node::Definition(_) => {}
        Node::Paragraph(p) => {
            let leaf = leaf(&p.children, links);
            if !leaf.text.is_empty() {
                out.push(Block::Text(leaf));
            }
        }
        other => {
            let leaf = leaf(std::slice::from_ref(other), links);
            if !leaf.text.is_empty() {
                out.push(Block::Text(leaf));
            }
        }
    }
}

fn leaf(nodes: &[Node], links: &Links) -> Leaf {
    let mut inline = Inline::new(links);
    inline.nodes(nodes);
    inline.take()
}

struct Inline<'a> {
    links: &'a Links,
    text: String,
    spans: Vec<(Range<usize>, Style)>,
    style: Style,
}

impl<'a> Inline<'a> {
    fn new(links: &'a Links) -> Self {
        Self {
            links,
            text: String::new(),
            spans: Vec::new(),
            style: Style::default(),
        }
    }

    fn take(&mut self) -> Leaf {
        let mut text = std::mem::take(&mut self.text);
        let mut spans = std::mem::take(&mut self.spans);
        text.truncate(text.trim_end().len());
        spans.retain_mut(|(range, _)| {
            range.end = range.end.min(text.len());
            range.start < range.end
        });
        Leaf {
            text: text.into(),
            spans,
        }
    }

    fn say(&mut self, text: &str) {
        let from = self.text.len();
        self.text.push_str(text);
        if text.is_empty() || self.style == Style::default() {
            return;
        }
        match self.spans.last_mut() {
            Some((range, style)) if range.end == from && *style == self.style => {
                range.end = self.text.len();
            }
            _ => self.spans.push((from..self.text.len(), self.style.clone())),
        }
    }

    /// Say something in another style.
    fn with(&mut self, change: impl FnOnce(&mut Style), say: impl FnOnce(&mut Self)) {
        let before = self.style.clone();
        change(&mut self.style);
        say(self);
        self.style = before;
    }

    fn image(&mut self, alt: &str, url: Option<&str>) {
        // Pictures are not fetched: that would tell someone it was read.
        let alt = if alt.trim().is_empty() { "image" } else { alt };
        let link = self.style.link.clone().or_else(|| url.map(Arc::from));
        self.with(|s| s.link = link, |this| this.say(alt));
    }

    fn nodes(&mut self, nodes: &[Node]) {
        for node in nodes {
            self.node(node);
        }
    }

    fn node(&mut self, node: &Node) {
        match node {
            // (A line's end inside a paragraph is a space.)
            Node::Text(text) => self.say(&text.value.replace('\n', " ")),
            Node::Break(_) => self.say("\n"),
            Node::InlineCode(code) => self.with(|s| s.code = true, |this| this.say(&code.value)),
            Node::Strong(n) => self.with(|s| s.bold = true, |this| this.nodes(&n.children)),
            Node::Emphasis(n) => self.with(|s| s.italic = true, |this| this.nodes(&n.children)),
            Node::Delete(n) => self.with(|s| s.struck = true, |this| this.nodes(&n.children)),
            Node::Link(n) => {
                let url = n.url.as_str().into();
                self.with(|s| s.link = Some(url), |this| this.nodes(&n.children));
            }
            Node::LinkReference(n) => {
                let url = self.links.get(&n.identifier).cloned();
                self.with(|s| s.link = url, |this| this.nodes(&n.children));
            }
            Node::Image(n) => self.image(&n.alt, Some(&n.url)),
            Node::ImageReference(n) => {
                let url = self.links.get(&n.identifier).cloned();
                self.image(&n.alt, url.as_deref());
            }
            Node::Html(html) => {
                let tag = html.value.as_str();
                if let Some(tag) = Tag::of(tag) {
                    self.tag(&tag);
                }
            }
            other => {
                if let Some(inside) = other.children() {
                    self.nodes(inside);
                }
            }
        }
    }

    fn tag(&mut self, tag: &Tag) {
        let on = !tag.closes;
        match tag.name.as_str() {
            "b" | "strong" | "summary" | "th" => self.style.bold = on,
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.style.bold = on,
            "i" | "em" => self.style.italic = on,
            "s" | "del" | "strike" => self.style.struck = on,
            "code" | "kbd" | "samp" | "tt" => self.style.code = on,
            "a" => self.style.link = tag.value("href").filter(|_| on).map(|u| u.as_str().into()),
            "br" => self.say("\n"),
            "img" => {
                let alt = tag.value("alt").unwrap_or_default();
                self.image(&alt, tag.value("src").as_deref());
            }
            _ => {}
        }
    }

    /// A piece of HTML by itself: its text, in paragraphs.
    fn page(&mut self, html: &str, out: &mut Vec<Block>) {
        const INLINE: [&str; 21] = [
            "a", "abbr", "b", "br", "code", "del", "em", "font", "i", "img", "ins", "kbd", "mark",
            "s", "samp", "small", "span", "strike", "strong", "sub", "sup",
        ];
        let mut rest = html;
        while !rest.is_empty() {
            if let Some(after) = rest.strip_prefix("<!--") {
                rest = after.split_once("-->").map_or("", |(_, rest)| rest);
                continue;
            }
            let Some((tag, after)) = Tag::of(rest).map(|tag| (tag, tag_end(rest))) else {
                let mut ends = rest.char_indices().skip(1).filter(|(_, c)| *c == '<');
                let end = ends.next().map_or(rest.len(), |(end, _)| end);
                let words = plain(&rest[..end]);
                let gap = self.text.is_empty() || self.text.ends_with(char::is_whitespace);
                let words = if gap { words.trim_start() } else { &words };
                self.say(words);
                rest = &rest[end..];
                continue;
            };
            rest = &rest[after..];
            if matches!(tag.name.as_str(), "script" | "style") && !tag.closes {
                rest = rest.find("</").map_or("", |end| &rest[end..]);
            }
            let apart = !INLINE.contains(&tag.name.as_str());
            if apart && !self.text.trim().is_empty() {
                out.push(Block::Text(self.take()));
            }
            self.tag(&tag);
            if tag.name == "li" && !tag.closes {
                self.say("• ");
            }
        }
        if !self.text.trim().is_empty() {
            out.push(Block::Text(self.take()));
        }
    }
}

/// Runs of spaces as one, and the few entities that are common.
fn plain(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c.is_whitespace() {
            true if out.ends_with(' ') => {}
            true => out.push(' '),
            false => out.push(c),
        }
    }
    for (name, c) in [
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&nbsp;", "\u{a0}"),
        ("&amp;", "&"),
    ] {
        out = out.replace(name, c);
    }
    out
}

struct Tag<'a> {
    /// In small letters.
    name: String,
    closes: bool,
    inside: &'a str,
}

/// Where the tag that `html` starts with ends. A `>` may be in quotes.
fn tag_end(html: &str) -> usize {
    let mut quote = None;
    for (ix, c) in html.char_indices() {
        match (quote, c) {
            (Some(q), c) if q == c => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return ix + 1,
            _ => {}
        }
    }
    html.len()
}

impl<'a> Tag<'a> {
    fn of(html: &'a str) -> Option<Self> {
        let inside = html.strip_prefix('<')?;
        let closes = inside.starts_with('/');
        let inside = inside.strip_prefix('/').unwrap_or(inside);
        let inside = &inside[..tag_end(inside)];
        let end = inside.find(|c: char| !c.is_ascii_alphanumeric());
        let name = &inside[..end.unwrap_or(inside.len())];
        name.starts_with(|c: char| c.is_ascii_alphabetic())
            .then(|| Self {
                name: name.to_ascii_lowercase(),
                closes,
                inside: &inside[name.len()..],
            })
    }

    fn value(&self, name: &str) -> Option<String> {
        let mut rest = self.inside;
        while let Some((before, after)) = rest.split_once('=') {
            let after = after.trim_start();
            let key = before.trim_end().rsplit(|c: char| c.is_whitespace()).next();
            let (value, next) = match after.chars().next() {
                Some(q @ ('"' | '\'')) => after[1..].split_once(q)?,
                _ => {
                    let end = after.find(|c: char| c.is_whitespace() || c == '>');
                    after.split_at(end.unwrap_or(after.len()))
                }
            };
            if key.is_some_and(|key| key.eq_ignore_ascii_case(name)) {
                return Some(plain(value));
            }
            rest = next;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{Align, Block, Doc, Item, Leaf, Style};

    fn blocks(source: &str) -> Vec<Block> {
        let doc = Doc::of(source.into());
        doc.blocks.iter().map(|b| (**b).clone()).collect()
    }

    fn leaf(text: &'static str) -> Leaf {
        Leaf {
            text: text.into(),
            spans: Vec::new(),
        }
    }

    fn text(text: &'static str) -> Block {
        Block::Text(leaf(text))
    }

    /// The styled parts of the only paragraph.
    fn spans(source: &str) -> Vec<(String, Style)> {
        match &blocks(source)[..] {
            [Block::Text(leaf)] => {
                let spans = leaf.spans.iter();
                spans
                    .map(|(range, style)| (leaf.text[range.clone()].to_string(), style.clone()))
                    .collect()
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn blocks_of_every_kind() {
        let found = blocks(
            "# Top\nOne\ntwo  \nthree\n\n3. a\n4. b\n   - c\n\n- [x] d\n\n> q\n\n---\n\n```sql\n\
             select\n```\n\n|a|b|\n|-|-:|\n|1|\n",
        );
        let item = |blocks| Item { done: None, blocks };
        assert_eq!(
            found,
            [
                Block::Heading(1, leaf("Top")),
                text("One two\nthree"),
                Block::List {
                    from: Some(3),
                    items: vec![
                        item(vec![text("a")]),
                        item(vec![
                            text("b"),
                            Block::List {
                                from: None,
                                items: vec![item(vec![text("c")])],
                            },
                        ]),
                    ],
                },
                Block::List {
                    from: None,
                    items: vec![Item {
                        done: Some(true),
                        blocks: vec![text("d")],
                    }],
                },
                Block::Quote(vec![text("q")]),
                Block::Rule,
                Block::Code {
                    lang: Some("sql".into()),
                    code: leaf("select"),
                },
                Block::Table {
                    align: vec![Align::Left, Align::Right],
                    rows: vec![vec![leaf("a"), leaf("b")], vec![leaf("1"), Leaf::default()],],
                },
            ]
        );
    }

    #[test]
    fn styles() {
        let bold = Style {
            bold: true,
            ..Default::default()
        };
        let link = |url: &str| Some(url.into());
        assert_eq!(
            spans("a **b *c*** `d` [e *f*](https://x.y) ~~g~~"),
            [
                ("b ".into(), bold.clone()),
                (
                    "c".into(),
                    Style {
                        italic: true,
                        ..bold.clone()
                    }
                ),
                (
                    "d".into(),
                    Style {
                        code: true,
                        ..Default::default()
                    }
                ),
                (
                    "e ".into(),
                    Style {
                        link: link("https://x.y"),
                        ..Default::default()
                    }
                ),
                (
                    "f".into(),
                    Style {
                        link: link("https://x.y"),
                        italic: true,
                        ..Default::default()
                    }
                ),
                (
                    "g".into(),
                    Style {
                        struck: true,
                        ..Default::default()
                    }
                ),
            ]
        );
        for (source, shown, url) in [
            ("[a][n]\n\n[n]: https://n.m", "a", "https://n.m"),
            ("![pic](https://p.q/i.png)", "pic", "https://p.q/i.png"),
            ("![](https://p.q/i.png)", "image", "https://p.q/i.png"),
            ("see www.a.bc", "www.a.bc", "http://www.a.bc"),
            (
                "<a title='>' href=\"https://h.i?a&amp;b\">h</a>",
                "h",
                "https://h.i?a&b",
            ),
        ] {
            let style = Style {
                link: link(url),
                ..Default::default()
            };
            assert_eq!(spans(source), [(shown.to_string(), style)], "{source}");
        }
        assert_eq!(spans("x <b>y</b> z"), [("y".into(), bold)]);
    }

    #[test]
    fn html_is_read_as_text() {
        let found = blocks(
            "<!-- note -->\n\n<details>\n<summary>More &amp; more</summary>\n\nInside\n\n\
             </details>\n\n<p align=center>a<br>b</p><ul><li>c</li></ul><style>x{}</style>",
        );
        let texts: Vec<_> = found
            .iter()
            .map(|block| match block {
                Block::Text(leaf) => leaf.text.to_string(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(texts, ["More & more", "Inside", "a\nb", "• c"]);
        // Nothing here ends where it should.
        for odd in [
            "<a href=\"x",
            "<é",
            "<",
            "<div <",
            "</",
            "<p a=",
            "<!--",
            "a <b",
            "<b>é",
        ] {
            blocks(odd);
            blocks(&format!("<div>\n{odd}"));
        }
    }

    #[test]
    fn a_text_that_grows_reads_as_if_it_came_at_once() {
        let source = "# A\n\ntext *one* é\nmore\n\n1. a\n\n2. b\n\n   in b\n\nafter\n\n- x\n**y**\n\
            \n- z\n\n***\n\n```sql\nselect 1\n\n\nselect 2\n```\n\n    code\n\n    more\n\n> q\nlazy\n\
            \n> r\n\n|a|b|\n|-|-|\n|1|2|\n\n<details>\n\nin\n\n</details>\n\n<!-- a\n\nb -->\n\n\
            title\n===\n\nend";
        for links in ["", "\n\nsee [n] and\n\n[n]: https://n.m\n\n[n] again"] {
            let source = format!("{source}{links}");
            let mut doc = Doc::default();
            let mut settled = 0;
            for (ix, c) in source.char_indices() {
                doc.push(c.encode_utf8(&mut [0; 4]));
                doc.read();
                let sofar = &source[..ix + c.len_utf8()];
                let whole = Doc::of(sofar.to_string());
                assert_eq!(doc.blocks, whole.blocks, "{sofar:?}");
                settled = settled.max(doc.settled.0);
            }
            assert!(settled > source.len() / 2, "{settled}");
        }
    }
}
