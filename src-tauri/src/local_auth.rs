//! Access control for the local Web API and the Nexus WebSocket.
//!
//! Both can hand out cookies, and any program (or web page, for a WebSocket) on
//! this PC can reach a localhost port. So every request must carry a token that
//! only someone who can read this user's app data folder knows.

use std::path::Path;

use axum::http::{header, HeaderMap};

/// File name inside the app data folder. Neva Sleep reads the token from here.
const TOKEN_FILE: &str = "api_token";

pub struct LocalAuth {
    token: String,
}

impl LocalAuth {
    /// Load the token, creating it on first run (or when the file is damaged).
    pub fn load_or_create(dir: &Path) -> std::io::Result<Self> {
        let path = dir.join(TOKEN_FILE);
        if let Ok(saved) = std::fs::read_to_string(&path) {
            let saved = saved.trim();
            if saved.len() == 64 && saved.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Ok(Self { token: saved.to_string() });
            }
        }
        let token: String = rand::random::<[u8; 32]>().iter().map(|b| format!("{b:02x}")).collect();
        std::fs::write(&path, &token)?;
        Ok(Self { token })
    }

    /// True when the request may use the API. `query` is only passed for the
    /// WebSocket, whose clients often can't set headers (`?token=...`).
    pub fn allows(&self, headers: &HeaderMap, query: Option<&str>) -> bool {
        // Browsers always send Origin on cross-site requests; our clients never do.
        if headers.contains_key(header::ORIGIN) || !is_local_host(headers) {
            return false;
        }
        let bearer = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "));
        let from_query = query
            .into_iter()
            .flat_map(|q| q.split('&'))
            .find_map(|pair| pair.strip_prefix("token="));
        bearer.or(from_query).is_some_and(|given| same(given.trim(), &self.token))
    }
}

/// The Host header names this PC. A page that points its own domain at
/// 127.0.0.1 (DNS rebinding) still sends its own name here.
fn is_local_host(headers: &HeaderMap) -> bool {
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let name = host.rsplit_once(':').map_or(host, |(name, _port)| name);
    name == "127.0.0.1" || name.eq_ignore_ascii_case("localhost")
}

/// Compare without stopping at the first difference.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        pairs.iter().map(|(k, v)| (k.parse().unwrap(), v.parse().unwrap())).collect()
    }

    fn auth() -> LocalAuth {
        LocalAuth { token: "ab".repeat(32) }
    }

    #[test]
    fn needs_the_right_token() {
        let good = format!("Bearer {}", "ab".repeat(32));
        assert!(auth().allows(&headers(&[("host", "127.0.0.1:7963"), ("authorization", &good)]), None));
        assert!(auth().allows(&headers(&[("host", "localhost:7963"), ("authorization", &good)]), None));
        assert!(!auth().allows(&headers(&[("host", "127.0.0.1:7963")]), None));
        let bad = format!("Bearer {}", "ac".repeat(32));
        assert!(!auth().allows(&headers(&[("host", "127.0.0.1:7963"), ("authorization", &bad)]), None));
        assert!(!auth().allows(&headers(&[("host", "127.0.0.1:7963"), ("authorization", "Bearer ")]), None));
    }

    #[test]
    fn refuses_browsers_even_with_the_token() {
        let good = format!("Bearer {}", "ab".repeat(32));
        let page = [("host", "127.0.0.1:7963"), ("origin", "https://evil.example"), ("authorization", good.as_str())];
        assert!(!auth().allows(&headers(&page), None));
        assert!(!auth().allows(&headers(&[("host", "evil.example:7963"), ("authorization", &good)]), None));
        assert!(!auth().allows(&headers(&[("authorization", &good)]), None));
    }

    #[test]
    fn websocket_token_may_come_from_the_query() {
        let h = headers(&[("host", "127.0.0.1:7964")]);
        assert!(auth().allows(&h, Some(&format!("a=1&token={}", "ab".repeat(32)))));
        assert!(!auth().allows(&h, Some("token=")));
        assert!(!auth().allows(&h, Some("a=1")));
    }

    #[test]
    fn token_file_is_reused_and_repaired() {
        let dir = std::env::temp_dir().join(format!("ram-auth-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = LocalAuth::load_or_create(&dir).unwrap().token;
        assert_eq!(first.len(), 64);
        assert_eq!(LocalAuth::load_or_create(&dir).unwrap().token, first);
        std::fs::write(dir.join(TOKEN_FILE), "").unwrap();
        let repaired = LocalAuth::load_or_create(&dir).unwrap().token;
        assert!(repaired.len() == 64 && repaired != first);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
