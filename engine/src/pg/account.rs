//! Loopback password login. A session identifies one actor and grants no targets.
use super::*;
use argon2::{Argon2, PasswordHash, PasswordVerifier};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Login {
    username: String,
    password: String,
}

pub(super) async fn sign_in(
    Login { username, password }: Login,
) -> Result<Option<(String, Uuid)>, Error> {
    let name = username.trim();
    if !valid(name) || password.is_empty() || password.len() > 256 {
        return Ok(None);
    }
    let db = connect().await?;
    let Some(row) = db
        .query_opt(
            "SELECT id,password_hash FROM actors WHERE name=$1 AND password_hash IS NOT NULL",
            &[&name],
        )
        .await?
    else {
        return Ok(None);
    };
    let actor: Uuid = row.get(0);
    let hash: String = row.get(1);
    let verified = tokio::task::spawn_blocking(move || {
        PasswordHash::new(&hash).is_ok_and(|parsed| {
            Argon2::default()
                .verify_password(password.as_bytes(), &parsed)
                .is_ok()
        })
    })
    .await?;
    if !verified {
        return Ok(None);
    }
    let token = Uuid::new_v4();
    let created = db
        .execute(
            "INSERT INTO sessions(actor,token_hash)
         SELECT id,sha256(uuid_send($1)) FROM actors WHERE id=$2 AND password_hash=$3",
            &[&token, &actor, &row.get::<_, String>(1)],
        )
        .await?;
    Ok((created == 1).then(|| (name.to_owned(), token)))
}

pub(super) fn valid(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}
pub(super) async fn workspaces(
    headers: &HeaderMap,
    name: &str,
) -> Result<Option<Vec<(Uuid, String)>>, Error> {
    let Some(token) = cookie(headers) else {
        return Ok(None);
    };
    let db = connect().await?;
    let rows = db.query(
        "SELECT t.id,t.title FROM signed_in s LEFT JOIN access a ON a.actor=s.actor
        LEFT JOIN targets t ON t.id=a.target WHERE s.token_hash=sha256(uuid_send($1)) AND s.name=$2 ORDER BY t.title,t.id",
        &[&token,&name],
    ).await?;
    if rows.is_empty() {
        return Ok(None);
    }
    Ok(Some(
        rows.into_iter()
            .filter_map(|r| Some((r.get::<_, Option<Uuid>>(0)?, r.get(1))))
            .collect(),
    ))
}
pub(super) async fn sign_out(headers: &HeaderMap, name: &str) -> Result<(), Error> {
    if let Some(token) = cookie(headers) {
        connect()
            .await?
            .execute(
                "DELETE FROM sessions s USING actors u
             WHERE s.actor=u.id AND u.name=$1 AND s.token_hash=sha256(uuid_send($2))",
                &[&name, &token],
            )
            .await?;
    }
    Ok(())
}
