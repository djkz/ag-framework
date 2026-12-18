//! One listener per host. Hints select readers, never supply data or authority.
use super::*;
use axum::response::{IntoResponse, Response, Sse, sse::Event};
use futures_util::stream;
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
    let (db, mut connection) =
        tokio_postgres::connect(&std::env::var("C1_DATABASE")?, NoTls).await?;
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

pub(super) async fn snapshot<M: Store>(
    plan: &Plan,
    headers: &HeaderMap,
    alias: &str,
    target: Uuid,
) -> Result<Option<(Session, Snapshot<M>)>, Error> {
    let mut db = connect().await?;
    let tx = db
        .build_transaction()
        .isolation_level(tokio_postgres::IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()
        .await?;
    let Some(s) = authorize(&tx, headers, alias, target, false).await? else {
        return Ok(None);
    };
    let model = read::<M>(plan, &tx, &s).await?;
    let session = s.id;
    Ok(Some((s, Snapshot { session, model })))
}

struct Subscription {
    alias: String,
    target: Uuid,
    headers: HeaderMap,
    plan: Arc<Plan>,
    changes: broadcast::Receiver<Option<Uuid>>,
    next: Option<(Uuid, Instant)>,
}
impl Subscription {
    async fn wait(&mut self) {
        let Some((actor, deadline)) = self.next else {
            return;
        };
        // Unrelated desks can stay asleep. A lagged receiver must reload.
        while let Ok(Ok(Some(id))) = timeout_at(deadline, self.changes.recv()).await {
            if id == actor || id == self.target || Instant::now() >= deadline {
                break;
            }
        }
    }
}

pub(super) fn updates<M: Store>(
    plan: Arc<Plan>,
    feed: Feed,
    alias: String,
    target: Uuid,
    headers: HeaderMap,
) -> Response {
    // Subscribe before reading. Hold no transaction or database connection between updates.
    let sub = Subscription {
        plan,
        alias,
        headers,
        target,
        changes: feed.subscribe(),
        next: None,
    };
    let events = stream::unfold(Some(sub), |sub| async move {
        let mut sub = sub?;
        sub.wait().await;
        // A single new snapshot covers every commit already queued.
        sub.changes = sub.changes.resubscribe();
        let (update, next) =
            match snapshot::<M>(&sub.plan, &sub.headers, &sub.alias, sub.target).await {
                Ok(Some((s, snap))) => {
                    sub.next = Some((s.scope.actor, s.refresh_at));
                    (Refresh::Snapshot(snap), Some(sub))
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
