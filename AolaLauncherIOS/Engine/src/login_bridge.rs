//! The provider belongs to one player. It never evaluates JavaScript, opens
//! arbitrary URLs, reads the HTTP jar or writes back to the web view.

use ruffle_core::context::UpdateContext;
use ruffle_core::external::{ExternalInterfaceProvider, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use url::Url;

pub const DESKTOP_CHROME_124_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";

pub struct LoginBridge {
    root: Url,
    callback: Url,
    visible: RefCell<HashMap<String, String>>,
    pub relogin: Arc<AtomicBool>,
}

impl LoginBridge {
    pub(crate) fn new(root: &Url, callback: Url, visible: HashMap<String, String>) -> Self {
        Self {
            root: root.clone(),
            callback,
            visible: RefCell::new(visible),
            relogin: Arc::new(AtomicBool::new(false)),
        }
    }

    // Match the official page: query values stay encoded, unlike cookies.
    fn query(&self, key: &str) -> Value {
        let Some(raw) = self.callback.query().filter(|q| !q.is_empty()) else {
            return Value::Null;
        };
        for item in raw.split('&') {
            let (name, value) = item.split_once('=').unwrap_or((item, ""));
            if name == key {
                return Value::from(value.to_owned());
            }
        }
        Value::Undefined
    }

    fn cookie(&self, key: &str) -> Value {
        let visible = self.visible.borrow();
        let Some(raw) = visible.get(key) else {
            return Value::Null;
        };
        // decodeURIComponent leaves literal '+' intact.
        let encoded = format!("v={}", raw.replace('+', "%2B").replace('&', "%26"));
        url::form_urlencoded::parse(encoded.as_bytes())
            .next()
            .map_or(Value::Null, |(_, value)| Value::from(value.into_owned()))
    }

    fn dispatch(&self, current: &str, name: &str, args: &[Value]) -> Value {
        // The AVM also checks the actual caller, including loaded children.
        if current != self.root.as_str() || self.relogin.load(Ordering::Acquire) {
            return Value::Undefined;
        }
        let args = match args {
            [Value::List(items)] => items.as_slice(),
            other => other,
        };
        let key = match args.first() {
            Some(Value::String(key)) => Some(key.as_str()),
            _ => None,
        };
        match name {
            "getHref"
            | "getWindowLocationHref"
            | "document.location.href.toString"
            | "window.location.href.toString"
            | "top.location.href.toString" => self.callback.to_string().into(),
            "eval"
                if matches!(
                    key,
                    Some("document.location.href" | "window.location.href" | "top.location.href")
                ) && args.len() == 1 =>
            {
                self.callback.to_string().into()
            }
            "getHost" => "aola.100bt.com".into(),
            "getDomain" => "100bt.com".into(),
            "getDevice" => "PC".into(),
            "getSN" | "getRef" | "getFrom" => "".into(),
            "getUserAgent" => DESKTOP_CHROME_124_UA.to_ascii_lowercase().into(),
            "getCurWindow" => "game".into(),
            "isChrome80CookieIssueUser" => Value::Bool(false),
            "getQS" => key.map_or(Value::Null, |key| self.query(key)),
            "getU" => self.query("u"),
            "getCode" => self.query("code"),
            "isReg" => Value::Bool(matches!(self.query("reg"), Value::String(_))),
            "getCookie" => key.map_or(Value::Null, |key| self.cookie(key)),
            "addCookie" | "addCookieFromAs" => {
                if let [Value::String(k), Value::String(v), ..] = args
                    && !k.is_empty()
                    && k.len() <= 256
                    && v.len() <= 4096
                {
                    let mut visible = self.visible.borrow_mut();
                    if visible.len() < 128 || visible.contains_key(k) {
                        visible.insert(k.clone(), v.clone());
                    }
                }
                Value::Undefined
            }
            "delCookie" => {
                if let Some(key) = key {
                    self.visible.borrow_mut().remove(key);
                }
                Value::Undefined
            }
            "showWebLogin" => {
                // The UI always starts a fresh session at its fixed login URL.
                self.relogin.store(true, Ordering::Release);
                Value::Undefined
            }
            _ => Value::Undefined,
        }
    }
}

impl ExternalInterfaceProvider for LoginBridge {
    fn call_method(&self, context: &mut UpdateContext<'_>, name: &str, args: &[Value]) -> Value {
        self.dispatch(context.root_swf.url(), name, args)
    }

    fn on_callback_available(&self, _name: &str) {}

    fn get_id(&self) -> Option<String> {
        Some("aolaFlash".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "https://aola.100bt.com/play/start~1.swf";

    fn bridge() -> LoginBridge {
        LoginBridge::new(
            &Url::parse(ROOT).unwrap(),
            Url::parse("https://aola.100bt.com/play/?code=a%2Bb&reg=&u=1").unwrap(),
            HashMap::from([("public".to_owned(), "a+b%26c".to_owned())]),
        )
    }

    #[test]
    fn preserves_game_query_and_cookie_semantics() {
        let session = bridge();
        assert_eq!(session.dispatch(ROOT, "getCode", &[]), "a%2Bb".into());
        assert_eq!(session.dispatch(ROOT, "isReg", &[]), Value::Bool(true));
        assert_eq!(session.dispatch(ROOT, "getU", &[]), "1".into());
        assert_eq!(
            session.dispatch(ROOT, "getCookie", &[Value::List(vec!["public".into()])]),
            "a+b&c".into()
        );
        assert_eq!(
            session.dispatch(ROOT, "getCookie", &["private".into()]),
            Value::Null
        );
        session.dispatch(ROOT, "addCookie", &["test".into(), "1".into()]);
        assert_eq!(
            session.dispatch(ROOT, "getCookie", &["test".into()]),
            "1".into()
        );
        session.dispatch(ROOT, "delCookie", &["test".into()]);
        assert_eq!(
            session.dispatch(ROOT, "getCookie", &["test".into()]),
            Value::Null
        );
    }

    #[test]
    fn denies_unbound_movies_and_arbitrary_requests() {
        let session = bridge();
        for other in [
            "https://aola.100bt.com/play/start~2.swf",
            "file:///start.swf",
        ] {
            for name in ["getCookie", "getHref", "getCode", "showWebLogin"] {
                assert_eq!(
                    session.dispatch(other, name, &["public".into()]),
                    Value::Undefined
                );
            }
        }
        assert!(!session.relogin.load(Ordering::Acquire));
        assert_eq!(
            session.dispatch(ROOT, "eval", &["document.cookie".into()]),
            Value::Undefined
        );
        session.dispatch(ROOT, "showWebLogin", &["https://example.org/".into()]);
        assert!(session.relogin.load(Ordering::Acquire));
        assert_eq!(session.dispatch(ROOT, "getHref", &[]), Value::Undefined);
    }
}
