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
    drop(db);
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
    let created = connect()
        .await?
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
pub(super) struct Menu {
    pub targets: Vec<(Uuid, String)>,
    pub overview: Option<&'static str>,
}
pub(super) async fn workspaces<M: Screen>(
    headers: &HeaderMap,
    name: &str,
) -> Result<Option<Menu>, Error> {
    workspaces_token::<M>(cookie(headers), name).await
}
pub(super) async fn workspaces_token<M: Screen>(
    token: Option<Uuid>,
    name: &str,
) -> Result<Option<Menu>, Error> {
    let Some(token) = token else {
        return Ok(None);
    };
    let db = connect().await?;
    let query = format!("{} ORDER BY t.title,t.id", workspace_grants());
    let rows = db.query(&query, &[&token, &name]).await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let mut menu = Menu {
        targets: Vec::new(),
        overview: None,
    };
    for row in rows {
        let Some(id) = row.get::<_, Option<Uuid>>("target") else {
            continue;
        };
        menu.targets.push((id, row.get("title")));
        if let Some(page) = M::COLLECTION {
            let whole: Vec<String> = row.get("whole_atoms");
            let own: Vec<String> = row.get("own_atoms");
            let group_owners: Vec<String> = row.get("group_owners");
            let grants: Permissions<M::Atom> = permissions_from_atoms(&whole, &own, &group_owners)?;
            if grants.holds(page.requires) {
                menu.overview = page.views.first().map(|view| view.title);
            }
        }
    }
    Ok(Some(menu))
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
