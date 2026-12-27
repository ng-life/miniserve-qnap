mod qts_auth;

use axum::{
    Json, Router, ServiceExt,
    extract::{Query, Request, State},
    http::{HeaderMap, Method, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post, put},
};
use qts_auth::{DEFAULT_QTS_AUTH_URLS, QtsAuthChecker, QtsAuthOutcome, http_get_ok};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, VecDeque},
    env,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    fs,
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    sync::{Mutex, RwLock},
};
use tower::Layer;

const INDEX_HTML: &str = include_str!("../shared/index.html");
const MANAGER_VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_MINISERVE_VERSION: &str = "0.35.0";
const MAX_LOG_LINES: usize = 100;
const MAX_DIR_ENTRIES: usize = 1000;
const CSRF_HEADER: &str = "x-miniserve-qnap";
const READINESS_TIMEOUT: Duration = Duration::from_secs(5);
const READINESS_INTERVAL: Duration = Duration::from_millis(50);

const VALID_COLOR_SCHEMES: &[&str] = &["squirrel", "archlinux", "ayu-dark", "zenburn", "monokai"];
const VALID_COLOR_SCHEMES_DARK: &[&str] = &[
    "same",
    "squirrel",
    "archlinux",
    "ayu-dark",
    "zenburn",
    "monokai",
];
const VALID_DUPLICATE_MODES: &[&str] = &["error", "rename", "overwrite"];
const VALID_SIZE_DISPLAY_MODES: &[&str] = &["human", "exact"];
const VALID_SORTING_METHODS: &[&str] = &["name", "size", "date"];
const VALID_SORTING_ORDERS: &[&str] = &["asc", "desc"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct Config {
    share_dir: String,
    listen_address: String,
    port: u16,
    title: String,
    route_prefix: String,
    upload: bool,
    mkdir: bool,
    rm_files: bool,
    on_duplicate_files: String,
    pastebin: bool,
    hidden: bool,
    follow_symlinks: bool,
    show_symlink_info: bool,
    username: String,
    password: String,
    color_scheme: String,
    color_scheme_dark: String,
    sorting_method: String,
    sorting_order: String,
    dirs_first: bool,
    directory_size: bool,
    size_display: String,
    index_file: String,
    spa: bool,
    pretty_urls: bool,
    disable_indexing: bool,
    qrcode: bool,
    readme: bool,
    enable_zip: bool,
    enable_tar_gz: bool,
    enable_tar: bool,
    enable_webdav: bool,
    compress_response: bool,
    show_wget_footer: bool,
    hide_version_footer: bool,
    hide_theme_selector: bool,
    workers: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            share_dir: "/share/Public".into(),
            listen_address: "0.0.0.0".into(),
            port: 18080,
            title: "Miniserve 文件共享".into(),
            route_prefix: String::new(),
            upload: false,
            mkdir: false,
            rm_files: false,
            on_duplicate_files: "error".into(),
            pastebin: false,
            hidden: false,
            follow_symlinks: false,
            show_symlink_info: false,
            username: String::new(),
            password: String::new(),
            color_scheme: "squirrel".into(),
            color_scheme_dark: "ayu-dark".into(),
            sorting_method: "name".into(),
            sorting_order: "asc".into(),
            dirs_first: true,
            directory_size: false,
            size_display: "human".into(),
            index_file: String::new(),
            spa: false,
            pretty_urls: false,
            disable_indexing: false,
            qrcode: false,
            readme: false,
            enable_zip: true,
            enable_tar_gz: true,
            enable_tar: false,
            enable_webdav: false,
            compress_response: false,
            show_wget_footer: false,
            hide_version_footer: false,
            hide_theme_selector: false,
            workers: 4,
        }
    }
}

#[derive(Clone)]
struct AppState {
    inner: Arc<Inner>,
}

struct Inner {
    config_path: PathBuf,
    miniserve_path: PathBuf,
    manager_port: u16,
    miniserve_version: String,
    qts_auth: QtsAuthChecker,
    apply_lock: Mutex<()>,
    child: Mutex<Option<Child>>,
    logs: RwLock<VecDeque<String>>,
    last_error: RwLock<Option<String>>,
    started_at: AtomicU64,
}

#[derive(Serialize)]
struct StatusResponse {
    running: bool,
    pid: Option<u32>,
    started_at: u64,
    miniserve_version: String,
    manager_version: &'static str,
    password_set: bool,
    service_url: String,
    last_error: Option<String>,
    network_interfaces: Vec<String>,
    config: Config,
    logs: Vec<String>,
}

#[derive(Serialize)]
struct ApiMessage {
    ok: bool,
    message: String,
}

#[derive(Deserialize)]
struct DirQuery {
    path: Option<String>,
    hidden: Option<bool>,
}

#[derive(Serialize)]
struct DirEntryInfo {
    name: String,
    path: String,
}

#[derive(Serialize)]
struct DirListResponse {
    current_path: String,
    parent_path: Option<String>,
    entries: Vec<DirEntryInfo>,
}

type ApiError = (StatusCode, Json<ApiMessage>);

#[tokio::main]
async fn main() {
    let args: Vec<String> = env::args().collect();
    let config_path = arg_value(&args, "--config").unwrap_or_else(|| "./config.json".into());
    let miniserve_path = arg_value(&args, "--miniserve").unwrap_or_else(|| "./miniserve".into());
    let listen = arg_value(&args, "--listen").unwrap_or_else(|| "127.0.0.1:8090".into());
    let qts_auth_urls: Vec<String> = arg_value(&args, "--qts-auth-url")
        .unwrap_or_else(|| DEFAULT_QTS_AUTH_URLS.into())
        .split(',')
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .collect();

    let address = management_address(&listen).unwrap_or_else(|error| {
        eprintln!("{error}");
        std::process::exit(2);
    });
    let qts_auth = QtsAuthChecker::new(qts_auth_urls).unwrap_or_else(|error| {
        eprintln!("{error}");
        std::process::exit(2);
    });

    // Bind the management socket before initializing config or spawning
    // miniserve so an occupied port fails immediately instead of masking a
    // stale pre-upgrade process behind startup work.
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .unwrap_or_else(|error| {
            eprintln!("cannot bind management server to {address}: {error}");
            std::process::exit(1);
        });

    let miniserve_path = PathBuf::from(miniserve_path);
    let miniserve_version = detect_miniserve_version(&miniserve_path).await;

    let state = AppState {
        inner: Arc::new(Inner {
            config_path: PathBuf::from(config_path),
            miniserve_path,
            manager_port: address.port(),
            miniserve_version,
            qts_auth,
            apply_lock: Mutex::new(()),
            child: Mutex::new(None),
            logs: RwLock::new(VecDeque::new()),
            last_error: RwLock::new(None),
            started_at: AtomicU64::new(0),
        }),
    };

    if let Err(error) = ensure_config(&state).await {
        eprintln!("cannot initialize configuration: {error}");
        std::process::exit(1);
    }

    {
        let _guard = state.inner.apply_lock.lock().await;
        if let Err(error) = restart_miniserve_locked(&state).await {
            set_last_error(&state, Some(error.clone())).await;
            push_log(&state, format!("ERROR miniserve 启动失败：{error}")).await;
        }
    }

    let app = build_router(state.clone());
    let service = middleware::from_fn(normalize_request_path).layer(app);

    println!("Miniserve QNAP manager v{MANAGER_VERSION} listening on http://{address}");

    if let Err(error) = axum::serve(listener, ServiceExt::<Request>::into_make_service(service))
        .with_graceful_shutdown(shutdown_signal(state.clone()))
        .await
    {
        eprintln!("management server error: {error}");
    }
}

fn build_router(state: AppState) -> Router {
    let protected_routes = Router::new()
        .route("/", get(index))
        .route("/favicon.ico", get(favicon))
        .route("/api/status", get(status))
        .route("/api/dirs", get(list_dirs))
        .route("/api/config", put(update_config))
        .route("/api/restart", post(restart))
        .route("/api/start", post(start_service))
        .route("/api/stop", post(stop_service))
        .route("/api/logs/clear", post(clear_logs))
        .fallback(ui_or_not_found)
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_qts_admin,
        ));

    Router::new()
        .route("/healthz", get(health))
        .merge(protected_routes)
        .with_state(state)
}

fn canonicalize_request_path(raw_path: &str) -> String {
    let mut collapsed = String::with_capacity(raw_path.len().max(1));
    let mut prev_slash = false;
    for ch in raw_path.chars() {
        if ch == '/' {
            if !prev_slash {
                collapsed.push('/');
            }
            prev_slash = true;
        } else {
            collapsed.push(ch);
            prev_slash = false;
        }
    }
    if collapsed.is_empty() || !collapsed.starts_with('/') {
        collapsed.insert(0, '/');
    }

    let mut path = collapsed;
    loop {
        if path == "/miniserve"
            || path == "/miniserve/"
            || path == "/miniserve-qnap"
            || path == "/miniserve-qnap/"
        {
            path = "/".to_string();
            break;
        }
        if let Some(rest) = path.strip_prefix("/miniserve/") {
            path = format!("/{rest}");
            continue;
        }
        if let Some(rest) = path.strip_prefix("/miniserve-qnap/") {
            path = format!("/{rest}");
            continue;
        }
        break;
    }

    if matches!(path.as_str(), "/index.html" | "/index.htm" | "/index.cgi") {
        return "/".to_string();
    }
    if path.len() > 1 {
        let trimmed = path.trim_end_matches('/');
        if trimmed.is_empty() {
            return "/".to_string();
        }
        return trimmed.to_string();
    }
    path
}

async fn normalize_request_path(mut request: Request, next: Next) -> Response {
    let raw_path = request.uri().path();
    let normalized_path = canonicalize_request_path(raw_path);
    if normalized_path != raw_path {
        let mut parts = request.uri().clone().into_parts();
        let path_and_query = match request.uri().query() {
            Some(query) => format!("{normalized_path}?{query}"),
            None => normalized_path,
        };
        if let Ok(pq) = path_and_query.parse() {
            parts.path_and_query = Some(pq);
            if let Ok(uri) = Uri::from_parts(parts) {
                *request.uri_mut() = uri;
            }
        }
    }
    next.run(request).await
}

fn wants_html(request: &Request) -> bool {
    if request.uri().path().contains("/api/") {
        return false;
    }
    request
        .headers()
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|accept| accept.contains("text/html"))
}

fn qts_auth_rejected_response(status: StatusCode, as_html: bool) -> Response {
    let (title, detail) = if status == StatusCode::FORBIDDEN {
        (
            "需要 QTS 管理员权限",
            "当前登录的 QNAP QTS 账号不是管理员，无法访问 Miniserve 控制台。请切换至管理员账号后重试。",
        )
    } else {
        (
            "请先登录 QNAP QTS 管理员后台",
            "未检测到有效的 QTS 会话 Cookie（NAS_SID）。请先使用管理员账号登录同一域名/端口的 QTS 后台，然后从 App Center 或桌面图标重新打开本控制台。",
        )
    };
    if as_html {
        let (badge_bg, badge_fg, icon_path) = if status == StatusCode::FORBIDDEN {
            (
                "var(--amber-bg)",
                "var(--amber)",
                "<path d=\"M12 3 4 6.5v5.5c0 4.9 3.4 8.3 8 9 4.6-.7 8-4.1 8-9V6.5L12 3Z\"/><path d=\"M12 8.5v4.5M12 16h.01\"/>",
            )
        } else {
            (
                "var(--accent-bg)",
                "var(--accent)",
                "<rect x=\"5\" y=\"11\" width=\"14\" height=\"10\" rx=\"2.5\"/><path d=\"M8 11V8a4 4 0 0 1 8 0v3\"/>",
            )
        };
        let html = format!(
            "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta name=\"color-scheme\" content=\"light dark\"><title>{title}</title><style>:root{{color-scheme:light dark;--bg:#dcebf9;--orb1:rgba(36,138,255,.48);--orb2:rgba(8,196,218,.44);--orb3:rgba(42,210,166,.38);--orb4:rgba(24,184,232,.36);--card:rgba(255,255,255,.30);--sheen:rgba(255,255,255,.44);--glow:rgba(255,255,255,.26);--border:rgba(255,255,255,.74);--rim:rgba(255,255,255,.96);--ink:#07192d;--muted:#2e4863;--accent:#0f5bd4;--accent-bg:rgba(15,91,212,.14);--amber:#8f4108;--amber-bg:rgba(217,119,6,.16);--shadow:0 24px 60px -18px rgba(10,44,82,.24);}}@media(prefers-color-scheme:dark){{:root{{--bg:#04101f;--orb1:rgba(20,130,246,.48);--orb2:rgba(8,186,210,.40);--orb3:rgba(18,176,140,.34);--orb4:rgba(20,152,224,.34);--card:rgba(10,28,50,.32);--sheen:rgba(210,238,255,.18);--glow:rgba(150,216,255,.08);--border:rgba(196,230,255,.28);--rim:rgba(232,246,255,.40);--ink:#f2f8ff;--muted:#b4cde6;--accent:#7ec2ff;--accent-bg:rgba(58,154,255,.18);--amber:#fbbf24;--amber-bg:rgba(251,191,36,.16);--shadow:0 28px 64px -18px rgba(0,6,14,.66);}}}}*{{box-sizing:border-box;}}body{{margin:0;min-height:100dvh;display:grid;place-items:center;padding:24px;font-family:-apple-system,BlinkMacSystemFont,\"SF Pro Text\",\"PingFang SC\",\"Segoe UI\",\"Noto Sans SC\",sans-serif;color:var(--ink);background-color:var(--bg);background-image:radial-gradient(ellipse 65% 58% at 15% 15%,var(--orb1),transparent 65%),radial-gradient(ellipse 55% 52% at 86% 20%,var(--orb2),transparent 62%),radial-gradient(ellipse 60% 56% at 62% 88%,var(--orb3),transparent 65%),radial-gradient(ellipse 50% 46% at 50% 48%,var(--orb4),transparent 65%);}}.card{{max-width:460px;width:100%;background-color:var(--card);background-image:linear-gradient(135deg,var(--sheen) 0%,transparent 55%);backdrop-filter:blur(20px) saturate(200%);-webkit-backdrop-filter:blur(20px) saturate(200%);border:1px solid var(--border);border-radius:24px;padding:30px 32px;box-shadow:inset 0 1px 0 var(--rim),inset 0 0 22px var(--glow),var(--shadow);}}.badge{{width:48px;height:48px;border-radius:14px;display:grid;place-items:center;margin-bottom:18px;background:{badge_bg};color:{badge_fg};border:1px solid var(--border);}}.badge svg{{width:24px;height:24px;fill:none;stroke:currentColor;stroke-width:1.9;stroke-linecap:round;stroke-linejoin:round;}}h1{{margin:0 0 10px;font-size:20px;font-weight:700;letter-spacing:-.02em;}}p{{margin:0;font-size:14px;line-height:1.65;color:var(--muted);}}@supports not ((backdrop-filter:blur(1px)) or (-webkit-backdrop-filter:blur(1px))){{.card{{background-color:var(--bg);background-image:none;}}}}@media(prefers-reduced-transparency:reduce){{.card{{background-color:var(--bg);background-image:none;backdrop-filter:none;-webkit-backdrop-filter:none;}}}}</style></head><body><main class=\"card\"><div class=\"badge\" aria-hidden=\"true\"><svg viewBox=\"0 0 24 24\">{icon_path}</svg></div><h1>{title}</h1><p>{detail}</p></main></body></html>"
        );
        return (
            status,
            [
                (header::CACHE_CONTROL, "no-store"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::CONTENT_SECURITY_POLICY, "frame-ancestors 'self'"),
            ],
            Html(html),
        )
            .into_response();
    }
    (
        status,
        Json(ApiMessage {
            ok: false,
            message: title.into(),
        }),
    )
        .into_response()
}

fn has_csrf_header(headers: &HeaderMap) -> bool {
    headers
        .get(CSRF_HEADER)
        .and_then(|value| value.to_str().ok())
        == Some("1")
}

async fn require_qts_admin(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    match state.inner.qts_auth.verify_headers(request.headers()).await {
        QtsAuthOutcome::Admin(_) => {}
        QtsAuthOutcome::NotAdmin => {
            return qts_auth_rejected_response(StatusCode::FORBIDDEN, wants_html(&request));
        }
        QtsAuthOutcome::Unauthenticated => {
            return qts_auth_rejected_response(StatusCode::UNAUTHORIZED, wants_html(&request));
        }
    }

    let is_mutation = !matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
    if is_mutation && !has_csrf_header(request.headers()) {
        return (
            StatusCode::FORBIDDEN,
            Json(ApiMessage {
                ok: false,
                message: "缺少管理请求标记（X-Miniserve-QNAP）".into(),
            }),
        )
            .into_response();
    }

    next.run(request).await
}

fn management_address(listen: &str) -> Result<SocketAddr, String> {
    let address: SocketAddr = listen
        .parse()
        .map_err(|error| format!("invalid --listen address {listen}: {error}"))?;
    if address.ip() != IpAddr::V4(Ipv4Addr::LOCALHOST) {
        return Err(
            "management server must listen on 127.0.0.1; use the QTS /miniserve/ proxy for external access"
                .into(),
        );
    }
    Ok(address)
}

#[derive(Deserialize, Default)]
struct HealthQuery {
    echo_pid: Option<String>,
}

async fn health(Query(query): Query<HealthQuery>) -> impl IntoResponse {
    let body = if query.echo_pid.as_deref() == Some("1") {
        format!("ok:{}", std::process::id())
    } else {
        "ok".to_string()
    };
    (StatusCode::OK, [(header::CACHE_CONTROL, "no-store")], body)
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|item| item == name)
        .and_then(|position| args.get(position + 1))
        .cloned()
}

async fn index() -> impl IntoResponse {
    (
        [
            (
                header::CACHE_CONTROL,
                "no-store, no-cache, must-revalidate, max-age=0",
            ),
            (header::PRAGMA, "no-cache"),
            (header::EXPIRES, "0"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CONTENT_SECURITY_POLICY, "frame-ancestors 'self'"),
        ],
        Html(INDEX_HTML),
    )
}

fn has_asset_extension(path: &str) -> bool {
    let last_segment = path.rsplit('/').next().unwrap_or(path);
    let Some((_, ext)) = last_segment.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "js" | "mjs"
            | "css"
            | "json"
            | "map"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "svg"
            | "ico"
            | "webp"
            | "woff"
            | "woff2"
            | "ttf"
    )
}

async fn ui_or_not_found(request: Request) -> Response {
    let path = request.uri().path();
    let is_safe = matches!(*request.method(), Method::GET | Method::HEAD);
    if is_safe && path != "/api" && !path.starts_with("/api/") && !has_asset_extension(path) {
        return index().await.into_response();
    }
    eprintln!("404 {} {}", request.method(), request.uri());
    (StatusCode::NOT_FOUND, "Not found").into_response()
}

async fn favicon() -> impl IntoResponse {
    StatusCode::NO_CONTENT
}

async fn status(
    State(state): State<AppState>,
) -> Result<
    (
        [(header::HeaderName, &'static str); 1],
        Json<StatusResponse>,
    ),
    ApiError,
> {
    status_payload(&state)
        .await
        .map(|payload| ([(header::CACHE_CONTROL, "no-store")], Json(payload)))
        .map_err(internal_error)
}

async fn list_dirs(Query(query): Query<DirQuery>) -> Result<Json<DirListResponse>, ApiError> {
    let show_hidden = query.hidden.unwrap_or(false);
    let requested = query.path.unwrap_or_default().trim().to_string();
    let initial = if !requested.is_empty() {
        requested
    } else if Path::new("/share").is_dir() {
        "/share".into()
    } else {
        "/".into()
    };

    let current_path = normalize_logical_path(&initial)
        .ok_or_else(|| bad_request("目录路径必须是绝对路径".into()))?;
    let meta = fs::metadata(&current_path)
        .await
        .map_err(|_| bad_request(format!("目录不存在或无法访问：{}", current_path.display())))?;
    if !meta.is_dir() {
        return Err(bad_request(format!(
            "路径不是目录：{}",
            current_path.display()
        )));
    }

    let mut read_dir = fs::read_dir(&current_path).await.map_err(|error| {
        bad_request(format!("无法读取目录 {}: {error}", current_path.display()))
    })?;
    let mut entries = Vec::new();
    while let Some(entry) = read_dir
        .next_entry()
        .await
        .map_err(|error| internal_error(format!("读取目录项失败：{error}")))?
    {
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy().to_string();
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        let full_path = entry.path();
        // Use fs::metadata so QTS /share/* symlinks to CACHEDEV*_DATA appear as directories.
        let is_dir = fs::metadata(&full_path)
            .await
            .is_ok_and(|metadata| metadata.is_dir());
        if !is_dir {
            continue;
        }
        entries.push(DirEntryInfo {
            name,
            path: full_path.to_string_lossy().to_string(),
        });
    }
    entries.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    entries.truncate(MAX_DIR_ENTRIES);

    let parent_path = current_path
        .parent()
        .map(|parent| parent.to_string_lossy().to_string());

    Ok(Json(DirListResponse {
        current_path: current_path.to_string_lossy().to_string(),
        parent_path,
        entries,
    }))
}

fn normalize_logical_path(raw: &str) -> Option<PathBuf> {
    let path = Path::new(raw);
    if !path.is_absolute() {
        return None;
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::RootDir => normalized.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(segment) => normalized.push(segment),
            Component::Prefix(_) => return None,
        }
    }
    if normalized.as_os_str().is_empty() {
        normalized.push("/");
    }
    Some(normalized)
}

async fn update_config(
    State(state): State<AppState>,
    Json(mut new_config): Json<Config>,
) -> Result<Json<StatusResponse>, ApiError> {
    let _guard = state.inner.apply_lock.lock().await;
    let old_config = load_config(&state.inner.config_path)
        .await
        .map_err(internal_error)?;
    let was_running = is_child_running(&state).await;

    normalize_config(&mut new_config);
    if new_config.username.is_empty() {
        new_config.password.clear();
    } else if new_config.password.is_empty() {
        new_config.password = old_config.password.clone();
    }
    validate_config_with_port(&new_config, state.inner.manager_port).map_err(bad_request)?;

    save_config(&state.inner.config_path, &new_config)
        .await
        .map_err(internal_error)?;

    if let Err(error) = restart_miniserve_locked(&state).await {
        let _ = save_config(&state.inner.config_path, &old_config).await;
        if was_running && let Err(rollback_err) = restart_miniserve_locked(&state).await {
            push_log(&state, format!("ERROR 回滚恢复原服务失败：{rollback_err}")).await;
        }
        let message = if was_running {
            format!("新配置启动失败，已回滚到上一版本：{error}")
        } else {
            format!("新配置启动失败，已恢复上一版本配置：{error}")
        };
        set_last_error(&state, Some(message.clone())).await;
        push_log(&state, format!("ERROR {message}")).await;
        return Err(bad_request(message));
    }

    set_last_error(&state, None).await;
    push_log(&state, "INFO 配置已保存，服务已重启".into()).await;
    status_payload(&state)
        .await
        .map(Json)
        .map_err(internal_error)
}

async fn restart(State(state): State<AppState>) -> Result<Json<StatusResponse>, ApiError> {
    let _guard = state.inner.apply_lock.lock().await;
    if let Err(error) = restart_miniserve_locked(&state).await {
        set_last_error(&state, Some(error.clone())).await;
        push_log(&state, format!("ERROR 重启服务失败：{error}")).await;
        return Err(bad_request(error));
    }
    set_last_error(&state, None).await;
    status_payload(&state)
        .await
        .map(Json)
        .map_err(internal_error)
}

async fn start_service(State(state): State<AppState>) -> Result<Json<StatusResponse>, ApiError> {
    let _guard = state.inner.apply_lock.lock().await;
    if !is_child_running(&state).await {
        if let Err(error) = restart_miniserve_locked(&state).await {
            set_last_error(&state, Some(error.clone())).await;
            push_log(&state, format!("ERROR 启动服务失败：{error}")).await;
            return Err(bad_request(error));
        }
        set_last_error(&state, None).await;
    }
    status_payload(&state)
        .await
        .map(Json)
        .map_err(internal_error)
}

async fn stop_service(State(state): State<AppState>) -> Result<Json<StatusResponse>, ApiError> {
    let _guard = state.inner.apply_lock.lock().await;
    let was_running = stop_child_locked(&state).await;
    if was_running {
        push_log(&state, "INFO miniserve 服务已手动停止".into()).await;
    }
    status_payload(&state)
        .await
        .map(Json)
        .map_err(internal_error)
}

async fn clear_logs(State(state): State<AppState>) -> Result<Json<ApiMessage>, ApiError> {
    state.inner.logs.write().await.clear();
    Ok(Json(ApiMessage {
        ok: true,
        message: "日志已清空".into(),
    }))
}

async fn is_child_running(state: &AppState) -> bool {
    let mut child_guard = state.inner.child.lock().await;
    if let Some(child) = child_guard.as_mut() {
        matches!(child.try_wait(), Ok(None))
    } else {
        false
    }
}

async fn status_payload(state: &AppState) -> Result<StatusResponse, String> {
    let mut config = load_config(&state.inner.config_path).await?;
    normalize_config(&mut config);
    let (running, pid) = {
        let mut child_guard = state.inner.child.lock().await;
        if let Some(child) = child_guard.as_mut() {
            match child.try_wait() {
                Ok(None) => (true, child.id()),
                Ok(Some(exit)) => {
                    let message = format!("miniserve 已退出：{exit}");
                    push_log(state, format!("ERROR {message}")).await;
                    set_last_error(state, Some(message)).await;
                    state.inner.started_at.store(0, Ordering::Relaxed);
                    *child_guard = None;
                    (false, None)
                }
                Err(error) => return Err(format!("cannot inspect miniserve process: {error}")),
            }
        } else {
            (false, None)
        }
    };
    let password_set = !config.password.is_empty();
    let mut public_config = config.clone();
    public_config.password.clear();
    let service_url = format_service_url(&config);
    let logs = state.inner.logs.read().await.iter().cloned().collect();
    let last_error = state.inner.last_error.read().await.clone();
    Ok(StatusResponse {
        running,
        pid,
        started_at: state.inner.started_at.load(Ordering::Relaxed),
        miniserve_version: state.inner.miniserve_version.clone(),
        manager_version: MANAGER_VERSION,
        password_set,
        service_url,
        last_error,
        network_interfaces: detect_network_interfaces(),
        config: public_config,
        logs,
    })
}

fn format_service_url(config: &Config) -> String {
    let host = display_host(&config.listen_address);
    format!("http://{host}:{}{}", config.port, config.route_prefix)
}

fn display_host(interface: &str) -> String {
    match interface {
        "0.0.0.0" => "NAS-IP".into(),
        "::" => "[NAS-IP]".into(),
        other => match other.parse::<IpAddr>() {
            Ok(IpAddr::V6(v6)) => format!("[{v6}]"),
            _ => other.to_string(),
        },
    }
}

fn probe_addr(config: &Config) -> Option<SocketAddr> {
    let ip: IpAddr = match config.listen_address.parse::<IpAddr>().ok()? {
        IpAddr::V4(v4) if v4.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(v6) if v6.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        other => other,
    };
    Some(SocketAddr::new(ip, config.port))
}

async fn ensure_config(state: &AppState) -> Result<(), String> {
    let legacy_admin_auth = state.inner.config_path.with_file_name("admin-auth.txt");
    if legacy_admin_auth.exists() {
        let _ = fs::remove_file(&legacy_admin_auth).await;
    }
    if state.inner.config_path.exists() {
        // Verify JSON is readable, but do not exit if share_dir is temporarily absent.
        let _ = load_config(&state.inner.config_path).await?;
        return Ok(());
    }
    if let Some(parent) = state.inner.config_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .await
            .map_err(|error| format!("cannot create configuration directory: {error}"))?;
    }
    save_config(&state.inner.config_path, &Config::default()).await
}

async fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, bytes)
        .await
        .map_err(|error| format!("cannot write {}: {error}", temporary.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o600))
            .await
            .map_err(|error| format!("cannot protect {}: {error}", temporary.display()))?;
    }
    fs::rename(&temporary, path)
        .await
        .map_err(|error| format!("cannot replace {}: {error}", path.display()))
}

async fn load_config(path: &Path) -> Result<Config, String> {
    let bytes = fs::read(path)
        .await
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    serde_json::from_slice(&bytes)
        .map_err(|error| format!("cannot parse {}: {error}", path.display()))
}

async fn save_config(path: &Path, config: &Config) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(config)
        .map_err(|error| format!("cannot serialize configuration: {error}"))?;
    write_private(path, &bytes).await
}

fn normalize_config(config: &mut Config) {
    config.share_dir = config.share_dir.trim().to_string();
    config.listen_address = config.listen_address.trim().to_string();
    config.title = config.title.trim().to_string();
    config.route_prefix = config.route_prefix.trim().to_string();
    if config.route_prefix == "/" {
        config.route_prefix.clear();
    } else if config.route_prefix.starts_with('/') && !config.route_prefix.starts_with("//") {
        config.route_prefix = config.route_prefix.trim_end_matches('/').to_string();
    }
    config.username = config.username.trim().to_string();
    config.index_file = config.index_file.trim().to_string();
    config.color_scheme = config.color_scheme.trim().to_string();
    config.color_scheme_dark = config.color_scheme_dark.trim().to_string();
    config.on_duplicate_files = config.on_duplicate_files.trim().to_string();
    config.size_display = config.size_display.trim().to_string();
    config.sorting_method = config.sorting_method.trim().to_string();
    config.sorting_order = config.sorting_order.trim().to_string();
}

#[cfg(test)]
fn validate_config(config: &Config) -> Result<(), String> {
    validate_config_with_port(config, 8090)
}

fn validate_config_with_port(config: &Config, manager_port: u16) -> Result<(), String> {
    let path = Path::new(&config.share_dir);
    if !path.is_absolute() {
        return Err("共享目录必须是绝对路径".into());
    }
    if !path.is_dir() {
        return Err(format!("共享目录不存在或不是目录：{}", config.share_dir));
    }
    config
        .listen_address
        .parse::<IpAddr>()
        .map_err(|_| "监听地址必须是有效的 IPv4 或 IPv6 地址".to_string())?;
    if config.port == 0 || config.port == 8090 || config.port == manager_port {
        return Err(format!(
            "服务端口必须在 1-65535 之间，且不能使用管理端口（8090 / {manager_port}）"
        ));
    }
    if !config.route_prefix.is_empty()
        && (!config.route_prefix.starts_with('/')
            || config.route_prefix.starts_with("//")
            || config
                .route_prefix
                .chars()
                .any(|ch| ch.is_whitespace() || ch == '?' || ch == '#' || ch.is_control()))
    {
        return Err("路由前缀必须为空，或是以单个 / 开头且不含空格、?、# 的路径".into());
    }
    if config.mkdir && !config.upload {
        return Err("允许创建目录时必须同时允许上传".into());
    }
    if config.pastebin && !config.upload {
        return Err("启用文本快贴时必须同时允许上传".into());
    }
    if config.spa && config.index_file.is_empty() {
        return Err("启用单页应用（SPA）模式时必须填写索引文件".into());
    }
    if config.username.is_empty() != config.password.is_empty() {
        return Err("用户名和密码必须同时填写，或同时留空".into());
    }
    if config.username.contains([':', '\n', '\r']) || config.password.contains(['\n', '\r']) {
        return Err("用户名或密码包含不支持的字符".into());
    }
    if config.password.len() > 255 {
        return Err("密码长度不能超过 255 个字节".into());
    }
    if !VALID_COLOR_SCHEMES.contains(&config.color_scheme.as_str()) {
        return Err("未知的浅色主题风格".into());
    }
    if !VALID_COLOR_SCHEMES_DARK.contains(&config.color_scheme_dark.as_str()) {
        return Err("未知的深色主题风格".into());
    }
    if !VALID_DUPLICATE_MODES.contains(&config.on_duplicate_files.as_str()) {
        return Err("未知的重名文件处理策略".into());
    }
    if !VALID_SIZE_DISPLAY_MODES.contains(&config.size_display.as_str()) {
        return Err("未知的文件大小显示方式".into());
    }
    if !VALID_SORTING_METHODS.contains(&config.sorting_method.as_str()) {
        return Err("未知的排序字段".into());
    }
    if !VALID_SORTING_ORDERS.contains(&config.sorting_order.as_str()) {
        return Err("未知的排序方向".into());
    }
    if config.index_file.contains(['/', '\\', '\n', '\r']) {
        return Err("索引文件只能填写文件名，不能包含目录".into());
    }
    if !(1..=32).contains(&config.workers) {
        return Err("工作线程数必须在 1-32 之间".into());
    }
    Ok(())
}

async fn prepare_upload_temp_dir(config_path: &Path) -> Result<PathBuf, String> {
    let dir = config_path.with_file_name("upload-tmp");
    fs::create_dir_all(&dir)
        .await
        .map_err(|error| format!("cannot create upload temp directory: {error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
            .await
            .map_err(|error| format!("cannot protect upload temp directory: {error}"))?;
    }
    if let Ok(mut entries) = fs::read_dir(&dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            if path.is_dir() {
                let _ = fs::remove_dir_all(&path).await;
            } else {
                let _ = fs::remove_file(&path).await;
            }
        }
    }
    Ok(dir)
}

async fn stop_child_locked(state: &AppState) -> bool {
    let mut child_guard = state.inner.child.lock().await;
    let Some(mut child) = child_guard.take() else {
        state.inner.started_at.store(0, Ordering::Relaxed);
        return false;
    };
    #[cfg(unix)]
    if let Some(pid) = child.id()
        && pid <= i32::MAX as u32
    {
        unsafe {
            libc::kill(pid as i32, libc::SIGTERM);
        }
    }
    if tokio::time::timeout(Duration::from_secs(3), child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    state.inner.started_at.store(0, Ordering::Relaxed);
    true
}

async fn restart_miniserve_locked(state: &AppState) -> Result<(), String> {
    let mut config = load_config(&state.inner.config_path).await?;
    normalize_config(&mut config);
    validate_config_with_port(&config, state.inner.manager_port)?;

    stop_child_locked(state).await;

    let auth_file = state.inner.config_path.with_file_name("auth.txt");
    if config.username.is_empty() {
        let _ = fs::remove_file(&auth_file).await;
    } else {
        write_private(
            &auth_file,
            format!("{}:{}\n", config.username, config.password).as_bytes(),
        )
        .await
        .map_err(|error| format!("cannot write authentication file: {error}"))?;
    }

    let upload_tmp_dir = if config.upload {
        Some(prepare_upload_temp_dir(&state.inner.config_path).await?)
    } else {
        None
    };

    let effective_dark_theme = if config.color_scheme_dark == "same" {
        &config.color_scheme
    } else {
        &config.color_scheme_dark
    };

    let mut command = Command::new(&state.inner.miniserve_path);
    command.kill_on_drop(true);
    #[cfg(target_os = "linux")]
    unsafe {
        command.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    command
        .arg("--verbose")
        .arg("--log-color")
        .arg("never")
        .arg("--interfaces")
        .arg(&config.listen_address)
        .arg("--port")
        .arg(config.port.to_string())
        .arg("--workers")
        .arg(config.workers.to_string())
        .arg("--title")
        .arg(&config.title)
        .arg("--color-scheme")
        .arg(&config.color_scheme)
        .arg("--color-scheme-dark")
        .arg(effective_dark_theme)
        .arg("--default-sorting-method")
        .arg(&config.sorting_method)
        .arg("--default-sorting-order")
        .arg(&config.sorting_order)
        .arg("--on-duplicate-files")
        .arg(&config.on_duplicate_files)
        .arg("--size-display")
        .arg(&config.size_display)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    if !config.route_prefix.is_empty() {
        command.arg("--route-prefix").arg(&config.route_prefix);
    }
    if config.upload {
        command.arg("--upload-files");
        if let Some(dir) = &upload_tmp_dir {
            command.arg("--temp-directory").arg(dir);
        }
    }
    if config.mkdir {
        command.arg("--mkdir");
    }
    if config.rm_files {
        command.arg("--rm-files");
    }
    if config.pastebin {
        command.arg("--pastebin");
    }
    if config.hidden {
        command.arg("--hidden");
    }
    if config.follow_symlinks {
        if config.show_symlink_info {
            command.arg("--show-symlink-info");
        }
    } else {
        command.arg("--no-symlinks");
    }
    if !config.username.is_empty() {
        command.arg("--auth-file").arg(&auth_file);
    }
    if !config.index_file.is_empty() {
        command.arg("--index").arg(&config.index_file);
    }
    if config.spa {
        command.arg("--spa");
    }
    if config.pretty_urls {
        command.arg("--pretty-urls");
    }
    if config.disable_indexing {
        command.arg("--disable-indexing");
    }
    if config.dirs_first {
        command.arg("--dirs-first");
    }
    if config.directory_size {
        command.arg("--directory-size");
    }
    if config.qrcode {
        command.arg("--qrcode");
    }
    if config.readme {
        command.arg("--readme");
    }
    if config.enable_zip {
        command.arg("--enable-zip");
    }
    if config.enable_tar_gz {
        command.arg("--enable-tar-gz");
    }
    if config.enable_tar {
        command.arg("--enable-tar");
    }
    if config.enable_webdav {
        command.arg("--enable-webdav");
    }
    if config.compress_response {
        command.arg("--compress-response");
    }
    if config.show_wget_footer {
        command.arg("--show-wget-footer");
    }
    if config.hide_version_footer {
        command.arg("--hide-version-footer");
    }
    if config.hide_theme_selector {
        command.arg("--hide-theme-selector");
    }
    command.arg("--").arg(&config.share_dir);

    let mut child = command.spawn().map_err(|error| {
        format!(
            "cannot start {}: {error}",
            state.inner.miniserve_path.display()
        )
    })?;
    let pid = child.id().unwrap_or_default();
    if let Some(stdout) = child.stdout.take() {
        collect_output(state.clone(), stdout, "INFO");
    }
    if let Some(stderr) = child.stderr.take() {
        collect_output(state.clone(), stderr, "LOG");
    }
    {
        let mut child_guard = state.inner.child.lock().await;
        *child_guard = Some(child);
    }

    let health_path = format!("{}/__miniserve_internal/healthcheck", config.route_prefix);
    let target_addr = probe_addr(&config);
    let deadline = tokio::time::Instant::now() + READINESS_TIMEOUT;
    let mut ready = false;
    loop {
        {
            let mut child_guard = state.inner.child.lock().await;
            if let Some(child) = child_guard.as_mut() {
                match child.try_wait() {
                    Ok(None) => {}
                    Ok(Some(exit)) => {
                        *child_guard = None;
                        return Err(format!("miniserve 启动时退出：{exit}"));
                    }
                    Err(error) => return Err(format!("无法检测 miniserve 状态：{error}")),
                }
            } else {
                return Err("miniserve 进程在启动过程中意外消失".into());
            }
        }

        if let Some(addr) = target_addr
            && http_get_ok(addr, &health_path, Duration::from_millis(250)).await
        {
            ready = true;
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(READINESS_INTERVAL).await;
    }

    if !ready {
        stop_child_locked(state).await;
        return Err("miniserve 就绪检测超时，请检查端口占用与运行日志".into());
    }

    state.inner.started_at.store(now(), Ordering::Relaxed);
    push_log(
        state,
        format!(
            "INFO miniserve {} 已启动，PID {pid}，监听 {}:{}，共享 {}",
            state.inner.miniserve_version, config.listen_address, config.port, config.share_dir
        ),
    )
    .await;
    Ok(())
}

async fn detect_miniserve_version(miniserve_path: &Path) -> String {
    let Ok(output) = Command::new(miniserve_path).arg("--version").output().await else {
        return DEFAULT_MINISERVE_VERSION.into();
    };
    if !output.status.success() {
        return DEFAULT_MINISERVE_VERSION.into();
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .split_whitespace()
        .nth(1)
        .or_else(|| stdout.lines().next().map(str::trim))
        .filter(|value| !value.is_empty())
        .unwrap_or(DEFAULT_MINISERVE_VERSION)
        .to_string()
}

#[cfg(unix)]
fn detect_network_interfaces() -> Vec<String> {
    let mut v4_addrs = BTreeSet::new();
    let mut v6_addrs = BTreeSet::new();
    let mut ifaddrs: *mut libc::ifaddrs = std::ptr::null_mut();
    unsafe {
        if libc::getifaddrs(&mut ifaddrs) != 0 || ifaddrs.is_null() {
            return Vec::new();
        }
        let mut cursor = ifaddrs;
        while !cursor.is_null() {
            let entry = &*cursor;
            let is_loopback = (entry.ifa_flags as libc::c_int & libc::IFF_LOOPBACK) != 0;
            if !is_loopback && !entry.ifa_addr.is_null() {
                match (*entry.ifa_addr).sa_family as libc::c_int {
                    libc::AF_INET => {
                        let sin = &*(entry.ifa_addr as *const libc::sockaddr_in);
                        let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                        if !ip.is_loopback() && !ip.is_unspecified() {
                            v4_addrs.insert(ip.to_string());
                        }
                    }
                    libc::AF_INET6 => {
                        let sin6 = &*(entry.ifa_addr as *const libc::sockaddr_in6);
                        let ip = Ipv6Addr::from(sin6.sin6_addr.s6_addr);
                        if !ip.is_loopback() && !ip.is_unspecified() && !ip.is_unicast_link_local()
                        {
                            v6_addrs.insert(ip.to_string());
                        }
                    }
                    _ => {}
                }
            }
            cursor = entry.ifa_next;
        }
        libc::freeifaddrs(ifaddrs);
    }
    let mut result: Vec<String> = v4_addrs.into_iter().collect();
    result.extend(v6_addrs);
    result
}

#[cfg(not(unix))]
fn detect_network_interfaces() -> Vec<String> {
    Vec::new()
}

fn collect_output<R>(state: AppState, stream: R, level: &'static str)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut lines = BufReader::new(stream).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            push_log(&state, format!("{level} {line}")).await;
        }
    });
}

async fn set_last_error(state: &AppState, error: Option<String>) {
    *state.inner.last_error.write().await = error;
}

async fn push_log(state: &AppState, line: String) {
    let mut logs = state.inner.logs.write().await;
    logs.push_front(format!("{} {line}", now()));
    logs.truncate(MAX_LOG_LINES);
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

async fn shutdown_signal(state: AppState) {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = terminate.recv() => {},
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
    stop_child_locked(&state).await;
}

fn bad_request(message: String) -> ApiError {
    (
        StatusCode::BAD_REQUEST,
        Json(ApiMessage { ok: false, message }),
    )
}

fn internal_error(message: String) -> ApiError {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(ApiMessage { ok: false, message }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use tower::ServiceExt as TowerServiceExt;

    #[test]
    fn default_configuration_is_safe() {
        let config = Config {
            share_dir: env::temp_dir().display().to_string(),
            ..Config::default()
        };
        assert!(validate_config(&config).is_ok());
        assert!(!config.upload);
        assert!(!config.follow_symlinks);
        assert!(!config.rm_files);
        assert!(!config.pastebin);
        assert!(!config.enable_webdav);
        assert_eq!(config.color_scheme_dark, "ayu-dark");
        assert_eq!(config.workers, 4);
    }

    #[test]
    fn legacy_v108_config_deserializes_with_safe_defaults() {
        let legacy = r#"{
            "share_dir": "/share/Public",
            "listen_address": "0.0.0.0",
            "port": 18080,
            "title": "Legacy",
            "route_prefix": "/files",
            "upload": true,
            "mkdir": false,
            "hidden": true,
            "follow_symlinks": false,
            "username": "",
            "password": "",
            "color_scheme": "squirrel",
            "sorting_method": "date",
            "sorting_order": "desc",
            "index_file": "",
            "pretty_urls": false
        }"#;
        let config: Config = serde_json::from_str(legacy).unwrap();
        assert_eq!(config.title, "Legacy");
        assert_eq!(config.route_prefix, "/files");
        assert!(config.upload);
        assert!(config.hidden);
        assert_eq!(config.color_scheme_dark, "ayu-dark");
        assert_eq!(config.on_duplicate_files, "error");
        assert!(config.dirs_first);
        assert!(config.enable_zip);
        assert!(config.enable_tar_gz);
        assert!(!config.enable_tar);
        assert_eq!(config.size_display, "human");
        assert_eq!(config.workers, 4);
    }

    #[test]
    fn mkdir_and_pastebin_require_upload() {
        let config = Config {
            share_dir: env::temp_dir().display().to_string(),
            mkdir: true,
            ..Config::default()
        };
        assert_eq!(
            validate_config(&config).unwrap_err(),
            "允许创建目录时必须同时允许上传"
        );

        let pastebin_config = Config {
            share_dir: env::temp_dir().display().to_string(),
            pastebin: true,
            ..Config::default()
        };
        assert_eq!(
            validate_config(&pastebin_config).unwrap_err(),
            "启用文本快贴时必须同时允许上传"
        );
    }

    #[test]
    fn spa_requires_index_file_and_validates_new_fields() {
        let base = Config {
            share_dir: env::temp_dir().display().to_string(),
            ..Config::default()
        };
        let mut spa_cfg = base.clone();
        spa_cfg.spa = true;
        assert!(validate_config(&spa_cfg).unwrap_err().contains("索引文件"));

        spa_cfg.index_file = "index.html".into();
        assert!(validate_config(&spa_cfg).is_ok());

        let mut bad_workers = base.clone();
        bad_workers.workers = 0;
        assert!(validate_config(&bad_workers).is_err());
        bad_workers.workers = 33;
        assert!(validate_config(&bad_workers).is_err());

        let mut bad_dark = base.clone();
        bad_dark.color_scheme_dark = "invalid".into();
        assert!(validate_config(&bad_dark).is_err());

        let mut same_dark = base.clone();
        same_dark.color_scheme_dark = "same".into();
        assert!(validate_config(&same_dark).is_ok());

        let mut long_pw = base;
        long_pw.username = "u".into();
        long_pw.password = "x".repeat(256);
        assert!(validate_config(&long_pw).unwrap_err().contains("255"));
    }

    #[test]
    fn route_prefix_normalization_and_validation() {
        let mut root_prefix = Config {
            share_dir: env::temp_dir().display().to_string(),
            route_prefix: " / ".into(),
            ..Config::default()
        };
        normalize_config(&mut root_prefix);
        assert_eq!(root_prefix.route_prefix, "");
        assert!(validate_config(&root_prefix).is_ok());

        let mut trailing_slash = Config {
            share_dir: env::temp_dir().display().to_string(),
            route_prefix: "/files/".into(),
            ..Config::default()
        };
        normalize_config(&mut trailing_slash);
        assert_eq!(trailing_slash.route_prefix, "/files");
        assert!(validate_config(&trailing_slash).is_ok());

        for bad in ["//files", "/files?x=1", "/files#top", "/a b", "files"] {
            let mut cfg = Config {
                share_dir: env::temp_dir().display().to_string(),
                route_prefix: bad.into(),
                ..Config::default()
            };
            normalize_config(&mut cfg);
            assert!(validate_config(&cfg).is_err(), "accepted {bad}");
        }
    }

    #[test]
    fn management_port_is_reserved() {
        let config = Config {
            share_dir: env::temp_dir().display().to_string(),
            port: 8090,
            ..Config::default()
        };
        assert!(validate_config(&config).unwrap_err().contains("管理端口"));

        let custom_config = Config {
            share_dir: env::temp_dir().display().to_string(),
            port: 19090,
            ..Config::default()
        };
        assert!(
            validate_config_with_port(&custom_config, 19090)
                .unwrap_err()
                .contains("管理端口")
        );
    }

    #[test]
    fn management_listener_only_accepts_ipv4_localhost() {
        assert_eq!(
            management_address("127.0.0.1:8090").unwrap().to_string(),
            "127.0.0.1:8090"
        );
        for address in [
            "0.0.0.0:8090",
            "192.168.1.10:8090",
            "127.0.0.2:8090",
            "[::]:8090",
            "[::1]:8090",
            "invalid",
        ] {
            assert!(management_address(address).is_err(), "accepted {address}");
        }
    }

    #[test]
    fn formats_ipv6_service_urls() {
        let v4 = Config {
            listen_address: "0.0.0.0".into(),
            port: 18080,
            route_prefix: "/files".into(),
            ..Config::default()
        };
        assert_eq!(format_service_url(&v4), "http://NAS-IP:18080/files");

        let v6_any = Config {
            listen_address: "::".into(),
            port: 18080,
            route_prefix: String::new(),
            ..Config::default()
        };
        assert_eq!(format_service_url(&v6_any), "http://[NAS-IP]:18080");

        let v6_specific = Config {
            listen_address: "2001:db8::1".into(),
            port: 18080,
            route_prefix: String::new(),
            ..Config::default()
        };
        assert_eq!(
            format_service_url(&v6_specific),
            "http://[2001:db8::1]:18080"
        );
    }

    #[tokio::test]
    async fn enforces_qts_auth_csrf_and_double_slash_normalization() {
        let mock_app = Router::new().route(
            "/cgi-bin/authLogin.cgi",
            get(|Query(params): Query<std::collections::HashMap<String, String>>| async move {
                match params.get("sid").map(String::as_str) {
                    Some("admin-ok") => "<QDocRoot><authPassed><![CDATA[1]]></authPassed><username><![CDATA[admin]]></username><isAdmin><![CDATA[1]]></isAdmin></QDocRoot>",
                    Some("guest-ok") => "<QDocRoot><authPassed><![CDATA[1]]></authPassed><username><![CDATA[guest]]></username><isAdmin><![CDATA[0]]></isAdmin></QDocRoot>",
                    _ => "<QDocRoot><authPassed><![CDATA[0]]></authPassed></QDocRoot>",
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_addr = listener.local_addr().unwrap();
        let mock_server = tokio::spawn(async move {
            let _ = axum::serve(listener, mock_app).await;
        });

        let temp_dir = env::temp_dir().join(format!("miniserve-qnap-test-{}", std::process::id()));
        fs::create_dir_all(&temp_dir).await.unwrap();
        let config_path = temp_dir.join("config.json");
        let cfg = Config {
            share_dir: temp_dir.display().to_string(),
            ..Config::default()
        };
        save_config(&config_path, &cfg).await.unwrap();

        let state = AppState {
            inner: Arc::new(Inner {
                config_path,
                miniserve_path: PathBuf::from("/nonexistent/miniserve"),
                manager_port: 8090,
                miniserve_version: "0.35.0".into(),
                qts_auth: QtsAuthChecker::new(vec![format!(
                    "http://{mock_addr}/cgi-bin/authLogin.cgi"
                )])
                .unwrap(),
                apply_lock: Mutex::new(()),
                child: Mutex::new(None),
                logs: RwLock::new(VecDeque::new()),
                last_error: RwLock::new(None),
                started_at: AtomicU64::new(0),
            }),
        };

        let app = middleware::from_fn(normalize_request_path).layer(build_router(state));

        // Health check is public even without NAS_SID.
        for health_path in ["/healthz", "/healthz/", "/miniserve/healthz"] {
            let health_res = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(health_path)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(health_res.status(), StatusCode::OK, "path {health_path}");
        }

        // Missing cookie -> 401 without WWW-Authenticate popup.
        let unauth_res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(header::ACCEPT, "text/html")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth_res.status(), StatusCode::UNAUTHORIZED);
        assert!(unauth_res.headers().get(header::WWW_AUTHENTICATE).is_none());

        // Non-admin -> 403.
        let guest_res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/miniserve/api/status")
                    .header(header::COOKIE, "NAS_SID=guest-ok")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(guest_res.status(), StatusCode::FORBIDDEN);

        // Canonicalized UI and API paths return 200 OK for admin.
        for ok_path in [
            "/",
            "//",
            "///",
            "/index.html",
            "/miniserve",
            "/miniserve/",
            "/miniserve//",
            "//miniserve//",
            "/miniserve/index.html",
            "/miniserve//index.html",
            "/miniserve-qnap/",
            "/miniserve-qnap//",
            "//miniserve/api/status",
            "/miniserve//api/status",
            "/miniserve-qnap/api/status",
            "/api/status/",
        ] {
            let res = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(ok_path)
                        .header(header::COOKIE, "NAS_SID=admin-ok")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK, "expected 200 for {ok_path}");
        }

        // Genuine unknown API endpoints and missing static assets return 404.
        for missing_path in [
            "/miniserve/api/admin-password",
            "/api/unknown",
            "/missing.js",
        ] {
            let res = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(missing_path)
                        .header(header::COOKIE, "NAS_SID=admin-ok")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                res.status(),
                StatusCode::NOT_FOUND,
                "expected 404 for {missing_path}"
            );
        }

        // Mutation without CSRF header -> 403.
        let no_csrf_res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/miniserve/api/logs/clear")
                    .header(header::COOKIE, "NAS_SID=admin-ok")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(no_csrf_res.status(), StatusCode::FORBIDDEN);

        // Mutation with CSRF header -> 200.
        let csrf_res = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/miniserve/api/logs/clear")
                    .header(header::COOKIE, "NAS_SID=admin-ok")
                    .header(CSRF_HEADER, HeaderValue::from_static("1"))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(csrf_res.status(), StatusCode::OK);

        let _ = fs::remove_dir_all(&temp_dir).await;
        mock_server.abort();
    }

    #[test]
    fn canonicalizes_qts_proxy_request_paths() {
        for (raw, expected) in [
            ("/", "/"),
            ("//", "/"),
            ("///", "/"),
            ("/index.html", "/"),
            ("/miniserve", "/"),
            ("/miniserve/", "/"),
            ("/miniserve//", "/"),
            ("//miniserve//", "/"),
            ("/miniserve/index.html", "/"),
            ("/miniserve//index.cgi", "/"),
            ("/miniserve-qnap", "/"),
            ("/miniserve-qnap/", "/"),
            ("/miniserve-qnap//", "/"),
            ("/miniserve//api//status/", "/api/status"),
            ("/miniserve-qnap/api/status", "/api/status"),
            ("/miniserve/healthz/", "/healthz"),
        ] {
            assert_eq!(canonicalize_request_path(raw), expected, "raw={raw}");
        }
    }

    #[tokio::test]
    async fn health_endpoint_supports_optional_echo_pid() {
        let state = AppState {
            inner: Arc::new(Inner {
                config_path: env::temp_dir().join("miniserve-qnap-health-test.json"),
                miniserve_path: PathBuf::from("/nonexistent/miniserve"),
                manager_port: 8090,
                miniserve_version: DEFAULT_MINISERVE_VERSION.into(),
                qts_auth: QtsAuthChecker::new(vec![
                    "http://127.0.0.1:1/cgi-bin/authLogin.cgi".into(),
                ])
                .unwrap(),
                apply_lock: Mutex::new(()),
                child: Mutex::new(None),
                logs: RwLock::new(VecDeque::new()),
                last_error: RwLock::new(None),
                started_at: AtomicU64::new(0),
            }),
        };
        let app = build_router(state);

        let plain = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/healthz")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(plain.status(), StatusCode::OK);
        assert_eq!(
            plain
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        let plain_body = http_body_util::BodyExt::collect(plain.into_body())
            .await
            .unwrap()
            .to_bytes();
        assert_eq!(plain_body.as_ref(), b"ok");

        let echoed = app
            .oneshot(
                Request::builder()
                    .uri("/healthz?echo_pid=1")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(echoed.status(), StatusCode::OK);
        let echoed_body = http_body_util::BodyExt::collect(echoed.into_body())
            .await
            .unwrap()
            .to_bytes();
        assert_eq!(
            std::str::from_utf8(&echoed_body).unwrap(),
            format!("ok:{}", std::process::id())
        );
    }
}
