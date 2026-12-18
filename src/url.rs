//! URL text: percent-encoding, the origin of a URL, and a path as a `file://` URL.

use std::path::Path;

pub fn percent_decode(s: &str) -> String { String::from_utf8_lossy(&percent_decode_bytes(s)).into_owned() }

pub fn percent_decode_bytes(s: &str) -> Vec<u8> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%').then(|| s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        out.push(hex.unwrap_or(bytes[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    out
}

/// `encodeURIComponent`: everything but unreserved characters is percent-encoded.
pub fn percent_encode(s: &str) -> String {
    s.bytes().fold(String::new(), |mut out, b| {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) { out.push(b as char) } else { out.push_str(&format!("%{b:02X}")) }
        out
    })
}

/// `file://` URL of a path, each segment percent-encoded; a Windows drive keeps its colon.
pub fn file_url(path: &Path) -> String {
    let p = path.to_string_lossy();
    // Only Windows separates with `\`; elsewhere it's part of a name and is encoded.
    let p = if cfg!(windows) { p.replace('\\', "/") } else { p.into_owned() };
    let enc: Vec<String> = p.split('/').map(|seg| if seg.len() == 2 && seg.ends_with(':') { seg.into() } else { percent_encode(seg) }).collect();
    let joined = enc.join("/");
    // A Windows UNC path `\\server\share` names its server as the URL's host.
    if cfg!(windows) && joined.starts_with("//") { format!("file:{joined}") }
    else if joined.starts_with('/') { format!("file://{joined}") } else { format!("file:///{joined}") }
}

/// `scheme://host[:port]`: the URL up to its path.
pub fn origin(url: &str) -> &str {
    let after_scheme = url.find("://").map_or(0, |i| i + 3);
    &url[..url[after_scheme..].find('/').map_or(url.len(), |i| after_scheme + i)]
}

pub fn query_param(url: &str, name: &str) -> Option<String> {
    let query = url.split_once('?')?.1.split('#').next()?;
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        (k == name).then(|| percent_decode(&v.replace('+', " ")))
    })
}

pub fn random_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_encode_and_decode() {
        assert_eq!(percent_encode("rust & c++ ü"), "rust%20%26%20c%2B%2B%20%C3%BC");
        assert_eq!(percent_decode("/tmp/a%20b%2Fc.png"), "/tmp/a b/c.png");
        assert_eq!(percent_decode("100%"), "100%");
    }

    #[test]
    fn file_urls_encode_each_segment() {
        assert_eq!(file_url(Path::new("/home/me/My Notes/a#1.txt")), "file:///home/me/My%20Notes/a%231.txt");
        #[cfg(windows)]
        assert_eq!(file_url(Path::new(r"C:\Users\me\a b.pdf")), "file:///C:/Users/me/a%20b.pdf");
        #[cfg(windows)]
        assert_eq!(file_url(Path::new(r"\\server\share\a.pdf")), "file://server/share/a.pdf");
        #[cfg(not(windows))]
        assert_eq!(file_url(Path::new(r"/home/me/foo\bar.txt")), "file:///home/me/foo%5Cbar.txt");
    }

    #[test]
    fn the_origin_ends_where_the_path_starts() {
        assert_eq!(origin("http://127.0.0.1:3773/api/projects?x=1"), "http://127.0.0.1:3773");
        assert_eq!(origin("https://cloud.example.com"), "https://cloud.example.com");
    }
}
