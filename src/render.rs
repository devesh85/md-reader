//! Markdown to a complete HTML page, in GitHub's flavour and look.
//!
//! Documents may hold any raw HTML. It is shown, but it cannot act: the web
//! view runs no JavaScript, `POLICY` lets a page load nothing but images, and
//! `address::follow` decides every request to leave a page.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt::{self, Write};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use comrak::adapters::{SyntaxHighlightMeta, SyntaxHighlighterAdapter};
use comrak::nodes::{NodeCodeBlock, NodeValue};
use comrak::options::Plugins;
use comrak::{Arena, Options, format_html_with_plugins, html, parse_document};
use syntect::html::{ClassStyle, ClassedHTMLGenerator};
use syntect::parsing::{SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;

const STYLE: &str = include_str!("style.css");

/// The pages' Content-Security-Policy.
const POLICY: &str = "default-src 'none'; img-src mdreader: https: http: data:; \
                      style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'";

/// The page of a Markdown document.
pub fn document(title: &str, markdown: &str) -> String {
    page(title, "document", &body(markdown))
}

/// The page of a new tab.
pub fn blank() -> String {
    page(
        "New Tab",
        "message",
        "<h1>Open a Markdown file</h1>\n<p>Choose File &gt; Open… or press <kbd>⌘O</kbd></p>\n",
    )
}

/// A page saying why a file cannot be shown.
pub fn message(title: &str, text: &str, detail: &str) -> String {
    let body = format!(
        "<h1>{}</h1>\n<p>{}</p>\n<p><code>{}</code></p>\n",
        Escaped(title),
        Escaped(text),
        Escaped(detail)
    );
    page(title, "message", &body)
}

fn page(title: &str, class: &str, body: &str) -> String {
    format!(
        "<!doctype html>\n<html><head><meta charset=\"utf-8\">\n\
         <meta http-equiv=\"Content-Security-Policy\" content=\"{POLICY}\">\n\
         <title>{}</title>\n<style>\n{STYLE}</style></head>\n\
         <body><main class=\"{class}\">\n{body}</main></body></html>\n",
        Escaped(title)
    )
}

struct Escaped<'a>(&'a str);

impl fmt::Display for Escaped<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        html::escape(f, self.0)
    }
}

fn options() -> Options<'static> {
    let mut options = Options::default();
    options.extension.table = true;
    options.extension.strikethrough = true;
    options.extension.autolink = true;
    options.extension.tasklist = true;
    options.extension.footnotes = true;
    options.extension.alerts = true;
    options.extension.shortcodes = true;
    // Gives headings the ids that [links](#to-a-section) use.
    options.extension.header_id_prefix = Some(String::new());
    options.extension.front_matter_delimiter = Some("---".to_owned());
    options.render.r#unsafe = true;
    options.render.gfm_quirks = true;
    options.render.tasklist_classes = true;
    options
}

fn body(markdown: &str) -> String {
    let options = options();
    let arena = Arena::new();
    let root = parse_document(&arena, markdown, &options);
    for node in root.descendants() {
        let mut data = node.data_mut();
        let replacement = match &mut data.value {
            NodeValue::FrontMatter(text) => Some(front_matter(text)),
            NodeValue::HtmlBlock(block) => {
                disarm(&mut block.literal);
                None
            }
            NodeValue::HtmlInline(tag) => {
                disarm(tag);
                None
            }
            _ => None,
        };
        if let Some(value) = replacement {
            data.value = value;
        }
    }
    let highlighter = Highlighter::new();
    let mut plugins = Plugins::default();
    plugins.render.codefence_syntax_highlighter = Some(&highlighter);
    let mut output = String::with_capacity(markdown.len() * 2);
    // Writing to a String cannot fail.
    let _ = format_html_with_plugins(root, &options, &mut output, &plugins);
    output
}

/// Front matter (the `---` block some files start with) is shown as YAML
/// rather than dropped.
fn front_matter(text: &str) -> NodeValue {
    let yaml: Vec<&str> = text
        .trim()
        .lines()
        .filter(|line| line.trim_end() != "---")
        .collect();
    let yaml = yaml.join("\n") + "\n";
    NodeValue::CodeBlock(Box::new(NodeCodeBlock::fenced("yaml", yaml)))
}

/// Raw HTML tags that are shown as text: the ones GitHub's specification rules
/// out, since they change how the rest of the page is read, and `meta`, whose
/// refresh could send the page elsewhere without a click.
const SHOWN_AS_TEXT: [&str; 10] = [
    "title",
    "textarea",
    "style",
    "xmp",
    "iframe",
    "noembed",
    "noframes",
    "script",
    "plaintext",
    "meta",
];

fn disarm(html: &mut String) {
    let mut output = String::with_capacity(html.len());
    let mut rest = html.as_str();
    while let Some(at) = rest.find('<') {
        output.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let name = rest.strip_prefix('/').unwrap_or(rest);
        let end = name
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(name.len());
        let as_text = SHOWN_AS_TEXT
            .iter()
            .any(|tag| name[..end].eq_ignore_ascii_case(tag));
        output.push_str(if as_text { "&lt;" } else { "<" });
    }
    output.push_str(rest);
    *html = output;
}

/// Every language `syntect` and `two-face` know. Loaded on first use.
static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

/// How much code per document is coloured; the rest is shown plain, so that a
/// huge listing cannot hold up the window.
const COLOUR_LIMIT: usize = 256 * 1024;

/// Colours fenced code through `hl-` classes, which `style.css` maps to light
/// and dark colours.
struct Highlighter {
    left: AtomicUsize,
}

impl Highlighter {
    fn new() -> Self {
        Highlighter {
            left: AtomicUsize::new(COLOUR_LIMIT),
        }
    }

    fn highlight(&self, language: &str, code: &str) -> Option<String> {
        let syntax = find_syntax(language)?;
        self.left
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(code.len())
            })
            .ok()?;
        let style = ClassStyle::SpacedPrefixed { prefix: "hl-" };
        let mut generator = ClassedHTMLGenerator::new_with_class_style(syntax, &SYNTAXES, style);
        for line in LinesWithEndings::from(code) {
            generator
                .parse_html_for_line_which_includes_newline(line)
                .ok()?;
        }
        Some(generator.finalize())
    }
}

/// The syntax for the word after a code fence, such as `rust` or `{.py}`.
fn find_syntax(language: &str) -> Option<&'static SyntaxReference> {
    let name = language
        .trim_matches(['{', '}', '.'])
        .split([',', ' ', '{', ':'])
        .next()?
        .to_ascii_lowercase();
    let name = match name.as_str() {
        "" => return None,
        // Names people use that the syntaxes do not list.
        "shell" => "bash",
        "jsx" => "tsx",
        "jsonc" | "json5" => "json",
        "golang" => "go",
        "csharp" | "c#" => "cs",
        "objc" => "objective-c",
        "docker" => "dockerfile",
        name => name,
    };
    SYNTAXES.find_syntax_by_token(name)
}

impl SyntaxHighlighterAdapter for Highlighter {
    fn write_highlighted(
        &self,
        output: &mut dyn Write,
        highlight: &SyntaxHighlightMeta<'_>,
    ) -> fmt::Result {
        match self.highlight(highlight.lang, highlight.code) {
            Some(html) => output.write_str(&html),
            None => html::escape(output, highlight.code),
        }
    }

    fn write_pre_tag(
        &self,
        output: &mut dyn Write,
        _: &SyntaxHighlightMeta<'_>,
        attributes: BTreeMap<&str, Cow<'_, str>>,
    ) -> fmt::Result {
        html::write_opening_tag(output, "pre", attributes)
    }

    fn write_code_tag(
        &self,
        output: &mut dyn Write,
        _: &SyntaxHighlightMeta<'_>,
        attributes: BTreeMap<&str, Cow<'_, str>>,
    ) -> fmt::Result {
        html::write_opening_tag(output, "code", attributes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn shows(markdown: &str, expected: &[&str]) {
        let html = body(markdown);
        for part in expected {
            assert!(html.contains(part), "{part:?} is missing from:\n{html}");
        }
    }

    #[test]
    fn github_flavoured_markdown() {
        shows("# Hi *there*", &["<h1 id=\"hi-there\">Hi <em>there</em>"]);
        shows(
            "**b** _i_ ~~s~~ `c`",
            &[
                "<strong>b</strong>",
                "<em>i</em>",
                "<del>s</del>",
                "<code>c</code>",
            ],
        );
        shows(
            "|a|b|\n|:-|-:|\n|1|2|",
            &[
                "<table>",
                "<th align=\"left\">a</th>",
                "<td align=\"right\">2</td>",
            ],
        );
        shows(
            "- [x] done\n- [ ] open",
            &["task-list-item", "checked=\"\"", "disabled=\"\""],
        );
        shows(
            "see https://example.com now",
            &["<a href=\"https://example.com\">https://example.com</a>"],
        );
        shows("Text[^1]\n\n[^1]: Note", &["class=\"footnotes\"", "Note"]);
        shows(
            "> [!WARNING]\n> Careful",
            &["markdown-alert-warning", "Careful"],
        );
        shows("1. a\n   - b\n     1. c", &["<ol>", "<ul>", "c"]);
        shows(":tada: 🎉", &["🎉 🎉"]);
        shows("a  \nb", &["<br />"]);
        shows(
            "![pic](img/a%20b.png)",
            &["<img src=\"img/a%20b.png\" alt=\"pic\" />"],
        );
    }

    #[test]
    fn links_to_sections_match_heading_ids() {
        shows(
            "[go](#4-the-end--really)\n\n## 4. The End – really!\n\n## Same\n\n## Same",
            &[
                "href=\"#4-the-end--really\"",
                "id=\"4-the-end--really\"",
                "id=\"same\"",
                "id=\"same-1\"",
            ],
        );
    }

    #[test]
    fn code_is_coloured_and_escaped() {
        shows(
            "```rust\nlet a = \"<b>\"; // x\n```",
            &["hl-string", "&lt;b&gt;", "hl-comment"],
        );
        shows(
            "```\n<b> & c\n```",
            &["<pre><code>&lt;b&gt; &amp; c\n</code></pre>"],
        );
        shows("```no-such-language\n<b>\n```", &["&lt;b&gt;"]);
        shows("    <indented>", &["&lt;indented&gt;"]);
    }

    #[test]
    fn common_fence_names_are_known() {
        let unknown: Vec<&str> = [
            "rust",
            "rs",
            "toml",
            "bash",
            "sh",
            "shell",
            "zsh",
            "js",
            "javascript",
            "jsx",
            "ts",
            "typescript",
            "tsx",
            "json",
            "jsonc",
            "yaml",
            "yml",
            "python",
            "py",
            "go",
            "golang",
            "c",
            "cpp",
            "c++",
            "csharp",
            "cs",
            "java",
            "kotlin",
            "swift",
            "objc",
            "objective-c",
            "ruby",
            "rb",
            "php",
            "html",
            "xml",
            "css",
            "scss",
            "sql",
            "dockerfile",
            "docker",
            "make",
            "makefile",
            "diff",
            "patch",
            "markdown",
            "md",
            "ini",
            "graphql",
            "protobuf",
            "proto",
            "lua",
            "perl",
            "r",
            "scala",
            "haskell",
            "elixir",
            "terraform",
            "hcl",
            "nix",
            "vim",
            "zig",
            "txt",
            "Rust",
            "rust,ignore",
            "{.python}",
        ]
        .into_iter()
        .filter(|name| find_syntax(name).is_none())
        .collect();
        assert_eq!(unknown, Vec::<&str>::new());
    }

    #[test]
    fn a_huge_listing_is_shown_without_colours() {
        let code = "let a = 1;\n".repeat(COLOUR_LIMIT / 11 + 1);
        let html = body(&format!(
            "```rust\nfn first() {{}}\n```\n\n```rust\n{code}```"
        ));
        assert!(html.contains("hl-") && html.contains("\nlet a = 1;\nlet a = 1;\n"));
    }

    #[test]
    fn raw_html_is_kept_but_cannot_act() {
        shows(
            "<p align=\"center\"><img src=\"a.png\" width=\"40\"></p>\n\n<details><summary>More</summary>\n\n**bold**\n\n</details>\n\nPress <kbd>A</kbd>",
            &[
                "<img src=\"a.png\" width=\"40\">",
                "<details>",
                "<strong>bold</strong>",
                "<kbd>A</kbd>",
            ],
        );
        let html = body(
            "<script>alert(1)</script>\n\n<iframe src=\"https://example.com\"></iframe>\n\n<META http-equiv=\"refresh\" content=\"0;url=x\"> a <meta charset=x>",
        );
        for tag in ["<script", "</script", "<iframe", "<meta", "<META"] {
            assert!(!html.contains(tag), "{tag} in {html}");
        }
        // Only whole tag names count.
        shows(
            "<titled>x</titled> <metal>",
            &["<titled>x</titled> <metal>"],
        );
        let page = document("t", "");
        assert!(page.contains("default-src 'none'") && !page.contains("script-src"));
    }

    #[test]
    fn front_matter_is_shown_as_yaml() {
        shows(
            "---\ntitle: Hello\n---\n# Doc",
            &["hl-yaml", "title", "Hello", "<h1 id=\"doc\">"],
        );
        assert!(!body("---\ntitle: Hello\n---\n# Doc").contains("---"));
        // A rule further down is still a rule.
        shows("a\n\n---\n\nb", &["<hr />"]);
    }

    #[test]
    fn titles_and_messages_are_escaped() {
        assert!(document("<b>&.md", "x").contains("<title>&lt;b&gt;&amp;.md</title>"));
        assert!(message("<i>", "<i>", "<i>").matches("&lt;i&gt;").count() == 4);
    }
}
