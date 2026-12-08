//! XHTML → cleaned text lines, one per block element, with the provenance the
//! rest of the pipeline needs: the block's tag and classes, element ids
//! (anchors), internal links, images, heading level, figure context, and page
//! break markers.
//!
//! Every block-level tag is a line boundary — publishers split ingredient lines
//! across `<p>`, `<li>`, and `<div>` alike — and a `<table>` renders one line
//! per row so measure tables (`name | baker's % | weight`) stay parseable.
//! `<head>`, `<script>`, `<style>`, and numeric footnote markers are dropped.

use ego_tree::iter::Edge;
use scraper::{ElementRef, Html, Node};

use super::open::{image_mime, resolve_href};
use crate::model::ImageRef;

/// An internal `<a href>` found on a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub text: String,
    /// Verbatim href, e.g. `c07.xhtml#page_327` or `#note1`.
    pub href: String,
}

/// One cleaned line from one document.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CleanLine {
    pub text: String,
    /// The innermost line-boundary element that opened this line (`p`, `div`,
    /// `li`, `h2`, `tr`, …).
    pub block_tag: String,
    /// Class tokens of that element.
    pub classes: Vec<String>,
    /// Element ids at this line: on the block itself, on inline children, and
    /// on empty elements immediately before it (an anchor on an empty block
    /// attaches to the next line).
    pub anchors: Vec<String>,
    pub links: Vec<Link>,
    /// Images on this line, or in empty blocks nearest to it.
    pub images: Vec<ImageRef>,
    /// `Some(1..=6)` for `<h1>`–`<h6>`.
    pub heading: Option<u8>,
    /// Inside `<figure>`/`<figcaption>` or an element whose class marks a
    /// caption. Such a line is never a recipe title.
    pub in_figure: bool,
    /// A printed page number, from an `epub:type="pagebreak"` /
    /// `role="doc-pagebreak"` marker at or just before this line.
    pub pagebreak: Option<String>,
    /// A rendered table row rather than authored text.
    pub transformed: bool,
    /// Compact semantic markup hint for the extraction model (e.g. `h1`..`h6`,
    /// `li`, `aside`, `table`, `figcaption`, `caption`, or a normalized CSS
    /// class hint such as `recipe-title`, `ingredient`, `headnote`, `sidebar`,
    /// `yield`, `step`). `None` for plain paragraphs.
    pub tag: Option<String>,
}

/// Pending image candidates collected inside a `<picture>` element.
#[derive(Default)]
struct PictureState {
    offset: usize,
    sources: Vec<ImageRef>,
    img: Option<ImageRef>,
    img_alt: Option<String>,
}

impl PictureState {
    fn finish(self) -> Option<(usize, ImageRef)> {
        if let Some(mut best) = self.sources.into_iter().next() {
            if best.alt.is_none() {
                best.alt = self.img_alt;
            }
            return Some((self.offset, best));
        }
        self.img.map(|img| (self.offset, img))
    }
}

/// Extract every local image referenced in an XHTML document (`<img>`, SVG
/// `<image href/xlink:href>`, `<picture><source srcset>`), even when the
/// document has no text lines (such as fixed-layout image-only pages).
pub fn extract_document_images(xhtml: &str, doc_path: &str) -> Vec<ImageRef> {
    let xhtml = expand_self_closing(xhtml);
    let dom = Html::parse_document(&xhtml);
    let mut out = Vec::new();
    let mut picture: Option<PictureState> = None;
    let mut skip_depth = 0usize;

    for edge in dom.tree.root().traverse() {
        match edge {
            Edge::Open(node) => {
                let Node::Element(e) = node.value() else {
                    continue;
                };
                let name = e.name();
                if is_skip(name) {
                    skip_depth += 1;
                    continue;
                }
                if skip_depth > 0 {
                    continue;
                }
                match name {
                    "picture" => {
                        picture = Some(PictureState::default());
                    }
                    "source" if picture.is_some() => {
                        if let Some(pic) = &mut picture
                            && let Some(img) = image_from_source(e, doc_path)
                        {
                            pic.sources.push(img);
                        }
                    }
                    "img" => {
                        let alt = non_empty_attr(e, "alt");
                        let img = image_from_img(e, doc_path);
                        if let Some(pic) = &mut picture {
                            if pic.img_alt.is_none() {
                                pic.img_alt = alt;
                            }
                            if pic.img.is_none() {
                                pic.img = img;
                            }
                        } else if let Some(img) = img {
                            out.push(img);
                        }
                    }
                    "image" => {
                        if let Some(img) = image_from_svg_image(e, doc_path) {
                            out.push(img);
                        }
                    }
                    _ => {}
                }
            }
            Edge::Close(node) => {
                let Node::Element(e) = node.value() else {
                    continue;
                };
                let name = e.name();
                if is_skip(name) {
                    skip_depth = skip_depth.saturating_sub(1);
                    continue;
                }
                if skip_depth > 0 {
                    continue;
                }
                if name == "picture"
                    && let Some(pic) = picture.take()
                    && let Some((_, img)) = pic.finish()
                {
                    out.push(img);
                }
            }
        }
    }
    out
}

/// Clean one content document. `doc_path` resolves image sources.
pub fn clean_document(xhtml: &str, doc_path: &str) -> Vec<CleanLine> {
    // NUL marks block boundaries — distinct from source newlines, which appear
    // inside text nodes and must not split a logical line.
    const SEP: char = '\u{0}';
    let xhtml = expand_self_closing(xhtml);
    let dom = Html::parse_document(&xhtml);

    let mut buf = String::new();
    // (offset, block tag, classes, heading level): the boundary element that
    // opened at that offset.
    let mut blocks: Vec<(usize, String, Vec<String>, Option<u8>)> = Vec::new();
    let mut anchors: Vec<(usize, String)> = Vec::new();
    let mut pagebreaks: Vec<(usize, String)> = Vec::new();
    let mut links: Vec<(usize, String, String)> = Vec::new();
    let mut images: Vec<(usize, ImageRef)> = Vec::new();
    // Byte ranges of `buf` written while inside figure, aside, or sidebar elements.
    let mut figure_ranges: Vec<(usize, usize)> = Vec::new();
    let mut figure_depth = 0usize;
    let mut figure_start = 0usize;
    let mut aside_ranges: Vec<(usize, usize)> = Vec::new();
    let mut aside_depth = 0usize;
    let mut aside_start = 0usize;
    let mut sidebar_ranges: Vec<(usize, usize)> = Vec::new();
    let mut sidebar_depth = 0usize;
    let mut sidebar_start = 0usize;
    let mut skip_depth = 0usize;
    let mut open_anchor: Option<(usize, String)> = None;
    let mut table_depth = 0usize;
    let mut table_stack: Vec<TableState> = Vec::new();
    let mut row_cells: Vec<(String, bool)> = Vec::new();
    let mut in_cell = false;
    let mut in_caption = false;
    let mut transformed_ranges: Vec<(usize, usize)> = Vec::new();
    // Links and images met inside the current table row; they attach to the
    // row's rendered line once it exists.
    let mut row_links: Vec<(String, String)> = Vec::new();
    let mut row_images: Vec<ImageRef> = Vec::new();
    let mut row_open_anchor: Option<(String, String)> = None;
    let mut picture: Option<PictureState> = None;

    for edge in dom.tree.root().traverse() {
        match edge {
            Edge::Open(node) => match node.value() {
                Node::Element(e) => {
                    let name = e.name();
                    let element = ElementRef::wrap(node);
                    if skip_depth == 0
                        && !is_skip(name)
                        && let Some(id) = e.attr("id").map(str::trim).filter(|id| !id.is_empty())
                    {
                        // Recorded before any skip: a page-break marker's id is
                        // what `href="…#page_79"` links point at.
                        anchors.push((buf.len(), id.to_string()));
                    }
                    if let Some(page) = element.and_then(pagebreak_value) {
                        if skip_depth == 0 {
                            pagebreaks.push((buf.len(), page));
                        }
                        // The marker's own text (often the number) is not prose.
                        skip_depth += 1;
                        continue;
                    }
                    if is_skip(name) || element.is_some_and(is_footnote_marker) {
                        open_anchor = None;
                        skip_depth += 1;
                        continue;
                    }
                    if skip_depth > 0 {
                        continue;
                    }
                    if name == "sup" && element.is_some_and(is_fraction_numerator) {
                        // `1<sup>1</sup>/<sub>2</sub>` is a mixed number:
                        // keep the whole apart from the numerator (`1 1/2`).
                        let active = if table_depth == 0 || in_caption {
                            Some(&mut buf)
                        } else if in_cell {
                            row_cells.last_mut().map(|(cell, _)| cell)
                        } else {
                            None
                        };
                        if let Some(text) = active
                            && text.ends_with(|c: char| c.is_ascii_digit())
                        {
                            text.push(' ');
                        }
                    }
                    if is_figure(e) {
                        if figure_depth == 0 {
                            figure_start = buf.len();
                        }
                        figure_depth += 1;
                    }
                    if name == "aside" {
                        if aside_depth == 0 {
                            aside_start = buf.len();
                        }
                        aside_depth += 1;
                    }
                    if is_sidebar_container(e) {
                        if sidebar_depth == 0 {
                            sidebar_start = buf.len();
                        }
                        sidebar_depth += 1;
                    }
                    match name {
                        "table" => {
                            buf.push(SEP);
                            table_depth += 1;
                            table_stack.push(TableState::default());
                        }
                        "thead" if table_depth > 0 => {
                            if let Some(table) = table_stack.last_mut() {
                                table.in_thead = true;
                            }
                        }
                        "tr" if table_depth > 0 => {
                            row_cells.clear();
                            in_cell = false;
                            blocks.push((buf.len(), "tr".into(), classes_of(e), None));
                        }
                        "td" | "th" if table_depth > 0 => {
                            row_cells.push((String::new(), name == "th"));
                            in_cell = true;
                        }
                        "a" if table_depth > 0 => {
                            if let Some(href) = e.attr("href")
                                && is_internal_href(href)
                            {
                                row_open_anchor = Some((href.trim().to_string(), String::new()));
                            }
                        }
                        "picture" => {
                            picture = Some(PictureState {
                                offset: buf.len(),
                                ..PictureState::default()
                            });
                        }
                        "source" if picture.is_some() => {
                            if let Some(pic) = &mut picture
                                && let Some(img) = image_from_source(e, doc_path)
                            {
                                pic.sources.push(img);
                            }
                        }
                        "img" if table_depth > 0 => {
                            let alt = non_empty_attr(e, "alt");
                            let img = image_from_img(e, doc_path);
                            if let Some(pic) = &mut picture {
                                if pic.img_alt.is_none() {
                                    pic.img_alt = alt;
                                }
                                if pic.img.is_none() {
                                    pic.img = img;
                                }
                            } else if let Some(img) = img {
                                row_images.push(img);
                            }
                        }
                        "image" if table_depth > 0 => {
                            if let Some(img) = image_from_svg_image(e, doc_path) {
                                row_images.push(img);
                            }
                        }
                        "caption" if table_depth > 0 => {
                            buf.push(SEP);
                            in_caption = true;
                        }
                        _ if table_depth == 0 => {
                            if is_line_boundary(e) {
                                buf.push(SEP);
                                blocks.push((
                                    buf.len(),
                                    name.to_string(),
                                    classes_of(e),
                                    heading_level(name),
                                ));
                            }
                            if name == "a"
                                && let Some(href) = e.attr("href")
                                && is_internal_href(href)
                            {
                                open_anchor = Some((buf.len(), href.trim().to_string()));
                            }
                            // <img> is void (no Close edge): capture it here.
                            if name == "img" {
                                let alt = non_empty_attr(e, "alt");
                                let img = image_from_img(e, doc_path);
                                if let Some(pic) = &mut picture {
                                    if pic.img_alt.is_none() {
                                        pic.img_alt = alt;
                                    }
                                    if pic.img.is_none() {
                                        pic.img = img;
                                    }
                                } else if let Some(img) = img {
                                    images.push((buf.len(), img));
                                }
                            }
                            // SVG <image href/xlink:href>.
                            if name == "image"
                                && let Some(img) = image_from_svg_image(e, doc_path)
                            {
                                images.push((buf.len(), img));
                            }
                        }
                        _ => {}
                    }
                }
                Node::Text(t) if skip_depth == 0 => {
                    if table_depth > 0 {
                        if in_cell {
                            if let Some((cell, _)) = row_cells.last_mut() {
                                cell.push_str(t);
                            }
                            if let Some((_, text)) = &mut row_open_anchor {
                                text.push_str(t);
                            }
                        } else if in_caption {
                            buf.push_str(t);
                        }
                        // Text between cells/rows (source indentation) is dropped.
                    } else {
                        buf.push_str(t);
                    }
                }
                _ => {}
            },
            Edge::Close(node) => {
                let Node::Element(e) = node.value() else {
                    continue;
                };
                let name = e.name();
                let element = ElementRef::wrap(node);
                if element.and_then(pagebreak_value).is_some()
                    || is_skip(name)
                    || element.is_some_and(is_footnote_marker)
                {
                    skip_depth = skip_depth.saturating_sub(1);
                    continue;
                }
                if skip_depth > 0 {
                    continue;
                }
                if is_figure(e) {
                    figure_depth = figure_depth.saturating_sub(1);
                    if figure_depth == 0 {
                        figure_ranges.push((figure_start, buf.len()));
                    }
                }
                if name == "aside" {
                    aside_depth = aside_depth.saturating_sub(1);
                    if aside_depth == 0 {
                        aside_ranges.push((aside_start, buf.len()));
                    }
                }
                if is_sidebar_container(e) {
                    sidebar_depth = sidebar_depth.saturating_sub(1);
                    if sidebar_depth == 0 {
                        sidebar_ranges.push((sidebar_start, buf.len()));
                    }
                }
                match name {
                    "picture" => {
                        if let Some(pic) = picture.take()
                            && let Some((offset, img)) = pic.finish()
                        {
                            if table_depth > 0 {
                                row_images.push(img);
                            } else {
                                images.push((offset, img));
                            }
                        }
                    }
                    "table" if table_depth > 0 => {
                        table_depth -= 1;
                        table_stack.pop();
                        buf.push(SEP);
                    }
                    "thead" if table_depth > 0 => {
                        if let Some(table) = table_stack.last_mut() {
                            table.in_thead = false;
                        }
                    }
                    "td" | "th" if table_depth > 0 => in_cell = false,
                    "a" if table_depth > 0 => {
                        if let Some((href, text)) = row_open_anchor.take() {
                            row_links.push((href, text));
                        }
                    }
                    "tr" if table_depth > 0 => {
                        let rendered = render_table_row(&row_cells, table_stack.last_mut());
                        if !rendered.is_empty() {
                            buf.push(SEP);
                            let start = buf.len();
                            buf.push_str(&rendered);
                            transformed_ranges.push((start, buf.len()));
                            for (href, text) in row_links.drain(..) {
                                links.push((start, href, text));
                            }
                            for img in row_images.drain(..) {
                                images.push((start, img));
                            }
                            buf.push(SEP);
                        }
                        row_cells.clear();
                        row_links.clear();
                        row_images.clear();
                        row_open_anchor = None;
                        in_cell = false;
                    }
                    "caption" if table_depth > 0 => {
                        buf.push(SEP);
                        in_caption = false;
                    }
                    _ if table_depth == 0 => {
                        if name == "a"
                            && let Some((start, href)) = open_anchor.take()
                        {
                            links.push((start, href, buf[start..].to_string()));
                        }
                        if is_line_boundary(e) {
                            buf.push(SEP);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // Split at boundaries, keep non-empty lines, and map every captured
    // offset onto its line.
    let mut out: Vec<CleanLine> = Vec::new();
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut line_start = 0usize;
    for segment in buf.split(SEP) {
        let line_end = line_start + segment.len();
        let text = normalize_ws(segment);
        if !text.is_empty() {
            let block = blocks
                .iter()
                .rev()
                .find(|(off, ..)| *off <= line_start)
                .or_else(|| blocks.iter().find(|(off, ..)| *off < line_end));
            let (block_tag, classes, heading) = match block {
                Some((_, tag, classes, heading)) => (tag.clone(), classes.clone(), *heading),
                None => (String::new(), Vec::new(), None),
            };
            let line_links = links
                .iter()
                .filter(|(off, _, _)| *off >= line_start && *off < line_end)
                .filter_map(|(_, href, t)| {
                    let text = normalize_ws(t);
                    (!text.is_empty()).then(|| Link {
                        text,
                        href: href.clone(),
                    })
                })
                .collect();
            let in_figure = figure_ranges
                .iter()
                .any(|&(s, e)| s <= line_start && line_end <= e.max(s));
            let in_aside = aside_ranges
                .iter()
                .any(|&(s, e)| s <= line_start && line_end <= e.max(s));
            let in_sidebar = sidebar_ranges
                .iter()
                .any(|&(s, e)| s <= line_start && line_end <= e.max(s));
            let transformed = transformed_ranges
                .iter()
                .any(|&(s, e)| s < line_end && line_start < e);
            let tag = derive_semantic_tag(
                &block_tag, &classes, heading, in_figure, in_aside, in_sidebar,
            );
            ranges.push((line_start, line_end));
            out.push(CleanLine {
                text,
                block_tag,
                classes,
                anchors: Vec::new(),
                links: line_links,
                images: Vec::new(),
                heading,
                in_figure,
                pagebreak: None,
                transformed,
                tag,
            });
        }
        line_start = line_end + SEP.len_utf8();
    }

    // Anchors and page breaks attach to the line containing them, else the
    // next line (an id on an empty block names what follows), else the last.
    for (offset, id) in anchors {
        if let Some(idx) = containing_or_next(&ranges, offset) {
            out[idx].anchors.push(id);
        }
    }
    // A marker inside a line names that line's page; a marker in an empty
    // block before it only applies when the line has none of its own.
    let containing = |offset: usize| {
        ranges
            .iter()
            .position(|&(start, end)| start <= offset && offset < end)
    };
    for (offset, page) in &pagebreaks {
        if let Some(idx) = containing(*offset)
            && out[idx].pagebreak.is_none()
        {
            out[idx].pagebreak = Some(page.clone());
        }
    }
    for (offset, page) in pagebreaks {
        if containing(offset).is_none()
            && let Some(idx) = containing_or_next(&ranges, offset)
            && out[idx].pagebreak.is_none()
        {
            out[idx].pagebreak = Some(page);
        }
    }
    // Images attach to the nearest line; ties prefer the line after (a figure
    // introduces the heading that follows it).
    for (offset, img) in images {
        if let Some(idx) = nearest_line(&ranges, offset) {
            out[idx].images.push(img);
        }
    }
    split_bullet_lists(out)
}

/// A paragraph that carries a whole ingredient list with bullets between the
/// items ("• 1 tbsp butter • 1 red onion, thinly sliced • 7 oz chicken
/// livers…", The Little Paris Kitchen) becomes one line per item, so the
/// items read as quantity lines and the model can claim them one by one.
/// Anchors, links and images stay on the first item; the split is marked
/// `transformed`.
fn split_bullet_lists(lines: Vec<CleanLine>) -> Vec<CleanLine> {
    const MIN_ITEMS: usize = 3;
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        let bullets = line.text.matches('•').count();
        if bullets < MIN_ITEMS || line.heading.is_some() {
            out.push(line);
            continue;
        }
        let items: Vec<String> = line
            .text
            .split('•')
            .map(|s| s.trim().trim_end_matches([',', ';']).trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if items.len() < MIN_ITEMS
            || items
                .iter()
                .filter(|i| crate::lines::looks_like_quantity_text(i))
                .count()
                * 2
                < items.len()
        {
            out.push(line);
            continue;
        }
        for (i, text) in items.into_iter().enumerate() {
            let mut piece = CleanLine {
                text,
                block_tag: line.block_tag.clone(),
                classes: line.classes.clone(),
                anchors: Vec::new(),
                links: Vec::new(),
                images: Vec::new(),
                heading: None,
                in_figure: line.in_figure,
                pagebreak: None,
                transformed: true,
                tag: line.tag.clone(),
            };
            if i == 0 {
                piece.anchors = line.anchors.clone();
                piece.links = line.links.clone();
                piece.images = line.images.clone();
                piece.pagebreak = line.pagebreak.clone();
            }
            out.push(piece);
        }
    }
    out
}

/// All lines of a document joined, for tests and `inspect`.
pub fn clean_to_text(xhtml: &str) -> String {
    clean_document(xhtml, "")
        .into_iter()
        .map(|l| l.text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn classes_of(e: &scraper::node::Element) -> Vec<String> {
    e.attr("class")
        .map(|c| c.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default()
}

fn heading_level(tag: &str) -> Option<u8> {
    match tag {
        "h1" => Some(1),
        "h2" => Some(2),
        "h3" => Some(3),
        "h4" => Some(4),
        "h5" => Some(5),
        "h6" => Some(6),
        _ => None,
    }
}

/// Compact semantic tag for a cleaned line, surfaced to the extraction model
/// as `[h2]`, `[li]`, `[aside]`, `[table]`, `[figcaption]`, `[recipe-title]`,
/// `[ingredient]`, `[headnote]`, `[sidebar]`, `[yield]`, or `[step]`.
fn derive_semantic_tag(
    block_tag: &str,
    classes: &[String],
    heading: Option<u8>,
    in_figure: bool,
    in_aside: bool,
    in_sidebar: bool,
) -> Option<String> {
    if block_tag == "figcaption" {
        return Some("figcaption".to_string());
    }
    if in_figure {
        return Some("caption".to_string());
    }
    if let Some(level) = heading {
        return Some(format!("h{level}"));
    }
    if block_tag == "tr" {
        return Some("table".to_string());
    }
    if block_tag == "aside" || in_aside {
        return Some("aside".to_string());
    }
    if let Some(hint) = semantic_class_hint(classes) {
        return Some(hint.to_string());
    }
    if block_tag == "li" {
        return Some("li".to_string());
    }
    if in_sidebar {
        return Some("sidebar".to_string());
    }
    None
}

/// Normalize meaningful publisher CSS class tokens into compact semantic hints.
fn semantic_class_hint(classes: &[String]) -> Option<&'static str> {
    for raw in classes {
        let norm = raw.trim().to_ascii_lowercase().replace('_', "-");
        let hint = match norm.as_str() {
            "recipe-title" | "recipetitle" | "rt" | "rtitle" | "recipe-name" | "recipe-head"
            | "recipe-heading" => Some("recipe-title"),
            "ingredient" | "ingredients" | "ing" | "ingred" | "ril" | "rilf" | "il-item"
            | "ing-list" | "recipe-ingredient" => Some("ingredient"),
            "headnote" | "head-note" | "rhnf" | "rhn" | "recipe-intro" | "recipe-headnote" => {
                Some("headnote")
            }
            "sidebar" | "side-bar" | "callout" | "tip-box" | "sidebar-box" => Some("sidebar"),
            "yield" | "recipe-yield" | "ry" | "serves" | "servings" | "bullseye" => Some("yield"),
            "step" | "steps" | "method" | "direction" | "directions" | "instruction"
            | "instructions" | "rp" | "rpf" | "recipe-step" => Some("step"),
            _ => None,
        };
        if hint.is_some() {
            return hint;
        }
    }
    None
}

fn is_sidebar_container(e: &scraper::node::Element) -> bool {
    e.attr("class").is_some_and(|classes| {
        classes.split_whitespace().any(|c| {
            let norm = c.to_ascii_lowercase().replace('_', "-");
            matches!(
                norm.as_str(),
                "sidebar" | "side-bar" | "callout" | "tip-box" | "sidebar-box"
            )
        })
    })
}

fn non_empty_attr(e: &scraper::node::Element, name: &str) -> Option<String> {
    e.attr(name)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

fn image_from_img(e: &scraper::node::Element, doc_path: &str) -> Option<ImageRef> {
    let src = e
        .attr("src")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| e.attr("srcset").and_then(pick_srcset_url))?;
    let path = resolve_image_src(doc_path, src)?;
    let mime = image_mime(&path)?;
    Some(ImageRef {
        path,
        mime,
        alt: non_empty_attr(e, "alt"),
        caption: None,
        line: None,
    })
}

fn image_from_source(e: &scraper::node::Element, doc_path: &str) -> Option<ImageRef> {
    let srcset = e.attr("srcset")?;
    let url = pick_srcset_url(srcset)?;
    let path = resolve_image_src(doc_path, url)?;
    let mime = image_mime(&path)?;
    Some(ImageRef {
        path,
        mime,
        alt: None,
        caption: None,
        line: None,
    })
}

/// Extract an SVG `<image href="...">` or `<image xlink:href="...">`.
/// html5ever parses `xlink:href` in the xlink namespace with local name `href`,
/// so we inspect all attributes matching `"href"` or ending in `":href"`.
fn image_from_svg_image(e: &scraper::node::Element, doc_path: &str) -> Option<ImageRef> {
    let href = e
        .attrs()
        .find(|(k, v)| (*k == "href" || k.ends_with(":href")) && !v.trim().is_empty())
        .map(|(_, v)| v)?;
    let path = resolve_image_src(doc_path, href)?;
    let mime = image_mime(&path)?;
    let alt = non_empty_attr(e, "alt")
        .or_else(|| non_empty_attr(e, "aria-label"))
        .or_else(|| non_empty_attr(e, "title"));
    Some(ImageRef {
        path,
        mime,
        alt,
        caption: None,
        line: None,
    })
}

/// Choose the highest-resolution (or first) candidate URL from an HTML `srcset`.
fn pick_srcset_url(srcset: &str) -> Option<&str> {
    let mut best: Option<(f64, &str)> = None;
    for candidate in srcset.split(',') {
        let mut parts = candidate.split_whitespace();
        let Some(url) = parts.next().filter(|u| !u.is_empty()) else {
            continue;
        };
        let weight = parts
            .next()
            .and_then(|desc| {
                desc.strip_suffix('w')
                    .or_else(|| desc.strip_suffix('x'))
                    .and_then(|n| n.parse::<f64>().ok())
            })
            .unwrap_or(1.0);
        if best.is_none_or(|(bw, _)| weight > bw) {
            best = Some((weight, url));
        }
    }
    best.map(|(_, url)| url)
}

/// `<figure>`, `<figcaption>`, or any element whose class marks a caption
/// (`cap`, `caption`, `caption_img`, `figcaption`, …). Publisher class names
/// vary but the `cap` stem is near-universal.
fn is_figure(e: &scraper::node::Element) -> bool {
    matches!(e.name(), "figure" | "figcaption")
        || e.attr("class").is_some_and(|classes| {
            classes.split_whitespace().any(|c| {
                let c = c.to_ascii_lowercase();
                c == "cap"
                    || c.starts_with("caption")
                    || c.starts_with("figcap")
                    || c.starts_with("fig_cap")
            })
        })
}

/// The page number carried by a page break marker, when `element` is one.
fn pagebreak_value(element: ElementRef<'_>) -> Option<String> {
    let e = element.value();
    let is_marker = e
        .attr("epub:type")
        .is_some_and(|t| t.split_whitespace().any(|t| t == "pagebreak"))
        || e.attr("role") == Some("doc-pagebreak");
    if !is_marker {
        return None;
    }
    let value = e
        .attr("title")
        .or_else(|| e.attr("aria-label"))
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .or_else(|| {
            let text = normalize_ws(&element.text().collect::<String>());
            (!text.is_empty()).then_some(text)
        })
        .or_else(|| e.attr("id").and_then(page_from_id));
    Some(value.unwrap_or_default())
}

/// `page_79`, `pg79`, `p79`, `page79` → `79`.
pub fn page_from_id(id: &str) -> Option<String> {
    let lower = id.to_ascii_lowercase();
    for prefix in ["page_", "page-", "page", "pg_", "pg", "p"] {
        if let Some(rest) = lower.strip_prefix(prefix)
            && !rest.is_empty()
            && rest.chars().all(|c| c.is_ascii_digit())
        {
            return Some(rest.to_string());
        }
    }
    None
}

fn containing_or_next(ranges: &[(usize, usize)], offset: usize) -> Option<usize> {
    ranges
        .iter()
        .position(|&(start, end)| start <= offset && offset < end)
        .or_else(|| ranges.iter().position(|&(start, _)| start >= offset))
        .or_else(|| ranges.len().checked_sub(1))
}

/// Index of the line nearest a buffer `offset`. Distance is 0 inside a line's
/// range, else the gap to the nearest edge; ties prefer the line after.
fn nearest_line(ranges: &[(usize, usize)], offset: usize) -> Option<usize> {
    let mut best: Option<(usize, usize, bool)> = None;
    for (i, &(start, end)) in ranges.iter().enumerate() {
        let (dist, after) = if offset < start {
            (start - offset, true)
        } else if offset >= end {
            (offset - end + 1, false)
        } else {
            (0, false)
        };
        let better = match best {
            None => true,
            Some((bd, _, b_after)) => dist < bd || (dist == bd && after && !b_after),
        };
        if better {
            best = Some((dist, i, after));
        }
    }
    best.map(|(_, i, _)| i)
}

/// Resolve an `<img src>` against its document. External and inline sources
/// have no archive entry and are dropped.
fn resolve_image_src(doc_path: &str, src: &str) -> Option<String> {
    let src = src.trim();
    let lower = src.to_ascii_lowercase();
    if src.is_empty()
        || lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("data:")
    {
        return None;
    }
    let dir = doc_path.rfind('/').map(|i| &doc_path[..i]).unwrap_or("");
    let path = resolve_href(dir, src);
    (!path.is_empty()).then_some(path)
}

/// Whether an href points within the book rather than to the web.
pub fn is_internal_href(href: &str) -> bool {
    let h = href.trim();
    !h.is_empty()
        && !h.starts_with("http://")
        && !h.starts_with("https://")
        && !h.starts_with("mailto:")
        && (h.starts_with('#') || h.contains(".htm") || h.contains(".xhtml") || h.contains('#'))
}

/// Numeric superscript internal links are editorial footnote markers, not
/// food text.
fn is_footnote_marker(element: ElementRef<'_>) -> bool {
    element.value().name() == "a"
        && element.value().attr("href").is_some_and(is_internal_href)
        && element
            .descendants()
            .filter_map(ElementRef::wrap)
            .any(|e| e.value().name() == "sup")
        && {
            let text = element.text().collect::<String>();
            !text.trim().is_empty() && text.trim().chars().all(|c| c.is_ascii_digit())
        }
}

/// A `<sup>` holding the numerator of a typeset fraction: digits, then a
/// slash (inside it or right after) or a `<sub>` denominator, as in
/// `1<sup>1</sup>/<sub>2</sub>`.
fn is_fraction_numerator(element: ElementRef<'_>) -> bool {
    const SLASHES: [char; 2] = ['/', '\u{2044}'];
    let text = element.text().collect::<String>();
    let digits = text.trim_end_matches(SLASHES);
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    if digits.len() < text.len() {
        return true;
    }
    match element.next_sibling().map(|n| n.value()) {
        Some(Node::Text(t)) => t.starts_with(SLASHES),
        Some(Node::Element(e)) => e.name() == "sub",
        _ => false,
    }
}

/// Tags that introduce a line break: every block-level element plus `<br>`.
fn is_block(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "div"
            | "li"
            | "ul"
            | "ol"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "dl"
            | "dt"
            | "dd"
            | "blockquote"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "aside"
            | "main"
            | "nav"
            | "figure"
            | "figcaption"
            | "caption"
            | "pre"
            | "hr"
            | "br"
    )
}

/// Publisher yield spans are standalone metadata even when nested in a
/// headnote. Other inline spans stay joined (fractions, emphasis, names).
fn is_line_boundary(e: &scraper::node::Element) -> bool {
    is_block(e.name())
        || e.attr("class").is_some_and(|classes| {
            classes
                .split_whitespace()
                .any(|class| matches!(class, "yield" | "bullseye"))
        })
}

/// Non-rendered subtrees whose text must be dropped.
fn is_skip(tag: &str) -> bool {
    matches!(tag, "head" | "script" | "style" | "noscript" | "title")
}

/// Expand every self-closing non-void tag (`<span …/>`, `<a id="x"/>`,
/// `<script src="k.js"/>`) into an explicit open/close pair.
///
/// EPUB documents are XHTML, where `<span/>` is empty. html5ever is an HTML
/// parser, where `<span/>` *opens* a span that swallows everything up to the
/// enclosing block. A self-closing page-break marker would then own the recipe
/// title after it, and a self-closing `<script/>` in `<head>` would own the
/// whole body (this once dropped a 22-chapter cookbook to zero lines).
/// Comments, CDATA, and processing instructions are copied through.
fn expand_self_closing(xhtml: &str) -> std::borrow::Cow<'_, str> {
    if !xhtml.contains("/>") {
        return std::borrow::Cow::Borrowed(xhtml);
    }
    let bytes = xhtml.as_bytes();
    let mut out = String::with_capacity(xhtml.len() + 64);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            let ch = xhtml[i..].chars().next().unwrap_or('\u{fffd}');
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        // Copy comments, CDATA, doctype, and processing instructions verbatim.
        let rest = &xhtml[i..];
        let literal_end = if rest.starts_with("<!--") {
            rest.find("-->").map(|e| e + 3)
        } else if rest.starts_with("<![CDATA[") {
            rest.find("]]>").map(|e| e + 3)
        } else if rest.starts_with("<!") || rest.starts_with("<?") {
            rest.find('>').map(|e| e + 1)
        } else {
            None
        };
        if let Some(len) = literal_end {
            out.push_str(&rest[..len]);
            i += len;
            continue;
        }
        // A tag: read the name, then attributes honoring quotes, up to '>'.
        let name_len = rest[1..]
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == ':' || c == '_'))
            .unwrap_or(rest.len() - 1);
        if name_len == 0 {
            out.push('<');
            i += 1;
            continue;
        }
        let name = &rest[1..1 + name_len];
        let mut j = 1 + name_len;
        let mut quote: Option<u8> = None;
        let rb = rest.as_bytes();
        while j < rb.len() {
            match (quote, rb[j]) {
                (Some(q), c) if c == q => quote = None,
                (Some(_), _) => {}
                (None, b'"') | (None, b'\'') => quote = Some(rb[j]),
                (None, b'>') => break,
                _ => {}
            }
            j += 1;
        }
        let Some(tag) = rest.get(..j + 1) else {
            out.push_str(rest);
            break;
        };
        let inner = &tag[..tag.len() - 1];
        if inner.trim_end().ends_with('/') && !is_void(&name.to_ascii_lowercase()) {
            out.push_str(inner.trim_end().trim_end_matches('/').trim_end());
            out.push_str("></");
            out.push_str(name);
            out.push('>');
        } else {
            out.push_str(tag);
        }
        i += tag.len();
    }
    std::borrow::Cow::Owned(out)
}

fn is_void(tag: &str) -> bool {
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

#[derive(Default)]
struct TableState {
    headers: Vec<String>,
    in_thead: bool,
    seen_data_row: bool,
}

/// Render one table row into a single line.
///
/// - Multi-batch tables (e.g. `Half Batch | Full Batch` or multiple columns with
///   the same unit such as `500 g` and `1000 g`) preserve their column headers
///   and render each column explicitly instead of mashing them into dual units.
/// - Baker's percentage tables preserve both the measurement and the `%` column
///   along with their headers.
/// - Single-batch dual-unit tables (e.g. `750 g` and `5¾ cups`) render as
///   `"{name} ({weight} | {volume})"`.
fn render_table_row(raw_cells: &[(String, bool)], table: Option<&mut TableState>) -> String {
    let non_empty: Vec<(String, bool)> = raw_cells
        .iter()
        .map(|(c, is_th)| (normalize_ws(c), *is_th))
        .filter(|(c, _)| !c.is_empty())
        .collect();
    if non_empty.is_empty() {
        return String::new();
    }
    if non_empty.len() == 1 {
        return non_empty[0].0.clone();
    }

    let cells: Vec<String> = non_empty.iter().map(|(c, _)| c.clone()).collect();
    let all_non_empty_th = non_empty.iter().all(|(_, is_th)| *is_th);
    let kinds: Vec<CellKind> = cells.iter().map(|c| classify_cell(c)).collect();

    // Detect and capture the table's column header row only when it is
    // genuinely marked up as a header (`<thead>` / all-`<th>` cells) or when
    // every cell matches a known column-header vocabulary (never silently
    // discarding an ordinary ingredient row).
    if let Some(table) = table {
        if table.headers.is_empty() && (table.in_thead || !table.seen_data_row) {
            let all_text = kinds.iter().all(|k| matches!(k, CellKind::Text));
            let all_generic = all_text && cells.iter().all(|c| is_column_header(c));
            let is_multi_batch_vocab = all_text
                && is_column_header(&cells[0])
                && is_multi_batch_headers(&cells)
                && cells[1..].iter().all(|c| {
                    is_column_header(c) || is_explicit_batch_header(c) || is_size_batch_header(c)
                });
            let is_bakers_pct_row = all_text
                && cells.len() >= 3
                && !looks_like_quantity_cell(&cells[0])
                && cells[1..].iter().any(|c| is_bakers_pct_header(c))
                && cells[1..]
                    .iter()
                    .all(|c| is_column_header(c) || is_explicit_batch_header(c));
            let markup_header = (table.in_thead || all_non_empty_th)
                && (all_text
                    || cells
                        .iter()
                        .any(|c| is_column_header(c) || is_explicit_batch_header(c)));
            let looks_like_header =
                markup_header || all_generic || is_multi_batch_vocab || is_bakers_pct_row;
            if looks_like_header {
                table.headers = cells.clone();
                if is_multi_batch_headers(&table.headers)
                    || table.headers.iter().any(|h| is_bakers_pct_header(h))
                {
                    return cells.join(" | ");
                }
                // Pure generic single-batch headers (`INGREDIENT | QUANTITY`,
                // `INGREDIENT | WEIGHT | VOLUME`): carry no extra information.
                return String::new();
            }
        }
        table.seen_data_row = true;

        let headers = &table.headers;
        let multi_batch = is_multi_batch_headers(headers) || has_duplicate_unit_columns(&kinds);
        let pct_col = headers.iter().position(|h| is_bakers_pct_header(h));
        let has_pct = pct_col.is_some() || kinds.iter().any(|k| matches!(k, CellKind::Percent));

        if multi_batch {
            if headers.len() == cells.len() {
                let labeled: Vec<String> = headers[1..]
                    .iter()
                    .zip(&cells[1..])
                    .map(|(h, v)| {
                        let val = format_cell_for_header(v, h);
                        format!("{h}: {val}")
                    })
                    .collect();
                return format!("{} | {}", cells[0], labeled.join(" | "));
            }
            return cells.join(" | ");
        }

        if has_pct && matches!(kinds[0], CellKind::Text) {
            let mut measures = Vec::new();
            let mut pcts = Vec::new();
            let mut extras = Vec::new();
            for (idx, (cell, kind)) in cells.iter().zip(&kinds).enumerate().skip(1) {
                let is_pct_idx = pct_col == Some(idx);
                match kind {
                    CellKind::Measure(_) => measures.push(cell.as_str()),
                    CellKind::Percent => {
                        let label = headers.get(idx).map(String::as_str).unwrap_or("Baker's %");
                        pcts.push(format!("{label}: {cell}"));
                    }
                    CellKind::Number if is_pct_idx => {
                        let label = headers.get(idx).map(String::as_str).unwrap_or("Baker's %");
                        pcts.push(format!("{label}: {cell}%"));
                    }
                    CellKind::Number => {
                        pcts.push(format!("{cell}%"));
                    }
                    CellKind::Text => extras.push(cell.as_str()),
                }
            }
            if !measures.is_empty() {
                let mut out = format!("{} ({})", cells[0], measures.join(" | "));
                if !pcts.is_empty() {
                    out.push_str(" | ");
                    out.push_str(&pcts.join(" | "));
                }
                if !extras.is_empty() {
                    out.push(' ');
                    out.push_str(&extras.join(" "));
                }
                return out;
            }
            return cells.join(" | ");
        }
    } else if has_duplicate_unit_columns(&kinds) {
        return cells.join(" | ");
    }

    let measures: Vec<&str> = cells
        .iter()
        .zip(&kinds)
        .filter(|(_, k)| matches!(k, CellKind::Measure(_)))
        .map(|(c, _)| c.as_str())
        .collect();
    if !measures.is_empty() && matches!(kinds[0], CellKind::Text) {
        let bare_ratios: Vec<String> = cells
            .iter()
            .zip(&kinds)
            .skip(1)
            .filter_map(|(c, k)| match k {
                CellKind::Percent => Some(c.clone()),
                CellKind::Number => Some(format!("{c}%")),
                _ => None,
            })
            .collect();
        let extra: Vec<&str> = cells
            .iter()
            .zip(&kinds)
            .skip(1)
            .filter(|(_, k)| matches!(k, CellKind::Text))
            .map(|(c, _)| c.as_str())
            .collect();
        let mut out = format!("{} ({})", cells[0], measures.join(" | "));
        if !bare_ratios.is_empty() {
            out.push_str(" | ");
            out.push_str(&bare_ratios.join(" | "));
        }
        if !extra.is_empty() {
            out.push(' ');
            out.push_str(&extra.join(" "));
        }
        out
    } else {
        cells.join(" ")
    }
}

fn format_cell_for_header(cell: &str, header: &str) -> String {
    if is_bakers_pct_header(header)
        && !cell.ends_with('%')
        && cell.trim().replace(',', "").parse::<f64>().is_ok()
    {
        format!("{cell}%")
    } else {
        cell.to_string()
    }
}

fn normalize_header_label(cell: &str) -> String {
    cell.trim()
        .to_lowercase()
        .replace(['’', '‘'], "'")
        .replace('×', "x")
        .replace(['–', '—'], "-")
}

fn looks_like_quantity_cell(cell: &str) -> bool {
    let trimmed = cell.trim();
    trimmed
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_digit() || ingredient::fraction::is_vulgar(ch))
}

fn is_bakers_pct_header(cell: &str) -> bool {
    let lower = normalize_header_label(cell);
    matches!(
        lower.as_str(),
        "baker's percentage" | "baker's %" | "bakers percentage" | "bakers %" | "percentage" | "%"
    )
}

fn is_scale_number(tok: &str) -> bool {
    let t = tok.trim_end_matches(':');
    if t.is_empty() {
        return false;
    }
    if t.chars().all(ingredient::fraction::is_vulgar) {
        return true;
    }
    // Simple fraction like `1/2` or range like `4-6`.
    if let Some((a, b)) = t.split_once('/') {
        return !a.is_empty()
            && !b.is_empty()
            && a.chars().all(|c| c.is_ascii_digit())
            && b.chars().all(|c| c.is_ascii_digit());
    }
    if let Some((a, b)) = t.split_once('-') {
        return !a.is_empty()
            && !b.is_empty()
            && a.chars().all(|c| c.is_ascii_digit())
            && b.chars().all(|c| c.is_ascii_digit());
    }
    t.parse::<f64>().is_ok_and(|v| v > 0.0)
}

fn is_scale_adjective(tok: &str) -> bool {
    matches!(
        tok,
        "half"
            | "full"
            | "single"
            | "double"
            | "triple"
            | "small"
            | "medium"
            | "large"
            | "mini"
            | "standard"
            | "regular"
            | "one"
            | "two"
            | "three"
            | "four"
            | "six"
            | "eight"
            | "dozen"
    )
}

fn is_batch_noun(tok: &str) -> bool {
    matches!(
        tok,
        "batch"
            | "batches"
            | "loaf"
            | "loaves"
            | "serving"
            | "servings"
            | "portion"
            | "portions"
            | "recipe"
            | "recipes"
            | "cake"
            | "cakes"
            | "pie"
            | "pies"
            | "tart"
            | "tarts"
            | "pizza"
            | "pizzas"
            | "pan"
            | "pans"
            | "tray"
            | "trays"
            | "sheet"
            | "sheets"
            | "jar"
            | "jars"
            | "yield"
            | "yields"
            | "round"
            | "rounds"
            | "boule"
            | "boules"
    )
}

/// True when `cell` explicitly names a batch/yield scale (e.g. `"Half Batch"`,
/// `"Full Batch"`, `"1 Loaf"`, `"2 Loaves"`, `"1x"`, `"2x"`, `"4 Servings"`,
/// `"Serves 8"`), without matching ordinary ingredient text like `"for serving"`
/// or `"Brioche loaf"`.
fn is_explicit_batch_header(cell: &str) -> bool {
    let lower = normalize_header_label(cell);
    if lower.is_empty() {
        return false;
    }
    // Multiplier forms: `1x`, `2x`, `0.5x`, `1/2x`, `½x`, `2 x`.
    if let Some(prefix) = lower.strip_suffix('x') {
        let num = prefix.trim();
        if !num.is_empty() && is_scale_number(num) {
            return true;
        }
    }
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    if tokens.len() < 2 || tokens.len() > 4 {
        return false;
    }
    // `serves 4`, `serves 6-8`, `makes 12`, `yield 2`, `yield: 4`.
    let first = tokens[0].trim_end_matches(':');
    if matches!(first, "serves" | "makes" | "yield") {
        if tokens.len() == 2 && is_scale_number(tokens[1]) {
            return true;
        }
        if tokens.len() == 3 && is_scale_number(tokens[1]) && is_batch_noun(tokens[2]) {
            return true;
        }
    }
    // Strip optional leading `for` (`for 4 servings` -> `4 servings`, never `for serving`).
    let rest = if tokens[0] == "for" {
        &tokens[1..]
    } else {
        &tokens[..]
    };
    match rest {
        [scale, noun] => {
            (is_scale_number(scale) || is_scale_adjective(scale)) && is_batch_noun(noun)
                || (*scale == "batch"
                    && (is_scale_number(noun) || matches!(*noun, "a" | "b" | "c" | "one" | "two")))
        }
        [a, b, noun] => is_scale_number(a) && is_scale_number(b) && is_batch_noun(noun),
        [a, "to", b, noun] => is_scale_number(a) && is_scale_number(b) && is_batch_noun(noun),
        _ => false,
    }
}

/// Bare size/multiplier words (`Small`, `Large`, `Half`, `Full`, `Double`)
/// that only act as batch headers when paired with another batch header.
fn is_size_batch_header(cell: &str) -> bool {
    let lower = normalize_header_label(cell);
    matches!(
        lower.as_str(),
        "half"
            | "full"
            | "single"
            | "double"
            | "triple"
            | "small"
            | "medium"
            | "large"
            | "mini"
            | "regular"
            | "standard"
    )
}

/// True when 2+ headers after column 0 explicitly denote distinct batch/yield
/// scales (e.g. `Half Batch | Full Batch`, `1 Loaf | 2 Loaves`, `1x | 2x`,
/// `4 Servings | 8 Servings`, or `Small | Large`), never misclassifying
/// unit columns like `Weight (g)` or metadata columns like `Notes`/`Prep`.
fn is_multi_batch_headers(headers: &[String]) -> bool {
    if headers.len() < 3 {
        return false;
    }
    let batch_cols = headers[1..]
        .iter()
        .filter(|h| {
            !is_bakers_pct_header(h)
                && !is_unit_column_header(h)
                && (is_explicit_batch_header(h) || is_size_batch_header(h))
        })
        .count();
    batch_cols >= 2
}

fn is_unit_qualifier(paren: &str) -> bool {
    let inner = paren.trim();
    if inner.is_empty() {
        return false;
    }
    inner
        .split(['/', ',', ' ', '|'])
        .filter(|t| !t.is_empty())
        .all(|tok| {
            matches!(
                tok,
                "g" | "gm"
                    | "gms"
                    | "gram"
                    | "grams"
                    | "kg"
                    | "oz"
                    | "ounce"
                    | "ounces"
                    | "lb"
                    | "lbs"
                    | "pound"
                    | "pounds"
                    | "ml"
                    | "l"
                    | "liter"
                    | "liters"
                    | "cup"
                    | "cups"
                    | "tbsp"
                    | "tsp"
                    | "metric"
                    | "imperial"
                    | "us"
                    | "u.s."
                    | "weight"
                    | "volume"
            )
        })
}

fn is_unit_column_header(cell: &str) -> bool {
    const UNIT_HEADERS: &[&str] = &[
        "quantity",
        "quantities",
        "amount",
        "amounts",
        "measure",
        "measures",
        "measurement",
        "measurements",
        "weight",
        "weights",
        "volume",
        "volumes",
        "metric",
        "imperial",
        "us",
        "u.s.",
        "us customary",
        "grams",
        "gram",
        "g",
        "ounces",
        "ounce",
        "oz",
        "cups",
        "cup",
        "ml",
        "metric weight",
        "us weight",
        "metric volume",
        "us volume",
    ];
    let lower = normalize_header_label(cell);
    if UNIT_HEADERS.contains(&lower.as_str()) {
        return true;
    }
    if let Some((base, rest)) = lower.split_once('(')
        && let Some(inner) = rest.strip_suffix(')')
        && is_unit_qualifier(inner)
    {
        return UNIT_HEADERS.contains(&base.trim());
    }
    false
}

/// True when two or more columns in the same row use the exact same measurement
/// unit (e.g. `500 g` and `1000 g`), indicating multi-batch rather than dual units.
fn has_duplicate_unit_columns(kinds: &[CellKind]) -> bool {
    let mut seen: Vec<&ingredient::unit::Unit> = Vec::new();
    for kind in kinds {
        if let CellKind::Measure(unit) = kind {
            if seen.contains(&unit) {
                return true;
            }
            seen.push(unit);
        }
    }
    false
}

/// Generic single-batch table column headers.
fn is_column_header(cell: &str) -> bool {
    const HEADERS: &[&str] = &[
        "ingredient",
        "ingredients",
        "item",
        "items",
        "component",
        "components",
        "note",
        "notes",
        "prep",
        "preparation",
        "comment",
        "comments",
        "yield",
    ];
    if is_unit_column_header(cell) || is_bakers_pct_header(cell) {
        return true;
    }
    let lower = normalize_header_label(cell);
    HEADERS.contains(&lower.as_str())
}

enum CellKind {
    /// A number with a real unit (`400 g`): carries its unit to detect same-unit multi-batch columns.
    Measure(ingredient::unit::Unit),
    /// An explicit percentage (`100%`, `65%`).
    Percent,
    /// A bare number (`40`): a ratio cell.
    Number,
    Text,
}

fn classify_cell(cell: &str) -> CellKind {
    let trimmed = cell.trim();
    if let Some(number) = trimmed.strip_suffix('%')
        && number.trim().replace(',', "").parse::<f64>().is_ok()
    {
        return CellKind::Percent;
    }
    let parsed = ingredient::from_str(cell);
    let measures = parsed.effective_measures();
    if let Some(m) = measures
        .iter()
        .find(|m| !matches!(m.unit(), ingredient::unit::Unit::Whole))
    {
        CellKind::Measure(m.unit().clone())
    } else if !measures.is_empty() && parsed.primary_name().trim().is_empty() {
        CellKind::Number
    } else {
        CellKind::Text
    }
}

/// Collapse whitespace (including NBSP) to single spaces, trim, and drop stray
/// control characters. Private Use Area glyphs are kept as-is.
pub fn normalize_ws(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .filter(|c| c.is_whitespace() || !c.is_control())
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case::paragraphs("<p>1 cup flour</p><p>2 eggs</p>", "1 cup flour\n2 eggs")]
    #[case::list_items(
        "<ul><li>1 tsp salt</li><li>3 cloves garlic</li></ul>",
        "1 tsp salt\n3 cloves garlic"
    )]
    #[case::divs(
        "<div class=\"IL_item\">1 oz chiles</div><div class=\"IL_item\">5 g salt</div>",
        "1 oz chiles\n5 g salt"
    )]
    #[case::line_break("<p>line one<br/>line two</p>", "line one\nline two")]
    #[case::bakers_pct_preserved_with_headers(
        "<table><tr><th>INGREDIENT</th><th>QUANTITY</th><th>BAKER’S PERCENTAGE</th></tr><tr><td>White flour</td><td>1,000 g</td><td>100%</td></tr></table>",
        "INGREDIENT | QUANTITY | BAKER’S PERCENTAGE\nWhite flour (1,000 g) | BAKER’S PERCENTAGE: 100%"
    )]
    #[case::generic_headers_dropped(
        "<table><tr><th>INGREDIENT</th><th>WEIGHT</th><th>VOLUME</th></tr><tr><td>White flour</td><td>750 g</td><td>5¾ cups</td></tr></table>",
        "White flour (750 g | 5¾ cups)"
    )]
    #[case::multi_batch_table_preserves_headers(
        "<table><tr><th>Ingredient</th><th>Half Batch</th><th>Full Batch</th></tr><tr><td>Flour</td><td>500 g</td><td>1000 g</td></tr></table>",
        "Ingredient | Half Batch | Full Batch\nFlour | Half Batch: 500 g | Full Batch: 1000 g"
    )]
    #[case::footnote(
        "<p>1 teaspoon seeds, roasted<a href='#note1'><sup>1</sup></a> and crushed</p><p id='note1'>1 Roast in a dry pan.</p>",
        "1 teaspoon seeds, roasted and crushed\n1 Roast in a dry pan."
    )]
    #[case::superscript_not_reference("<p>2<sup>3</sup> cups</p>", "23 cups")]
    // A typeset mixed number keeps its whole apart from the numerator.
    #[case::mixed_fraction_after_metric(
        "<p>212 g/1<sup>1</sup>/<sub>2</sub> cups Kamut flour</p>",
        "212 g/1 1/2 cups Kamut flour"
    )]
    #[case::mixed_fraction_line_start(
        "<p>2<sup>1</sup>/<sub>4</sub> t baking powder</p>",
        "2 1/4 t baking powder"
    )]
    #[case::mixed_fraction_in_table_cell(
        "<table><tr><td>Water</td><td>1<sup>1</sup>/<sub>3</sub> cups water</td></tr></table>",
        "Water (1 1/3 cups water)"
    )]
    #[case::mixed_fraction_slash_inside_sup(
        "<p>1<sup>1\u{2044}</sup><sub>3</sub> cups water</p>",
        "1 1\u{2044}3 cups water"
    )]
    #[case::mixed_fraction_sub_denominator("<p>1<sup>1</sup><sub>2</sub> cups</p>", "1 12 cups")]
    #[case::bare_fraction("<p><sup>1</sup>/<sub>2</sub> cup sugar</p>", "1/2 cup sugar")]
    #[case::spaced_mixed_fraction("<p>1 <sup>1</sup>/<sub>2</sub> cups</p>", "1 1/2 cups")]
    // Footnote markers are still dropped.
    #[case::footnote_after_word("<p>flour<a href='#n1'><sup>1</sup></a></p>", "flour")]
    #[case::footnote_after_digit(
        "<p>2 cups flour 2<a href='#n2'><sup>2</sup></a>/3</p>",
        "2 cups flour 2/3"
    )]
    // Unlinked superscripts that are not fraction numerators are untouched.
    #[case::unlinked_superscript_after_word("<p>flour<sup>1</sup></p>", "flour1")]
    #[case::bracket_superscript("<p>word<sup>[2]</sup></p>", "word[2]")]
    #[case::inline("<p>1 cup <b>all-purpose</b> flour</p>", "1 cup all-purpose flour")]
    #[case::small_runs(
        "<p class=\"sub-head-fp\">P<small>OLENTA</small> <i>with</i> F<small>RESH</small> C<small>ORN</small></p>",
        "POLENTA with FRESH CORN"
    )]
    #[case::dropcap_span_in_strong(
        "<p class=\"title\"><strong><span id=\"page_42\">R</span>OASTED CHICKEN</strong></p>",
        "ROASTED CHICKEN"
    )]
    #[case::dropcap_multi_letter_span(
        "<p class=\"title\"><span id=\"page_43\">PA</span>NCAKES</p>",
        "PANCAKES"
    )]
    #[case::inline_step_number_period_span(
        "<p class=\"step\">1<span class=\"dot\">.</span>Heat the grill to high.</p>",
        "1.Heat the grill to high."
    )]
    #[case::nbsp("<p>1\u{a0}cup\n\n  flour</p>", "1 cup flour")]
    #[case::nested("<table><tr><td><p>200 g flour</p></td></tr></table>", "200 g flour")]
    #[case::bakers_table_row(
        "<table><tr>\
         <td><p class=\"table\">High-extraction wheat flour</p></td>\
         <td><p class=\"table\">40</p></td>\
         <td><p class=\"table\">400 g</p></td></tr></table>",
        "High-extraction wheat flour (400 g) | 40%"
    )]
    #[case::bakers_table_full(
        "<table>\
         <tr><td><p>FLOUR</p></td><td><p>BAKER\u{2019}S %</p></td><td><p>WEIGHT</p></td></tr>\
         <tr><td><p>WATER</p></td><td><p>85</p></td><td><p>850 g</p></td></tr>\
         <tr><td colspan=\"3\"><p>+ RYE FLAKES FOR COATING (OPTIONAL)</p></td></tr>\
         </table>",
        "FLOUR | BAKER\u{2019}S % | WEIGHT\nWATER (850 g) | BAKER\u{2019}S %: 85%\n+ RYE FLAKES FOR COATING (OPTIONAL)"
    )]
    #[case::drops_style(
        "<html><head><title>T</title><style>p{color:red}</style></head><body><p>real text</p></body></html>",
        "real text"
    )]
    #[case::self_closing_script_head(
        "<html><head><script type=\"text/javascript\" src=\"kobo.js\"/></head><body><p>1 cup flour</p><p>2 eggs</p></body></html>",
        "1 cup flour\n2 eggs"
    )]
    #[case::self_closing_style(
        "<html><head><style/></head><body><p>real text</p></body></html>",
        "real text"
    )]
    // A page-break marker's own text is the page number, not prose.
    #[case::pagebreak_text_dropped(
        "<p><span epub:type=\"pagebreak\" id=\"pg79\">79</span>Cranberry Pie</p>",
        "Cranberry Pie"
    )]
    fn cleans_xhtml(#[case] html: &str, #[case] expected: &str) {
        assert_eq!(clean_to_text(html), expected);
    }

    #[rstest]
    #[case::span("<p><span a=\"1\"/>Title</p>", "<p><span a=\"1\"></span>Title</p>")]
    #[case::anchor("<a id=\"x\" /><p>T</p>", "<a id=\"x\"></a><p>T</p>")]
    #[case::void_untouched("<p><br/><img src=\"a.jpg\"/></p>", "<p><br/><img src=\"a.jpg\"/></p>")]
    #[case::quoted_slash_gt("<a title=\"x/>y\">t</a>", "<a title=\"x/>y\">t</a>")]
    #[case::comment("<!-- <span/> --><p>T</p>", "<!-- <span/> --><p>T</p>")]
    #[case::script(
        "<script src=\"k.js\"/><p>T</p>",
        "<script src=\"k.js\"></script><p>T</p>"
    )]
    #[case::pi("<?xml version=\"1.0\"?><p/>", "<?xml version=\"1.0\"?><p></p>")]
    fn expands_self_closing(#[case] input: &str, #[case] expected: &str) {
        assert_eq!(expand_self_closing(input), expected);
    }

    #[test]
    fn records_block_tag_classes_and_heading() {
        let lines = clean_document(
            "<h2 class=\"rt bold\">Title</h2><p class=\"ril\">1 cup flour</p>",
            "c.xhtml",
        );
        assert_eq!(lines[0].block_tag, "h2");
        assert_eq!(lines[0].classes, ["rt", "bold"]);
        assert_eq!(lines[0].heading, Some(2));
        assert_eq!(lines[1].block_tag, "p");
        assert_eq!(lines[1].classes, ["ril"]);
        assert_eq!(lines[1].heading, None);
    }

    #[rstest]
    #[case::on_block("<p id='t'>Title</p>", 0)]
    #[case::inline("<p>Before<a id='t'></a>after</p>", 0)]
    #[case::empty_block_before("<p>Before</p><a id='t'></a><p>After</p>", 1)]
    #[case::image_container("<p>Before</p><div id='t'><img src='x.jpg'/></div><p>After</p>", 1)]
    #[case::trailing("<p>Title</p><a id='t'></a>", 0)]
    fn anchors_attach_to_their_line_or_the_next(#[case] html: &str, #[case] expected: usize) {
        let lines = clean_document(html, "c.xhtml");
        let found = lines
            .iter()
            .position(|l| l.anchors.iter().any(|a| a == "t"))
            .unwrap();
        assert_eq!(found, expected);
    }

    #[test]
    fn pagebreaks_map_to_lines() {
        let lines = clean_document(
            "<p class=\"rt\"><span epub:type=\"pagebreak\" id=\"page_79\" title=\"79\"/>Mousse Pie</p>\
             <div><span role=\"doc-pagebreak\" aria-label=\"80\"/></div><p>1 cup cream</p>\
             <p><span epub:type=\"pagebreak\" id=\"page_81\"/>Steps</p>",
            "c.xhtml",
        );
        assert_eq!(lines[0].pagebreak.as_deref(), Some("79"));
        assert_eq!(lines[1].pagebreak.as_deref(), Some("80"));
        assert_eq!(lines[2].pagebreak.as_deref(), Some("81"));
        assert!(lines[0].anchors.contains(&"page_79".to_string()));
    }

    /// A bullet-separated ingredient paragraph becomes one line per item;
    /// prose with a stray bullet or two does not.
    #[test]
    fn bullet_ingredient_paragraphs_split_into_lines() {
        let lines = clean_document(
            "<h3 class=\"h3\">Salade de figues</h3><p class=\"serve\">Serves 4</p>\
             <p class=\"centert\">• 1 tbsp butter • 1 red onion, thinly sliced • 7 oz chicken livers, cleaned • salt and pepper • <span class=\"entity\">⅔</span> cup walnuts</p>\
             <p class=\"noindenty\">Heat the butter • then fry the onion.</p>",
            "OEBPS/c01.xhtml",
        );
        let texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Salade de figues",
                "Serves 4",
                "1 tbsp butter",
                "1 red onion, thinly sliced",
                "7 oz chicken livers, cleaned",
                "salt and pepper",
                "⅔ cup walnuts",
                "Heat the butter • then fry the onion."
            ]
        );
        assert!(lines[2].transformed && lines[6].transformed);
        assert_eq!(lines[2].classes, ["centert"]);
        assert!(!lines[7].transformed);
    }

    #[test]
    fn figure_and_caption_lines_are_marked() {
        let lines = clean_document(
            "<div class=\"caption_img\"><img src=\"../images/a.jpg\"/><p class=\"cap\">Sour Cherry Pie, <a href=\"c02.xhtml#page_111\">this page</a></p></div>\
             <p class=\"rt\">Cranberry Pie</p>\
             <figure><img src=\"b.png\"/><figcaption>A caption</figcaption></figure>",
            "OEBPS/xhtml/c02.xhtml",
        );
        assert_eq!(lines.len(), 3);
        assert!(lines[0].in_figure);
        assert_eq!(
            lines[0].links,
            [Link {
                text: "this page".into(),
                href: "c02.xhtml#page_111".into()
            }]
        );
        assert_eq!(lines[0].images[0].path, "OEBPS/images/a.jpg");
        assert_eq!(lines[0].images[0].mime, "image/jpeg");
        assert!(!lines[1].in_figure);
        assert!(lines[2].in_figure);
        assert_eq!(lines[2].images[0].path, "OEBPS/xhtml/b.png");
    }

    #[test]
    fn images_in_empty_blocks_attach_to_the_following_line() {
        let lines = clean_document(
            "<p>Intro</p><div class=\"img\"><img src=\"hero.jpg\" alt=\"Pie\"/></div><h1>Pie</h1>",
            "c.xhtml",
        );
        assert_eq!(lines[1].text, "Pie");
        assert_eq!(lines[1].images[0].alt.as_deref(), Some("Pie"));
        assert!(lines[0].images.is_empty());
    }

    #[test]
    fn external_links_and_images_are_ignored() {
        let lines = clean_document(
            "<p><a href=\"https://example.com\">web</a> <a href=\"#here\">local</a> <img src=\"http://x/y.jpg\"/></p>",
            "c.xhtml",
        );
        assert_eq!(lines[0].links.len(), 1);
        assert_eq!(lines[0].links[0].href, "#here");
        assert!(lines[0].images.is_empty());
    }

    #[test]
    fn table_rows_keep_their_links_and_images() {
        let lines = clean_document(
            "<table><tr><td><a href=\"chapter18_split_002.html#page_373\">Pastry Cream</a></td><td>200 g</td></tr>\
             <tr><td><img src=\"../images/x.jpg\"/>Flour</td><td>500 g</td></tr></table>",
            "OEBPS/text/c1.xhtml",
        );
        assert_eq!(lines[0].text, "Pastry Cream (200 g)");
        assert_eq!(
            lines[0].links,
            [Link {
                text: "Pastry Cream".into(),
                href: "chapter18_split_002.html#page_373".into()
            }]
        );
        assert_eq!(lines[1].images[0].path, "OEBPS/images/x.jpg");
        assert!(lines[1].links.is_empty());
    }

    #[test]
    fn table_rows_are_transformed() {
        let lines = clean_document(
            "<p>Plain</p><table><tr><td>Flour</td><td>500 g</td></tr></table>",
            "c.xhtml",
        );
        assert!(!lines[0].transformed);
        assert!(lines[1].transformed);
        assert_eq!(lines[1].block_tag, "tr");
    }

    #[rstest]
    #[case("page_79", Some("79"))]
    #[case("pg12", Some("12"))]
    #[case("p7", Some("7"))]
    #[case("page-3", Some("3"))]
    #[case("filepos107429", None)]
    #[case("pie", None)]
    fn page_ids(#[case] id: &str, #[case] expected: Option<&str>) {
        assert_eq!(page_from_id(id).as_deref(), expected);
    }

    #[test]
    fn extracts_svg_images_and_picture_sources() {
        let html = r#"<html><body>
            <svg viewBox="0 0 100 100"><image href="../images/svg-href.jpg" aria-label="SVG Hero"/></svg>
            <svg viewBox="0 0 100 100" xmlns:xlink="http://www.w3.org/1999/xlink"><image xlink:href="../images/svg-xlink.png" title="XLink Dish"/></svg>
            <picture>
                <source srcset="../images/dish-1x.webp 1x, ../images/dish-2x.webp 2x"/>
                <img src="../images/dish-fallback.jpg" alt="Plated Dish"/>
            </picture>
            <picture>
                <source srcset="../images/only-source.png"/>
            </picture>
            <p>Roasted Carrots</p>
        </body></html>"#;
        let lines = clean_document(html, "OEBPS/text/c01.xhtml");
        assert_eq!(lines.len(), 1);
        let paths: Vec<&str> = lines[0].images.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "OEBPS/images/svg-href.jpg",
                "OEBPS/images/svg-xlink.png",
                "OEBPS/images/dish-2x.webp",
                "OEBPS/images/only-source.png",
            ]
        );
        assert_eq!(lines[0].images[0].alt.as_deref(), Some("SVG Hero"));
        assert_eq!(lines[0].images[1].alt.as_deref(), Some("XLink Dish"));
        assert_eq!(lines[0].images[2].alt.as_deref(), Some("Plated Dish"));

        // Image-only fixed-layout page (zero text lines) still yields images via extract_document_images.
        let image_only =
            r#"<html><body><svg><image xlink:href="images/page01.jpg"/></svg></body></html>"#;
        let extracted = extract_document_images(image_only, "OEBPS/page01.xhtml");
        assert_eq!(extracted.len(), 1);
        assert_eq!(extracted[0].path, "OEBPS/images/page01.jpg");
    }

    #[test]
    fn preserves_compact_semantic_tags() {
        let html = r#"<html><body>
            <h2>Sauce</h2>
            <ul><li>1 cup flour</li></ul>
            <aside><p>Keep refrigerated.</p></aside>
            <figure><img src="a.jpg"/><figcaption>Finished sauce</figcaption></figure>
            <p class="recipe-title">Tomato Soup</p>
            <p class="ingredient">2 tbsp olive oil</p>
            <p class="headnote">A weeknight staple.</p>
            <div class="sidebar"><p>Chef tip</p></div>
            <p class="yield">Serves 4</p>
            <p class="step">Simmer gently.</p>
            <p>Plain paragraph.</p>
            <table><tr><th>Ingredient</th><th>Half Batch</th><th>Full Batch</th></tr><tr><td>Flour</td><td>500 g</td><td>1000 g</td></tr></table>
        </body></html>"#;
        let lines = clean_document(html, "c.xhtml");
        let tags: Vec<Option<&str>> = lines.iter().map(|l| l.tag.as_deref()).collect();
        assert_eq!(
            tags,
            [
                Some("h2"),
                Some("li"),
                Some("aside"),
                Some("figcaption"),
                Some("recipe-title"),
                Some("ingredient"),
                Some("headnote"),
                Some("sidebar"),
                Some("yield"),
                Some("step"),
                None,
                Some("table"),
                Some("table"),
            ]
        );
    }

    #[rstest]
    #[case::egg_size_large(
        "<table><tr><td>Eggs</td><td>large</td></tr><tr><td>Flour</td><td>200 g</td></tr></table>",
        "Eggs large\nFlour (200 g)"
    )]
    #[case::onion_size_small(
        "<table><tr><td>Onion</td><td>small</td><td>diced</td></tr></table>",
        "Onion small diced"
    )]
    #[case::butter_half("<table><tr><td>Butter</td><td>half</td></tr></table>", "Butter half")]
    #[case::for_serving(
        "<table><tr><td>Olive oil</td><td>for serving</td></tr><tr><td>Salt</td><td>1 tsp</td></tr></table>",
        "Olive oil for serving\nSalt (1 tsp)"
    )]
    #[case::brioche_loaf(
        "<table><tr><td>Brioche loaf</td><td>sliced</td></tr></table>",
        "Brioche loaf sliced"
    )]
    #[case::yield_metadata_row(
        "<table><tr><td>Yield</td><td>4 servings</td></tr></table>",
        "Yield 4 servings"
    )]
    #[case::row_header_th_not_dropped(
        "<table><tr><th>Flour</th><td>500 g</td></tr></table>",
        "Flour (500 g)"
    )]
    #[case::thead_generic_headers_dropped(
        "<table><thead><tr><td>Ingredient</td><td>Weight (g)</td><td>Notes</td></tr></thead>\
         <tbody><tr><td>Flour</td><td>500 g</td><td>sifted</td></tr></tbody></table>",
        "Flour (500 g) sifted"
    )]
    #[case::unit_with_parens_not_multi_batch(
        "<table><tr><th>Ingredient</th><th>Weight (g)</th><th>Volume (cups)</th></tr>\
         <tr><td>White flour</td><td>750 g</td><td>5¾ cups</td></tr></table>",
        "White flour (750 g | 5¾ cups)"
    )]
    #[case::notes_and_prep_columns_not_multi_batch(
        "<table><tr><th>Ingredient</th><th>Quantity</th><th>Prep</th><th>Notes</th></tr>\
         <tr><td>Carrots</td><td>300 g</td><td>diced</td><td>organic</td></tr></table>",
        "Carrots (300 g) diced organic"
    )]
    #[case::explicit_loaves_multi_batch(
        "<table><tr><td>Ingredient</td><td>1 Loaf</td><td>2 Loaves</td></tr>\
         <tr><td>Flour</td><td>500 g</td><td>1000 g</td></tr></table>",
        "Ingredient | 1 Loaf | 2 Loaves\nFlour | 1 Loaf: 500 g | 2 Loaves: 1000 g"
    )]
    #[case::multiplier_1x_2x_multi_batch(
        "<table><tr><th>Ingredient</th><th>1x</th><th>2x</th></tr>\
         <tr><td>Sugar</td><td>100 g</td><td>200 g</td></tr></table>",
        "Ingredient | 1x | 2x\nSugar | 1x: 100 g | 2x: 200 g"
    )]
    #[case::servings_multi_batch(
        "<table><tr><th>Ingredient</th><th>4 Servings</th><th>8 Servings</th></tr>\
         <tr><td>Broth</td><td>4 cups</td><td>8 cups</td></tr></table>",
        "Ingredient | 4 Servings | 8 Servings\nBroth | 4 Servings: 4 cups | 8 Servings: 8 cups"
    )]
    #[case::small_large_batch_headers(
        "<table><tr><th>Ingredient</th><th>Small</th><th>Large</th></tr>\
         <tr><td>Milk</td><td>250 ml</td><td>500 ml</td></tr></table>",
        "Ingredient | Small | Large\nMilk | Small: 250 ml | Large: 500 ml"
    )]
    fn table_header_and_multi_batch_regressions(#[case] html: &str, #[case] expected: &str) {
        assert_eq!(clean_to_text(html), expected);
    }

    #[test]
    fn is_multi_batch_headers_rejects_unit_and_note_columns() {
        let s = |cols: &[&str]| cols.iter().map(|c| (*c).to_string()).collect::<Vec<_>>();
        assert!(!is_multi_batch_headers(&s(&[
            "Ingredient",
            "Weight (g)",
            "Notes"
        ])));
        assert!(!is_multi_batch_headers(&s(&[
            "Ingredient",
            "Weight (g)",
            "Volume (cups)"
        ])));
        assert!(!is_multi_batch_headers(&s(&[
            "Ingredient",
            "Quantity",
            "Prep"
        ])));
        assert!(!is_multi_batch_headers(&s(&[
            "Ingredient",
            "Half Batch",
            "Notes"
        ])));
        assert!(is_multi_batch_headers(&s(&[
            "Ingredient",
            "Half Batch",
            "Full Batch"
        ])));
        assert!(is_multi_batch_headers(&s(&[
            "Ingredient",
            "1 Loaf",
            "2 Loaves"
        ])));
        assert!(is_multi_batch_headers(&s(&["Ingredient", "1x", "2x"])));
        assert!(is_multi_batch_headers(&s(&[
            "Ingredient",
            "4 Servings",
            "8 Servings"
        ])));
        assert!(is_multi_batch_headers(&s(&[
            "Ingredient",
            "Small",
            "Large"
        ])));
    }
}
