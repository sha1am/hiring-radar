//! Plain text for the scorer and portal. Never render board markup in the UI.
use ego_tree::iter::Edge;
use scraper::{Html, Node};

pub fn strip_html(s: &str) -> String {
    let text = parse(s);
    // Greenhouse often escapes the entire fragment before JSON encoding.
    // Decode one additional layer only when it exposes actual markup. Ordinary
    // text such as "C++ &lt; 20" should survive unchanged.
    if s.contains('&') && text.contains('<') {
        let lower = text.to_ascii_lowercase();
        if [
            "</p>",
            "</li>",
            "</div>",
            "<br",
            "</span>",
            "</strong>",
            "</h",
            "</a>",
            "</script>",
        ]
        .iter()
        .any(|tag| lower.contains(tag))
        {
            return parse(&text);
        }
    }
    text
}

fn parse(s: &str) -> String {
    let document = Html::parse_fragment(s);
    let mut out = String::with_capacity(s.len());
    let mut hidden = 0;
    for edge in document.root_element().traverse() {
        let (node, open) = match edge {
            Edge::Open(n) => (n, true),
            Edge::Close(n) => (n, false),
        };
        match node.value() {
            Node::Element(el) => match el.name() {
                "script" | "style" | "template" | "noscript" => {
                    if open {
                        hidden += 1
                    } else {
                        hidden -= 1
                    }
                }
                "p" | "div" | "li" | "br" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "tr"
                | "td" | "th" | "section" | "hr" | "dt" | "dd"
                    if hidden == 0 =>
                {
                    out.push('\n')
                }
                _ => {}
            },
            Node::Text(t) if open && hidden == 0 => out.push_str(t),
            _ => {}
        }
    }
    out.lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_blocks_but_keeps_inline_technology_names_intact() {
        let html = "<p>Go &amp; Rust</p><ul><li>5+ yrs</li><li>C<b>++</b>17<br/>Kafka</li></ul>";
        assert_eq!(strip_html(html), "Go & Rust\n5+ yrs\nC++17\nKafka");
    }

    #[test]
    fn decodes_greenhouse_fragments_and_excludes_invisible_text() {
        let html = "&lt;h3&gt;Skills&lt;/h3&gt;&lt;p&gt;Go &amp;amp; Rust&lt;/p&gt;";
        assert_eq!(strip_html(html), "Skills\nGo & Rust");
        assert_eq!(
            strip_html("<style>Python</style>Go<script>Java</script>"),
            "Go"
        );
        assert_eq!(strip_html("C++ &lt; 20 &amp; 5 < 10"), "C++ < 20 & 5 < 10");
        assert_eq!(strip_html("Go&nbsp;developer"), "Go developer");
    }
}
