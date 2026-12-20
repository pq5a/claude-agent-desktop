//! WebFetch tool: downloads a page and returns readable text.

use std::time::Duration;

use regex::Regex;
use tokio_util::sync::CancellationToken;

use super::{truncate_output, ToolOutput};

const MAX_DOWNLOAD_BYTES: usize = 3 * 1024 * 1024;

/// Returns the host name for an http(s) URL, or an error for anything else.
pub fn domain_of(url: &str) -> Result<String, String> {
    let parsed = reqwest::Url::parse(url.trim()).map_err(|e| format!("Invalid URL: {e}"))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(format!(
                "Only http and https pages can be fetched, not '{other}'."
            ))
        }
    }
    parsed
        .host_str()
        .map(str::to_string)
        .ok_or_else(|| "The URL has no host name.".to_string())
}

/// Fetches a page and converts HTML to plain text. Errors are returned to the model as tool errors.
pub async fn fetch(http: &reqwest::Client, url: &str, cancel: CancellationToken) -> ToolOutput {
    let domain = match domain_of(url) {
        Ok(d) => d,
        Err(e) => return ToolOutput::failure(e),
    };
    let request = http.get(url.trim()).timeout(Duration::from_secs(30)).send();
    let response = tokio::select! {
        _ = cancel.cancelled() => return ToolOutput::failure("Stopped by the user."),
        r = request => r,
    };
    let response = match response {
        Ok(r) => r,
        Err(e) => return ToolOutput::failure(format!("Could not reach {domain}: {e}")),
    };
    let status = response.status();
    if !status.is_success() {
        return ToolOutput::failure(format!("{domain} returned HTTP {}.", status.as_u16()));
    }
    let bytes = match response.bytes().await {
        Ok(b) => b,
        Err(e) => {
            return ToolOutput::failure(format!("Could not read the page from {domain}: {e}"))
        }
    };
    let slice = &bytes[..bytes.len().min(MAX_DOWNLOAD_BYTES)];
    let body = String::from_utf8_lossy(slice);
    let text = html_to_text(&body);
    ToolOutput::success(
        format!("Fetched {domain} ({} chars)", text.chars().count()),
        truncate_output(&text),
    )
}

/// Strips scripts, styles, and tags; decodes common entities; collapses blank lines.
pub fn html_to_text(html: &str) -> String {
    // The regex crate has no backreferences, so each non-visible element gets its own pattern.
    let hidden_blocks = [
        r"(?is)<script\b.*?</script\s*>",
        r"(?is)<style\b.*?</style\s*>",
        r"(?is)<noscript\b.*?</noscript\s*>",
        r"(?is)<svg\b.*?</svg\s*>",
        r"(?s)<!--.*?-->",
    ];
    let block_breaks =
        Regex::new(r"(?i)<(br|/p|/div|/li|/h[1-6]|/tr|/section|/article)\b[^>]*>").expect("regex");
    let tags = Regex::new(r"<[^>]+>").expect("regex");
    let spaces = Regex::new(r"[ \t\r\f\v]+").expect("regex");
    let blank_lines = Regex::new(r"\n{3,}").expect("regex");

    let mut text = html.to_string();
    for pattern in hidden_blocks {
        text = Regex::new(pattern)
            .expect("static regex")
            .replace_all(&text, "")
            .into_owned();
    }
    let text = block_breaks.replace_all(&text, "\n");
    let text = tags.replace_all(&text, "");
    let text = decode_entities(&text);
    let text = spaces.replace_all(&text, " ");
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let joined = lines.join("\n");
    blank_lines.replace_all(&joined, "\n\n").trim().to_string()
}

fn decode_entities(text: &str) -> String {
    text.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_http_schemes_are_allowed() {
        assert_eq!(
            domain_of("https://docs.example.com/a").as_deref(),
            Ok("docs.example.com")
        );
        assert!(domain_of("file:///C:/secret.txt").is_err());
        assert!(domain_of("not a url").is_err());
    }

    #[test]
    fn html_is_reduced_to_readable_text() {
        let html = "<html><head><style>p{color:red}</style><script>var x=1;</script></head>\
                    <body><h1>Title</h1><p>Hello&nbsp;&amp; welcome</p><!-- hidden --><p>Bye</p></body></html>";
        let text = html_to_text(html);
        assert!(text.contains("Title"));
        assert!(text.contains("Hello & welcome"));
        assert!(!text.contains("color:red"));
        assert!(!text.contains("var x"));
        assert!(!text.contains("hidden"));
    }
}
