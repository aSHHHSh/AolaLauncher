//! Download the bootstrap on a dedicated blocking thread. Never pass the
//! authenticated URL or Cookie header to the general-purpose asset navigator.

use crate::login_bridge::{DESKTOP_CHROME_124_UA, LoginBridge};
use reqwest::{blocking::Client, cookie::Jar, header, redirect::Policy};
use std::{collections::HashMap, io::Read, sync::Arc, time::Duration};
use url::Url;

// Reuse the mobile start*.swf allowlist, flashvars and signature parser.
// iOS supplies its own transport and cookie policy.
#[rustfmt::skip]
#[allow(dead_code, unused_imports)]
#[path = "../../../AolaLauncherAndroid/upstream/ruffle/android/src/entry.rs"]
mod entry;

const PAGE_LIMIT: usize = 1024 * 1024;
const MOVIE_LIMIT: usize = 32 * 1024 * 1024;
const DECLARED_LIMIT: usize = 96 * 1024 * 1024;

pub struct Entry {
    pub swf_url: Url,
    pub bytes: Vec<u8>,
    pub flashvars: Vec<(String, String)>,
    pub bridge: LoginBridge,
}

fn checked_callback(raw: &str) -> Result<Url, ()> {
    if raw.len() > 8192 || raw.contains(['\\', '#']) || raw.chars().any(char::is_control) {
        return Err(());
    }
    let url = Url::parse(raw).map_err(|_| ())?;
    if !matches!(url.path(), "/play/play.html" | "/play/") {
        return Err(());
    }
    // Compare the unnormalized authority too, excluding userinfo, nonstandard
    // ports, escaped hosts and paths normalized through '..' by URL parsers.
    let (base, _) = raw.split_once('?').unwrap_or((raw, ""));
    let origin = base.strip_suffix(url.path()).ok_or(())?;
    if !origin.eq_ignore_ascii_case("https://aola.100bt.com")
        && !origin.eq_ignore_ascii_case("https://aola.100bt.com:443")
    {
        return Err(());
    }
    Ok(url)
}

fn cookie_pairs(header: &str) -> Result<HashMap<&str, &str>, ()> {
    let mut pairs = HashMap::new();
    if header.is_empty() {
        return Ok(pairs);
    }
    if header.len() > 16 * 1024 || !header.bytes().all(|b| matches!(b, 32..=126)) {
        return Err(());
    }
    for pair in header.split(';') {
        let (key, value) = pair.trim_start().split_once('=').ok_or(())?;
        if key.is_empty()
            || key.contains([
                ' ', '(', ')', '<', '>', '@', ',', ':', '\\', '"', '/', '[', ']', '?', '{', '}',
            ])
            || pairs.insert(key, value).is_some()
        {
            return Err(());
        }
    }
    Ok(pairs)
}

fn separate_cookies(
    callback: &Url,
    cookies: &str,
    script_cookies: &str,
) -> Result<(Arc<Jar>, HashMap<String, String>), ()> {
    let http = cookie_pairs(cookies)?;
    let mut visible = HashMap::new();
    // WKHTTPCookieStore filters out HttpOnly in the second header. A key
    // absent from that header must never fall back to the HTTP jar.
    for (key, value) in cookie_pairs(script_cookies)? {
        if http.get(key) != Some(&value) {
            return Err(());
        }
        visible.insert(key.to_owned(), value.to_owned());
    }
    let jar = Arc::new(Jar::default());
    for (key, value) in http {
        jar.add_cookie_str(&format!("{key}={value}; Secure; Path=/play/"), callback);
    }
    Ok((jar, visible))
}

fn read_limited(body: impl Read, limit: usize) -> Result<Vec<u8>, ()> {
    let mut bytes = Vec::new();
    body.take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| ())?;
    (bytes.len() <= limit).then_some(bytes).ok_or(())
}

fn download(client: &Client, url: &Url, referer: &str, limit: usize) -> Result<Vec<u8>, ()> {
    let response = client
        .get(url.clone())
        .header(header::REFERER, referer)
        .send()
        .map_err(|_| ())?;
    if response.status() != reqwest::StatusCode::OK || response.url() != url {
        return Err(());
    }
    read_limited(response, limit)
}

fn valid_bootstrap(bytes: &[u8]) -> bool {
    if !entry::is_valid_swf_header(bytes) || bytes.len() < 14 {
        return false;
    }
    let declared = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    (14..=DECLARED_LIMIT).contains(&declared)
        && (!bytes.starts_with(b"FWS") || declared == bytes.len())
}

pub fn resolve(callback: &str, cookies: &str, script_cookies: &str) -> Result<Entry, ()> {
    let callback = checked_callback(callback)?;
    let (jar, visible) = separate_cookies(&callback, cookies, script_cookies)?;
    let client = Client::builder()
        .cookie_provider(jar)
        .user_agent(DESKTOP_CHROME_124_UA)
        .https_only(true)
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(25))
        .build()
        .map_err(|_| ())?;
    let page = download(&client, &callback, "https://account.100bt.com/", PAGE_LIMIT)?;
    let html = String::from_utf8_lossy(&page);
    let resolved = entry::extract_official_swf_from_html(&html).ok_or(())?;
    let swf_url = Url::parse(&resolved).map_err(|_| ())?;
    let bytes = download(&client, &swf_url, entry::OFFICIAL_PLAY_PAGE, MOVIE_LIMIT)?;
    if !valid_bootstrap(&bytes) {
        return Err(());
    }
    Ok(Entry {
        bridge: LoginBridge::new(&swf_url, callback, visible),
        swf_url,
        bytes,
        flashvars: entry::extract_flashvars_from_html(&html),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::cookie::CookieStore;

    #[test]
    fn callback_allows_only_the_two_game_pages() {
        for raw in [
            entry::OFFICIAL_PLAY_PAGE,
            "https://aola.100bt.com:443/play/?code=test",
        ] {
            assert!(checked_callback(raw).is_ok());
        }
        for raw in [
            "http://aola.100bt.com/play/",
            "https://aola.100bt.com.example.org/play/",
            "https://aola.100bt.com:444/play/",
            "https://user@aola.100bt.com/play/",
            "https://@aola.100bt.com/play/",
            "https://aola.100bt.com/else/../play/",
            "https://aola.100bt.com/play/start.swf",
            "https://aola.100bt.com/play/#fragment",
            "https://aola.100bt.com/play/?code=a\r\nb",
        ] {
            assert!(checked_callback(raw).is_err());
        }
    }

    #[test]
    fn only_safe_bootstrap_filenames_are_resolved() {
        let html =
            r#"<object data="start~2107300001.swf"><param name="flashvars" value="x=1&y=2">"#;
        assert_eq!(
            entry::extract_official_swf_from_html(html).as_deref(),
            Some(entry::FALLBACK_OFFICIAL_SWF)
        );
        assert_eq!(entry::extract_flashvars_from_html(html).len(), 2);
        for bad in [
            "start/other.swf",
            "https://example.org/start.swf",
            "start%2fother.swf",
            "start..swf",
        ] {
            let html = format!("<param name='movie' value='{bad}'>");
            assert!(entry::extract_official_swf_from_html(&html).is_none());
        }
    }

    #[test]
    fn network_and_script_sessions_are_separate() {
        let page = checked_callback(entry::OFFICIAL_PLAY_PAGE).unwrap();
        let (jar, script) = separate_cookies(&page, "private=1; public=2", "public=2").unwrap();
        assert_eq!(script.len(), 1);
        assert!(!script.contains_key("private"));
        let header = jar.cookies(&page).unwrap();
        assert!(header.to_str().unwrap().contains("private=1"));
        for denied in [
            "https://account.100bt.com/play/",
            "https://aola.100bt.com/",
            "http://aola.100bt.com/play/",
        ] {
            assert!(jar.cookies(&Url::parse(denied).unwrap()).is_none());
        }
        for bad in ["x=1\r\nX: y", "x=1; x=2", "foo", "x=1; Domain"] {
            assert!(separate_cookies(&page, bad, "").is_err());
        }
        assert!(separate_cookies(&page, "private=1", "extra=1").is_err());
        assert!(separate_cookies(&page, "public=1", "public=2").is_err());
        assert!(separate_cookies(&page, "", "").is_ok());
    }

    #[test]
    fn rejects_oversized_bodies_and_bad_movie_headers() {
        assert!(read_limited(&b"1234"[..], 4).is_ok());
        assert!(read_limited(&b"12345"[..], 4).is_err());
        assert!(!valid_bootstrap(b"FWS"));
        assert!(!valid_bootstrap(b"<html>not a movie</html>"));
        assert!(!valid_bootstrap(b"CWS\x09\xff\xff\xff\xff123456"));
        assert!(!valid_bootstrap(b"FWS\x09\x20\0\0\0abcdef"));
        assert!(valid_bootstrap(b"FWS\x09\x0e\0\0\0abcdef"));
    }
}
