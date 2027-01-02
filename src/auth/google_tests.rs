use super::tests::{app, auth, call, ORIGIN};
use super::*;
use axum::body::to_bytes;
use jsonwebtoken::{
    encode,
    jwk::{Jwk, JwkSet},
    Algorithm, EncodingKey, Header,
};
use rsa::pkcs1::EncodeRsaPrivateKey;
use serde_json::json;

fn issuer() -> (EncodingKey, Jwk) {
    // The ephemeral issuer exists only inside this test. Production always uses
    // Google's fixed HTTPS endpoint, with redirects disabled.
    let secret = rsa::PrivateKey::new(&mut getrandom::SysRng, 2048)
        .unwrap()
        .to_pkcs1_der()
        .unwrap();
    let key = EncodingKey::from_rsa_der(secret.as_bytes());
    let mut jwk = Jwk::from_encoding_key(&key, Algorithm::RS256).unwrap();
    jwk.common.key_id = Some("fixture".into());
    (key, jwk)
}

async fn begin(router: &Router) -> (String, String) {
    let res = call(router, "/login", None, "", ORIGIN).await;
    assert_eq!(res.status(), 200);
    assert!(res.headers()[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap()
        .contains("https://accounts.google.com/gsi/client"));
    let policy = res.headers()[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap();
    assert!(policy.contains("img-src 'self' data:;"));
    assert_eq!(policy.matches("data:").count(), 1);
    let cookie = res.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let nonce = cookie.split_once('=').unwrap().1.to_owned();
    let body = String::from_utf8(to_bytes(res.into_body(), 16000).await.unwrap().to_vec()).unwrap();
    assert!(body.contains(&nonce));
    assert!(!body.contains("owner@gmail.com"));
    assert!(!body.contains("member@gmail.com"));
    assert!(!body.contains("type=\"password\""));
    (cookie, nonce)
}

#[tokio::test]
async fn only_the_verified_owner_can_switch_to_google_and_retire_the_key() {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    let auth_state = auth().with_google(pool.clone(), None, None).await.unwrap();
    let google = auth_state.google.as_ref().unwrap();
    let (key, jwk) = issuer();
    google.test_keys(JwkSet { keys: vec![jwk] }).await;
    let router = app(auth_state.clone());
    let setup = "/auth/google/setup";
    let client = "123-test.apps.googleusercontent.com";
    let enroll = format!("email=owner%40gmail.com&client_id={client}");
    assert_eq!(
        call(&router, setup, Some(&enroll), "", ORIGIN)
            .await
            .status(),
        401
    );
    let response = call(
        &router,
        "/login",
        Some("key=fixture&setup=google"),
        "",
        ORIGIN,
    )
    .await;
    assert_eq!(response.headers()[header::LOCATION], setup);
    let session = response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    assert_eq!(
        call(
            &router,
            setup,
            Some("email=owner%40gmail.com&client_id=invalid"),
            session,
            ORIGIN
        )
        .await
        .status(),
        400
    );
    assert_eq!(
        call(&router, setup, Some(&enroll), session, ORIGIN)
            .await
            .status(),
        303
    );
    assert_eq!(
        call(
            &router,
            setup,
            Some(&enroll.replace("owner", "other")),
            session,
            ORIGIN
        )
        .await
        .status(),
        409
    );

    let now = crate::model::now();
    let mut jwt_header = Header::new(Algorithm::RS256);
    jwt_header.kid = Some("fixture".into());
    let issue = |nonce: &str, changes: serde_json::Value| {
        let mut claims = json!({"email":"owner@gmail.com","sub":"1234","iss":"https://accounts.google.com",
        "aud":client,"exp":now+3600,"iat":now,"email_verified":true,"nonce":nonce});
        claims
            .as_object_mut()
            .unwrap()
            .extend(changes.as_object().unwrap().clone());
        format!("credential={}", encode(&jwt_header, &claims, &key).unwrap())
    };
    let login = "/login/google";
    for changes in [
        json!({"email":"other@gmail.com"}),
        json!({"email_verified":false}),
        json!({"aud":"wrong"}),
        json!({"azp":"wrong"}),
        json!({"nonce":"wrong"}),
        json!({"exp":now-30}),
        json!({"iss":"https://example.org"}),
        json!({"iat":now-1200}),
    ] {
        let (cookie, nonce) = begin(&router).await;
        let signed = issue(&nonce, changes);
        assert_eq!(
            call(&router, login, Some(&signed), &cookie, ORIGIN)
                .await
                .status(),
            401
        );
    }
    let (cookie, nonce) = begin(&router).await;
    let signed = issue(&nonce, json!({}));
    assert_eq!(
        call(
            &router,
            login,
            Some(&signed),
            &cookie,
            "https://example.org"
        )
        .await
        .status(),
        403
    );
    assert_eq!(
        call(&router, login, Some(&signed), "", ORIGIN)
            .await
            .status(),
        401
    );
    let res = call(&router, login, Some(&signed), &cookie, ORIGIN).await;
    assert_eq!(res.status(), 303);
    let active = res.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    assert_eq!(
        call(&router, "/api/data", None, active, ORIGIN)
            .await
            .status(),
        200
    );
    assert_eq!(
        call(&router, "/api/data", None, session, ORIGIN)
            .await
            .status(),
        401
    );
    assert_eq!(
        call(&router, login, Some(&signed), &cookie, ORIGIN)
            .await
            .status(),
        401
    );
    let (cookie, nonce) = begin(&router).await;
    assert_eq!(
        call(
            &router,
            login,
            Some(&issue(&nonce, json!({"sub":"changed"}))),
            &cookie,
            ORIGIN
        )
        .await
        .status(),
        401
    );
    let restarted = app(auth().with_google(pool, None, None).await.unwrap());
    assert_eq!(
        call(&restarted, "/login", Some("key=fixture"), "", ORIGIN)
            .await
            .status(),
        403
    );
    let page = call(&restarted, "/login?setup=google", None, "", ORIGIN).await;
    let html =
        String::from_utf8(to_bytes(page.into_body(), 16000).await.unwrap().to_vec()).unwrap();
    assert!(!html.contains("access key"));
    assert!(html.contains(client));
}

#[tokio::test]
#[ignore = "checks the live Google JWKS endpoint"]
async fn accepts_live_google_rsa_keys() {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    let state = auth().with_google(pool, None, None).await.unwrap();
    let google = state.google.as_ref().unwrap();
    let keys: JwkSet = reqwest::get("https://www.googleapis.com/oauth2/v3/certs")
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!keys.keys.is_empty());
    for key in keys.keys {
        google
            .signing_key(key.common.key_id.as_deref().unwrap())
            .await
            .unwrap();
    }
}

const CLIENT: &str = "123-test.apps.googleusercontent.com";

fn invitation() -> crate::config::GoogleShare {
    crate::config::GoogleShare {
        owner: sharing::fingerprint(ORIGIN, CLIENT, "owner@gmail.com"),
        member: sharing::fingerprint(ORIGIN, CLIENT, "member@gmail.com"),
    }
}

async fn shared_app(
    pool: &sqlx::SqlitePool,
    jwk: &Jwk,
    invite: crate::config::GoogleShare,
) -> Router {
    let auth = auth()
        .with_google(pool.clone(), None, Some(invite))
        .await
        .unwrap();
    auth.google
        .as_ref()
        .unwrap()
        .test_keys(JwkSet {
            keys: vec![jwk.clone()],
        })
        .await;
    let cfg: crate::config::Config =
        toml::from_str(include_str!("../../config.render.toml")).unwrap();
    let live = crate::settings::Settings::from_config(&cfg);
    let state = crate::state::AppState {
        pool: pool.clone(),
        backup: None,
        release_ready: Default::default(),
        cfg: Arc::new(cfg),
        http: reqwest::Client::new(),
        drafter: Arc::new(crate::draft::TemplateDrafter),
        enricher: Arc::new(crate::enrich::NoEnricher),
        events: tokio::sync::broadcast::channel(2).0,
        settings: Arc::new(tokio::sync::RwLock::new(Arc::new(live))),
        matcher: Default::default(),
        status: Default::default(),
        profile: Default::default(),
    };
    crate::web::router(state, auth, None)
}

async fn sign_in(
    router: &Router,
    key: &EncodingKey,
    email: &str,
    subject: &str,
    verified: bool,
) -> Response {
    let (cookie, nonce) = begin(router).await;
    let now = crate::model::now();
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("fixture".into());
    let claims = json!({"email":email,"sub":subject,"iss":"https://accounts.google.com",
        "aud":CLIENT,"exp":now+3600,"iat":now,"email_verified":verified,"nonce":nonce});
    let signed = format!("credential={}", encode(&header, &claims, key).unwrap());
    call(router, "/login/google", Some(&signed), &cookie, ORIGIN).await
}

fn session(response: Response) -> String {
    assert_eq!(response.status(), 303);
    response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

async fn read_json(router: &Router, cookie: &str, path: &str) -> serde_json::Value {
    let res = call(router, path, None, cookie, ORIGIN).await;
    assert_eq!(res.status(), 200, "{path}");
    serde_json::from_slice(&to_bytes(res.into_body(), 1024 * 1024).await.unwrap()).unwrap()
}

#[tokio::test]
async fn invited_account_shares_one_board_without_becoming_owner() {
    let pool = crate::db::connect("sqlite::memory:").await.unwrap();
    let (key, jwk) = issuer();
    let router = shared_app(&pool, &jwk, invitation()).await;
    let setup = "/auth/google/setup";
    let revoke = "/api/account/revoke";
    let owner_email = "owner@gmail.com";
    let invited = "member@gmail.com";
    let temp = session(call(&router, "/login", Some("key=fixture"), "", ORIGIN).await);
    let enrollment = format!("email=owner%40gmail.com&client_id={CLIENT}");
    assert_eq!(
        call(&router, setup, Some(&enrollment), &temp, ORIGIN)
            .await
            .status(),
        303
    );
    // The member must never bootstrap a site or own its Google identity.
    assert_eq!(
        sign_in(&router, &key, invited, "2", true).await.status(),
        401
    );
    let owner = session(sign_in(&router, &key, owner_email, "1", true).await);
    let pending = read_json(&router, &owner, "/api/account").await;
    assert_eq!(pending["shared"], json!({"email":null,"revoked":false}));
    for (email, sub, verified) in [
        (invited, "2", false),
        (invited, "1", true),
        ("other@gmail.com", "3", true),
    ] {
        assert_eq!(
            sign_in(&router, &key, email, sub, verified).await.status(),
            401
        );
    }
    let member = session(sign_in(&router, &key, "Member@gmail.com", "2", true).await);
    let account = read_json(&router, &member, "/api/account").await;
    assert_eq!(
        account,
        json!({"role":"member","email":invited,"shared":null})
    );
    assert_eq!(
        read_json(&router, &owner, "/api/account").await["shared"]["email"],
        invited
    );
    assert_eq!(
        read_json(&router, &member, "/api/bootstrap").await["role"],
        "member"
    );
    // A real edit from one account is visible to the other.
    let settings = read_json(&router, &member, "/api/settings").await;
    assert_eq!(settings, read_json(&router, &owner, "/api/settings").await);
    let candidate = crate::db::NewCandidate {
        urn: "shared".into(),
        title: "Software Engineer".into(),
        detected_at: crate::model::now(),
        ..Default::default()
    };
    crate::db::insert_candidate(&pool, &candidate, "backfilled")
        .await
        .unwrap();
    assert_eq!(
        call(
            &router,
            "/api/candidate/1/applied",
            Some(""),
            &member,
            ORIGIN
        )
        .await
        .status(),
        200
    );
    assert_eq!(
        read_json(&router, &owner, "/api/radar?time=found&status=applied").await["items"][0]
            ["status"],
        "applied"
    );
    for (path, body) in [
        (setup, None),
        (setup, Some(enrollment.as_str())),
        (revoke, Some("")),
        ("/api/storage/public-key", None),
        ("/api/coverage/lookup?lookup=42", None),
        ("/api/candidate/1/send", Some("")),
    ] {
        assert_eq!(
            call(&router, path, body, &member, ORIGIN).await.status(),
            403,
            "{path}"
        );
    }
    assert_eq!(
        call(&router, revoke, Some(""), &owner, "https://other.example")
            .await
            .status(),
        403
    );
    assert_eq!(
        sign_in(&router, &key, invited, "changed", true)
            .await
            .status(),
        401
    );
    assert_eq!(
        sign_in(&router, &key, owner_email, "2", true)
            .await
            .status(),
        401
    );
    // A restart must preserve subject binding, even with another valid signed Gmail claim.
    let router = shared_app(&pool, &jwk, invitation()).await;
    assert_eq!(
        sign_in(&router, &key, invited, "changed", true)
            .await
            .status(),
        401
    );
    let owner = session(sign_in(&router, &key, owner_email, "1", true).await);
    let member = session(sign_in(&router, &key, invited, "2", true).await);
    let second = session(sign_in(&router, &key, invited, "2", true).await);
    let stream = call(&router, "/events", None, &member, ORIGIN).await;
    assert_eq!(stream.status(), 200);
    assert_eq!(
        call(&router, revoke, Some(""), &owner, ORIGIN)
            .await
            .status(),
        200
    );
    let end = tokio::time::timeout(Duration::from_secs(2), to_bytes(stream.into_body(), 4096))
        .await
        .unwrap()
        .unwrap();
    assert!(std::str::from_utf8(&end).unwrap().contains("session-ended"));
    for cookie in [&member, &second] {
        assert_eq!(
            call(&router, "/api/settings", None, cookie, ORIGIN)
                .await
                .status(),
            401
        );
    }
    assert_eq!(
        read_json(&router, &owner, "/api/account").await["shared"]["revoked"],
        true
    );
    assert_eq!(
        sign_in(&router, &key, invited, "2", true).await.status(),
        401
    );
    let router = shared_app(&pool, &jwk, invitation()).await;
    assert_eq!(
        sign_in(&router, &key, invited, "2", true).await.status(),
        401
    );
    assert_eq!(
        sign_in(&router, &key, owner_email, "1", true)
            .await
            .status(),
        303
    );
}

#[tokio::test]
async fn pending_access_is_scoped_and_can_be_revoked_before_the_first_login() {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    let (key, jwk) = issuer();
    // Start with an already-linked owner, as on a pre-sharing deployment.
    auth().with_google(pool.clone(), None, None).await.unwrap();
    sqlx::query(
        "INSERT INTO google_owner(id,email,client_id,subject) VALUES(1,'owner@gmail.com',?,'1')",
    )
    .bind(CLIENT)
    .execute(&pool)
    .await
    .unwrap();
    let invite = invitation();
    let mut other = invite.clone();
    other.owner = sharing::fingerprint("https://other.example", CLIENT, "owner@gmail.com");
    let router = shared_app(&pool, &jwk, other).await;
    let member = "member@gmail.com";
    assert_eq!(
        sign_in(&router, &key, member, "2", true).await.status(),
        401
    );
    let router = shared_app(&pool, &jwk, invite.clone()).await;
    let owner = session(sign_in(&router, &key, "owner@gmail.com", "1", true).await);
    let path = "/api/account/revoke";
    assert_eq!(
        call(&router, path, Some(""), &owner, ORIGIN).await.status(),
        200
    );
    assert_eq!(
        call(&router, path, Some(""), &owner, ORIGIN).await.status(),
        200
    );
    let router = shared_app(&pool, &jwk, invite).await;
    assert_eq!(
        sign_in(&router, &key, member, "2", true).await.status(),
        401
    );
    assert_eq!(
        sign_in(&router, &key, "owner@gmail.com", "1", true)
            .await
            .status(),
        303
    );
}
