//! Firefox-style reader view: Mozilla's Readability.js pulls the article out
//! of the page, and we load it as a plain page (no scripts, no ads), which
//! also drops the original page and its memory.

use crate::settings::ReaderSettings;
use serde::Deserialize;

/// Runs in the page; its value is the article as a JSON string, or null.
pub const EXTRACT_JS: &str = concat!(
    include_str!("../ui/vendor/Readability.js"),
    r#"
;(() => {
  try {
    const article = new Readability(document.cloneNode(true)).parse();
    if (!article || !article.content || (article.textContent || '').trim().length < 200) return null;
    return JSON.stringify({
      title: article.title || document.title || '',
      byline: article.byline || '',
      site: article.siteName || location.hostname,
      lang: article.lang || document.documentElement.lang || '',
      content: article.content,
      url: location.href,
    });
  } catch (e) {
    return null;
  }
})()
"#
);

const TEMPLATE: &str = include_str!("../ui/reader.html");

#[derive(Debug, Deserialize)]
pub struct Article {
    pub title: String,
    pub byline: String,
    pub site: String,
    pub lang: String,
    pub content: String,
    pub url: String,
}

/// The callback gets the script's value JSON-encoded: a JSON string holding
/// our JSON, or `null`.
pub fn parse_result(raw: &str) -> Option<Article> {
    let inner: Option<String> = serde_json::from_str(raw).ok()?;
    serde_json::from_str(&inner?).ok()
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn page(article: &Article, cfg: &ReaderSettings) -> String {
    let meta = [article.site.as_str(), article.byline.as_str()]
        .iter()
        .filter(|s| !s.trim().is_empty())
        .map(|s| escape(s.trim()))
        .collect::<Vec<_>>()
        .join(" · ");
    TEMPLATE
        .replace("{{LANG}}", &escape(&article.lang))
        .replace("{{BASE}}", &escape(&article.url))
        .replace("{{THEME}}", &escape(&cfg.theme))
        .replace("{{FONT_PX}}", &cfg.font_px.to_string())
        .replace("{{WIDTH_CH}}", &cfg.width_ch.to_string())
        .replace("{{TITLE}}", &escape(&article.title))
        .replace("{{META}}", &meta)
        .replace("{{URL}}", &escape(&article.url))
        // Last, so placeholders inside the article text are left alone.
        .replace("{{CONTENT}}", &article.content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_callback_value_and_builds_page() {
        let article = serde_json::json!({
            "title": "Τίτλος <b>&</b>", "byline": "Μαρία", "site": "example.com", "lang": "el",
            "content": "<p>Κείμενο {{TITLE}}</p>", "url": "https://example.com/a?b=1&c=2",
        });
        // evaluate_script_with_callback hands us the script's value JSON-encoded.
        let raw = serde_json::to_string(&article.to_string()).unwrap();
        let parsed = parse_result(&raw).expect("article");
        assert_eq!(parsed.title, "Τίτλος <b>&</b>");

        let html = page(&parsed, &ReaderSettings::default());
        assert!(html.contains("<title>Τίτλος &lt;b&gt;&amp;&lt;/b&gt;</title>"));
        assert!(html.contains("<p>Κείμενο {{TITLE}}</p>"), "content inserted last, untouched");
        assert!(html.contains("example.com · Μαρία"));
        assert!(html.contains(r#"href="https://example.com/a?b=1&amp;c=2""#));
        assert!(html.contains("script-src") || html.contains("default-src 'none'"));
        assert_eq!(html.matches("{{").count(), 1, "only the one inside the article text");
    }

    #[test]
    fn null_result_means_no_article() {
        assert!(parse_result("null").is_none());
        assert!(parse_result("").is_none());
    }
}
