//! Process-wide settings that generated code reads, mirroring the Django settings of the same name.

use std::sync::RwLock;

const DEFAULT_MEDIA_URL: &str = "/media/";

static MEDIA_URL: RwLock<Option<String>> = RwLock::new(None);

/// Set the base of file URLs, Django's `MEDIA_URL`; the default is `/media/`.
pub fn set_media_url(base: &str) {
    *MEDIA_URL.write().unwrap_or_else(|e| e.into_inner()) = Some(base.to_owned());
}

/// The URL of a stored file, as Django's `FileSystemStorage.url(path)` gives it for the same
/// `MEDIA_URL`: the path percent-encoded like `filepath_to_uri`, joined to the base like `urljoin`.
pub fn media_url(path: &str) -> String {
    let guard = MEDIA_URL.read().unwrap_or_else(|e| e.into_inner());
    let mut base = guard.as_deref().unwrap_or(DEFAULT_MEDIA_URL).to_owned();
    if !base.ends_with('/') {
        base.push('/'); // FileSystemStorage.base_url
    }
    let path = filepath_to_uri(path);
    url_join(&base, path.trim_start_matches('/'))
}

/// Django's `filepath_to_uri`: backslashes become slashes, then `quote(path, safe="/~!*()'")`.
fn filepath_to_uri(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.replace('\\', "/").bytes() {
        if byte.is_ascii_alphanumeric() || b"_.-~/!*()'".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Python's `urljoin(base, url)` for a relative `url` that has a path and nothing else.
fn url_join(base: &str, url: &str) -> String {
    if url.is_empty() {
        return base.to_owned();
    }
    let (prefix, base_path) = split_base(base);
    let mut segments: Vec<&str> = base_path.split('/').collect();
    if segments.last() != Some(&"") {
        segments.pop();
    }
    segments.extend(url.split('/'));
    // the inner empty segments would make redundant slashes on joining: Python drops them
    let last = segments.len() - 1;
    let segments: Vec<&str> = segments
        .iter()
        .enumerate()
        .filter(|&(i, s)| i == 0 || i == last || !s.is_empty())
        .map(|(_, s)| *s)
        .collect();
    let mut resolved: Vec<&str> = Vec::new();
    for segment in &segments {
        match *segment {
            ".." => {
                resolved.pop();
            }
            "." => {}
            other => resolved.push(other),
        }
    }
    if matches!(segments.last(), Some(&".") | Some(&"..")) {
        resolved.push("");
    }
    let mut path = resolved.join("/");
    if path.is_empty() {
        path.push('/');
    }
    if !prefix.is_empty() && !path.starts_with('/') {
        path.insert(0, '/');
    }
    format!("{prefix}{path}")
}

/// `scheme://authority` (or "") and the path of a base URL; its query and fragment are dropped.
fn split_base(base: &str) -> (&str, &str) {
    let end = base.find(['?', '#']).unwrap_or(base.len());
    let base = &base[..end];
    let after_scheme = match base.find(':') {
        Some(i)
            if i > 0
                && base.as_bytes()[0].is_ascii_alphabetic()
                && base[..i]
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b)) =>
        {
            i + 1
        }
        _ => 0,
    };
    let rest = &base[after_scheme..];
    let authority = if let Some(after) = rest.strip_prefix("//") {
        2 + after.find('/').unwrap_or(after.len())
    } else {
        0
    };
    base.split_at(after_scheme + authority)
}

#[cfg(test)]
mod tests {
    use super::*;

    // One test: the setting is process-wide and tests run in parallel.
    #[test]
    fn joins_like_django() {
        assert_eq!(media_url("logos/a.png"), "/media/logos/a.png");
        assert_eq!(
            media_url("a/../b//c/./d ł#?%.png"),
            "/media/b/c/d%20%C5%82%23%3F%25.png"
        );
        assert_eq!(media_url("../../x.png"), "x.png");
        set_media_url("https://cdn.example/media/");
        assert_eq!(
            media_url("logos/a b.png"),
            "https://cdn.example/media/logos/a%20b.png"
        );
        assert_eq!(media_url("/abs.png"), "https://cdn.example/media/abs.png");
        set_media_url("https://cdn.example");
        assert_eq!(media_url("x.png"), "https://cdn.example/x.png");
        set_media_url("media/");
        assert_eq!(media_url("x\\y.png"), "media/x/y.png");
        set_media_url(DEFAULT_MEDIA_URL);
    }
}
