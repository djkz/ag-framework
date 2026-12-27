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
use tokio_postgres::Transaction;
mod aside;
mod blobs;
pub use blobs::{
    BlobDownload, BlobPolicy, BlobRead, BlobStore, ClaimedBlob, LocalBlobStore, sweep_staged,
};
mod codec;
mod followup;
pub use followup::{After, Trigger};
mod forms;
mod properties;
mod schema;
pub use schema::{Binding, Column, EnumBinding, Physical, Query, Writable, generate};
mod migrate;
pub use migrate::Migration;
mod port;
pub use port::{
    OutboxClaim, OutboxEvent, OutboxPhase, Pass, PortClient, PortSpec, PortWorker, Worker,
    WorkerSpec, outbox_proof, validate_outcome,
};
mod reader;
mod updates;
mod whose;
pub use properties::{Parameter, PgValue, Storage};
pub use reader::{Plan, Relation, ScopedPlan};
pub type Error = Box<dyn std::error::Error + Send + Sync>;
type Db<'a> = Transaction<'a>;
struct Scope {
    pub actor: Uuid,
    pub target: Uuid,
}
mod identity;
pub use identity::{Brand, Key, ReceiptCheck, RowField, RowTypes, StepGraph, cannot_read};
mod grant;
mod holds;
#[cfg(debug_assertions)]
mod trace;
mod writes;
pub use grant::{Admission, Declaration, FactSet, Grant, Guard, Load, Probe, Statements};
pub use holds::{Holds, check_plans, lock_order};
pub use writes::{Compiled, Match, Statement, ValueOf};

/// A conditional write can still lose its version check after admission.
/// Refused writes roll back and never receive a delivery receipt.
pub enum Write<R, K = Uuid> {
    Applied(K),
    Refused(R),
}
impl<R, K: Into<Uuid>> Write<R, K> {
    #[doc(hidden)]
    pub fn receipt(self) -> Write<R> {
        match self {
            Write::Applied(key) => Write::Applied(key.into()),
            Write::Refused(reason) => Write::Refused(reason),
        }
    }
}
/// Declares a write fence enforced statically at `Plan::compile` / `lock_order`
/// and dynamically in `Grant::write`.
///
/// Every command writing `writing` must first hold every table in `must_hold` in
/// the write's exact scope. When `parent` is `Some((parent_table, fk_col))`, the
/// command must lock `parent_table` before `lock_under(fk_col)` on each remaining
/// required table, matching the write's `fk_col` value.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Fence {
    pub writing: &'static str,
    pub must_hold: &'static [&'static str],
    pub parent: Option<(&'static str, &'static str)>,
}

pub trait Store: Resource {
    /// The app's schema, oldest change first.
    const MIGRATIONS: &'static [Migration];
    /// Its read views, as they are now. Never part of the history.
    const VIEWS: &'static str = "";
    const SCHEMA: &'static [Binding] = &[];
    /// Additional UUID producers that have no mounted row.
    fn keys() -> Vec<Key> {
        Vec::new()
    }
    /// Postgres ENUM types owned by this app, matched 1-for-1 against `pg_enum`.
    fn enums() -> Vec<EnumBinding> {
        Vec::new()
    }
    /// External stateless ports declared by this app, exported in `--plan` and
    /// checked for schema parity against `plugins/worker.ts`.
    fn ports() -> Vec<PortSpec> {
        Vec::new()
    }
    /// Rust-owned background workers and the Postgres tables they write, exported
    /// in `--plan` and surfaced in `ONTOLOGY.md`.
    const WORKERS: &'static [WorkerSpec] = &[];
    /// Outbox tables that receive engine-installed `AFTER INSERT` wake triggers.
    /// Strictly for wake triggers — does NOT authorize cross-workspace inserts.
    const OUTBOXES: &'static [&'static str] = &[];
    /// Explicit opt-in allowlist of `(table, crossing_table, crossing_col)` triples
    /// permitted to insert into a remote outbox table after locking a remote parent row.
    const ACROSS_OUTBOXES: &'static [(&'static str, &'static str, &'static str)] = &[];
    /// Explicit projection aliases mapping read-model list relation names
    /// to their canonical SQL base table.
    const RELATION_SOURCES: &'static [(&'static str, &'static str)] = &[];
    fn effect_table(relation: &'static str) -> &'static str {
        Self::RELATION_SOURCES
            .iter()
            .find_map(|&(alias, table)| (alias == relation).then_some(table))
            .unwrap_or(relation)
    }
    /// Periodic sweep interval in seconds for background workers and store consumers (1..=300).
    const SWEEP_SECS: u16 = 5;
    /// Write fences enforced statically across plans and dynamically in `Grant::write`.
    const FENCES: &'static [Fence] = &[];
    /// Opt-in flag enabling the trusted store's supervised `Store::consume` wake/sweep loop.
    const CONSUMES: bool = false;
    /// Trusted store-side consumer invoked in one short transaction per wake/sweep
    /// when `CONSUMES` is `true`.
    fn consume(_tx: &Transaction<'_>) -> impl Future<Output = Result<Pass, Error>> + Send {
        async { Ok(Pass::Idle) }
    }
    /// Optional per-atom grant rule metadata surfaced in `--plan`, synced to
    /// `c1_known_atoms(atom, rule)` by `./kit migrate`, and verified at startup.
    fn atom_grants() -> std::collections::BTreeMap<String, String> {
        std::collections::BTreeMap::new()
    }
    /// Optional per-atom tenant feature gate surfaced in `--plan`, synced to
    /// `c1_known_atoms(atom, feature)` by `./kit migrate`, and verified at startup.
    fn atom_features() -> std::collections::BTreeMap<String, String> {
        std::collections::BTreeMap::new()
    }
    /// Additional atoms owned by secondary read/portal surfaces sharing this schema
    /// (registered in `c1_known_atoms` during the single schema owner's `migrate`).
    fn extra_atoms() -> Vec<(String, String, String)> {
        Vec::new()
    }
    /// Canonical IANA business timezone for day-rollover detection and date views.
    const BUSINESS_TIMEZONE: &'static str = "America/Chicago";
    /// Native command input for the optional console. Authorization stays on the action.
    fn command_schema() -> Option<serde_json::Value> {
        None
    }
    /// Project the signed-in actor key for local checks using Action::on_row_as.
    const PROJECT_ACTOR: bool = false;
    /// Required database handoffs. The catalog verifies installation, walks verify effects.
    const TRIGGERS: &'static [Trigger] = &[];
    const READ: &'static [Relation<Self::Atom>];
    /// Key-scoped on-demand reads (never loaded into `Watch<M>` RAM).
    const SCOPED: &'static [ScopedPlan<Self::Atom>] = &[];
    /// Upload policies gating `POST /p/{alias}/{target}/blobs?policy={name}`.
    const BLOB_POLICIES: &'static [BlobPolicy<Self::Atom>] = &[];
    /// Scoped read views gating `GET /p/{alias}/{target}/blobs/{relation}/{id}`.
    const BLOB_READS: &'static [BlobRead<Self::Atom>] = &[];
}
/// The command chooses from a closed set of scoped statements.
pub trait Persist<M: Resource>: Effect<M> + Sized {
    type Steps: Statements;
    /// Refusal when a final write lost its predicate after the policy ran.
    const ON_MISS: Option<M::Refusal> = None;
    fn persist(
        self,
        grant: Grant<'_, '_, M, Self>,
    ) -> impl Future<Output = Result<Write<M::Refusal, <Self::Row as Keyed>::Key>, Error>> + Send;
}
mod pool;
use pool::connect;

struct Session {
    id: Uuid,
    scope: Scope,
    whole_atoms: Vec<String>,
    own_atoms: Vec<String>,
    group_owners: Vec<String>,
    refresh_at: tokio::time::Instant,
}
impl Session {
    fn new(
        id: Uuid,
        scope: Scope,
        whole_atoms: Vec<String>,
        mut own_atoms: Vec<String>,
        mut group_owners: Vec<String>,
        refresh_at: tokio::time::Instant,
    ) -> Self {
        own_atoms.retain(|a| !whole_atoms.contains(a));
        group_owners.retain(|entry| {
            entry
                .split_once(':')
                .is_some_and(|(a, _)| !whole_atoms.iter().any(|w| w == a))
        });
        Self {
            id,
            scope,
            whole_atoms,
            own_atoms,
            group_owners,
            refresh_at,
        }
    }
    fn holds(&self, atom: &str) -> bool {
        self.whole_atoms.iter().any(|a| a == atom)
            || self.own_atoms.iter().any(|a| a == atom)
            || self
                .group_owners
                .iter()
                .any(|entry| entry.split_once(':').is_some_and(|(a, _)| a == atom))
    }
    fn covers(&self, atom: &str, owner_id: Option<Uuid>) -> bool {
        if self.whole_atoms.iter().any(|a| a == atom) {
            return true;
        }
        let Some(owner) = owner_id else {
            return false;
        };
        if owner == self.scope.actor && self.own_atoms.iter().any(|a| a == atom) {
            return true;
        }
        let key = format!("{atom}:{owner}");
        self.group_owners.iter().any(|entry| entry == &key)
    }
    fn permissions<A: serde::de::DeserializeOwned + Ord>(&self) -> Result<Permissions<A>, Error> {
        permissions_from_atoms(&self.whole_atoms, &self.own_atoms, &self.group_owners)
    }
}
fn permissions_from_atoms<A: serde::de::DeserializeOwned + Ord>(
    whole: &[String],
    own: &[String],
    group_owners: &[String],
) -> Result<Permissions<A>, Error> {
    let mut map = std::collections::BTreeMap::new();
    for atom in own {
        if !whole.contains(atom) {
            let parsed: A = serde_json::from_value(serde_json::Value::String(atom.clone()))?;
            map.insert(parsed, policy::Reach::Own);
        }
    }
    let mut by_atom: std::collections::BTreeMap<&str, std::collections::BTreeSet<Uuid>> =
        std::collections::BTreeMap::new();
    for entry in group_owners {
        if let Some((atom, owner)) = entry.split_once(':')
            && !whole.iter().any(|w| w == atom)
        {
            let owner_id: Uuid = owner.parse()?;
            by_atom.entry(atom).or_default().insert(owner_id);
        }
    }
    for (atom, owners) in by_atom {
        let parsed: A = serde_json::from_value(serde_json::Value::String(atom.to_owned()))?;
        map.insert(parsed, policy::Reach::Owners(owners));
    }
    for atom in whole {
        let parsed: A = serde_json::from_value(serde_json::Value::String(atom.clone()))?;
        map.insert(parsed, policy::Reach::Whole);
    }
    Ok(Permissions::from_map(map))
}
fn grants(scope: &str, write: bool) -> String {
    let (hold_terms, hold_subject) = if write {
        ("FOR SHARE", "FOR SHARE OF s,a")
    } else {
        ("", "")
    };
    let feature_gate = "LEFT JOIN c1_known_atoms ka ON ka.atom=u.atom
      WHERE coalesce(ka.feature,'')=''
         OR EXISTS(SELECT 1 FROM target_features tf WHERE tf.target_id=t.id AND tf.feature=ka.feature)";
    // A clock boundary can change authority without a database write.
    let lifetime = format!(
        "ceil(1000 * extract(epoch FROM least(
          statement_timestamp()+interval '{MAX_SILENCE_SECS} seconds',
          (SELECT expires_at FROM sessions WHERE id=s.id),
          (SELECT min(edge) FROM timed_grants g,
            LATERAL (VALUES (g.starts_at),(g.ends_at)) AS edges(edge)
            WHERE g.actor=s.actor AND g.target=t.id AND edge>statement_timestamp())
          ) - statement_timestamp()))::bigint"
    );
    format!(
        "SELECT s.id,s.actor,
          ARRAY(
            SELECT DISTINCT u.atom FROM (
              SELECT 'read'::text AS atom WHERE a.read_reach='whole'
              UNION ALL
              SELECT atom FROM (SELECT aa.atom FROM access_atoms aa WHERE aa.actor=s.actor AND aa.target=t.id AND aa.reach='whole' {hold_terms}) aw
              UNION ALL
              SELECT atom FROM (SELECT ra.atom FROM user_roles ur JOIN role_atoms ra ON ra.role=ur.role WHERE ur.actor=s.actor AND ur.target=t.id AND ur.scope_group IS NULL AND ra.reach='whole' {hold_terms}) urw
              UNION ALL
              SELECT atom FROM (SELECT g.atom FROM timed_grants g WHERE g.actor=s.actor AND g.target=t.id
                AND g.starts_at<=statement_timestamp() AND g.ends_at>statement_timestamp() {hold_terms}) tg
            ) u
            {feature_gate}
            ORDER BY u.atom
          ) AS whole_atoms,
          ARRAY(
            SELECT DISTINCT u.atom FROM (
              SELECT 'read'::text AS atom WHERE a.read_reach='own'
              UNION ALL
              SELECT atom FROM (SELECT aa.atom FROM access_atoms aa WHERE aa.actor=s.actor AND aa.target=t.id AND aa.reach='own' {hold_terms}) ao
              UNION ALL
              SELECT atom FROM (SELECT ra.atom FROM user_roles ur JOIN role_atoms ra ON ra.role=ur.role WHERE ur.actor=s.actor AND ur.target=t.id AND ra.reach='own' {hold_terms}) uro
            ) u
            {feature_gate}
            ORDER BY u.atom
          ) AS own_atoms,
          ARRAY(
            SELECT DISTINCT u.atom || ':' || u.owner_id::text AS entry FROM (
              SELECT atom, owner_id FROM (
                SELECT aga.atom, gm.actor AS owner_id
                FROM access_group_atoms aga
                JOIN group_members gm ON gm.target_id=aga.target AND gm.group_id=aga.group_id
                WHERE aga.actor=s.actor AND aga.target=t.id {hold_terms}
              ) aga
              UNION ALL
              SELECT atom, owner_id FROM (
                SELECT ra.atom, gm.actor AS owner_id
                FROM user_roles ur
                JOIN role_atoms ra ON ra.role=ur.role
                JOIN group_members gm ON gm.target_id=ur.target AND gm.group_id=ur.scope_group
                WHERE ur.actor=s.actor AND ur.target=t.id AND ur.scope_group IS NOT NULL AND ra.reach='whole' {hold_terms}
              ) urg
            ) u
            {feature_gate}
            ORDER BY entry
          ) AS group_owners,
          {lifetime} AS lifetime, t.id AS target, t.title {scope} {hold_subject}"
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
    headers: &HeaderMap,
    alias: &str,
    target: Uuid,
    write: bool,
) -> Result<Option<Session>, Error> {
    authorize_token(tx, cookie(headers), alias, target, write).await
}
async fn authorize_token(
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
    let now = tokio::time::Instant::now();
    let sql = grants(scope, write);
    Ok(tx
        .query_opt(&sql, &[&token, &alias, &target])
        .await?
        .map(|r| {
            Session::new(
                r.get(0),
                Scope {
                    actor: r.get(1),
                    target,
                },
                r.get(2),
                r.get(3),
                r.get(4),
                now + std::time::Duration::from_millis(r.get::<_, i64>(5).max(0) as u64),
            )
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
async fn read<M: Store + crate::delta::Replicated>(
    plan: &Plan,
    tx: &Db<'_>,
    s: &Session,
) -> Result<(M, crate::Aside), Error> {
    let mut book = serde_json::Map::new();
    let frame = tx
        .query_one(&plan.frame, &[&s.scope.target, &s.scope.actor])
        .await?;
    book.insert("title".into(), serde_json::Value::String(frame.try_get(0)?));
    book.insert("actor".into(), serde_json::Value::String(frame.try_get(1)?));

    let mut access = serde_json::Map::new();
    for atom in &s.own_atoms {
        if !s.whole_atoms.contains(atom) {
            access.insert(atom.clone(), serde_json::Value::String("own".into()));
        }
    }
    let mut by_atom: std::collections::BTreeMap<&str, std::collections::BTreeSet<&str>> =
        std::collections::BTreeMap::new();
    for entry in &s.group_owners {
        if let Some((atom, owner)) = entry.split_once(':')
            && !s.whole_atoms.iter().any(|w| w == atom)
        {
            by_atom.entry(atom).or_default().insert(owner);
        }
    }
    for (atom, owners) in by_atom {
        access.insert(
            atom.to_owned(),
            serde_json::Value::Array(
                owners
                    .into_iter()
                    .map(|id| serde_json::Value::String(id.to_owned()))
                    .collect(),
            ),
        );
    }
    for atom in &s.whole_atoms {
        access.insert(atom.clone(), serde_json::Value::Bool(true));
    }
    book.insert("access".into(), serde_json::Value::Object(access));
    if M::PROJECT_ACTOR {
        book.insert(
            "actor_id".into(),
            serde_json::Value::String(s.scope.actor.to_string()),
        );
    }

    let args: [&(dyn tokio_postgres::types::ToSql + Sync); 5] = [
        &s.scope.target,
        &s.scope.actor,
        &s.whole_atoms,
        &s.own_atoms,
        &s.group_owners,
    ];
    for sql in &plan.details {
        if let Some(row) = tx.query_opt(sql, &args).await? {
            let serde_json::Value::Object(fields) =
                codec::row_to_json_skip(&row, 0, &["target_id", "owner_id", "sort_key"])?
            else {
                return Err("Expected object from detail read".into());
            };
            book.extend(fields);
        }
    }

    let results =
        futures_util::future::join_all(plan.lists.iter().map(|&(name, ref sql)| async move {
            let rows = tx.query(sql, &args).await?;
            let mut items = Vec::with_capacity(rows.len());
            for row in &rows {
                items.push(codec::row_to_json(row, 0)?);
            }
            Ok::<_, Error>((name, serde_json::Value::Array(items)))
        }))
        .await;
    for res in results {
        let (name, items) = res?;
        book.insert(name.to_owned(), items);
    }

    decode::<M>(
        serde_json::Value::Object(book),
        &s.whole_atoms,
        &s.own_atoms,
        &s.group_owners,
    )
}

fn decode<M: Store + crate::delta::Replicated>(
    value: serde_json::Value,
    whole_atoms: &[String],
    own_atoms: &[String],
    group_owners: &[String],
) -> Result<(M, crate::Aside), Error> {
    let (model, aside) = aside::decode::<M>(value)?;
    let expected = permissions_from_atoms::<M::Atom>(whole_atoms, own_atoms, group_owners)?;
    if *model.permissions() != expected {
        return Err("projection permissions differ from the current scoped grant".into());
    }
    Ok((model, aside))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Submission<C> {
    session: Uuid,
    target: Uuid,
    intent: Intent<C>,
}
/// Someone else changed what this decision rested on, or two transactions waited
/// for each other. Nothing was written, so decide again on what is there now.
fn lost_a_race(error: &Error) -> bool {
    use tokio_postgres::error::SqlState;
    let code = error
        .downcast_ref::<tokio_postgres::Error>()
        .and_then(|e| e.code());
    code == Some(&SqlState::T_R_SERIALIZATION_FAILURE)
        || code == Some(&SqlState::T_R_DEADLOCK_DETECTED)
}
async fn commit<M: Store + crate::delta::Replicated>(
    plan: &Plan,
    headers: HeaderMap,
    alias: String,
    target: Uuid,
    body: Submission<M::Command>,
    minimal: bool,
) -> Result<Outcome<Option<M>, M::Refusal>, Error> {
    commit_token(plan, cookie(&headers), &alias, target, body, minimal).await
}
async fn commit_token<M: Store + crate::delta::Replicated>(
    plan: &Plan,
    token: Option<Uuid>,
    alias: &str,
    target: Uuid,
    body: Submission<M::Command>,
    minimal: bool,
) -> Result<Outcome<Option<M>, M::Refusal>, Error> {
    let mut left = 3;
    loop {
        left -= 1;
        match decide(plan, token, alias, target, &body, minimal).await {
            Err(error) if left > 0 && lost_a_race(&error) => (),
            answer => return answer,
        }
    }
}
async fn decide<M: Store + crate::delta::Replicated>(
    plan: &Plan,
    token: Option<Uuid>,
    alias: &str,
    target: Uuid,
    body: &Submission<M::Command>,
    minimal: bool,
) -> Result<Outcome<Option<M>, M::Refusal>, Error> {
    let mut db = connect().await?;
    let tx = db.transaction().await?;
    let Some(s) = authorize_token(&tx, token, alias, target, true).await? else {
        return Ok(Outcome::Forbidden);
    };
    if body.session != s.id || body.target != target {
        return Ok(Outcome::Forbidden);
    }
    let Intent {
        id: request,
        command,
    } = &body.intent;
    let contract = plan
        .contracts
        .iter()
        .find(|c| c.action == command.name())
        .ok_or("No write plan")?;
    holds::names(&tx, target, request.0, contract).await?;
    let stored_cmd = command.redact_for_storage();
    let data = serde_json::to_value(&stored_cmd)?;
    let raw = serde_json::to_string(&data)?;
    let action_name = command.name();
    let actor = s.scope.actor;
    let prior = tx
        .query_opt(
            "SELECT action,command,command_sha256=sha256(convert_to($4,'UTF8')),receipt,version FROM receipts
         WHERE actor=$1 AND target=$2 AND request=$3",
            &[&actor, &target, &request.0, &raw],
        )
        .await?;
    if let Some(old) = prior {
        // Their own committed request, asked about again. Access was checked
        // above with today's grant. A change to it cannot undo the write.
        let model = if minimal {
            None
        } else {
            Some(read::<M>(plan, &tx, &s).await?.0)
        };
        if old.get::<_, String>(0) != action_name
            || !old.get::<_, bool>(2)
            || old.get::<_, serde_json::Value>(1) != data
        {
            return Ok(Outcome::Conflict { model });
        }
        return Ok(Outcome::Committed {
            receipt: old.get(3),
            model,
            version: old.get(4),
        });
    }
    let mut action = command.action();
    let landing = action.landing.take();
    // The row it changes is the second it stands on. A new one has only the first.
    let mut was = None;
    let permissions = s.permissions::<M::Atom>()?;
    if !minimal {
        tx.batch_execute("SAVEPOINT before_write").await?;
    }
    let initial_guards = action.guards().to_vec();
    let scoped_guards = initial_guards
        .iter()
        .copied()
        .map(|k| (s.scope.target, k))
        .collect();
    let mut admission = Admission {
        contract,
        fences: plan.fences,
        schema: M::SCHEMA,
        relation_sources: M::RELATION_SOURCES,
        guards: initial_guards,
        scoped_guards,
        scoped_sets: Vec::new(),
        across_targets: Vec::new(),
        held_probes: Vec::new(),
        db: &tx,
        scope: &s.scope,
        session: &s,
    };
    let held = match action.policy.possible(&permissions) {
        true => {
            grant::locked(
                &tx,
                &s,
                contract,
                action.guards(),
                &mut admission.across_targets,
                &mut admission.held_probes,
            )
            .await?
        }
        false => None,
    };
    // A permission or session can run out while this waited for its rows.
    if tokio::time::Instant::now() >= s.refresh_at {
        let now = authorize_token(&tx, token, alias, target, true).await?;
        if now.is_none_or(|now| {
            now.whole_atoms != s.whole_atoms
                || now.own_atoms != s.own_atoms
                || now.group_owners != s.group_owners
        }) {
            return Ok(Outcome::Forbidden);
        }
    }
    let decision = if let Some(rows) = held {
        was = rows.get(1).cloned();
        action
            .verified(&permissions, actor, rows, &mut admission)
            .await?
    } else {
        Err(M::DENIED)
    };
    let mut version = None;
    let result = match decision {
        Ok(change) => {
            version = M::Command::writes(&change);
            M::Command::persist(change, admission).await?
        }
        Err(reason) => Write::Refused(reason),
    };
    let receipt = match result {
        Write::Applied(id) => id,
        Write::Refused(reason) => {
            let model = if minimal {
                None
            } else {
                tx.batch_execute("ROLLBACK TO SAVEPOINT before_write")
                    .await?;
                Some(read::<M>(plan, &tx, &s).await?.0)
            };
            return Ok(Outcome::Rejected { reason, model });
        }
    };
    if let Some((check, sql)) = landing.zip(contract.landed.as_ref()) {
        let now = tx
            .query_opt(
                sql,
                &[
                    &target,
                    &actor,
                    &s.whole_atoms,
                    &s.own_atoms,
                    &s.group_owners,
                    &receipt,
                ],
            )
            .await?
            .ok_or("The saved row cannot be read back")?;
        let now = codec::row_to_json(&now, 0)?;
        check(was, now).map_err(|e| format!("{} {e}", contract.action))?;
    }
    tx.execute(
        "INSERT INTO receipts(actor,target,request,action,command,command_sha256,receipt,version)
         VALUES($1,$2,$3,$4,$5,sha256(convert_to($6,'UTF8')),$7,$8)",
        &[
            &actor,
            &target,
            &request.0,
            &action_name,
            &data,
            &raw,
            &receipt,
            &version,
        ],
    )
    .await?;
    let model = if minimal {
        None
    } else {
        Some(read::<M>(plan, &tx, &s).await?.0)
    };
    tx.commit().await?;
    Ok(Outcome::Committed {
        receipt,
        model,
        version,
    })
}

mod account;
mod host;
mod live;
#[cfg(feature = "mcp")]
mod mcp;
pub use host::{app_router, consume_once, serve, spawn_consumer};
#[cfg(feature = "mcp")]
pub use mcp::Tool;

/// Run engine + app migrations and install views/triggers in the current schema.
pub async fn migrate<M: Store>() -> Result<Vec<String>, Error> {
    let grants = M::atom_grants();
    let features = M::atom_features();
    let mut atoms: Vec<(String, String, String)> = M::ATOMS
        .iter()
        .map(|a| {
            let name = reader::atom(a)?;
            let rule = grants.get(&name).cloned().unwrap_or_default();
            let feature = features.get(&name).cloned().unwrap_or_default();
            Ok::<_, Error>((name, rule, feature))
        })
        .collect::<Result<_, _>>()?;
    for (name, rule, feature) in M::extra_atoms() {
        if !atoms.iter().any(|(a, _, _)| a == &name) {
            atoms.push((name, rule, feature));
        }
    }
    migrate::run(M::MIGRATIONS, M::VIEWS, M::OUTBOXES, &atoms).await
}

/// Verify that the current schema matches this Store's migrations and derived views.
pub async fn current<M: Store>() -> Result<(), Error> {
    migrate::current::<M>().await
}
