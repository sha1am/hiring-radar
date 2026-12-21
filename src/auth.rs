//! Owner login and optional, explicitly shared Google access.
//! The verifier is the SHA-256 of a random 256-bit key,
//! never a user-selected password. Sessions are revoked on logout or restart.
mod google;
#[cfg(test)]
mod google_tests;
mod sharing;
use axum::{
    extract::{DefaultBodyLimit, Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Extension, Form, Router,
};
use rand::{rngs::OsRng, RngCore};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

const LIFETIME: u64 = 24 * 60 * 60;
const MAX_SESSIONS: usize = 16;
const LOGIN: &str = include_str!("login.html");

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Owner,
    Member,
}

struct Session {
    until: Instant,
    role: Role,
    // Dropping the session also disconnects any open event streams.
    end: tokio::sync::watch::Sender<()>,
}

#[derive(Clone)]
pub struct SessionEnd {
    until: Instant,
    end: tokio::sync::watch::Receiver<()>,
}

impl SessionEnd {
    pub async fn wait(mut self) {
        let _ = tokio::time::timeout_at(self.until.into(), self.end.changed()).await;
    }
}

#[derive(Default)]
struct Sessions {
    active: HashMap<String, Session>,
    nonces: HashMap<String, Instant>,
    failures: u32,
    retry_at: Option<Instant>,
}

#[derive(Clone)]
pub struct Auth {
    verifier: String,
    origin: String,
    secure: bool,
    sessions: Arc<Mutex<Sessions>>,
    owner: Arc<tokio::sync::RwLock<Option<google::Owner>>>,
    google: Option<Arc<google::Google>>,
}

impl Auth {
    pub fn from_env(origin: &str) -> anyhow::Result<Self> {
        let hash = std::env::var("RADAR_ACCESS_SHA256").map_err(|_| {
            anyhow::anyhow!("RADAR_ACCESS_SHA256 is missing. Run scripts/create-key.py")
        })?;
        Self::new(origin, hash.trim())
    }

    fn new(origin: &str, verifier: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(
            verifier.len() == 64 && verifier.bytes().all(|b| b.is_ascii_hexdigit()),
            "RADAR_ACCESS_SHA256 must contain the SHA-256 digest of a random access key"
        );
        let url = reqwest::Url::parse(origin)?;
        let secure = url.scheme() == "https";
        anyhow::ensure!(
            secure
                || (url.scheme() == "http"
                    && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))),
            "RADAR_BASE_URL must use HTTPS outside localhost"
        );
        Ok(Self {
            verifier: verifier.to_ascii_lowercase(),
            origin: url.origin().ascii_serialization(),
            secure,
            sessions: Default::default(),
            owner: Default::default(),
            google: None,
        })
    }

    fn cookie_name(&self) -> &'static str {
        if self.secure {
            "__Host-radar"
        } else {
            "radar_local"
        }
    }

    pub async fn with_google(
        mut self,
        pool: sqlx::SqlitePool,
        backup: Option<Arc<crate::storage::Backup>>,
        invite: Option<crate::config::GoogleShare>,
    ) -> anyhow::Result<Self> {
        let (google, owner) = google::Google::load(pool, backup, invite, &self.origin).await?;
        self.google = Some(Arc::new(google));
        self.owner = Arc::new(tokio::sync::RwLock::new(owner));
        Ok(self)
    }

    fn token<'a>(&self, headers: &'a HeaderMap) -> Option<&'a str> {
        cookie_value(headers, self.cookie_name())
    }

    fn redirect(&self, token: &str, age: u64, location: &str) -> Response {
        let cookie = format!(
            "{}={}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}{}",
            self.cookie_name(),
            token,
            age,
            if self.secure { "; Secure" } else { "" }
        );
        ([(header::SET_COOKIE, cookie)], Redirect::to(location)).into_response()
    }

    pub fn protect(self, dashboard: Router) -> Router {
        // Layer the entire dashboard, including static fallback, SSE, and both
        // upload paths. Add only the sign-in endpoints outside this boundary.
        dashboard
            .merge(
                Router::new()
                    .route(
                        "/auth/google/setup",
                        get(google::setup_page).post(google::setup),
                    )
                    .route("/api/account/revoke", post(sharing::revoke))
                    .route_layer(middleware::from_fn(require_owner))
                    .route("/api/account", get(sharing::account))
                    .layer(DefaultBodyLimit::max(1024))
                    .with_state(self.clone()),
            )
            .layer(middleware::from_fn_with_state(self.clone(), require_login))
            .merge(
                Router::new()
                    .route("/login", get(show_login).post(login))
                    .route(
                        "/login/google.js",
                        get(|| async {
                            (
                                [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                                include_str!("auth/google.js"),
                            )
                        }),
                    )
                    .route("/logout", post(logout))
                    .layer(DefaultBodyLimit::max(1024))
                    .route(
                        "/login/google",
                        post(google::sign_in).layer(DefaultBodyLimit::max(8192)),
                    )
                    .with_state(self.clone()),
            )
            .layer(middleware::from_fn_with_state(self, browser_policy))
    }
}

fn cookie_value<'a>(headers: &'a HeaderMap, key: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|part| part.trim().split_once('='))
        .find_map(|(name, val)| (name == key).then_some(val))
}

async fn show_login(
    State(auth): State<Auth>,
    axum::extract::Query(query): axum::extract::Query<HashMap<String, String>>,
) -> Response {
    let owner = auth.owner.read().await;
    google::login_page(
        &auth,
        owner.as_ref(),
        query.get("setup").is_some_and(|q| q == "google"),
        "",
        StatusCode::OK,
    )
}

async fn browser_policy(State(auth): State<Auth>, request: Request, next: Next) -> Response {
    if !matches!(*request.method(), Method::GET | Method::HEAD)
        && request
            .headers()
            .get(header::ORIGIN)
            .and_then(|h| h.to_str().ok())
            != Some(&auth.origin)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    headers
        .entry(header::REFERRER_POLICY)
        .or_insert(HeaderValue::from_static("same-origin"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.entry(header::CONTENT_SECURITY_POLICY).or_insert(HeaderValue::from_static(
        "default-src 'self'; style-src 'self' 'unsafe-inline'; object-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'"));
    response
}

pub async fn require_owner(
    Extension(role): Extension<Role>,
    request: Request,
    next: Next,
) -> Response {
    if role != Role::Owner {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(request).await
}

async fn require_login(State(auth): State<Auth>, mut request: Request, next: Next) -> Response {
    let session = auth.token(request.headers()).and_then(|token| {
        let sessions = auth.sessions.lock().unwrap();
        let session = sessions.active.get(token)?;
        (session.until > Instant::now()).then(|| {
            (
                session.role,
                SessionEnd {
                    until: session.until,
                    end: session.end.subscribe(),
                },
            )
        })
    });
    if let Some((role, end)) = session {
        request.extensions_mut().insert(role);
        request.extensions_mut().insert(end);
        return next.run(request).await;
    }
    if request.uri().path() == "/auth/google/setup" && request.method() == Method::GET {
        return Redirect::to("/login?setup=google").into_response();
    }
    if request.uri().path() == "/" && request.method() == Method::GET {
        return Redirect::to("/login").into_response();
    }
    StatusCode::UNAUTHORIZED.into_response()
}

#[derive(Deserialize)]
struct Login {
    key: String,
    setup: Option<String>,
}

async fn login(State(auth): State<Auth>, Form(form): Form<Login>) -> Response {
    let owner = auth.owner.read().await;
    if owner.as_ref().is_some_and(google::Owner::linked) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let now = Instant::now();
    let mut sessions = auth.sessions.lock().unwrap();
    let setup = form.setup.as_deref() == Some("google");
    if sessions.retry_at.is_some_and(|time| time > now) {
        drop(sessions);
        return google::login_page(
            &auth,
            owner.as_ref(),
            setup,
            "Too many attempts. Wait a minute and try again.",
            StatusCode::TOO_MANY_REQUESTS,
        );
    }
    let digest = format!("{:x}", Sha256::digest(form.key.trim().as_bytes()));
    if !bool::from(auth.verifier.as_bytes().ct_eq(digest.as_bytes())) {
        sessions.failures += 1;
        if sessions.failures >= 5 {
            sessions.retry_at = Some(now + Duration::from_secs(60));
            sessions.failures = 0;
        }
        drop(sessions);
        return google::login_page(
            &auth,
            owner.as_ref(),
            setup,
            "That access key didn’t match. Please try again.",
            StatusCode::UNAUTHORIZED,
        );
    }
    sessions.failures = 0;
    sessions.retry_at = None;
    drop(sessions);
    auth.start_session(Role::Owner, if setup { "/auth/google/setup" } else { "/" })
}

impl Auth {
    fn start_session(&self, role: Role, location: &str) -> Response {
        let now = Instant::now();
        let mut sessions = self.sessions.lock().unwrap();
        sessions.active.retain(|_, session| session.until > now);
        let same_role = sessions
            .active
            .iter()
            .filter(|(_, session)| session.role == role);
        if same_role.clone().count() >= MAX_SESSIONS {
            if let Some((key, _)) = same_role.min_by_key(|(_, session)| session.until) {
                let oldest = key.clone();
                sessions.active.remove(&oldest);
            }
        }
        let mut bytes = [0u8; 32];
        OsRng.fill_bytes(&mut bytes);
        let token = blake3::Hash::from(bytes).to_hex().to_string();
        sessions.active.insert(
            token.clone(),
            Session {
                until: now + Duration::from_secs(LIFETIME),
                role,
                end: tokio::sync::watch::channel(()).0,
            },
        );
        self.redirect(&token, LIFETIME, location)
    }
}

async fn logout(State(auth): State<Auth>, headers: HeaderMap) -> Response {
    if let Some(token) = auth.token(&headers) {
        auth.sessions.lock().unwrap().active.remove(token);
    }
    auth.redirect("", 0, "/login")
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use tower::ServiceExt;

    pub(super) const ORIGIN: &str = "https://radar.example";
    pub(super) fn auth() -> Auth {
        Auth::new(ORIGIN, &format!("{:x}", Sha256::digest(b"fixture"))).unwrap()
    }

    pub(super) fn app(a: Auth) -> Router {
        a.protect(
            Router::new()
                .route(
                    "/api/data",
                    get(|| async { "data" }).post(|| async { "changed" }),
                )
                .route("/events", get(|| async { "stream" }))
                .fallback(|| async { "dashboard" }),
        )
    }

    pub(super) async fn call(
        app: &Router,
        url: &str,
        post_data: Option<&str>,
        cookie: &str,
        origin: &str,
    ) -> Response {
        let req = Request::builder()
            .method(if post_data.is_some() { "POST" } else { "GET" })
            .uri(url)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::ORIGIN, origin)
            .header(header::COOKIE, cookie)
            .body(Body::from(post_data.unwrap_or_default().to_owned()))
            .unwrap();
        app.clone().oneshot(req).await.unwrap()
    }

    #[test]
    fn rejects_insecure_configuration() {
        assert!(Auth::new(ORIGIN, "").is_err());
        assert!(Auth::new("http://public.example", &"a".repeat(64)).is_err());
        assert!(Auth::new("http://127.0.0.1:8080", &"a".repeat(64)).is_ok());
    }

    #[tokio::test]
    async fn covers_every_route_and_fallback() {
        let app = app(auth());
        for url in ["/api/data", "/events", "/settings/resume", "/assets/app.js"] {
            let r = call(&app, url, None, "__Host-radar=invalid", ORIGIN).await;
            assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
        }
        assert_eq!(
            call(&app, "/", None, "", ORIGIN).await.headers()[header::LOCATION],
            "/login"
        );
        assert_eq!(call(&app, "/login", None, "", ORIGIN).await.status(), 200);
        assert_eq!(
            call(&app, "/api/data", Some(""), "", ORIGIN).await.status(),
            401
        );
    }

    #[tokio::test]
    async fn login_csrf_logout_and_replay() {
        let app = app(auth());
        let r = call(&app, "/login", Some("key=fixture"), "", ORIGIN).await;
        assert_eq!(r.status(), 303);
        let set = r.headers()[header::SET_COOKIE].to_str().unwrap();
        for flag in [
            "__Host-radar=",
            "Secure",
            "HttpOnly",
            "SameSite=Strict",
            "Max-Age=86400",
        ] {
            assert!(set.contains(flag));
        }
        let c = set.split(';').next().unwrap();
        assert_eq!(call(&app, "/api/data", None, c, ORIGIN).await.status(), 200);
        assert_eq!(
            call(&app, "/api/data", Some(""), c, "https://other.example")
                .await
                .status(),
            403
        );
        assert_eq!(
            call(&app, "/api/data", Some(""), c, ORIGIN).await.status(),
            200
        );
        assert_eq!(
            call(&app, "/logout", Some(""), c, ORIGIN).await.status(),
            303
        );
        assert_eq!(call(&app, "/api/data", None, c, ORIGIN).await.status(), 401);
    }

    #[tokio::test]
    async fn failed_logins_are_throttled() {
        let app = app(auth());
        for _ in 0..5 {
            assert_eq!(
                call(&app, "/login", Some("key=no"), "", ORIGIN)
                    .await
                    .status(),
                401
            );
        }
        assert_eq!(
            call(&app, "/login", Some("key=no"), "", ORIGIN)
                .await
                .status(),
            429
        );
    }
}
