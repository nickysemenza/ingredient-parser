//! Deterministic HTML-to-Markdown recipe cleaner.
//!
//! Strips boilerplate chrome (`<script>`, `<style>`, `<noscript>`, `<svg>`,
//! `<nav>`, `<header>`, `<footer>`, `<aside>`, ad/comment/newsletter containers)
//! and converts the remaining main/article/recipe DOM into compact, clean
//! Markdown (`#` headings, `- ` bullet lists, `1. ` numbered lists, paragraphs,
//! collapsed whitespace) suitable for downstream LLM extraction on non-schema
//! blogs.

use scraper::{ElementRef, Html, Node, Selector};

const MAX_DEPTH: usize = 128;

/// Convert raw recipe page HTML into compact, readable Markdown with scripts,
/// styles, navigation, headers, footers, sidebars, ads, comments, and
/// newsletters stripped.
pub fn extract_readable_markdown(html: &str) -> String {
    let dom = Html::parse_document(html);
    let root = select_content_root(&dom);

    let mut out = String::new();
    render_element(root, &mut out, 0, 0);
    let normalized = normalize_markdown(&out);
    if !normalized.is_empty() {
        return normalized;
    }

    // If the preferred <main>/<article> container ended up empty after
    // stripping noise, fall back to <body> (or root).
    if let Ok(sel) = Selector::parse("body")
        && let Some(body) = dom.select(&sel).next()
        && body.id() != root.id()
    {
        let mut fallback = String::new();
        render_element(body, &mut fallback, 0, 0);
        return normalize_markdown(&fallback);
    }

    normalized
}

fn select_content_root<'a>(dom: &'a Html) -> ElementRef<'a> {
    // 1. Prefer <main> or [role="main"] if present and non-skipped with text.
    if let Ok(sel) = Selector::parse("main, [role='main']") {
        for el in dom.select(&sel) {
            if !should_skip_element(el) && visible_text_len(el) >= 20 {
                return el;
            }
        }
    }

    // 2. Next prefer the largest non-skipped <article> (ignoring comment/aside articles).
    if let Ok(sel) = Selector::parse("article") {
        let best_article = dom
            .select(&sel)
            .filter(|el| !has_skipped_ancestor(*el) && !should_skip_element(*el))
            .max_by_key(|el| visible_text_len(*el));
        if let Some(article) = best_article
            && visible_text_len(article) >= 20
        {
            return article;
        }
    }

    // 3. Fall back to <body>, then document root.
    if let Ok(sel) = Selector::parse("body")
        && let Some(body) = dom.select(&sel).next()
    {
        return body;
    }

    dom.root_element()
}

fn has_skipped_ancestor(el: ElementRef<'_>) -> bool {
    let mut current = el.parent();
    while let Some(node) = current {
        if let Some(parent_el) = ElementRef::wrap(node)
            && should_skip_element(parent_el)
        {
            return true;
        }
        current = node.parent();
    }
    false
}

fn visible_text_len(el: ElementRef<'_>) -> usize {
    fn walk(el: ElementRef<'_>, depth: usize) -> usize {
        if depth > MAX_DEPTH || should_skip_element(el) {
            return 0;
        }
        let mut total = 0;
        for child in el.children() {
            match child.value() {
                Node::Text(t) => total += t.trim().len(),
                Node::Element(_) if let Some(child_el) = ElementRef::wrap(child) => {
                    total += walk(child_el, depth + 1);
                }
                _ => {}
            }
        }
        total
    }
    walk(el, 0)
}

fn should_skip_element(el: ElementRef<'_>) -> bool {
    let elem = el.value();
    let tag = elem.name();

    if matches!(
        tag,
        "script"
            | "style"
            | "noscript"
            | "svg"
            | "nav"
            | "header"
            | "footer"
            | "aside"
            | "iframe"
            | "form"
            | "button"
            | "input"
            | "select"
            | "textarea"
            | "canvas"
            | "template"
            | "dialog"
            | "menu"
            | "object"
            | "embed"
    ) {
        return true;
    }

    if elem.attr("hidden").is_some() {
        return true;
    }
    if elem
        .attr("aria-hidden")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
    {
        return true;
    }
    if elem.attr("role").is_some_and(|role| {
        matches!(
            role.trim().to_ascii_lowercase().as_str(),
            "navigation"
                | "banner"
                | "contentinfo"
                | "complementary"
                | "search"
                | "dialog"
                | "alertdialog"
        )
    }) {
        return true;
    }
    if let Some(style) = elem.attr("style") {
        let compact: String = style
            .chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect();
        if compact.contains("display:none") || compact.contains("visibility:hidden") {
            return true;
        }
    }

    if let Some(id) = elem.attr("id")
        && is_noise_identifier(id)
    {
        return true;
    }
    if let Some(class) = elem.attr("class")
        && is_noise_identifier(class)
    {
        return true;
    }

    false
}

/// Token-aware noise classifier for `id` and `class` attributes. Splits on
/// non-alphanumeric delimiters so words like `"bread"`, `"spread"`, `"salad"`,
/// or `"read"` never falsely match `"ad"`.
fn is_noise_identifier(attr: &str) -> bool {
    const NOISE_TOKENS: &[&str] = &[
        "ad",
        "ads",
        "advert",
        "advertisement",
        "adslot",
        "adsense",
        "adthrive",
        "raptive",
        "taboola",
        "outbrain",
        "sponsored",
        "promo",
        "comment",
        "comments",
        "commentlist",
        "respond",
        "disqus",
        "subscribe",
        "subscription",
        "signup",
        "optin",
        "mailchimp",
        "convertkit",
        "sidebar",
        "widget",
        "share",
        "sharing",
        "social",
        "socials",
        "breadcrumb",
        "breadcrumbs",
        "related",
        "recommended",
        "cookie",
        "cookies",
        "consent",
        "modal",
        "popup",
        "overlay",
    ];

    const NOISE_SUBSTRINGS: &[&str] = &[
        "comment-form",
        "comment-list",
        "comments-area",
        "wp-block-comments",
        "newsletter",
        "cookie-banner",
        "social-share",
        "share-buttons",
        "related-posts",
        "ad-container",
        "ad-wrapper",
        "ad-unit",
        "google-ad",
        "gpt-ad",
        "dpsp-",
        "wprm-call-to-action",
        "mv-ad",
    ];

    let lower = attr.to_ascii_lowercase();
    if NOISE_SUBSTRINGS.iter().any(|pat| lower.contains(pat)) {
        return true;
    }

    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| !tok.is_empty() && NOISE_TOKENS.contains(&tok))
}

fn ensure_blank_line(out: &mut String) {
    if out.is_empty() {
        return;
    }
    let trimmed_len = out.trim_end_matches([' ', '\t']).len();
    out.truncate(trimmed_len);
    if out.ends_with("\n\n") {
        return;
    }
    if out.ends_with('\n') {
        out.push('\n');
    } else {
        out.push_str("\n\n");
    }
}

fn ensure_newline(out: &mut String) {
    if out.is_empty() {
        return;
    }
    let trimmed_len = out.trim_end_matches([' ', '\t']).len();
    out.truncate(trimmed_len);
    if !out.ends_with('\n') {
        out.push('\n');
    }
}

fn push_inline_text(out: &mut String, raw: &str) {
    let cleaned = raw.replace('\u{a0}', " ");
    let mut prev_ws = out.is_empty() || out.ends_with([' ', '\n', '\t']);
    for ch in cleaned.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
}

fn render_inline_children(el: ElementRef<'_>, depth: usize) -> String {
    let mut buf = String::new();
    render_inline_into(el, &mut buf, depth);
    buf.trim().to_string()
}

fn render_inline_into(el: ElementRef<'_>, out: &mut String, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    for child in el.children() {
        match child.value() {
            Node::Text(t) => push_inline_text(out, t.as_ref()),
            Node::Element(elem) => {
                let Some(child_el) = ElementRef::wrap(child) else {
                    continue;
                };
                if should_skip_element(child_el) {
                    continue;
                }
                if elem.name() == "br" {
                    if !out.ends_with('\n') {
                        let trimmed = out.trim_end_matches(' ').len();
                        out.truncate(trimmed);
                        out.push('\n');
                    }
                } else {
                    if matches!(elem.name(), "tr" | "td" | "th")
                        && !out.is_empty()
                        && !out.ends_with([' ', '\n', '\t'])
                    {
                        out.push(' ');
                    }
                    render_inline_into(child_el, out, depth + 1);
                }
            }
            _ => {}
        }
    }
}

fn render_list(
    el: ElementRef<'_>,
    ordered: bool,
    out: &mut String,
    list_depth: usize,
    depth: usize,
) {
    if depth > MAX_DEPTH {
        return;
    }
    if list_depth == 0 {
        ensure_blank_line(out);
    } else {
        ensure_newline(out);
    }

    let indent = "  ".repeat(list_depth);
    let mut index = 1usize;

    for child in el.children() {
        let Some(li_el) = ElementRef::wrap(child) else {
            continue;
        };
        if should_skip_element(li_el) || li_el.value().name() != "li" {
            continue;
        }

        // Split direct/inline text vs nested <ul>/<ol> inside this <li>.
        let mut item_text = String::new();
        let mut nested_lists = Vec::new();
        for li_child in li_el.children() {
            match li_child.value() {
                Node::Element(e)
                    if matches!(e.name(), "ul" | "ol")
                        && let Some(sub_list) = ElementRef::wrap(li_child) =>
                {
                    nested_lists.push((sub_list, e.name() == "ol"));
                }
                Node::Element(_)
                    if let Some(sub_el) = ElementRef::wrap(li_child)
                        && !should_skip_element(sub_el) =>
                {
                    render_inline_into(sub_el, &mut item_text, depth + 1);
                }
                Node::Text(t) => push_inline_text(&mut item_text, t.as_ref()),
                _ => {}
            }
        }

        let item_trimmed = item_text.trim();
        if !item_trimmed.is_empty() {
            ensure_newline(out);
            let single_line = item_trimmed
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if ordered {
                out.push_str(&format!("{indent}{index}. {single_line}\n"));
                index += 1;
            } else {
                out.push_str(&format!("{indent}- {single_line}\n"));
            }
        }

        for (nested_el, is_ordered) in nested_lists {
            render_list(nested_el, is_ordered, out, list_depth + 1, depth + 1);
        }
    }

    if list_depth == 0 {
        ensure_blank_line(out);
    }
}

fn collect_table_rows<'a>(node: ElementRef<'a>, rows: &mut Vec<ElementRef<'a>>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    for child in node.children() {
        let Some(child_el) = ElementRef::wrap(child) else {
            continue;
        };
        if should_skip_element(child_el) {
            continue;
        }
        match child_el.value().name() {
            "tr" => rows.push(child_el),
            "table" => {}
            _ => collect_table_rows(child_el, rows, depth + 1),
        }
    }
}

fn render_table(el: ElementRef<'_>, out: &mut String, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }

    let mut tr_elems = Vec::new();
    collect_table_rows(el, &mut tr_elems, depth);

    let mut rows: Vec<Vec<String>> = Vec::new();
    for tr in tr_elems {
        let cells: Vec<String> = tr
            .children()
            .filter_map(ElementRef::wrap)
            .filter(|c| matches!(c.value().name(), "th" | "td") && !should_skip_element(*c))
            .map(|c| render_inline_children(c, depth + 1).replace('\n', " "))
            .collect();
        if cells.iter().any(|c| !c.is_empty()) {
            rows.push(cells);
        }
    }

    if rows.is_empty() {
        return;
    }

    ensure_blank_line(out);
    for row in rows {
        out.push_str("| ");
        out.push_str(&row.join(" | "));
        out.push_str(" |\n");
    }
    ensure_blank_line(out);
}

fn render_children(el: ElementRef<'_>, out: &mut String, list_depth: usize, depth: usize) {
    for child in el.children() {
        match child.value() {
            Node::Text(t) => push_inline_text(out, t.as_ref()),
            Node::Element(_) if let Some(child_el) = ElementRef::wrap(child) => {
                render_element(child_el, out, list_depth, depth + 1);
            }
            _ => {}
        }
    }
}

fn render_element(el: ElementRef<'_>, out: &mut String, list_depth: usize, depth: usize) {
    if depth > MAX_DEPTH || should_skip_element(el) {
        return;
    }

    let tag = el.value().name();
    match tag {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let level = match tag {
                "h1" => 1,
                "h2" => 2,
                "h3" => 3,
                "h4" => 4,
                "h5" => 5,
                _ => 6,
            };
            let text = render_inline_children(el, depth + 1);
            let single_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if !single_line.is_empty() {
                ensure_blank_line(out);
                for _ in 0..level {
                    out.push('#');
                }
                out.push(' ');
                out.push_str(&single_line);
                ensure_blank_line(out);
            }
        }
        "p" => {
            let text = render_inline_children(el, depth + 1);
            if !text.is_empty() {
                ensure_blank_line(out);
                out.push_str(&text);
                ensure_blank_line(out);
            }
        }
        "ul" => render_list(el, false, out, list_depth, depth + 1),
        "ol" => render_list(el, true, out, list_depth, depth + 1),
        "br" => ensure_newline(out),
        "hr" => {
            ensure_blank_line(out);
            out.push_str("---");
            ensure_blank_line(out);
        }
        "blockquote" => {
            let mut inner = String::new();
            render_children(el, &mut inner, list_depth, depth + 1);
            let cleaned = normalize_markdown(&inner);
            if !cleaned.is_empty() {
                ensure_blank_line(out);
                for line in cleaned.lines() {
                    if line.is_empty() {
                        out.push_str(">\n");
                    } else {
                        out.push_str("> ");
                        out.push_str(line);
                        out.push('\n');
                    }
                }
                ensure_blank_line(out);
            }
        }
        "table" => render_table(el, out, depth + 1),
        "div" | "section" | "article" | "main" | "dl" | "dt" | "dd" | "figure" | "figcaption"
        | "address" => {
            ensure_newline(out);
            render_children(el, out, list_depth, depth + 1);
            ensure_newline(out);
        }
        _ => render_children(el, out, list_depth, depth + 1),
    }
}

fn normalize_markdown(raw: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut prev_blank = true;

    for line in raw.lines() {
        let trimmed_end = line.trim_end();
        let is_blank = trimmed_end.trim().is_empty();
        if is_blank {
            if !prev_blank {
                lines.push(String::new());
                prev_blank = true;
            }
        } else {
            // Preserve leading indentation only for nested list items.
            let is_indented_list = trimmed_end.starts_with("  ")
                && (trimmed_end.trim_start().starts_with("- ")
                    || trimmed_end
                        .trim_start()
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_digit()));
            if is_indented_list {
                lines.push(trimmed_end.to_string());
            } else {
                lines.push(trimmed_end.trim_start().to_string());
            }
            prev_blank = false;
        }
    }

    while lines.pop_if(|l| l.is_empty()).is_some() {}

    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_boilerplate_and_converts_recipe_to_compact_markdown() {
        let html = r#"<!DOCTYPE html>
<html>
<head>
  <title>Best Sourdough Bread</title>
  <style>.bread { color: brown; }</style>
  <script>window.ads = true;</script>
</head>
<body>
  <header>
    <nav><a href="/">Home</a> <a href="/about">About</a></nav>
  </header>
  <aside class="sidebar">Popular Posts</aside>
  <main>
    <article class="bread-post">
      <h1>Best Sourdough Bread</h1>
      <p>A crusty, tangy loaf made with wild yeast.</p>
      <div class="ad-container">Buy our cookware!</div>
      <div class="newsletter-signup">Subscribe for weekly recipes!</div>
      <svg><path d="M0 0h10v10z"/></svg>
      <noscript>Enable JavaScript</noscript>
      <h2>Ingredients</h2>
      <ul>
        <li>500g   bread flour</li>
        <li>350g water</li>
        <li>100g active starter</li>
        <li>10g fine sea salt</li>
      </ul>
      <h2>Instructions</h2>
      <ol>
        <li>Mix flour and water; rest 30 minutes.</li>
        <li>Fold in starter and salt.</li>
        <li>Bake at 475°F until deeply golden.</li>
      </ol>
      <div id="comments" class="comments-area">
        <h3>Comments</h3>
        <p>Loved this recipe! 5 stars!</p>
      </div>
    </article>
  </main>
  <footer>Copyright 2026 Recipe Blog</footer>
</body>
</html>"#;

        let md = extract_readable_markdown(html);
        assert!(md.contains("# Best Sourdough Bread"), "got:\n{md}");
        assert!(md.contains("A crusty, tangy loaf made with wild yeast."));
        assert!(md.contains("## Ingredients"));
        assert!(md.contains("- 500g bread flour"));
        assert!(md.contains("- 10g fine sea salt"));
        assert!(md.contains("## Instructions"));
        assert!(md.contains("1. Mix flour and water; rest 30 minutes."));
        assert!(md.contains("2. Fold in starter and salt."));
        assert!(md.contains("3. Bake at 475°F until deeply golden."));

        // Stripped noise must NOT appear
        assert!(!md.contains("window.ads"));
        assert!(!md.contains("color: brown"));
        assert!(!md.contains("Home"));
        assert!(!md.contains("Popular Posts"));
        assert!(!md.contains("Buy our cookware"));
        assert!(!md.contains("Subscribe for weekly"));
        assert!(!md.contains("Enable JavaScript"));
        assert!(!md.contains("Loved this recipe"));
        assert!(!md.contains("Copyright 2026"));

        // No triple blank lines
        assert!(!md.contains("\n\n\n"));
    }

    #[test]
    fn preserves_bread_class_without_false_ad_match() {
        let html = r#"<html><body><main>
            <div class="homemade-bread-recipe">
                <h2>Garlic Bread</h2>
                <ul><li>1 loaf crusty bread</li><li>4 tbsp butter</li></ul>
            </div>
        </main></body></html>"#;

        let md = extract_readable_markdown(html);
        assert!(md.contains("## Garlic Bread"));
        assert!(md.contains("- 1 loaf crusty bread"));
        assert!(md.contains("- 4 tbsp butter"));
    }

    #[test]
    fn renders_nested_lists_tables_blockquotes_and_strips_hidden() {
        let html = r#"<html><body><article>
            <h1>Conversion Chart</h1>
            <p hidden>Secret hidden note</p>
            <div aria-hidden="true">Screen-reader skipped</div>
            <div style="display: none">CSS hidden</div>
            <blockquote><p>Always weigh flour when baking.</p></blockquote>
            <ul>
                <li>Dry ingredients
                    <ul>
                        <li>2 cups flour</li>
                        <li>1 tsp salt</li>
                    </ul>
                </li>
            </ul>
            <table>
                <tr><th>Ingredient</th><th>Grams</th></tr>
                <tr><td>1 cup flour</td><td>120 g</td></tr>
            </table>
        </article></body></html>"#;

        let md = extract_readable_markdown(html);
        assert!(md.contains("# Conversion Chart"), "got:\n{md}");
        assert!(md.contains("> Always weigh flour when baking."));
        assert!(md.contains("- Dry ingredients"));
        assert!(md.contains("  - 2 cups flour"));
        assert!(md.contains("| Ingredient | Grams |"));
        assert!(md.contains("| 1 cup flour | 120 g |"));
        assert!(!md.contains("Secret hidden note"));
        assert!(!md.contains("Screen-reader skipped"));
        assert!(!md.contains("CSS hidden"));
    }

    #[test]
    fn table_skips_hidden_sections_cells_and_does_not_flatten_nested_tables() {
        let html = r#"<html><body><article>
            <h1>Weights</h1>
            <table>
                <thead hidden>
                    <tr><th>Hidden Header</th><th>Secret</th></tr>
                </thead>
                <tbody aria-hidden="true">
                    <tr><td>Aria Hidden Row</td><td>999g</td></tr>
                </tbody>
                <tbody class="ad-container">
                    <tr><td>Buy Scales</td><td>$20</td></tr>
                </tbody>
                <tbody>
                    <tr><th>Item</th><th hidden>Hidden Col</th><th>Amount</th></tr>
                    <tr>
                        <td>Flour</td>
                        <td class="ad-container">Ad Cell</td>
                        <td>120g<table><tr><td>Nested A</td><td>Nested B</td></tr></table></td>
                    </tr>
                </tbody>
            </table>
        </article></body></html>"#;

        let md = extract_readable_markdown(html);
        assert!(md.contains("| Item | Amount |"), "got:\n{md}");
        assert!(
            md.contains("| Flour | 120g Nested A Nested B |"),
            "got:\n{md}"
        );
        assert!(!md.contains("Hidden Header"));
        assert!(!md.contains("Aria Hidden Row"));
        assert!(!md.contains("Buy Scales"));
        assert!(!md.contains("Hidden Col"));
        assert!(!md.contains("Ad Cell"));
        // Nested table rows must not be flattened into extra outer table rows.
        assert!(!md.contains("| Nested A | Nested B |"));
    }
}
