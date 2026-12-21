//! Google Identity Services. Only the owner can configure sign-in.
//! Each signed token is bound to this site and this browser's login page.
use super::*;
use crate::storage::Backup;
use anyhow::{ensure, Context};
use jsonwebtoken::{decode, decode_header, jwk::JwkSet, Algorithm, DecodingKey, Validation};
use sqlx::SqlitePool;
use tokio::sync::Mutex as AsyncMutex;

const KEYS_URL: &str = "https://www.googleapis.com/oauth2/v3/certs";
const MAX_NONCE_AGE: u64 = 600;

#[derive(Clone, sqlx::FromRow)]
pub(super) struct Owner {
    pub(super) email: String,
    pub(super) client_id: String,
    pub(super) subject: Option<String>,
    #[sqlx(skip)]
    pub(super) member: Option<sharing::Member>,
}

impl Owner {
    pub(super) fn linked(&self) -> bool {
        self.subject.is_some()
    }

    fn valid(&self) -> bool {
        let Some(name) = self.email.strip_suffix("@gmail.com") else {
            return false;
        };
        let id = self.client_id.strip_suffix(".apps.googleusercontent.com");
        !name.is_empty()
            && name.len() <= 64
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.')
            && (self.client_id.is_empty()
                || id.is_some_and(|prefix| {
                    prefix.len() <= 160
                        && prefix.split_once('-').is_some_and(|(project, key)| {
                            !project.is_empty()
                                && project.bytes().all(|b| b.is_ascii_digit())
                                && !key.is_empty()
                                && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                        })
                }))
            && self
                .subject
                .as_ref()
                .is_none_or(|sub| !sub.is_empty() && !self.client_id.is_empty())
    }
}

pub(super) struct Google {
    pub(super) pool: SqlitePool,
    pub(super) invite: Option<crate::config::GoogleShare>,
    backup: Option<Arc<Backup>>,
    http: reqwest::Client,
    keys: AsyncMutex<KeyCache>,
}

#[derive(Default)]
struct KeyCache {
    keys: Option<JwkSet>,
    expires: Option<Instant>,
    retry_after: Option<Instant>,
}

impl Google {
    pub(super) async fn load(
        pool: SqlitePool,
        backup: Option<Arc<Backup>>,
        invite: Option<crate::config::GoogleShare>,
        origin: &str,
    ) -> anyhow::Result<(Self, Option<Owner>)> {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS google_owner (
            id INTEGER PRIMARY KEY CHECK(id=1), email TEXT NOT NULL,
            client_id TEXT NOT NULL, subject TEXT
        )",
        )
        .execute(&pool)
        .await?;
        let mut owner = sqlx::query_as::<_, Owner>(
            "SELECT email,client_id,subject FROM google_owner WHERE id=1",
        )
        .fetch_optional(&pool)
        .await?;
        ensure!(
            owner.as_ref().is_none_or(Owner::valid),
            "invalid stored Google owner"
        );
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(8))
            .build()?;
        let google = Self {
            pool,
            backup,
            invite,
            http,
            keys: Default::default(),
        };
        if let Some(owner) = owner.as_mut() {
            owner.member = google.membership(origin, owner).await?;
        }
        Ok((google, owner))
    }

    async fn persist(&self, owner: &Owner) -> anyhow::Result<()> {
        ensure!(owner.valid(), "invalid Google login configuration");
        sqlx::query("INSERT INTO google_owner(id,email,client_id,subject) VALUES (1,?,?,?)
            ON CONFLICT(id) DO UPDATE SET email=excluded.email,client_id=excluded.client_id,subject=excluded.subject")
            .bind(&owner.email).bind(&owner.client_id).bind(&owner.subject).execute(&self.pool).await?;
        self.checkpoint().await
    }

    pub(super) async fn checkpoint(&self) -> anyhow::Result<()> {
        if let Some(backup) = &self.backup {
            backup.save(&self.pool).await?;
        }
        Ok(())
    }

    pub(super) async fn signing_key(&self, kid: &str) -> anyhow::Result<DecodingKey> {
        // Serialize refreshes and bound misses. Unknown key IDs cannot select
        // the endpoint or force an outbound request per login attempt.
        let mut cache = self.keys.lock().await;
        let now = Instant::now();
        let expired = cache.expires.is_none_or(|t| t <= now);
        let missing = cache
            .keys
            .as_ref()
            .and_then(|keys| keys.find(kid))
            .is_none();
        if (expired || missing) && cache.retry_after.is_none_or(|t| t <= now) {
            cache.retry_after = Some(now + Duration::from_secs(30));
            let response = self.http.get(KEYS_URL).send().await?.error_for_status()?;
            let max_age = response
                .headers()
                .get("cache-control")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| {
                    s.split(',')
                        .find_map(|part| part.trim().strip_prefix("max-age=")?.parse::<u64>().ok())
                })
                .unwrap_or(300);
            let age = response
                .headers()
                .get("age")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
            cache.keys = Some(response.json().await?);
            cache.expires =
                Some(now + Duration::from_secs(max_age.saturating_sub(age).clamp(30, 86400)));
        }
        ensure!(
            cache.expires.is_some_and(|t| t > now),
            "Google signing keys expired"
        );
        let key = cache
            .keys
            .as_ref()
            .and_then(|keys| keys.find(kid))
            .context("unknown signing key")?;
        Ok(DecodingKey::from_jwk(key)?)
    }
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    email: String,
    email_verified: bool,
    nonce: String,
    aud: String,
    azp: Option<String>,
    iat: i64,
    exp: i64,
}

fn verify(
    credential: &str,
    key: &DecodingKey,
    owner: &Owner,
    nonce: &str,
) -> anyhow::Result<Claims> {
    let mut validation = Validation::new(Algorithm::RS256);
    validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    validation.set_audience(&[&owner.client_id]);
    validation.set_issuer(&["accounts.google.com", "https://accounts.google.com"]);
    validation.leeway = 0;
    validation.validate_nbf = true;
    let claims = decode::<Claims>(credential, key, &validation)?.claims;
    let now = crate::model::now();
    ensure!(
        claims.iat >= now - MAX_NONCE_AGE as i64 && claims.iat <= now + 60 && claims.exp > now,
        "stale credential"
    );
    ensure!(
        claims.aud == owner.client_id && claims.azp.as_ref().is_none_or(|a| a == &owner.client_id),
        "wrong client"
    );
    ensure!(
        claims.email_verified && claims.email.to_ascii_lowercase().ends_with("@gmail.com"),
        "unverified Gmail"
    );
    ensure!(!claims.sub.is_empty(), "empty subject");
    ensure!(claims.nonce == nonce, "wrong browser");
    Ok(claims)
}

fn nonce_cookie(auth: &Auth) -> &'static str {
    if auth.secure {
        "__Host-radar-nonce"
    } else {
        "radar_local_nonce"
    }
}

pub(super) fn login_page(
    auth: &Auth,
    owner: Option<&Owner>,
    setup: bool,
    error: &'static str,
    status: StatusCode,
) -> Response {
    let client = owner.filter(|o| !o.client_id.is_empty() && (!setup || o.linked()));
    let connecting = setup && client.is_none();
    let mut page = LOGIN.replace("<!--error-->", error).replace(
        "{{title}}",
        if connecting {
            "Connect Google"
        } else {
            "Sign in"
        },
    );
    let mut cookie = None;
    let mut key_form = include_str!("key-form.html")
        .replace("{{setup}}", if connecting { "google" } else { "dashboard" })
        .replace(
            "{{intro}}",
            if connecting {
                "Enter the owner key once to authorize Google setup."
            } else {
                "Enter your access key to open your private job dashboard."
            },
        )
        .replace(
            "<!--setup-link-->",
            if connecting {
                ""
            } else {
                r#"<p><a href="/auth/google/setup">Set up Google sign-in</a></p>"#
            },
        );
    if let Some(owner) = client {
        let mut random = [0; 32];
        OsRng.fill_bytes(&mut random);
        let nonce = hex::encode(random);
        let mut sessions = auth.sessions.lock().unwrap();
        sessions.nonces.retain(|_, when| *when > Instant::now());
        if sessions.nonces.len() >= 512 {
            if let Some((oldest, _)) = sessions.nonces.iter().min_by_key(|(_, end)| **end) {
                let oldest = oldest.clone();
                sessions.nonces.remove(&oldest);
            }
        }
        sessions.nonces.insert(
            nonce.clone(),
            Instant::now() + Duration::from_secs(MAX_NONCE_AGE),
        );
        cookie = Some(format!(
            "{}={nonce}; Max-Age={MAX_NONCE_AGE}; Path=/; HttpOnly; SameSite=Strict{}",
            nonce_cookie(auth),
            if auth.secure { "; Secure" } else { "" }
        ));
        let button = include_str!("google-button.html")
            .replace(
                "{{message}}",
                if owner.linked() && owner.member.as_ref().is_some_and(|m| !m.revoked) {
                    "Use the owner or invited Google account to open this shared dashboard."
                } else {
                    "Choose your Google account to open your private job dashboard."
                },
            )
            .replace("{{client}}", &owner.client_id)
            .replace("{{nonce}}", &nonce);
        page = page.replace("<!--google-->", &button);
        if owner.linked() {
            key_form.clear();
        } else if !setup {
            key_form = r#"<p><a href="/login?setup=google">Manage sign-in setup</a></p>"#.into();
        }
    }
    let mut response = (status, Html(page.replace("<!--key-->", &key_form))).into_response();
    if let Some(cookie) = cookie {
        response
            .headers_mut()
            .insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).unwrap());
        // The official Google button draws its logo from an embedded image.
        // Allow data images only on this page. Scripts still need a trusted URL.
        response.headers_mut().insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(concat!(
                "default-src 'self'; img-src 'self' data:; ",
                "script-src 'self' https://accounts.google.com/gsi/client; ",
                "style-src 'self' 'unsafe-inline' https://accounts.google.com/gsi/style; ",
                "frame-src https://accounts.google.com/gsi/; ",
                "connect-src 'self' https://accounts.google.com/gsi/; ",
                "object-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'"
            )),
        );
        response.headers_mut().insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("strict-origin-when-cross-origin"),
        );
        response.headers_mut().insert(
            "cross-origin-opener-policy",
            HeaderValue::from_static("same-origin-allow-popups"),
        );
    }
    response
}

#[derive(Deserialize)]
pub(super) struct Credential {
    credential: String,
}

pub(super) async fn sign_in(
    State(auth): State<Auth>,
    headers: HeaderMap,
    Form(form): Form<Credential>,
) -> Response {
    let Some(google) = auth.google.as_ref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(config) = auth
        .owner
        .read()
        .await
        .clone()
        .filter(|o| !o.client_id.is_empty())
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let error = || {
        login_page(
            &auth,
            Some(&config),
            false,
            "Sign-in failed. Use an approved Google account and try again.",
            StatusCode::UNAUTHORIZED,
        )
    };
    let Some(nonce) = cookie_value(&headers, nonce_cookie(&auth)) else {
        return error();
    };
    let expires = auth.sessions.lock().unwrap().nonces.remove(nonce);
    if expires.is_none_or(|t| t <= Instant::now()) {
        return error();
    }
    let Ok(header) = decode_header(&form.credential) else {
        return error();
    };
    if header.alg != Algorithm::RS256 {
        return error();
    }
    let Some(kid) = header.kid else {
        return error();
    };
    let Ok(key) = google.signing_key(&kid).await else {
        return error();
    };
    let Ok(claims) = verify(&form.credential, &key, &config, nonce) else {
        return error();
    };

    let mut guard = auth.owner.write().await;
    let Some(owner) = guard.as_mut() else {
        return error();
    };
    if owner.client_id != config.client_id || owner.email != config.email {
        return StatusCode::CONFLICT.into_response();
    }
    let unavailable = || {
        login_page(
            &auth,
            Some(&config),
            false,
            "Could not back up your account. Please try again.",
            StatusCode::SERVICE_UNAVAILABLE,
        )
    };
    // Only a verified owner can complete enrollment and retire the access key.
    // An invited account never takes the owner's slot, even on first sign-in.
    let role = if claims.email.eq_ignore_ascii_case(&owner.email) {
        if let Some(subject) = &owner.subject {
            if subject != &claims.sub {
                return error();
            }
        } else {
            let mut bound = owner.clone();
            bound.subject = Some(claims.sub);
            if google.persist(&bound).await.is_err() {
                return unavailable();
            }
            *owner = bound;
            let mut sessions = auth.sessions.lock().unwrap();
            sessions.active.clear();
            sessions.nonces.clear();
        }
        Role::Owner
    } else {
        match google
            .admit_member(&auth.origin, owner, &claims.email, &claims.sub)
            .await
        {
            Ok(true) => Role::Member,
            Ok(false) => return error(),
            Err(_) => return unavailable(),
        }
    };
    let mut response = auth.start_session(role, "/");
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&format!(
            "{}=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict{}",
            nonce_cookie(&auth),
            if auth.secure { "; Secure" } else { "" }
        ))
        .unwrap(),
    );
    response
}

#[derive(Deserialize)]
pub(super) struct Setup {
    email: String,
    #[serde(default)]
    client_id: String,
}

pub(super) async fn setup_page(State(auth): State<Auth>) -> Response {
    let guard = auth.owner.read().await;
    let owner = guard.as_ref();
    if owner.is_some_and(Owner::linked) {
        return Html("<p>Google sign-in is active. <a href='/'>Open Hiring Radar</a></p>")
            .into_response();
    }
    let mut content = include_str!("setup.html")
        .replace("{{email}}", owner.map_or("", |o| o.email.as_str()))
        .replace("{{client}}", owner.map_or("", |o| o.client_id.as_str()))
        .replace("{{locked}}", if owner.is_some() { "readonly" } else { "" });
    let safe_origin = auth
        .origin
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    content = content.replace("{{origin}}", &safe_origin);
    Html(content).into_response()
}

pub(super) async fn setup(State(auth): State<Auth>, Form(input): Form<Setup>) -> Response {
    let Some(google) = auth.google.as_ref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut guard = auth.owner.write().await;
    let mut owner = Owner {
        email: input.email.trim().to_ascii_lowercase(),
        client_id: input.client_id.trim().to_owned(),
        subject: None,
        member: None,
    };
    if !owner.valid() {
        return (
            StatusCode::BAD_REQUEST,
            "Enter a Gmail address and a valid Google Web client ID.",
        )
            .into_response();
    }
    if guard.as_ref().is_some_and(|current| {
        current.linked()
            || current.email != owner.email
            || (!current.client_id.is_empty() && owner.client_id.is_empty())
    }) {
        return StatusCode::CONFLICT.into_response();
    }
    let Ok(member) = google.membership(&auth.origin, &owner).await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    owner.member = member;
    if google.persist(&owner).await.is_err() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "Account backup failed. Try again.",
        )
            .into_response();
    }
    *guard = Some(owner);
    Redirect::to("/login").into_response()
}

#[cfg(test)]
impl Google {
    pub(super) async fn test_keys(&self, keys: JwkSet) {
        *self.keys.lock().await = KeyCache {
            keys: Some(keys),
            expires: Some(Instant::now() + Duration::from_secs(600)),
            retry_after: Some(Instant::now() + Duration::from_secs(600)),
        };
    }
}
