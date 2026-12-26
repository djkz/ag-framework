//! One listener per host. A notification only says "look". The notes written
//! beside each change say which rows an open page has to read again.
use super::*;
use axum::response::{IntoResponse, Response, Sse, sse::Event};
use futures_util::stream;
use std::collections::{BTreeSet, VecDeque};
use std::{convert::Infallible, future::poll_fn, sync::Arc, time::Duration};
use tokio::{
    sync::broadcast,
    time::{Instant, sleep, timeout_at},
};
use tokio_postgres::AsyncMessage;

/// The workspace or person a change concerns. None: look, whoever you are.
pub(super) type Feed = broadcast::Sender<Option<Uuid>>;
pub(super) fn start(blobs: Option<Arc<dyn BlobStore>>) -> Feed {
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
    tokio::spawn(forget(blobs));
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

const KEEP: Duration = Duration::from_secs(600);
const STAGED_BLOB_TTL: Duration = Duration::from_secs(3600);
/// Remove notes once every page has long been able to see them. A slow
/// transaction holds the mark back, so its late notes are kept as well.
async fn forget(blobs: Option<Arc<dyn BlobStore>>) {
    let mut marks = VecDeque::new();
    loop {
        sleep(Duration::from_secs(60)).await;
        let round = async {
            let db = connect().await?;
            let mark: String = db
                .query_one("SELECT pg_snapshot_xmin(pg_current_snapshot())::text", &[])
                .await?
                .get(0);
            marks.push_back((Instant::now(), mark));
            let mut old = None;
            while marks.front().is_some_and(|(at, _)| at.elapsed() >= KEEP) {
                old = marks.pop_front();
            }
            if let Some((_, mark)) = old {
                db.execute("DELETE FROM c1_log WHERE xid < ($1::text)::xid8", &[&mark])
                    .await?;
            }
            if let Some(store) = blobs.clone() {
                let _ = blobs::sweep_staged(&**db, store, STAGED_BLOB_TTL).await?;
            }
            Ok::<_, Error>(())
        };
        if let Err(e) = round.await {
            eprintln!("Old change notes were kept: {e}");
        }
    }
}

/// What one page holds, and exactly which commits that already includes.
pub(super) struct Watch<M> {
    revision: Uuid,
    pub(super) data: Snapshot<Projection<M>>,
    actor: Uuid,
    targets: BTreeSet<Uuid>,
    /// Workspaces these are connected to. A change there may show here.
    heard: BTreeSet<Uuid>,
    seen: String,
    // Some reads depend on the date.
    day: String,
    read_at: Instant,
    deadline: Instant,
}

async fn begin(db: &mut tokio_postgres::Client) -> Result<Db<'_>, Error> {
    Ok(db
        .build_transaction()
        .isolation_level(tokio_postgres::IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()
        .await?)
}
async fn moment(tx: &Db<'_>, tz: &str) -> Result<(String, String), Error> {
    let row = tx
        .query_one(
            "SELECT pg_current_snapshot()::text, (statement_timestamp() AT TIME ZONE $1)::date::text",
            &[&tz],
        )
        .await?;
    Ok((row.get(0), row.get(1)))
}

async fn whole<M: Store + Screen>(
    plan: &Plan,
    tx: &Db<'_>,
    s: Session,
    release: Option<&str>,
) -> Result<Watch<M>, Error> {
    let read_at = Instant::now();
    let (seen, day) = moment(tx, M::BUSINESS_TIMEZONE).await?;
    let (model, aside) = read::<M>(plan, tx, &s).await?;
    Ok(Watch {
        actor: s.scope.actor,
        targets: BTreeSet::from([s.scope.target]),
        heard: plan.updates.heard(tx, s.scope.target).await?,
        seen,
        day,
        read_at,
        deadline: s.refresh_at,
        revision: Uuid::new_v4(),
        data: Snapshot {
            session: s.id,
            model: Projection::One(model),
            aside,
            release: release.map(str::to_owned),
        },
    })
}

pub(super) async fn snapshot<M: Store + Screen>(
    plan: &Plan,
    headers: &HeaderMap,
    alias: &str,
    target: Option<Uuid>,
    release: Option<&str>,
) -> Result<Option<Watch<M>>, Error> {
    let Some(target) = target else {
        return across(plan, headers, alias, None, release).await;
    };
    let mut db = connect().await?;
    let tx = begin(&mut db).await?;
    let Some(s) = authorize(&tx, headers, alias, target, false).await? else {
        return Ok(None);
    };
    whole(plan, &tx, s, release).await.map(Some)
}

async fn across<M: Store + Screen>(
    plan: &Plan,
    headers: &HeaderMap,
    alias: &str,
    previous: Option<&Watch<M>>,
    release: Option<&str>,
) -> Result<Option<Watch<M>>, Error> {
    let (Some(query), Some(requires), Some(token)) =
        (&plan.overview, &plan.requires, cookie(headers))
    else {
        return Ok(None);
    };
    let now = Instant::now();
    let mut db = connect().await?;
    let tx = begin(&mut db).await?;
    let (seen, day) = moment(&tx, M::BUSINESS_TIMEZONE).await?;
    let rows = tx.query(query, &[&token, &alias]).await?;
    let Some(first) = rows.first() else {
        return Ok(None);
    };
    let (session, actor): (Uuid, Uuid) = (first.get("id"), first.get("actor"));
    let prior = previous.filter(|w| {
        w.data.session == session
            && w.actor == actor
            && w.day == day
            && !w.seen.is_empty()
            && w.read_at.elapsed() <= KEEP / 2
            && w.data.aside.is_empty()
    });
    let prior_workspaces = prior.and_then(|w| match &w.data.model {
        Projection::Across { workspaces } => Some(workspaces.as_slice()),
        Projection::One(_) => None,
    });
    let mut targets = BTreeSet::new();
    let mut deadline = now + Duration::from_secs(MAX_SILENCE_SECS.into());
    let mut workspaces = Vec::new();
    let mut aside = crate::Aside::default();
    for row in rows {
        // Even an excluded workspace can supply the next grant deadline.
        let millis = row.get::<_, i64>("lifetime").max(0) as u64;
        deadline = deadline.min(now + Duration::from_millis(millis));
        let whole_atoms: Vec<String> = row.get("whole_atoms");
        let own_atoms: Vec<String> = row.get("own_atoms");
        let group_owners: Vec<String> = row.get("group_owners");
        if let Some(target) = row.get::<_, Option<Uuid>>("target") {
            let s = Session::new(
                session,
                Scope { actor, target },
                whole_atoms,
                own_atoms,
                group_owners,
                deadline,
            );
            if s.holds(requires) {
                targets.insert(target);
                let reused = if let (Some(prev), Some(list)) = (prior, prior_workspaces)
                    && let Some(old) = list.iter().find(|w| w.target == target)
                    && *old.model.permissions() == s.permissions::<M::Atom>()?
                    && let Some(needs) = plan.updates.since(&tx, &s, &prev.seen).await?
                    && needs.lists.is_empty()
                    && needs.rows.is_empty()
                {
                    Some(old.model.clone())
                } else {
                    None
                };
                let model = match reused {
                    Some(model) => model,
                    None => {
                        let (model, left) = read::<M>(plan, &tx, &s).await?;
                        aside.join(left);
                        model
                    }
                };
                workspaces.push(Workspace { target, model });
            }
        }
    }
    Ok((!workspaces.is_empty()).then(|| Watch {
        actor,
        targets,
        heard: BTreeSet::new(),
        seen,
        day,
        read_at: now,
        deadline,
        revision: Uuid::new_v4(),
        data: Snapshot {
            session,
            model: Projection::Across { workspaces },
            aside,
            release: release.map(str::to_owned),
        },
    }))
}

struct Subscription<M> {
    alias: String,
    target: Option<Uuid>,
    headers: HeaderMap,
    plan: Arc<Plan>,
    release: Option<Arc<str>>,
    changes: broadcast::Receiver<Option<Uuid>>,
    current: Option<Watch<M>>,
    #[cfg(debug_assertions)]
    trace: trace::Page,
}
type Update<M> = Refresh<Projection<M>>;
impl<M: Store + Screen> Subscription<M> {
    /// Return for a change that may concern this page, or when it is time to speak.
    async fn wait(&mut self) {
        let Some(watch) = &self.current else { return };
        while let Ok(Ok(hint)) = timeout_at(watch.deadline, self.changes.recv()).await {
            if Instant::now() >= watch.deadline
                || hint.is_none_or(|id| {
                    id == watch.actor || watch.targets.contains(&id) || watch.heard.contains(&id)
                })
            {
                break;
            }
        }
        // The read that follows sees every commit announced so far. A later
        // announcement of one of them finds nothing new.
        while !matches!(
            self.changes.try_recv(),
            Err(broadcast::error::TryRecvError::Empty | broadcast::error::TryRecvError::Closed)
        ) {}
    }

    async fn next(&mut self) -> Result<Update<M>, Error> {
        loop {
            self.wait().await;
            if let (Some(watch), Some(target)) = (&mut self.current, self.target) {
                let mut db = connect().await?;
                let tx = begin(&mut db).await?;
                let Some(s) = authorize(&tx, &self.headers, &self.alias, target, false).await?
                else {
                    return Ok(Refresh::Revoked);
                };
                let due = Instant::now() >= watch.deadline;
                let refresh_at = s.refresh_at;
                let was = watch.data.aside.clone();
                let found = watch.follow(&self.plan, &tx, &s).await?;
                #[cfg(debug_assertions)]
                self.trace
                    .check(&self.plan, &tx, &s, found.as_ref(), &watch.data.model)
                    .await?;
                if let Some((edits, needs)) = found {
                    let aside = (was != watch.data.aside).then(|| watch.data.aside.clone());
                    let touched: Vec<String> =
                        needs.touched.into_iter().map(str::to_owned).collect();
                    if edits.is_empty() && aside.is_none() && touched.is_empty() && !due {
                        watch.deadline = watch.deadline.min(refresh_at);
                        continue;
                    }
                    let base = std::mem::replace(&mut watch.revision, Uuid::new_v4());
                    watch.deadline = refresh_at;
                    return Ok(Refresh::Delta {
                        base,
                        revision: watch.revision,
                        edits,
                        aside,
                        touched,
                    });
                }
                let fresh = whole(&self.plan, &tx, s, self.release.as_deref()).await?;
                return Ok(self.replace(fresh));
            }
            let fresh = match self.target {
                Some(target) => {
                    snapshot(
                        &self.plan,
                        &self.headers,
                        &self.alias,
                        Some(target),
                        self.release.as_deref(),
                    )
                    .await?
                }
                None => {
                    across(
                        &self.plan,
                        &self.headers,
                        &self.alias,
                        self.current.as_ref(),
                        self.release.as_deref(),
                    )
                    .await?
                }
            };
            let Some(fresh) = fresh else {
                return Ok(Refresh::Revoked);
            };
            #[cfg(debug_assertions)]
            self.trace.read("book", "");
            return Ok(self.replace(fresh));
        }
    }

    fn replace(&mut self, fresh: Watch<M>) -> Update<M> {
        let revision = fresh.revision;
        let update = self
            .current
            .as_ref()
            .and_then(|old| {
                delta::between(&old.data, &fresh.data).map(|edits| Refresh::Delta {
                    base: old.revision,
                    revision,
                    edits,
                    aside: (old.data.aside != fresh.data.aside).then(|| fresh.data.aside.clone()),
                    touched: self.plan.scoped.keys().map(|k| (*k).to_owned()).collect(),
                })
            })
            .unwrap_or_else(|| Refresh::Snapshot {
                revision,
                data: fresh.data.clone(),
            });
        self.current = Some(fresh);
        update
    }
}

/// The edits, and what was read to find them.
pub(super) type Found = (Vec<RowEdit>, updates::Needs);
impl<M: Store + Screen> Watch<M> {
    /// Bring the held book up to this transaction. None: it has to be read whole.
    async fn follow(
        &mut self,
        plan: &Plan,
        tx: &Db<'_>,
        s: &Session,
    ) -> Result<Option<Found>, Error> {
        let Projection::One(model) = &self.data.model else {
            return Ok(None);
        };
        let (seen, day) = moment(tx, M::BUSINESS_TIMEZONE).await?;
        if s.id != self.data.session
            || s.scope.actor != self.actor
            || *model.permissions() != s.permissions::<M::Atom>()?
            || day != self.day
            // Older notes may be gone.
            || self.read_at.elapsed() > KEEP / 2
        {
            return Ok(None);
        }
        let Some(needs) = plan.updates.since(tx, s, &self.seen).await? else {
            return Ok(None);
        };
        let read_at = Instant::now();
        let mut aside = self.data.aside.clone();
        let found = plan.updates.apply(tx, s, model, &needs, &mut aside).await?;
        let Some((model, edits)) = found else {
            return Ok(None);
        };
        self.data.model = Projection::One(model);
        self.data.aside = aside;
        self.heard = plan.updates.heard(tx, s.scope.target).await?;
        (self.seen, self.read_at) = (seen, read_at);
        Ok(Some((edits, needs)))
    }
}

pub(super) fn updates<M: Store + Screen>(
    plan: Arc<Plan>,
    feed: Feed,
    alias: String,
    target: Option<Uuid>,
    headers: HeaderMap,
    release: Option<Arc<str>>,
) -> Response {
    // Subscribe before reading. Hold no transaction or database connection between updates.
    let sub = Subscription::<M> {
        plan,
        release,
        alias,
        headers,
        target,
        changes: feed.subscribe(),
        current: None,
        #[cfg(debug_assertions)]
        trace: trace::Page::open(),
    };
    let events = stream::unfold(Some(sub), |state| async move {
        let mut sub = state?;
        let update = match sub.next().await {
            Ok(update) => update,
            Err(error) => {
                eprintln!("Refresh failed: {error}");
                return None;
            }
        };
        let event = Event::default().json_data(&update).ok()?;
        Some((
            Ok::<_, Infallible>(event),
            (!matches!(update, Refresh::Revoked)).then_some(sub),
        ))
    });
    (
        [("x-accel-buffering", "no")],
        Sse::new(events).keep_alive(Default::default()),
    )
        .into_response()
}
