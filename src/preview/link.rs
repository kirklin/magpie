//! What there is to see of a link without visiting it.

use gpui::SharedString;
use qrcode::{EcLevel, QrCode};

pub struct Link {
    pub scheme: SharedString,
    pub host: SharedString,
    pub path: SharedString,
    /// The names and values after the question mark, decoded.
    pub query: Vec<(SharedString, SharedString)>,
    /// The rows of the QR code, or `None` when the link is too long for one.
    pub code: Option<Code>,
}

pub struct Code {
    pub width: usize,
    pub modules: Vec<bool>,
}

/// Codes for longer links are too dense to scan from a screen.
const CODE_LIMIT: usize = 600;

impl Link {
    pub fn new(url: &str) -> Self {
        let (scheme, rest) = match url.find("://") {
            Some(at) => url.split_at(at + 3),
            None => ("", url),
        };
        let (host, rest) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
        let (before, query) = match rest.split_once('?') {
            Some((path, query)) => (path, query.split('#').next().unwrap_or_default()),
            None => (rest, ""),
        };
        let path = if before == "/" { "" } else { before };
        Self {
            scheme: scheme.to_string().into(),
            host: host.to_string().into(),
            path: decode(path).into(),
            query: query
                .split('&')
                .filter(|pair| !pair.is_empty())
                .map(|pair| {
                    let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
                    (
                        decode(&name.replace('+', " ")).into(),
                        decode(&value.replace('+', " ")).into(),
                    )
                })
                .collect(),
            code: (url.len() <= CODE_LIMIT)
                .then(|| QrCode::with_error_correction_level(url, EcLevel::L).ok())
                .flatten()
                .map(|code| Code {
                    width: code.width(),
                    modules: code
                        .to_colors()
                        .into_iter()
                        .map(|color| color == qrcode::Color::Dark)
                        .collect(),
                }),
        }
    }
}

/// Replaces escapes like `%E4`, unless the result is not text.
fn decode(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        let escaped = (*first == b'%')
            .then(|| tail.get(..2))
            .flatten()
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        match escaped {
            Some(byte) => {
                bytes.push(byte);
                rest = &tail[2..];
            }
            None => {
                bytes.push(*first);
                rest = tail;
            }
        }
    }
    String::from_utf8(bytes).unwrap_or_else(|_| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_is_taken_apart() {
        let link =
            Link::new("https://example.com:8080/a%20b?q=%E5%96%9C%E9%B9%8A&page=2+3&flag#top");
        assert_eq!(link.scheme, "https://");
        assert_eq!(link.host, "example.com:8080");
        assert_eq!(link.path, "/a b");
        let query: Vec<_> = link
            .query
            .iter()
            .map(|(name, value)| (name.as_ref(), value.as_ref()))
            .collect();
        assert_eq!(query, [("q", "喜鹊"), ("page", "2 3"), ("flag", "")]);
        let code = link.code.unwrap();
        assert_eq!(code.modules.len(), code.width * code.width);
    }

    #[test]
    fn a_bare_host_has_nothing_else() {
        let link = Link::new("https://example.com/");
        assert!(link.path.is_empty() && link.query.is_empty());
        assert_eq!(decode("100%"), "100%");
        assert_eq!(decode("%FF"), "%FF");
    }
}
