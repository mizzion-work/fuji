//! Small blocking JSON HTTP client shared by all providers.

use crate::auth::Credentials;
use crate::{Error, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::time::Duration;

/// A response with its headers (for pagination / rate limits).
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
    /// Lower-cased header names.
    pub headers: Vec<(String, String)>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.as_str())
    }
    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_slice(&self.body).map_err(|e| Error::Parse(e.to_string()))
    }
    /// The `rel="next"` URL from a `Link` header (GitHub, GitLab).
    pub fn next_link(&self) -> Option<String> {
        let link = self.header("link")?;
        link.split(',').find_map(|part| {
            let (url, rest) = part.split_once(';')?;
            rest.contains("rel=\"next\"").then(|| {
                url.trim()
                    .trim_start_matches('<')
                    .trim_end_matches('>')
                    .to_string()
            })
        })
    }
}

/// HTTP method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

/// Client bound to one API base URL and one set of credentials.
#[derive(Debug, Clone)]
pub struct Client {
    pub base: String,
    pub host: String,
    creds: Credentials,
    agent: ureq::Agent,
    extra_headers: Vec<(String, String)>,
}

impl Client {
    /// `base` like `https://api.github.com` (no trailing slash needed).
    /// `host` is used in error messages.
    pub fn new(base: &str, host: &str, creds: Credentials) -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .http_status_as_error(false)
            .user_agent("fuji-git-client")
            .build();
        Client {
            base: base.trim_end_matches('/').to_string(),
            host: host.to_string(),
            creds,
            agent: config.into(),
            extra_headers: Vec::new(),
        }
    }

    /// Add a header sent with every request (e.g. GitHub's Accept/version).
    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.extra_headers
            .push((name.to_string(), value.to_string()));
        self
    }

    /// Absolute URL for a path (`/repos/..`) or pass-through for full URLs.
    pub fn url(&self, path: &str) -> String {
        if path.starts_with("http://") || path.starts_with("https://") {
            path.to_string()
        } else {
            format!("{}/{}", self.base, path.trim_start_matches('/'))
        }
    }

    /// Send a request. Non-2xx statuses become [`Error`]s.
    pub fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<Response> {
        let url = self.url(path);
        let auth = match &self.creds {
            Credentials::Bearer(t) => Some(format!("Bearer {t}")),
            Credentials::Basic { user, secret } => {
                Some(format!("Basic {}", base64(&format!("{user}:{secret}"))))
            }
            Credentials::None => None,
        };
        macro_rules! headers {
            ($req:expr) => {{
                let mut r = $req.header("Accept", "application/json");
                for (k, v) in &self.extra_headers {
                    r = r.header(k.as_str(), v.as_str());
                }
                if let Some(a) = &auth {
                    r = r.header("Authorization", a.as_str());
                }
                r
            }};
        }
        let result = match method {
            Method::Get => headers!(self.agent.get(&url)).call(),
            Method::Delete => headers!(self.agent.delete(&url)).call(),
            Method::Post | Method::Put | Method::Patch => {
                let req = match method {
                    Method::Post => self.agent.post(&url),
                    Method::Put => self.agent.put(&url),
                    _ => self.agent.patch(&url),
                };
                let req = headers!(req);
                match body {
                    Some(b) => req.send_json(b),
                    None => req.send_empty(),
                }
            }
        };
        let mut resp = result.map_err(|e| Error::Network(e.to_string()))?;
        let status = resp.status().as_u16();
        let headers = resp
            .headers()
            .iter()
            .map(|(k, v)| {
                (
                    k.as_str().to_ascii_lowercase(),
                    v.to_str().unwrap_or("").to_string(),
                )
            })
            .collect();
        let body = resp
            .body_mut()
            .with_config()
            .limit(64 * 1024 * 1024)
            .read_to_vec()
            .map_err(|e| Error::Network(e.to_string()))?;
        let r = Response {
            status,
            body,
            headers,
        };
        if (200..300).contains(&status) {
            Ok(r)
        } else {
            Err(self.error_for(&url, &r))
        }
    }

    fn error_for(&self, url: &str, r: &Response) -> Error {
        let message = serde_json::from_slice::<serde_json::Value>(&r.body)
            .ok()
            .and_then(|v| {
                v.get("message")
                    .or_else(|| v.get("error_description"))
                    .or_else(|| v.get("error").and_then(|e| e.get("message").or(Some(e))))
                    .map(|m| {
                        m.as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| m.to_string())
                    })
            })
            .unwrap_or_else(|| String::from_utf8_lossy(&r.body).chars().take(300).collect());
        match r.status {
            401 => Error::Unauthorized {
                host: self.host.clone(),
                message,
            },
            403 if r.header("x-ratelimit-remaining") == Some("0") || r.status == 429 => {
                Error::RateLimited {
                    host: self.host.clone(),
                    reset: rate_reset(r),
                }
            }
            429 => Error::RateLimited {
                host: self.host.clone(),
                reset: rate_reset(r),
            },
            403 => Error::Unauthorized {
                host: self.host.clone(),
                message,
            },
            404 => Error::NotFound(url.to_string()),
            s => Error::Http {
                status: s,
                url: url.to_string(),
                message,
            },
        }
    }

    pub fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.send(Method::Get, path, None)?.json()
    }

    /// GET following `Link: rel="next"` until `limit` items are collected.
    pub fn get_paged<T: DeserializeOwned>(&self, path: &str, limit: usize) -> Result<Vec<T>> {
        let mut out = Vec::new();
        let mut next = Some(self.url(path));
        while let Some(url) = next.take() {
            let r = self.send(Method::Get, &url, None)?;
            let mut items: Vec<T> = r.json()?;
            out.append(&mut items);
            if out.len() >= limit {
                out.truncate(limit);
                break;
            }
            next = r.next_link();
        }
        Ok(out)
    }

    pub fn post<B: Serialize, T: DeserializeOwned>(&self, path: &str, body: &B) -> Result<T> {
        let v = serde_json::to_value(body).map_err(|e| Error::Parse(e.to_string()))?;
        self.send(Method::Post, path, Some(&v))?.json()
    }

    /// Send with a JSON body and ignore the response body.
    pub fn send_json<B: Serialize>(
        &self,
        method: Method,
        path: &str,
        body: &B,
    ) -> Result<Response> {
        let v = serde_json::to_value(body).map_err(|e| Error::Parse(e.to_string()))?;
        self.send(method, path, Some(&v))
    }
}

fn rate_reset(r: &Response) -> Option<chrono::DateTime<chrono::Utc>> {
    let secs: i64 = r.header("x-ratelimit-reset")?.parse().ok()?;
    chrono::DateTime::from_timestamp(secs, 0)
}

/// Standard base64 (no external crate).
pub fn base64(s: &str) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let b = s.as_bytes();
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Test helper: a one-thread mock server answering canned responses.
/// Each route is (method, path-with-query prefix, status, body).
#[cfg(test)]
pub mod mock {
    use std::sync::{Arc, Mutex};

    /// A recorded request.
    #[derive(Debug, Clone)]
    pub struct Seen {
        pub method: String,
        pub url: String,
        pub body: String,
        pub auth: Option<String>,
    }

    pub struct Server {
        pub base: String,
        pub seen: Arc<Mutex<Vec<Seen>>>,
        _handle: std::thread::JoinHandle<()>,
    }

    /// Start a server; `routes` are matched in order by method and URL
    /// prefix. Unmatched requests get 404. `{base}` in bodies is replaced
    /// with the server's base URL (for Link headers / next URLs).
    pub fn start(
        routes: Vec<(&'static str, String, u16, String, Vec<(String, String)>)>,
    ) -> Server {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr().to_ip().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        let base2 = base.clone();
        let handle = std::thread::spawn(move || {
            for mut req in server.incoming_requests() {
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                let method = req.method().to_string().to_uppercase();
                let url = req.url().to_string();
                let auth = req
                    .headers()
                    .iter()
                    .find(|h| h.field.equiv("Authorization"))
                    .map(|h| h.value.to_string());
                seen2.lock().unwrap().push(Seen {
                    method: method.clone(),
                    url: url.clone(),
                    body,
                    auth,
                });
                let hit = routes
                    .iter()
                    .find(|(m, p, ..)| *m == method && url.starts_with(p.as_str()));
                let (status, text, headers) = match hit {
                    Some((_, _, s, b, h)) => (*s, b.replace("{base}", &base2), h.clone()),
                    None => (404, "{\"message\":\"Not Found\"}".to_string(), vec![]),
                };
                let mut resp = tiny_http::Response::from_string(text).with_status_code(status);
                resp.add_header(
                    tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap(),
                );
                for (k, v) in headers {
                    let v = v.replace("{base}", &base2);
                    resp.add_header(
                        tiny_http::Header::from_bytes(k.as_bytes(), v.as_bytes()).unwrap(),
                    );
                }
                let _ = req.respond(resp);
            }
        });
        Server {
            base,
            seen,
            _handle: handle,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_known_values() {
        assert_eq!(base64(""), "");
        assert_eq!(base64("f"), "Zg==");
        assert_eq!(base64("fo"), "Zm8=");
        assert_eq!(base64("foo"), "Zm9v");
        assert_eq!(base64("user:pass"), "dXNlcjpwYXNz");
    }

    #[test]
    fn pages_follow_link_header_and_map_errors() {
        let srv = mock::start(vec![
            ("GET", "/items?page=2".into(), 200, "[3]".into(), vec![]),
            (
                "GET",
                "/items".into(),
                200,
                "[1,2]".into(),
                vec![("Link".into(), "<{base}/items?page=2>; rel=\"next\"".into())],
            ),
            (
                "GET",
                "/secret".into(),
                401,
                "{\"message\":\"Bad credentials\"}".into(),
                vec![],
            ),
        ]);
        let c = Client::new(&srv.base, "example", Credentials::Bearer("t".into()));
        let v: Vec<u32> = c.get_paged("/items", 10).unwrap();
        assert_eq!(v, vec![1, 2, 3]);
        assert_eq!(
            srv.seen.lock().unwrap()[0].auth.as_deref(),
            Some("Bearer t")
        );
        match c.get::<serde_json::Value>("/secret") {
            Err(Error::Unauthorized { message, .. }) => assert_eq!(message, "Bad credentials"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            c.get::<serde_json::Value>("/nope"),
            Err(Error::NotFound(_))
        ));
    }
}
