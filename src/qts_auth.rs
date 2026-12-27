use axum::http::{HeaderMap, Request, StatusCode, Uri, header};
use bytes::Bytes;
use http_body_util::{BodyExt, Empty, Limited};
use hyper_util::rt::TokioIo;
use std::{
    collections::HashMap,
    net::SocketAddr,
    time::{Duration, Instant},
};
use tokio::{net::TcpStream, sync::Mutex};

pub const DEFAULT_QTS_AUTH_URLS: &str =
    "http://127.0.0.1:58080/cgi-bin/authLogin.cgi,http://127.0.0.1:8080/cgi-bin/authLogin.cgi";

const CACHE_TTL: Duration = Duration::from_secs(30);
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CACHED_SESSIONS: usize = 256;
const MAX_SID_LEN: usize = 128;
const MAX_BODY_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QtsAuthOutcome {
    Admin(String),
    NotAdmin,
    Unauthenticated,
}

#[derive(Clone)]
struct CachedSession {
    outcome: QtsAuthOutcome,
    expires_at: Instant,
}

#[derive(Clone, Debug)]
struct AuthEndpoint {
    host: String,
    port: u16,
    authority: String,
    base_path_and_query: String,
}

impl AuthEndpoint {
    fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let uri: Uri = trimmed
            .parse()
            .map_err(|error| format!("invalid QTS auth URL {trimmed}: {error}"))?;
        if uri.scheme_str() != Some("http") {
            return Err(format!("QTS auth URL must use http:// scheme: {trimmed}"));
        }
        let raw_host = uri
            .host()
            .ok_or_else(|| format!("QTS auth URL missing host: {trimmed}"))?;
        let host = raw_host
            .strip_prefix('[')
            .and_then(|value| value.strip_suffix(']'))
            .unwrap_or(raw_host)
            .to_string();
        if host.is_empty() {
            return Err(format!("QTS auth URL missing host: {trimmed}"));
        }
        let port = uri.port_u16().unwrap_or(80);
        let authority = uri
            .authority()
            .map(|value| value.as_str().to_string())
            .ok_or_else(|| format!("QTS auth URL missing authority: {trimmed}"))?;
        let base_path_and_query = uri
            .path_and_query()
            .map(|value| value.as_str().to_string())
            .unwrap_or_else(|| "/".to_string());
        Ok(Self {
            host,
            port,
            authority,
            base_path_and_query,
        })
    }

    fn request_target(&self, sid: &str) -> String {
        let sep = if self.base_path_and_query.contains('?') {
            '&'
        } else {
            '?'
        };
        format!("{}{sep}sid={sid}", self.base_path_and_query)
    }
}

pub struct QtsAuthChecker {
    endpoints: Vec<AuthEndpoint>,
    cache: Mutex<HashMap<String, CachedSession>>,
}

impl QtsAuthChecker {
    pub fn new(urls: Vec<String>) -> Result<Self, String> {
        let mut endpoints = Vec::new();
        for url in urls {
            let trimmed = url.trim();
            if trimmed.is_empty() {
                continue;
            }
            endpoints.push(AuthEndpoint::parse(trimmed)?);
        }
        if endpoints.is_empty() {
            return Err("--qts-auth-url must specify at least one valid http:// URL".into());
        }
        Ok(Self {
            endpoints,
            cache: Mutex::new(HashMap::new()),
        })
    }

    pub async fn verify_headers(&self, headers: &HeaderMap) -> QtsAuthOutcome {
        let Some(sid) = extract_nas_sid(headers) else {
            return QtsAuthOutcome::Unauthenticated;
        };
        self.verify_sid(&sid).await
    }

    pub async fn verify_sid(&self, sid: &str) -> QtsAuthOutcome {
        if !is_valid_sid(sid) {
            return QtsAuthOutcome::Unauthenticated;
        }
        let now = Instant::now();
        {
            let cache = self.cache.lock().await;
            if let Some(entry) = cache.get(sid)
                && now < entry.expires_at
            {
                return entry.outcome.clone();
            }
        }

        let Some(outcome) = self.query_qts(sid).await else {
            // Do not cache transient local communication errors with QTS.
            return QtsAuthOutcome::Unauthenticated;
        };

        let mut cache = self.cache.lock().await;
        if cache.len() >= MAX_CACHED_SESSIONS {
            cache.retain(|_, entry| now < entry.expires_at);
            if cache.len() >= MAX_CACHED_SESSIONS {
                cache.clear();
            }
        }
        cache.insert(
            sid.to_string(),
            CachedSession {
                outcome: outcome.clone(),
                expires_at: now + CACHE_TTL,
            },
        );
        outcome
    }

    async fn query_qts(&self, sid: &str) -> Option<QtsAuthOutcome> {
        for endpoint in &self.endpoints {
            let target = endpoint.request_target(sid);
            let Some((status, body)) = http_get_host(
                &endpoint.host,
                endpoint.port,
                &endpoint.authority,
                &target,
                QUERY_TIMEOUT,
            )
            .await
            else {
                continue;
            };
            // Never follow redirects or accept non-200 responses.
            if status != StatusCode::OK {
                continue;
            }
            let Ok(text) = std::str::from_utf8(&body) else {
                continue;
            };
            if let Some(outcome) = parse_auth_login_xml(text) {
                return Some(outcome);
            }
        }
        None
    }
}

pub async fn http_get_ok(addr: SocketAddr, path: &str, timeout: Duration) -> bool {
    let authority = match addr {
        SocketAddr::V4(v4) => format!("{}:{}", v4.ip(), v4.port()),
        SocketAddr::V6(v6) => format!("[{}]:{}", v6.ip(), v6.port()),
    };
    let result = tokio::time::timeout(timeout, async {
        let stream = TcpStream::connect(addr).await.ok()?;
        send_http1_get(stream, &authority, path, false).await
    })
    .await;
    matches!(result, Ok(Some((status, _))) if status.is_success())
}

async fn http_get_host(
    host: &str,
    port: u16,
    authority: &str,
    path_and_query: &str,
    timeout: Duration,
) -> Option<(StatusCode, Bytes)> {
    tokio::time::timeout(timeout, async {
        let stream = TcpStream::connect((host, port)).await.ok()?;
        send_http1_get(stream, authority, path_and_query, true).await
    })
    .await
    .ok()
    .flatten()
}

async fn send_http1_get(
    stream: TcpStream,
    authority: &str,
    path_and_query: &str,
    read_body: bool,
) -> Option<(StatusCode, Bytes)> {
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.ok()?;
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let request = Request::builder()
        .method("GET")
        .uri(path_and_query)
        .header(header::HOST, authority)
        .header(header::CONNECTION, "close")
        .body(Empty::<Bytes>::new())
        .ok()?;
    let response = sender.send_request(request).await.ok()?;
    let status = response.status();
    if !read_body {
        return Some((status, Bytes::new()));
    }
    let collected = Limited::new(response.into_body(), MAX_BODY_BYTES)
        .collect()
        .await
        .ok()?;
    Some((status, collected.to_bytes()))
}

pub fn extract_nas_sid(headers: &HeaderMap) -> Option<String> {
    for value in headers.get_all(header::COOKIE) {
        let Ok(cookie_header) = value.to_str() else {
            continue;
        };
        for pair in cookie_header.split(';') {
            let Some((name, raw_val)) = pair.trim().split_once('=') else {
                continue;
            };
            if name.trim() == "NAS_SID" {
                let sid = raw_val.trim().trim_matches('"');
                if !sid.is_empty() {
                    return Some(sid.to_string());
                }
            }
        }
    }
    None
}

pub fn is_valid_sid(sid: &str) -> bool {
    !sid.is_empty()
        && sid.len() <= MAX_SID_LEN
        && sid
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

pub fn parse_auth_login_xml(xml: &str) -> Option<QtsAuthOutcome> {
    let auth_passed = extract_xml_tag(xml, "authPassed")?;
    if auth_passed != "1" {
        return Some(QtsAuthOutcome::Unauthenticated);
    }
    let is_admin = extract_xml_tag(xml, "isAdmin").unwrap_or_default();
    if is_admin != "1" {
        return Some(QtsAuthOutcome::NotAdmin);
    }
    let username = extract_xml_tag(xml, "username").unwrap_or_else(|| "admin".to_string());
    Some(QtsAuthOutcome::Admin(username))
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let rest = &xml[start..];
    let end = rest.find(&close)?;
    let raw = rest[..end].trim();
    let unwrapped = raw
        .strip_prefix("<![CDATA[")
        .and_then(|value| value.strip_suffix("]]>"))
        .unwrap_or(raw)
        .trim();
    Some(unwrapped.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, extract::Query, http::HeaderValue, response::IntoResponse, routing::get};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::net::TcpListener;

    #[test]
    fn parses_nas_sid_cookie_variants() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("foo=bar; NAS_SID=abc_123-XYZ; baz=1"),
        );
        assert_eq!(extract_nas_sid(&headers).as_deref(), Some("abc_123-XYZ"));

        let mut quoted = HeaderMap::new();
        quoted.append(header::COOKIE, HeaderValue::from_static("other=1"));
        quoted.append(
            header::COOKIE,
            HeaderValue::from_static("NAS_SID=\"quoted-sid\""),
        );
        assert_eq!(extract_nas_sid(&quoted).as_deref(), Some("quoted-sid"));

        let empty = HeaderMap::new();
        assert_eq!(extract_nas_sid(&empty), None);
    }

    #[test]
    fn validates_sid_characters_and_length() {
        assert!(is_valid_sid("abc123_XYZ-0"));
        assert!(!is_valid_sid(""));
        assert!(!is_valid_sid("bad&param=1"));
        assert!(!is_valid_sid("bad/path"));
        assert!(!is_valid_sid(&"a".repeat(MAX_SID_LEN + 1)));
    }

    #[test]
    fn parses_qts_auth_xml_responses() {
        assert_eq!(
            parse_auth_login_xml(
                "<QDocRoot><authPassed><![CDATA[1]]></authPassed><username><![CDATA[admin]]></username><isAdmin><![CDATA[1]]></isAdmin></QDocRoot>"
            ),
            Some(QtsAuthOutcome::Admin("admin".into()))
        );
        assert_eq!(
            parse_auth_login_xml(
                "<QDocRoot><authPassed>1</authPassed><username>boss</username><isAdmin>1</isAdmin></QDocRoot>"
            ),
            Some(QtsAuthOutcome::Admin("boss".into()))
        );
        assert_eq!(
            parse_auth_login_xml(
                "<QDocRoot><authPassed><![CDATA[1]]></authPassed><username><![CDATA[guest]]></username><isAdmin><![CDATA[0]]></isAdmin></QDocRoot>"
            ),
            Some(QtsAuthOutcome::NotAdmin)
        );
        assert_eq!(
            parse_auth_login_xml("<QDocRoot><authPassed><![CDATA[0]]></authPassed></QDocRoot>"),
            Some(QtsAuthOutcome::Unauthenticated)
        );
        assert_eq!(parse_auth_login_xml("<QDocRoot/>"), None);
    }

    #[test]
    fn rejects_invalid_auth_urls() {
        assert!(QtsAuthChecker::new(vec![]).is_err());
        assert!(QtsAuthChecker::new(vec!["https://127.0.0.1:8443/auth".into()]).is_err());
        assert!(QtsAuthChecker::new(vec!["not a url".into()]).is_err());
        assert!(
            QtsAuthChecker::new(vec!["http://127.0.0.1:58080/cgi-bin/authLogin.cgi".into()])
                .is_ok()
        );
    }

    #[tokio::test]
    async fn verifies_and_caches_sessions_against_mock_qts() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = hits.clone();
        let app = Router::new().route(
            "/cgi-bin/authLogin.cgi",
            get(move |Query(params): Query<HashMap<String, String>>| {
                let hits = hits_clone.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    match params.get("sid").map(String::as_str) {
                        Some("admin-sid") => (
                            StatusCode::OK,
                            "<QDocRoot><authPassed><![CDATA[1]]></authPassed><username><![CDATA[admin]]></username><isAdmin><![CDATA[1]]></isAdmin></QDocRoot>",
                        )
                            .into_response(),
                        Some("guest-sid") => (
                            StatusCode::OK,
                            "<QDocRoot><authPassed><![CDATA[1]]></authPassed><username><![CDATA[guest]]></username><isAdmin><![CDATA[0]]></isAdmin></QDocRoot>",
                        )
                            .into_response(),
                        Some("redirect-sid") => (
                            StatusCode::FOUND,
                            [(header::LOCATION, "http://127.0.0.1:1/never")],
                            "",
                        )
                            .into_response(),
                        _ => (
                            StatusCode::OK,
                            "<QDocRoot><authPassed><![CDATA[0]]></authPassed></QDocRoot>",
                        )
                            .into_response(),
                    }
                }
            }),
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let checker =
            QtsAuthChecker::new(vec![format!("http://{addr}/cgi-bin/authLogin.cgi")]).unwrap();

        let mut admin_headers = HeaderMap::new();
        admin_headers.insert(
            header::COOKIE,
            HeaderValue::from_static("NAS_SID=admin-sid"),
        );
        assert_eq!(
            checker.verify_headers(&admin_headers).await,
            QtsAuthOutcome::Admin("admin".into())
        );
        // Second call hits the 30s session cache.
        assert_eq!(
            checker.verify_headers(&admin_headers).await,
            QtsAuthOutcome::Admin("admin".into())
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let mut guest_headers = HeaderMap::new();
        guest_headers.insert(
            header::COOKIE,
            HeaderValue::from_static("NAS_SID=guest-sid"),
        );
        assert_eq!(
            checker.verify_headers(&guest_headers).await,
            QtsAuthOutcome::NotAdmin
        );

        let mut redirect_headers = HeaderMap::new();
        redirect_headers.insert(
            header::COOKIE,
            HeaderValue::from_static("NAS_SID=redirect-sid"),
        );
        assert_eq!(
            checker.verify_headers(&redirect_headers).await,
            QtsAuthOutcome::Unauthenticated
        );
        // Redirects are treated as transient errors and must not be cached.
        let before = hits.load(Ordering::SeqCst);
        assert_eq!(
            checker.verify_headers(&redirect_headers).await,
            QtsAuthOutcome::Unauthenticated
        );
        assert_eq!(hits.load(Ordering::SeqCst), before + 1);

        let mut bad_headers = HeaderMap::new();
        bad_headers.insert(
            header::COOKIE,
            HeaderValue::from_static("NAS_SID=bad;evil=1"),
        );
        assert_eq!(
            checker.verify_headers(&bad_headers).await,
            QtsAuthOutcome::Unauthenticated
        );

        assert!(
            http_get_ok(
                addr,
                "/cgi-bin/authLogin.cgi?sid=admin-sid",
                Duration::from_secs(2)
            )
            .await
        );
        assert!(!http_get_ok(addr, "/missing", Duration::from_secs(2)).await);

        server.abort();
    }

    #[tokio::test]
    async fn transient_connection_error_is_not_cached() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);

        let checker =
            QtsAuthChecker::new(vec![format!("http://{addr}/cgi-bin/authLogin.cgi")]).unwrap();
        assert_eq!(
            checker.verify_sid("admin-sid").await,
            QtsAuthOutcome::Unauthenticated
        );
        assert!(checker.cache.lock().await.is_empty());
        assert!(!http_get_ok(addr, "/", Duration::from_millis(500)).await);
    }
}
