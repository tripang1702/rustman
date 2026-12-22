//! Rendered HTML preview: a small block/span tree the app draws with native
//! widgets. There is no embedded web engine; this keeps the structure a
//! browser would show (headings, paragraphs, lists, links, emphasis, code,
//! quotes, rules and tables) instead of tag soup.

use std::iter::Peekable;
use std::str::Chars;

use rustman_core::domain::response::HttpResponse;
use rustman_core::text::head_capped;

use crate::html::decode_entity;

/// Input past this size isn't converted: the preview would be unreadable
/// anyway, and the source stays one copy away.
const PREVIEW_INPUT_CAP: usize = 1_000_000;
/// Deepest element nesting kept while parsing malformed markup.
const MAX_DEPTH: usize = 128;
/// Most elements kept, so a megabyte of tiny tags can't build a huge widget
/// tree and stall the UI thread.
const MAX_NODES: usize = 20_000;
/// Class names that hide content in common CSS frameworks/accessibility CSS.
const HIDDEN_CLASSES: &[&str] = &[
    "hidden",
    "sr-only",
    "screen-reader-text",
    "visually-hidden",
    "d-none",
];

/// Horizontal alignment of a rendered block.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HtmlAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// The marker before a list item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HtmlListMarker {
    Bullet,
    Ordered(u64),
}

/// One block in a rendered HTML page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HtmlBlock {
    Heading {
        level: u8,
        align: HtmlAlign,
        spans: Vec<HtmlSpan>,
    },
    Paragraph {
        align: HtmlAlign,
        spans: Vec<HtmlSpan>,
    },
    ListItem {
        marker: HtmlListMarker,
        depth: usize,
        align: HtmlAlign,
        spans: Vec<HtmlSpan>,
    },
    Quote {
        align: HtmlAlign,
        spans: Vec<HtmlSpan>,
    },
    Code {
        text: String,
    },
    TableRow {
        header: bool,
        cells: Vec<Vec<HtmlSpan>>,
    },
    Rule,
    Note(String),
}

/// Inline text with the styling a browser would apply.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HtmlSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub code: bool,
    pub link: Option<String>,
}

/// A parsed HTML response laid out as blocks for the app's preview.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HtmlDocument {
    pub blocks: Vec<HtmlBlock>,
}

/// Parse an HTML response for the rendered preview, from at most its first
/// megabyte. `None` for non-HTML and empty bodies.
pub fn html_preview_document(resp: &HttpResponse) -> Option<HtmlDocument> {
    if !resp.is_html() || resp.body.is_empty() {
        return None;
    }
    let input = head_capped(&resp.body, PREVIEW_INPUT_CAP);
    let (root, capped) = parse(input);
    let mut builder = Builder::default();
    builder.walk_children(&root.children, Context::default(), &InlineStyle::default());
    builder.flush(Context::default());
    if input.len() < resp.body.len() || capped {
        builder.blocks.push(HtmlBlock::Note(
            "Preview truncated — switch to Raw for the full source.".to_owned(),
        ));
    }
    Some(HtmlDocument {
        blocks: builder.blocks,
    })
}

#[derive(Debug)]
struct Element {
    tag: String,
    attrs: Vec<(String, String)>,
    children: Vec<Node>,
}

impl Element {
    fn new(tag: &str, attrs: Vec<(String, String)>) -> Self {
        Self {
            tag: tag.to_owned(),
            attrs,
            children: Vec::new(),
        }
    }

    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

#[derive(Debug)]
enum Node {
    Element(Element),
    Text(String),
}

fn parse(input: &str) -> (Element, bool) {
    let mut chars = input.chars().peekable();
    let mut stack = vec![Element::new("#root", Vec::new())];
    let mut nodes = 0usize;
    let mut capped = false;
    while let Some(c) = chars.next() {
        if capped {
            break;
        }
        match c {
            '<' => parse_markup(&mut chars, &mut stack, &mut nodes, &mut capped),
            '&' => {
                let entity = read_entity(&mut chars);
                push_text(&mut stack, &entity);
            }
            _ => push_char(&mut stack, c),
        }
    }
    while stack.len() > 1 {
        close_top(&mut stack);
    }
    let root = stack
        .pop()
        .unwrap_or_else(|| Element::new("#root", Vec::new()));
    (root, capped)
}

fn parse_markup(
    chars: &mut Peekable<Chars<'_>>,
    stack: &mut Vec<Element>,
    nodes: &mut usize,
    capped: &mut bool,
) {
    match chars.peek().copied() {
        Some('!') => {
            chars.next();
            if chars.next_if_eq(&'-').is_some() && chars.next_if_eq(&'-').is_some() {
                skip_comment(chars);
            } else {
                skip_past(chars, '>');
            }
        }
        Some('?') => {
            chars.next();
            skip_past(chars, '>');
        }
        Some('/') => {
            chars.next();
            let raw = raw_tag(chars);
            let name = closing_tag_name(&raw);
            if !name.is_empty() {
                close_tag(stack, &name);
            }
        }
        Some(c) if c.is_ascii_alphabetic() => {
            let raw = raw_tag(chars);
            let (tag, attrs, self_closing) = parse_tag(&raw);
            if matches!(tag.as_str(), "script" | "style" | "xmp") {
                skip_raw_text(chars, &tag);
            } else {
                open_tag(stack, &tag, attrs, self_closing, nodes, capped);
            }
        }
        _ => push_char(stack, '<'),
    }
}

fn push_char(stack: &mut [Element], c: char) {
    let Some(top) = stack.last_mut() else {
        return;
    };
    if let Some(Node::Text(text)) = top.children.last_mut() {
        text.push(c);
    } else {
        top.children.push(Node::Text(c.to_string()));
    }
}

fn push_text(stack: &mut [Element], text: &str) {
    for c in text.chars() {
        push_char(stack, c);
    }
}

fn open_tag(
    stack: &mut Vec<Element>,
    tag: &str,
    attrs: Vec<(String, String)>,
    self_closing: bool,
    nodes: &mut usize,
    capped: &mut bool,
) {
    if *nodes >= MAX_NODES {
        *capped = true;
        return;
    }
    *nodes += 1;
    auto_close(stack, tag);
    let element = Element::new(tag, attrs);
    if self_closing || is_void_tag(tag) || stack.len() >= MAX_DEPTH {
        if let Some(parent) = stack.last_mut() {
            parent.children.push(Node::Element(element));
        }
        return;
    }
    stack.push(element);
}

fn close_tag(stack: &mut Vec<Element>, name: &str) {
    let Some(pos) = stack.iter().rposition(|element| element.tag == name) else {
        return;
    };
    if pos == 0 {
        return;
    }
    while stack.len() > pos {
        close_top(stack);
    }
}

fn close_top(stack: &mut Vec<Element>) {
    if stack.len() <= 1 {
        return;
    }
    if let Some(element) = stack.pop()
        && let Some(parent) = stack.last_mut()
    {
        parent.children.push(Node::Element(element));
    }
}

fn auto_close(stack: &mut Vec<Element>, new_tag: &str) {
    while stack.len() > 1 {
        let Some(top) = stack.last() else {
            break;
        };
        if auto_closes(&top.tag, new_tag) {
            close_top(stack);
        } else {
            break;
        }
    }
}

fn auto_closes(open: &str, new: &str) -> bool {
    match new {
        "li" => open == "li" || open == "p",
        "dt" | "dd" => matches!(open, "dt" | "dd") || open == "p",
        "td" | "th" => matches!(open, "td" | "th") || open == "p",
        "tr" => matches!(open, "td" | "th" | "tr") || open == "p",
        "option" => open == "option",
        _ if is_block_tag(new) => open == "p",
        _ => false,
    }
}

fn is_void_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "body"
            | "center"
            | "dd"
            | "details"
            | "dialog"
            | "dir"
            | "div"
            | "dl"
            | "dt"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hgroup"
            | "hr"
            | "html"
            | "legend"
            | "li"
            | "main"
            | "menu"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "search"
            | "section"
            | "summary"
            | "table"
            | "tbody"
            | "td"
            | "tfoot"
            | "th"
            | "thead"
            | "tr"
            | "ul"
    )
}

fn raw_tag(chars: &mut Peekable<Chars<'_>>) -> String {
    let mut raw = String::new();
    let mut quote = None;
    let mut value_next = false;
    for c in chars.by_ref() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
        } else {
            match c {
                '>' => break,
                '"' | '\'' if value_next => quote = Some(c),
                _ => {}
            }
            value_next = c == '=' || (value_next && c.is_whitespace());
        }
        raw.push(c);
    }
    raw
}

fn closing_tag_name(raw: &str) -> String {
    let name_end = raw
        .find(|c: char| c.is_whitespace() || c == '/')
        .unwrap_or(raw.len());
    raw[..name_end].trim().to_ascii_lowercase()
}

fn parse_tag(raw: &str) -> (String, Vec<(String, String)>, bool) {
    let trimmed = raw.trim();
    let self_closing = trimmed.ends_with('/');
    let text = trimmed.strip_suffix('/').unwrap_or(trimmed).trim_end();
    let name_end = text
        .find(|c: char| c.is_whitespace() || c == '/')
        .unwrap_or(text.len());
    let tag = text[..name_end].to_ascii_lowercase();
    let attrs = parse_attrs(&text[name_end..]);
    (tag, attrs, self_closing)
}

fn parse_attrs(mut rest: &str) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    rest = rest.trim_start();
    while !rest.is_empty() {
        if let Some(stripped) = rest.strip_prefix('/') {
            rest = stripped.trim_start();
            continue;
        }
        let key_end = rest
            .find(|c: char| c.is_whitespace() || c == '=' || c == '/')
            .unwrap_or(rest.len());
        if key_end == 0 {
            let len = rest.chars().next().map_or(1, char::len_utf8);
            rest = rest.get(len..).unwrap_or("").trim_start();
            continue;
        }
        let key = rest[..key_end].to_ascii_lowercase();
        rest = rest[key_end..].trim_start();
        let value = if let Some(after_eq) = rest.strip_prefix('=') {
            rest = after_eq.trim_start();
            if let Some(quote) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
                let after_quote = &rest[quote.len_utf8()..];
                if let Some(end) = after_quote.find(quote) {
                    let value = &after_quote[..end];
                    rest = &after_quote[end + quote.len_utf8()..];
                    value.to_owned()
                } else {
                    let value = after_quote.to_owned();
                    rest = "";
                    value
                }
            } else {
                let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                let value = &rest[..end];
                rest = rest[end..].trim_start();
                value.to_owned()
            }
        } else {
            String::new()
        };
        attrs.push((key, decode_entities(&value)));
    }
    attrs
}

fn decode_entities(input: &str) -> String {
    let mut chars = input.chars().peekable();
    let mut out = String::with_capacity(input.len());
    while let Some(c) = chars.next() {
        if c == '&' {
            out.push_str(&read_entity(&mut chars));
        } else {
            out.push(c);
        }
    }
    out
}

fn read_entity(chars: &mut Peekable<Chars<'_>>) -> String {
    let mut name = String::new();
    while let Some(c) = chars.next_if(|c| c.is_ascii_alphanumeric() || *c == '#') {
        name.push(c);
    }
    let terminated = chars.next_if_eq(&';').is_some();
    match decode_entity(&name) {
        Some(c) => c.to_string(),
        None => {
            let mut out = String::with_capacity(name.len() + 2);
            out.push('&');
            out.push_str(&name);
            if terminated {
                out.push(';');
            }
            out
        }
    }
}

fn skip_comment(chars: &mut Peekable<Chars<'_>>) {
    let mut dashes = 0;
    let mut empty = true;
    while let Some(c) = chars.next() {
        match c {
            '-' => dashes += 1,
            '>' if empty || dashes >= 2 => return,
            '!' if dashes >= 2 && chars.next_if_eq(&'>').is_some() => return,
            _ => {
                dashes = 0;
                empty = false;
            }
        }
    }
}

fn skip_past(chars: &mut Peekable<Chars<'_>>, end: char) {
    for c in chars.by_ref() {
        if c == end {
            return;
        }
    }
}

fn skip_raw_text(chars: &mut Peekable<Chars<'_>>, name: &str) {
    while let Some(c) = chars.next() {
        if c != '<' {
            continue;
        }
        let closing = chars.next_if_eq(&'/').is_some();
        let mut tag = String::new();
        while let Some(c) = chars.next_if(char::is_ascii_alphanumeric) {
            tag.push(c);
        }
        if closing && tag.eq_ignore_ascii_case(name) {
            skip_past(chars, '>');
            return;
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Context {
    align: HtmlAlign,
    heading: Option<u8>,
}

impl Context {
    fn with_align(self, align: HtmlAlign) -> Self {
        Self { align, ..self }
    }

    fn with_heading(self, level: Option<u8>) -> Self {
        Self {
            heading: level,
            ..self
        }
    }
}

#[derive(Clone, Default)]
struct InlineStyle {
    bold: bool,
    italic: bool,
    underline: bool,
    strikethrough: bool,
    code: bool,
    link: Option<String>,
}

impl InlineStyle {
    fn matches(&self, span: &HtmlSpan) -> bool {
        span.bold == self.bold
            && span.italic == self.italic
            && span.underline == self.underline
            && span.strikethrough == self.strikethrough
            && span.code == self.code
            && span.link == self.link
    }

    fn to_span(&self) -> HtmlSpan {
        HtmlSpan {
            bold: self.bold,
            italic: self.italic,
            underline: self.underline,
            strikethrough: self.strikethrough,
            code: self.code,
            link: self.link.clone(),
            ..HtmlSpan::default()
        }
    }
}

struct ListState {
    ordered: bool,
    next: u64,
}

struct ListItemState {
    marker: HtmlListMarker,
    depth: usize,
    used: bool,
}

#[derive(Default)]
struct Builder {
    blocks: Vec<HtmlBlock>,
    spans: Vec<HtmlSpan>,
    pending_space: bool,
    lists: Vec<ListState>,
    list_items: Vec<ListItemState>,
    quote_depth: usize,
}

impl Builder {
    fn walk_children(&mut self, children: &[Node], ctx: Context, style: &InlineStyle) {
        for node in children {
            match node {
                Node::Text(text) => self.push_text(text, style),
                Node::Element(element) => self.walk_element(element, ctx, style),
            }
        }
    }

    fn walk_element(&mut self, element: &Element, ctx: Context, style: &InlineStyle) {
        if is_hidden(element) || is_ignored_tag(&element.tag) {
            return;
        }
        match element.tag.as_str() {
            "br" => self.line_break(style),
            "hr" => {
                self.flush(ctx);
                self.blocks.push(HtmlBlock::Rule);
            }
            "img" => self.image_alt(element, style),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.walk_heading(element, ctx, style),
            "blockquote" => self.walk_quote(element, ctx, style),
            "pre" => self.walk_pre(element, ctx),
            "ul" | "ol" | "menu" => self.walk_list(element, ctx, style),
            "li" => self.walk_list_item(element, ctx, style),
            "table" => self.walk_table(element, ctx, style),
            tag if is_block_tag(tag) => self.walk_block(element, ctx, style),
            _ => self.walk_inline(element, ctx, style),
        }
    }

    fn walk_inline(&mut self, element: &Element, ctx: Context, style: &InlineStyle) {
        let next_style = apply_inline_style(style, element);
        let child_ctx = ctx.with_align(align_of(element, ctx.align));
        self.walk_children(&element.children, child_ctx, &next_style);
    }

    fn walk_heading(&mut self, element: &Element, ctx: Context, style: &InlineStyle) {
        self.flush(ctx);
        let level = match element.tag.as_str() {
            "h1" => 1,
            "h2" => 2,
            "h3" => 3,
            "h4" => 4,
            "h5" => 5,
            "h6" => 6,
            _ => 1,
        };
        let next_style = InlineStyle {
            bold: true,
            ..apply_inline_style(style, element)
        };
        let child_ctx = ctx
            .with_align(align_of(element, ctx.align))
            .with_heading(Some(level));
        self.walk_children(&element.children, child_ctx, &next_style);
        self.flush(child_ctx);
    }

    fn walk_block(&mut self, element: &Element, ctx: Context, style: &InlineStyle) {
        self.flush(ctx);
        let next_style = apply_inline_style(style, element);
        let child_ctx = ctx.with_align(align_of(element, ctx.align));
        self.walk_children(&element.children, child_ctx, &next_style);
        self.flush(child_ctx);
    }

    fn walk_quote(&mut self, element: &Element, ctx: Context, style: &InlineStyle) {
        self.flush(ctx);
        let next_style = apply_inline_style(style, element);
        let child_ctx = ctx.with_align(align_of(element, ctx.align));
        self.quote_depth += 1;
        self.walk_children(&element.children, child_ctx, &next_style);
        self.flush(child_ctx);
        self.quote_depth -= 1;
    }

    fn walk_pre(&mut self, element: &Element, ctx: Context) {
        self.flush(ctx);
        let mut raw = String::new();
        collect_pre_text(element, &mut raw);
        let text = raw.trim_matches(|c| c == '\n' || c == '\r').trim_end();
        if !text.is_empty() {
            self.blocks.push(HtmlBlock::Code {
                text: text.to_owned(),
            });
        }
    }

    fn walk_list(&mut self, element: &Element, ctx: Context, style: &InlineStyle) {
        self.flush(ctx);
        let ordered = element.tag == "ol";
        let start = element
            .attr("start")
            .and_then(|value| value.trim().parse::<u64>().ok())
            .unwrap_or(1);
        self.lists.push(ListState {
            ordered,
            next: if ordered { start } else { 0 },
        });
        let next_style = apply_inline_style(style, element);
        let child_ctx = ctx.with_align(align_of(element, ctx.align));
        self.walk_children(&element.children, child_ctx, &next_style);
        self.flush(child_ctx);
        self.lists.pop();
    }

    fn walk_list_item(&mut self, element: &Element, ctx: Context, style: &InlineStyle) {
        self.flush(ctx);
        let marker = match self.lists.last_mut() {
            Some(list) if list.ordered => {
                let number = list.next;
                list.next = list.next.saturating_add(1);
                HtmlListMarker::Ordered(number)
            }
            _ => HtmlListMarker::Bullet,
        };
        let depth = self.lists.len().saturating_sub(1);
        self.list_items.push(ListItemState {
            marker,
            depth,
            used: false,
        });
        let next_style = apply_inline_style(style, element);
        let child_ctx = ctx.with_align(align_of(element, ctx.align));
        self.walk_children(&element.children, child_ctx, &next_style);
        self.flush(child_ctx);
        self.list_items.pop();
    }

    fn walk_table(&mut self, element: &Element, ctx: Context, style: &InlineStyle) {
        self.flush(ctx);
        let align = align_of(element, ctx.align);
        let mut rows = Vec::new();
        collect_table_rows(element, &mut rows);
        for row in rows {
            let header = row
                .children
                .iter()
                .any(|node| matches!(node, Node::Element(cell) if cell.tag == "th"));
            let mut cells = Vec::new();
            for node in &row.children {
                let Node::Element(cell) = node else {
                    continue;
                };
                if !matches!(cell.tag.as_str(), "td" | "th") {
                    continue;
                }
                let cell_style = if cell.tag == "th" {
                    InlineStyle {
                        bold: true,
                        ..style.clone()
                    }
                } else {
                    style.clone()
                };
                let mut builder = Builder::default();
                let cell_ctx = Context {
                    align: align_of(cell, align),
                    ..ctx
                };
                builder.walk_children(&cell.children, cell_ctx, &cell_style);
                builder.flush(cell_ctx);
                cells.push(blocks_to_spans(builder.blocks));
            }
            if !cells.is_empty() {
                self.blocks.push(HtmlBlock::TableRow { header, cells });
            }
        }
    }

    fn image_alt(&mut self, element: &Element, style: &InlineStyle) {
        if let Some(alt) = element
            .attr("alt")
            .map(str::trim)
            .filter(|alt| !alt.is_empty())
        {
            self.push_text(alt, style);
        }
    }

    fn push_text(&mut self, text: &str, style: &InlineStyle) {
        for c in text.chars() {
            if c.is_whitespace() {
                self.pending_space = true;
                continue;
            }
            if self.pending_space
                && let Some(last) = self.spans.last_mut()
                && !last.text.ends_with('\n')
            {
                last.text.push(' ');
            }
            self.pending_space = false;
            self.push_char(c, style);
        }
    }

    fn push_char(&mut self, c: char, style: &InlineStyle) {
        if let Some(last) = self.spans.last_mut()
            && style.matches(last)
        {
            last.text.push(c);
            return;
        }
        let mut span = style.to_span();
        span.text.push(c);
        self.spans.push(span);
    }

    fn line_break(&mut self, style: &InlineStyle) {
        self.pending_space = false;
        if !self.spans.is_empty() {
            self.push_char('\n', style);
        }
    }

    fn take_spans(&mut self) -> Vec<HtmlSpan> {
        self.pending_space = false;
        let mut spans = std::mem::take(&mut self.spans);
        let leading = spans
            .iter()
            .position(|span| !span.text.trim_start().is_empty())
            .unwrap_or(spans.len());
        spans.drain(..leading);
        if let Some(first) = spans.first_mut() {
            let trimmed = first.text.trim_start();
            if trimmed.len() != first.text.len() {
                first.text = trimmed.to_owned();
            }
        }
        let trailing = spans
            .iter()
            .rposition(|span| !span.text.trim_end().is_empty())
            .map_or(0, |index| index + 1);
        spans.truncate(trailing);
        if let Some(last) = spans.last_mut() {
            let trimmed = last.text.trim_end();
            if trimmed.len() != last.text.len() {
                last.text = trimmed.to_owned();
            }
        }
        spans
    }

    fn flush(&mut self, ctx: Context) {
        let spans = self.take_spans();
        if spans.is_empty() {
            return;
        }
        let marker = self
            .list_items
            .iter_mut()
            .rev()
            .find(|item| !item.used)
            .map(|item| {
                item.used = true;
                (item.marker, item.depth)
            });
        let block = if let Some(level) = ctx.heading {
            HtmlBlock::Heading {
                level,
                align: ctx.align,
                spans,
            }
        } else if self.quote_depth > 0 {
            match marker {
                Some((marker, depth)) => HtmlBlock::ListItem {
                    marker,
                    depth,
                    align: ctx.align,
                    spans,
                },
                None => HtmlBlock::Quote {
                    align: ctx.align,
                    spans,
                },
            }
        } else if let Some((marker, depth)) = marker {
            HtmlBlock::ListItem {
                marker,
                depth,
                align: ctx.align,
                spans,
            }
        } else {
            HtmlBlock::Paragraph {
                align: ctx.align,
                spans,
            }
        };
        self.blocks.push(block);
    }
}

fn is_ignored_tag(tag: &str) -> bool {
    matches!(
        tag,
        "head"
            | "title"
            | "meta"
            | "link"
            | "base"
            | "script"
            | "style"
            | "noscript"
            | "template"
            | "svg"
            | "iframe"
            | "object"
            | "embed"
            | "canvas"
            | "video"
            | "audio"
            | "source"
            | "track"
            | "input"
            | "select"
            | "option"
            | "textarea"
            | "map"
            | "area"
            | "param"
            | "colgroup"
            | "col"
    )
}

fn is_hidden(element: &Element) -> bool {
    if element.attr("hidden").is_some()
        || element
            .attr("aria-hidden")
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("true"))
    {
        return true;
    }
    if let Some(style) = element.attr("style")
        && css_hides(style)
    {
        return true;
    }
    if let Some(class) = element.attr("class") {
        for name in class.split_whitespace() {
            if HIDDEN_CLASSES
                .iter()
                .any(|hidden| name.eq_ignore_ascii_case(hidden))
            {
                return true;
            }
        }
    }
    false
}

fn css_hides(css: &str) -> bool {
    css.split(';').any(|decl| {
        let Some((prop, value)) = decl.split_once(':') else {
            return false;
        };
        let prop = prop.trim();
        let value = css_value(value);
        (prop.eq_ignore_ascii_case("display") && value == "none")
            || (prop.eq_ignore_ascii_case("visibility")
                && (value == "hidden" || value == "collapse"))
    })
}

/// A CSS declaration value, lowercased and without a trailing `!important`.
fn css_value(value: &str) -> String {
    let lower = value.trim().to_ascii_lowercase();
    match lower.strip_suffix("!important") {
        Some(plain) => plain.trim_end().to_owned(),
        None => lower,
    }
}

fn align_of(element: &Element, inherited: HtmlAlign) -> HtmlAlign {
    if element.tag == "center" {
        return HtmlAlign::Center;
    }
    if let Some(css) = element.attr("style") {
        for decl in css.split(';') {
            let Some((prop, value)) = decl.split_once(':') else {
                continue;
            };
            if !prop.trim().eq_ignore_ascii_case("text-align") {
                continue;
            }
            match css_value(value).as_str() {
                "center" => return HtmlAlign::Center,
                "right" | "end" => return HtmlAlign::Right,
                "left" | "start" | "justify" => return HtmlAlign::Left,
                _ => {}
            }
        }
    }
    if let Some(attr) = element.attr("align") {
        match attr.trim().to_ascii_lowercase().as_str() {
            "center" => return HtmlAlign::Center,
            "right" => return HtmlAlign::Right,
            "left" => return HtmlAlign::Left,
            _ => {}
        }
    }
    inherited
}

fn apply_inline_style(base: &InlineStyle, element: &Element) -> InlineStyle {
    let mut style = base.clone();
    match element.tag.as_str() {
        "b" | "strong" => style.bold = true,
        "i" | "em" | "cite" | "dfn" | "var" => style.italic = true,
        "u" | "ins" => style.underline = true,
        "s" | "strike" | "del" => style.strikethrough = true,
        "code" | "kbd" | "samp" | "tt" => style.code = true,
        "mark" => style.bold = true,
        "a" => {
            if let Some(href) = element
                .attr("href")
                .map(str::trim)
                .filter(|href| is_preview_link(href))
            {
                style.link = Some(href.to_owned());
            }
        }
        _ => {}
    }
    if let Some(css) = element.attr("style") {
        apply_css(&mut style, css);
    }
    style
}

fn is_preview_link(href: &str) -> bool {
    if href.is_empty() || href.starts_with('#') {
        return false;
    }
    let lower = href.to_ascii_lowercase();
    !lower.starts_with("javascript:") && !lower.starts_with("data:")
}

fn apply_css(style: &mut InlineStyle, css: &str) {
    for decl in css.split(';') {
        let Some((prop, value)) = decl.split_once(':') else {
            continue;
        };
        let prop = prop.trim().to_ascii_lowercase();
        let value = css_value(value);
        match prop.as_str() {
            "font-weight" => match value.as_str() {
                "bold" | "bolder" => style.bold = true,
                "normal" | "lighter" => style.bold = false,
                _ => {
                    if let Ok(weight) = value.parse::<u16>() {
                        style.bold = weight >= 600;
                    }
                }
            },
            "font-style" => match value.as_str() {
                "italic" | "oblique" => style.italic = true,
                "normal" => style.italic = false,
                _ => {}
            },
            "text-decoration" | "text-decoration-line" => {
                if value.split_whitespace().any(|part| part == "none") {
                    style.underline = false;
                    style.strikethrough = false;
                } else {
                    if value.contains("underline") {
                        style.underline = true;
                    }
                    if value.contains("line-through") {
                        style.strikethrough = true;
                    }
                }
            }
            _ => {}
        }
    }
}

fn collect_pre_text(element: &Element, out: &mut String) {
    for node in &element.children {
        match node {
            Node::Text(text) => out.push_str(text),
            Node::Element(child) => match child.tag.as_str() {
                "br" => out.push('\n'),
                "script" | "style" => {}
                _ => collect_pre_text(child, out),
            },
        }
    }
}

fn collect_table_rows<'a>(element: &'a Element, rows: &mut Vec<&'a Element>) {
    for node in &element.children {
        let Node::Element(child) = node else {
            continue;
        };
        match child.tag.as_str() {
            "tr" => rows.push(child),
            "table" => {}
            _ => collect_table_rows(child, rows),
        }
    }
}

fn blocks_to_spans(blocks: Vec<HtmlBlock>) -> Vec<HtmlSpan> {
    let mut spans = Vec::new();
    for block in blocks {
        let block_spans = match block {
            HtmlBlock::Heading { spans, .. }
            | HtmlBlock::Paragraph { spans, .. }
            | HtmlBlock::ListItem { spans, .. }
            | HtmlBlock::Quote { spans, .. } => spans,
            HtmlBlock::Code { text } => vec![HtmlSpan {
                text,
                code: true,
                ..HtmlSpan::default()
            }],
            HtmlBlock::TableRow { .. } | HtmlBlock::Rule | HtmlBlock::Note(_) => Vec::new(),
        };
        if !spans.is_empty() && !block_spans.is_empty() {
            spans.push(HtmlSpan {
                text: " ".to_owned(),
                ..HtmlSpan::default()
            });
        }
        spans.extend(block_spans);
    }
    spans
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn parse_doc(html: &str) -> HtmlDocument {
        let resp = HttpResponse {
            headers: HashMap::from([(
                "Content-Type".to_owned(),
                "text/html; charset=utf-8".to_owned(),
            )]),
            body: html.to_owned(),
            body_size: html.len(),
            ..HttpResponse::default()
        };
        html_preview_document(&resp).expect("html preview")
    }

    fn texts(blocks: &[HtmlBlock]) -> Vec<String> {
        let mut out = Vec::new();
        for block in blocks {
            match block {
                HtmlBlock::Heading { spans, .. }
                | HtmlBlock::Paragraph { spans, .. }
                | HtmlBlock::ListItem { spans, .. }
                | HtmlBlock::Quote { spans, .. } => {
                    out.push(spans.iter().map(|span| span.text.as_str()).collect());
                }
                HtmlBlock::Code { text } => out.push(text.clone()),
                HtmlBlock::TableRow { cells, .. } => {
                    for cell in cells {
                        out.push(cell.iter().map(|span| span.text.as_str()).collect());
                    }
                }
                HtmlBlock::Rule => out.push("---".to_owned()),
                HtmlBlock::Note(note) => out.push(note.clone()),
            }
        }
        out
    }

    #[test]
    fn headings_paragraphs_and_lists_keep_their_structure() {
        let doc = parse_doc(
            "<body><h1>PSN Open API</h1>\
             <p>Welcome <a href=\"https://www.psn.co.id/\">About US</a> and <b>friends</b>.</p>\
             <ul><li>Login</li><li>Docs</li></ul>\
             <ol start=\"3\"><li>Third</li><li>Fourth</li></ol></body>",
        );
        assert_eq!(
            texts(&doc.blocks),
            [
                "PSN Open API",
                "Welcome About US and friends.",
                "Login",
                "Docs",
                "Third",
                "Fourth"
            ]
        );
        assert!(matches!(
            &doc.blocks[0],
            HtmlBlock::Heading { level: 1, .. }
        ));
        let HtmlBlock::Paragraph { spans, .. } = &doc.blocks[1] else {
            panic!("paragraph expected");
        };
        let link = spans
            .iter()
            .find(|span| span.text.trim() == "About US")
            .expect("link span");
        assert_eq!(link.link.as_deref(), Some("https://www.psn.co.id/"));
        assert!(
            spans
                .iter()
                .any(|span| span.text.trim() == "friends" && span.bold)
        );
        assert!(matches!(
            &doc.blocks[2],
            HtmlBlock::ListItem {
                marker: HtmlListMarker::Bullet,
                depth: 0,
                ..
            }
        ));
        assert!(matches!(
            &doc.blocks[4],
            HtmlBlock::ListItem {
                marker: HtmlListMarker::Ordered(3),
                ..
            }
        ));
        assert!(matches!(
            &doc.blocks[5],
            HtmlBlock::ListItem {
                marker: HtmlListMarker::Ordered(4),
                ..
            }
        ));
    }

    #[test]
    fn nested_lists_keep_their_depth_and_markers() {
        let doc = parse_doc("<ul><li>Outer<ul><li>Inner</li></ul></li></ul>");
        assert!(matches!(
            &doc.blocks[0],
            HtmlBlock::ListItem {
                depth: 0,
                marker: HtmlListMarker::Bullet,
                ..
            }
        ));
        assert!(matches!(
            &doc.blocks[1],
            HtmlBlock::ListItem {
                depth: 1,
                marker: HtmlListMarker::Bullet,
                ..
            }
        ));
    }

    #[test]
    fn scripts_styles_comments_and_hidden_nodes_are_dropped() {
        let doc = parse_doc(
            "<html><head><title>Hidden title</title><style>p{color:red}</style></head>\
             <body><script>alert(1)</script><!-- comment --><p>Visible</p>\
             <div style=\"display: none !important\">Gone one</div>\
             <p hidden>Gone two</p><span aria-hidden=\"true\">Gone three</span>\
             <p class=\"sr-only\">Gone four</p></body></html>",
        );
        assert_eq!(texts(&doc.blocks), ["Visible"]);
    }

    #[test]
    fn inline_styles_and_decoration_are_applied() {
        let doc = parse_doc(
            "<p style=\"text-align:center\">A <strong>B</strong> \
             <span style=\"font-style:italic !important;text-decoration:underline\">C</span> \
             <code>D</code> <a href=\"/login\">Login</a></p>",
        );
        let HtmlBlock::Paragraph { align, spans } = &doc.blocks[0] else {
            panic!("paragraph expected");
        };
        assert_eq!(*align, HtmlAlign::Center);
        assert!(
            spans
                .iter()
                .any(|span| span.text.trim() == "B" && span.bold)
        );
        assert!(
            spans
                .iter()
                .any(|span| { span.text.trim() == "C" && span.italic && span.underline })
        );
        assert!(
            spans
                .iter()
                .any(|span| span.text.trim() == "D" && span.code)
        );
        assert!(
            spans.iter().any(|span| {
                span.text.trim() == "Login" && span.link.as_deref() == Some("/login")
            })
        );
    }

    #[test]
    fn pre_keeps_whitespace_and_tables_become_rows() {
        let doc = parse_doc(
            "<pre>fn main() {\n    println!(\"hi\");\n}</pre>\
             <table><tr><th>Name</th><th>Value</th></tr>\
             <tr><td>one</td><td>two</td></tr></table>",
        );
        assert!(matches!(
            &doc.blocks[0],
            HtmlBlock::Code { text } if text == "fn main() {\n    println!(\"hi\");\n}"
        ));
        let HtmlBlock::TableRow {
            header: true,
            cells,
        } = &doc.blocks[1]
        else {
            panic!("header row expected");
        };
        assert_eq!(cells.len(), 2);
        assert!(cells[0][0].bold);
        assert!(matches!(
            &doc.blocks[2],
            HtmlBlock::TableRow { header: false, cells } if cells.len() == 2
        ));
    }

    #[test]
    fn entities_attributes_and_malformed_markup_are_handled() {
        let doc = parse_doc(
            "<p title=\"it's > fine\">A &amp; B &#65; &nbsp; C</p>\
             <p>one<p>two \
             <a href=\"https://x.test/?a=1&amp;b=2\">link</a>\
             <div>unclosed<span>text",
        );
        let rendered = texts(&doc.blocks);
        assert_eq!(rendered[0], "A & B A C");
        assert_eq!(rendered[1], "one");
        assert_eq!(rendered[2], "two link");
        assert!(rendered.iter().any(|text| text == "unclosedtext"));
        let link_span = doc
            .blocks
            .iter()
            .find_map(|block| match block {
                HtmlBlock::Paragraph { spans, .. } => {
                    spans.iter().find(|span| span.text.contains("link"))
                }
                _ => None,
            })
            .expect("link span");
        assert_eq!(link_span.link.as_deref(), Some("https://x.test/?a=1&b=2"));
    }

    #[test]
    fn quotes_rules_and_alignment_are_kept() {
        let doc = parse_doc(
            "<blockquote>Quoted</blockquote><hr>\
             <div align=\"right\"><p>Right</p><center>Centered</center></div>",
        );
        assert!(matches!(&doc.blocks[0], HtmlBlock::Quote { .. }));
        assert_eq!(doc.blocks[1], HtmlBlock::Rule);
        assert!(matches!(
            &doc.blocks[2],
            HtmlBlock::Paragraph {
                align: HtmlAlign::Right,
                ..
            }
        ));
        assert!(matches!(
            &doc.blocks[3],
            HtmlBlock::Paragraph {
                align: HtmlAlign::Center,
                ..
            }
        ));
    }

    #[test]
    fn previews_are_for_html_and_capped() {
        let mut resp = HttpResponse {
            body: "<p>hi</p>".into(),
            ..HttpResponse::default()
        };
        assert!(html_preview_document(&resp).is_none());
        resp.headers
            .insert("Content-Type".into(), "text/html; charset=utf-8".into());
        assert_eq!(texts(&html_preview_document(&resp).unwrap().blocks), ["hi"]);

        resp.body = format!("<p>{}</p>", "a".repeat(PREVIEW_INPUT_CAP));
        let doc = html_preview_document(&resp).unwrap();
        assert!(matches!(doc.blocks.last(), Some(HtmlBlock::Note(_))));
    }
}
