//! One listener per host. Hints select readers, never supply data or authority.
use super::*;
use axum::response::{IntoResponse, Response, Sse, sse::Event};
use futures_util::stream;
use serde_json::Value;
use std::collections::BTreeMap;
use std::{convert::Infallible, future::poll_fn, sync::Arc, time::Duration};
use tokio::{
    sync::broadcast,
    time::{Instant, sleep, timeout_at},
};
use tokio_postgres::AsyncMessage;

// None refreshes every subscriber, including after a gap or listener restart.
pub(super) type Feed = broadcast::Sender<Option<Uuid>>;
pub(super) fn start() -> Feed {
    let (feed, _) = broadcast::channel(128);
    let listener = feed.clone();
    tokio::spawn(async move {
        loop {
            if let Err(e) = listen(&listener).await {
                eprintln!("Postgres updates unavailable: {e}");
            }
            // While LISTEN is down this also supplies a periodic refresh.
            let _ = listener.send(None);
            sleep(Duration::from_secs(4)).await;
        }
    });
    feed
}

async fn listen(feed: &Feed) -> Result<(), Error> {
    let database = pool::database()?;
    let (db, mut connection) = tokio::time::timeout(
        Duration::from_secs(5),
        database.config.connect(database.tls.clone()),
    )
    .await??;
    // Drive the connection while LISTEN is being installed, then keep the client alive.
    let subscribe = async {
        let channel: String = db.query_one(
            "SELECT 'c1_' || md5(current_schema()) WHERE to_regprocedure('c1_wake()') IS NOT NULL", &[]
        ).await?.try_get(0)?;
        db.batch_execute(&format!("LISTEN {channel}")).await?;
        let _ = feed.send(None);
        std::future::pending::<Result<(), Error>>().await
    };
    let pump = async {
        while let Some(message) = poll_fn(|cx| connection.poll_message(cx)).await {
            if let AsyncMessage::Notification(n) = message? {
                let _ = feed.send(n.payload().parse().ok());
            }
        }
        Err("Postgres listener closed".into())
    };
    tokio::select! { result = subscribe => result, result = pump => result }
}

// Stamps are useful only alongside the exact authorized records they describe.
pub(super) struct Watch<M> {
    revision: Uuid,
    pub(super) data: Snapshot<Projection<M>>,
    actor: Uuid,
    targets: BTreeMap<Uuid, Value>,
    deadline: Instant,
}

pub(super) async fn snapshot<M: Store>(
    plan: &Plan,
    headers: &HeaderMap,
    alias: &str,
    target: Option<Uuid>,
    previous: Option<&Watch<M>>,
) -> Result<Option<Watch<M>>, Error> {
    let Some(target) = target else {
        let (Some(query), Some(token)) = (&plan.overview, cookie(headers)) else {
            return Ok(None);
        };
        let db = connect().await?;
        let now = Instant::now();
        let mut known = BTreeMap::new();
        let mut versions = Value::Null;
        if let Some(watch) = previous
            && let Projection::Across { workspaces } = &watch.data.model
        {
            versions = serde_json::to_value(&watch.targets)?;
            known.extend(workspaces.iter().map(|w| (w.target, &w.model)));
        }
        let rows = db.query(query, &[&token, &alias, &versions]).await?;
        let Some(first) = rows.first() else {
            return Ok(None);
        };
        let session = first.get("id");
        let first_actor = first.get("actor");
        let mut targets = BTreeMap::new();
        let mut deadline = now + Duration::from_secs(MAX_SILENCE_SECS.into());
        let mut workspaces = Vec::new();
        for row in rows {
            let millis = row.get::<_, i64>("lifetime").max(0) as u64;
            deadline = deadline.min(now + Duration::from_millis(millis));
            if !row.get::<_, bool>("admitted") {
                continue;
            }
            let target: Uuid = row.get("target");
            let version: Value = row.get("version");
            let model = match row.get("model") {
                Some(value) => decode::<M>(value, row.get("permissions"))?,
                None if versions.get(target.to_string()) == Some(&version) => (*known
                    .get(&target)
                    .ok_or("Missing workspace for unchanged revision")?)
                .clone(),
                None => return Err("Missing authorized projection".into()),
            };
            targets.insert(target, version);
            workspaces.push(Workspace { target, model });
        }
        if workspaces.is_empty() {
            return Ok(None);
        }
        return Ok(Some(Watch {
            actor: first_actor,
            targets,
            deadline,
            revision: Uuid::new_v4(),
            data: Snapshot {
                session,
                model: Projection::Across { workspaces },
            },
        }));
    };
    let mut db = connect().await?;
    let tx = db
        .build_transaction()
        .isolation_level(tokio_postgres::IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()
        .await?;
    let Some(s) = authorize(&tx, cookie(headers), alias, target, false).await? else {
        return Ok(None);
    };
    let model = read::<M>(plan, &tx, &s).await?;
    let session = s.id;
    Ok(Some(Watch {
        actor: s.scope.actor,
        targets: BTreeMap::from([(target, Value::Null)]),
        deadline: s.refresh_at,
        revision: Uuid::new_v4(),
        data: Snapshot {
            session,
            model: Projection::One(model),
        },
    }))
}

struct Subscription<M> {
    alias: String,
    target: Option<Uuid>,
    headers: HeaderMap,
    plan: Arc<Plan>,
    changes: broadcast::Receiver<Option<Uuid>>,
    current: Option<Watch<M>>,
}
impl<M> Subscription<M> {
    async fn wait(&mut self) -> bool {
        let Some(watch) = &self.current else {
            return false;
        };
        // Broad wakes, listener gaps and deadlines take a fresh snapshot.
        while let Ok(Ok(Some(id))) = timeout_at(watch.deadline, self.changes.recv()).await {
            if Instant::now() >= watch.deadline {
                return false;
            }
            if id == watch.actor || watch.targets.contains_key(&id) {
                return true;
            }
        }
        false
    }
}

pub(super) fn updates<M: Store + Screen>(
    plan: Arc<Plan>,
    feed: Feed,
    alias: String,
    target: Option<Uuid>,
    headers: HeaderMap,
) -> Response {
    // Subscribe before reading. Hold no transaction or database connection between updates.
    let sub = Subscription {
        plan,
        alias,
        headers,
        target,
        changes: feed.subscribe(),
        current: None,
    };
    let events = stream::unfold(Some(sub), |state| async move {
        let mut sub = state?;
        let reuse = sub.wait().await;
        // The statement sees all commits before its snapshot, even if one hint
        // covers a transaction that touched multiple workspaces.
        sub.changes = sub.changes.resubscribe();
        let previous = sub.current.as_ref().filter(|_| reuse);
        let fresh = snapshot::<M>(&sub.plan, &sub.headers, &sub.alias, sub.target, previous).await;
        let (update, next) = match fresh {
            Ok(Some(watch)) => {
                let revision = watch.revision;
                let update = sub
                    .current
                    .as_ref()
                    .and_then(|old| {
                        delta::between(&old.data, &watch.data).map(|edits| Refresh::Delta {
                            base: old.revision,
                            revision,
                            edits,
                        })
                    })
                    .unwrap_or_else(|| Refresh::Snapshot {
                        revision,
                        data: watch.data.clone(),
                    });
                sub.current = Some(watch);
                (update, Some(sub))
            }
            Ok(None) => (Refresh::Revoked, None),
            Err(error) => {
                eprintln!("Refresh failed: {error}");
                return None;
            }
        };
        let event = Event::default().json_data(update).ok()?;
        Some((Ok::<_, Infallible>(event), next))
    });
    (
        [("x-accel-buffering", "no")],
        Sse::new(events).keep_alive(Default::default()),
    )
        .into_response()
}
