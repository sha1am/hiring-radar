//! One additional Google account can share the existing board. Membership
//! is outside user-editable search settings. A revoked invitation stays
//! revoked even if the same deployment configuration is loaded again.
use super::*;
use axum::Json;
use google::{Google, Owner};
use serde_json::json;

#[derive(Clone, sqlx::FromRow)]
pub(super) struct Member {
    invitation: String,
    pub email: Option<String>,
    subject: Option<String>,
    pub revoked: bool,
}

pub(super) fn fingerprint(origin: &str, client: &str, email: &str) -> String {
    let email = email.to_ascii_lowercase();
    hex::encode(Sha256::digest(format!("{origin}\n{client}\n{email}")))
}

impl Google {
    pub(super) async fn membership(
        &self,
        origin: &str,
        owner: &Owner,
    ) -> anyhow::Result<Option<Member>> {
        let Some(invite) = &self.invite else {
            return Ok(None);
        };
        if invite.owner != fingerprint(origin, &owner.client_id, &owner.email)
            || invite.member == invite.owner
            || invite.member.len() != 64
            || !invite.member.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Ok(None);
        }
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS google_members (
                invitation TEXT PRIMARY KEY, email TEXT, subject TEXT, revoked INTEGER NOT NULL,
                CHECK ((email IS NULL) = (subject IS NULL))
            )",
        )
        .execute(&self.pool)
        .await?;
        let saved = sqlx::query_as::<_, Member>(
            "SELECT invitation,email,subject,revoked FROM google_members WHERE invitation=?",
        )
        .bind(&invite.member)
        .fetch_optional(&self.pool)
        .await?;
        Ok(Some(saved.unwrap_or_else(|| Member {
            invitation: invite.member.clone(),
            email: None,
            subject: None,
            revoked: false,
        })))
    }

    async fn persist_member(&self, member: &Member) -> anyhow::Result<()> {
        // No upsert can un-revoke a row or replace a previously bound identity.
        let result = sqlx::query(
            "INSERT INTO google_members (invitation,email,subject,revoked) VALUES (?,?,?,?)
             ON CONFLICT(invitation) DO UPDATE SET revoked=excluded.revoked
             WHERE excluded.revoked=1 OR (google_members.revoked=0
             AND google_members.subject IS excluded.subject)",
        )
        .bind(&member.invitation)
        .bind(&member.email)
        .bind(&member.subject)
        .bind(member.revoked)
        .execute(&self.pool)
        .await?;
        anyhow::ensure!(result.rows_affected() == 1, "membership changed");
        self.checkpoint().await
    }

    /// After verifying the signature, hold the owner write lock until session
    /// issuance so a concurrent revocation cannot miss a new session.
    pub(super) async fn admit_member(
        &self,
        origin: &str,
        owner: &mut Owner,
        email: &str,
        subject: &str,
    ) -> anyhow::Result<bool> {
        if !owner.linked() || owner.subject.as_deref() == Some(subject) {
            return Ok(false);
        }
        let Some(member) = &mut owner.member else {
            return Ok(false);
        };
        if member.revoked || fingerprint(origin, &owner.client_id, email) != member.invitation {
            return Ok(false);
        }
        if let Some(bound) = &member.subject {
            return Ok(bound == subject
                && member
                    .email
                    .as_ref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(email)));
        }
        let mut linked = member.clone();
        linked.email = Some(email.to_ascii_lowercase());
        linked.subject = Some(subject.to_owned());
        self.persist_member(&linked).await?;
        *member = linked;
        Ok(true)
    }
}

pub(super) async fn account(
    State(auth): State<Auth>,
    Extension(role): Extension<Role>,
) -> Response {
    let guard = auth.owner.read().await;
    let owner = guard.as_ref().filter(|o| o.linked());
    let member = owner.and_then(|o| o.member.as_ref());
    let email = match role {
        Role::Owner => owner.map(|o| &o.email),
        Role::Member => member.and_then(|m| m.email.as_ref()),
    };
    let shared = member
        .filter(|_| role == Role::Owner)
        .map(|m| json!({"email":m.email, "revoked":m.revoked}));
    Json(json!({"role":role, "email":email, "shared":shared})).into_response()
}

pub(super) async fn revoke(State(auth): State<Auth>) -> Response {
    let Some(google) = &auth.google else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut guard = auth.owner.write().await;
    let Some(member) = guard
        .as_mut()
        .filter(|o| o.linked())
        .and_then(|o| o.member.as_mut())
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Fail closed locally even if the backup is unavailable. Allow retry.
    member.revoked = true;
    auth.sessions
        .lock()
        .unwrap()
        .active
        .retain(|_, s| s.role == Role::Owner);
    if google.persist_member(member).await.is_err() {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({
            "error":"Access blocked on this instance. Retry revocation to confirm it was backed up."
        }))).into_response();
    }
    Json(json!({"revoked":true})).into_response()
}
