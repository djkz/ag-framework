//! Single-resource server. Every mutation and replay passes the same gate.
use super::*;
use axum::{
    Json, Router,
    extract::Path,
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect},
    routing::{get, post},
};
use std::future::Future;
use tokio_postgres::{NoTls, Transaction};
mod reader;
use reader::Plan;
pub use reader::Relation;
pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Db<'a> = Transaction<'a>;
pub struct Scope {
    pub actor: Uuid,
    pub target: Uuid,
}
pub struct Grant<'a, 'db, T> {
    db: &'a Db<'db>,
    scope: &'a Scope,
    change: T,
}
impl<'a, 'db, T> Grant<'a, 'db, T> {
    pub fn into_parts(self) -> (&'a Db<'db>, &'a Scope, T) {
        (self.db, self.scope, self.change)
    }
}

pub trait Store: Resource {
    const READ: &'static [Relation<Self::Atom>];
    fn persist(
        grant: Grant<'_, '_, Self::Change>,
    ) -> impl Future<Output = Result<Uuid, Error>> + Send;
}
async fn connect() -> Result<tokio_postgres::Client, Error> {
    let url = std::env::var("C1_DATABASE")?;
    let (db, connection) = tokio_postgres::connect(&url, NoTls).await?;
    tokio::spawn(async move {
        if let Err(e) = connection.await {
            eprintln!("Postgres {e}")
        }
    });
    Ok(db)
}

struct Session {
    id: Uuid,
    scope: Scope,
    permissions: serde_json::Value,
    refresh_at: tokio::time::Instant,
}
fn grants(scope: &str, write: bool) -> String {
    let (hold_terms, hold_subject) = if write {
        ("FOR SHARE", "FOR SHARE OF s,a")
    } else {
        ("", "")
    };
    // A clock boundary can change authority without a database write.
    let lifetime = if write {
        "0::bigint".to_owned()
    } else {
        format!(
            "ceil(1000 * extract(epoch FROM least(
          statement_timestamp()+interval '{MAX_SILENCE_SECS} seconds',
          (SELECT expires_at FROM sessions WHERE id=s.id),
          (SELECT min(edge) FROM timed_grants g,
            LATERAL (VALUES (g.starts_at),(g.ends_at)) AS edges(edge)
            WHERE g.actor=s.actor AND g.target=t.id AND edge>statement_timestamp())
          ) - statement_timestamp()))::bigint"
        )
    };
    format!(
        "SELECT s.id,s.actor,a.permissions || coalesce((
            SELECT jsonb_object_agg(term.atom,true) FROM (
                SELECT g.atom FROM timed_grants g WHERE g.actor=s.actor AND g.target=t.id
                 AND g.starts_at<=statement_timestamp() AND g.ends_at>statement_timestamp()
                 {hold_terms}
            ) term
         ), '{{}}'::jsonb) AS permissions, {lifetime} AS lifetime, t.id AS target, t.title {scope} {hold_subject}"
    )
}

fn workspace_grants() -> String {
    grants(
        "FROM signed_in s LEFT JOIN access a ON s.actor=a.actor
        LEFT JOIN targets t ON t.id=a.target
        WHERE s.token_hash=sha256(uuid_send($1)) AND s.name=$2",
        false,
    )
}

async fn authorize(
    tx: &Db<'_>,
    token: Option<Uuid>,
    alias: &str,
    target: Uuid,
    write: bool,
) -> Result<Option<Session>, Error> {
    let Some(token) = token else {
        return Ok(None);
    };
    let scope = "FROM signed_in s JOIN access a ON s.actor=a.actor
         JOIN targets t ON t.id=a.target
         WHERE s.token_hash=sha256(uuid_send($1)) AND s.name=$2 AND t.id=$3";
    // A queued writer must resolve expiring authority AFTER acquiring the desk.
    if write {
        let lock = format!("SELECT t.id {scope} FOR UPDATE OF t");
        if tx
            .query_opt(&lock, &[&token, &alias, &target])
            .await?
            .is_none()
        {
            return Ok(None);
        }
    }
    let now = tokio::time::Instant::now();
    let sql = grants(scope, write);
    Ok(tx
        .query_opt(&sql, &[&token, &alias, &target])
        .await?
        .map(|r| Session {
            id: r.get(0),
            scope: Scope {
                actor: r.get(1),
                target,
            },
            permissions: r.get(2),
            refresh_at: now + std::time::Duration::from_millis(r.get::<_, i64>(3).max(0) as u64),
        }))
}
fn cookie(headers: &HeaderMap) -> Option<Uuid> {
    headers
        .get("cookie")
        .and_then(|s| s.to_str().ok())
        .and_then(|cookies| {
            cookies
                .split(';')
                .find_map(|c| c.trim().strip_prefix("kit_session=")?.parse::<Uuid>().ok())
        })
}
async fn read<M: Store>(plan: &Plan, tx: &Db<'_>, s: &Session) -> Result<M, Error> {
    let r = tx
        .query_one(
            plan.projection.as_str(),
            &[&s.scope.target, &s.scope.actor, &s.permissions],
        )
        .await?;
    decode::<M>(r.try_get(0)?, s.permissions.clone())
}

fn decode<M: Store>(value: serde_json::Value, permissions: serde_json::Value) -> Result<M, Error> {
    let model: M = serde_json::from_value(value)?;
    if serde_json::to_value(model.permissions())? != permissions {
        return Err("projection permissions differ from the current scoped grant".into());
    }
    Ok(model)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Submission<C> {
    session: Uuid,
    target: Uuid,
    intent: Intent<C>,
}
async fn commit<M: Store>(
    plan: &Plan,
    token: Option<Uuid>,
    alias: &str,
    target: Uuid,
    body: Submission<M::Command>,
    minimal: bool,
) -> Result<Outcome<Option<M>, M::Refusal>, Error> {
    let mut db = connect().await?;
    let tx = db.transaction().await?;
    let Some(s) = authorize(&tx, token, alias, target, true).await? else {
        return Ok(Outcome::Forbidden);
    };
    if body.session != s.id || body.target != target {
        return Ok(Outcome::Forbidden);
    }
    let Intent { id, command } = body.intent;
    let data = serde_json::to_value(&command)?;
    let actor = s.scope.actor;
    let prior = tx
        .query_opt(
            "SELECT permissions,command,receipt FROM receipts
         WHERE actor=$1 AND target=$2 AND request=$3",
            &[&actor, &target, &id],
        )
        .await?;
    if let Some(old) = prior {
        if old.get::<_, serde_json::Value>(0) != s.permissions {
            return Ok(Outcome::Forbidden);
        }
        let model = if minimal {
            None
        } else {
            Some(read::<M>(plan, &tx, &s).await?)
        };
        if old.get::<_, serde_json::Value>(1) != data {
            return Ok(Outcome::Conflict { model });
        }
        return Ok(Outcome::Committed {
            receipt: old.get(2),
            model,
        });
    }
    let model = read::<M>(plan, &tx, &s).await?;
    let change = match decide(&model, &command) {
        Ok(change) => Grant {
            db: &tx,
            scope: &s.scope,
            change,
        },
        Err(reason) => {
            return Ok(Outcome::Rejected {
                reason,
                model: (!minimal).then_some(model),
            });
        }
    };
    let receipt = M::persist(change).await?;
    tx.execute("INSERT INTO receipts(actor,target,request,permissions,command,receipt) VALUES($1,$2,$3,$4,$5,$6)",&[&actor,&target,&id,&s.permissions,&data,&receipt]).await?;
    let model = if minimal {
        None
    } else {
        Some(read::<M>(plan, &tx, &s).await?)
    };
    tx.commit().await?;
    Ok(Outcome::Committed { receipt, model })
}

#[cfg(feature = "mcp")]
pub(crate) mod mcp;
#[cfg(feature = "mcp")]
pub use mcp::Tool;
mod account;
mod host;
mod live;
pub use host::serve;
