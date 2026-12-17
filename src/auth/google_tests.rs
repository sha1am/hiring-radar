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
    let auth_state = auth().with_google(pool.clone(), None).await.unwrap();
    let google = auth_state.google.as_ref().unwrap();
    // The ephemeral issuer exists only inside this test. Production always uses
    // Google's fixed HTTPS endpoint, with redirects disabled.
    let secret = rsa::PrivateKey::new(&mut getrandom::SysRng, 2048)
        .unwrap()
        .to_pkcs1_der()
        .unwrap();
    let key = EncodingKey::from_rsa_der(secret.as_bytes());
    let mut jwk = Jwk::from_encoding_key(&key, Algorithm::RS256).unwrap();
    jwk.common.key_id = Some("fixture".into());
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
    let restarted = app(auth().with_google(pool, None).await.unwrap());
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
    let state = auth().with_google(pool, None).await.unwrap();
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
