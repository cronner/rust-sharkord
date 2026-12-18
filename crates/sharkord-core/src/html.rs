//! Small helpers to convert between the HTML the server stores and plain text.

/// Escape plain text and turn it into the simple HTML that Sharkord stores.
pub fn plain_to_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("<br>"),
            other => out.push(other),
        }
    }
    out
}

/// Strip tags and decode the common HTML entities.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut chars = html.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '<' => {
                // keep line breaks for block endings
                let mut tag = String::new();
                for c in chars.by_ref() {
                    if c == '>' {
                        break;
                    }
                    tag.push(c);
                }
                let lower = tag.trim().to_lowercase();
                if lower.starts_with("br")
                    || lower.starts_with("/p")
                    || lower.starts_with("/div")
                    || lower.starts_with("/li")
                {
                    out.push('\n');
                } else if lower.starts_with("li") {
                    out.push_str("- ");
                }
            }
            '&' => {
                let mut entity = String::new();
                while let Some(&c) = chars.peek() {
                    if c == ';' || entity.len() > 10 {
                        if c == ';' {
                            chars.next();
                        }
                        break;
                    }
                    entity.push(c);
                    chars.next();
                }
                match entity.as_str() {
                    "amp" => out.push('&'),
                    "lt" => out.push('<'),
                    "gt" => out.push('>'),
                    "quot" => out.push('"'),
                    "apos" | "#39" => out.push('\''),
                    "nbsp" => out.push(' '),
                    other if other.starts_with("#x") || other.starts_with("#X") => {
                        if let Ok(code) = u32::from_str_radix(&other[2..], 16) {
                            if let Some(c) = char::from_u32(code) {
                                out.push(c);
                            }
                        }
                    }
                    other if other.starts_with('#') => {
                        if let Ok(code) = other[1..].parse::<u32>() {
                            if let Some(c) = char::from_u32(code) {
                                out.push(c);
                            }
                        }
                    }
                    other => {
                        out.push('&');
                        out.push_str(other);
                        out.push(';');
                    }
                }
            }
            other => out.push(other),
        }
    }

    // collapse trailing blank lines
    while out.ends_with('\n') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_plain_text() {
        let html = plain_to_html("hej <ven>\nlinje 2 & mere");
        assert_eq!(html_to_text(&html), "hej <ven>\nlinje 2 & mere");
    }

    #[test]
    fn strips_paragraphs() {
        assert_eq!(html_to_text("<p>Hej</p><p>verden</p>"), "Hej\nverden");
    }
}
