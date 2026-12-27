//! Integration & unit tests for:
//! - Single-owner atomic schema migrations (dropping dependent & removed `read_*` views cleanly)
//! - `Worker::drain_outbox` composite `(target_id, id)` + non-tx `prepare` 2-tx `OutboxPhase` helper
//! - `#[versioned(Book, Row, retired)]` soft-delete observation derive
//! - `Action::check` read-only admission helper
use c1::{
    Action, Actions, Effect, Keyed, Observation, Operation, Page, Permissions, Policy, Port,
    PortOutcome, Reach, Replicated, Resource, RowVersion, Rows, Screen, Versioned,
    pg::{
        Binding, EnumBinding, Error, Grant, Migration, OutboxClaim, OutboxPhase, Persist,
        PortClient, PortSpec, Relation, Store, Worker, WorkerSpec, Writable, Write,
    },
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

macro_rules! id {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        struct $name(Uuid);
        impl From<Uuid> for $name {
            fn from(id: Uuid) -> Self {
                Self(id)
            }
        }
        impl From<$name> for Uuid {
            fn from(id: $name) -> Self {
                id.0
            }
        }
        impl c1::pg::Storage for $name {
            type Stored = Uuid;
            fn to_stored(&self) -> Result<Uuid, Error> {
                Ok(self.0)
            }
        }
    };
}

id!(ItemId);

// ============================================================================
// 1. Soft-delete derive `#[versioned(Book, Row, retired)]` + `Action::check`
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum DemoAtom {
    Read,
    Edit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum DemoRefusal {
    Denied,
    Stale,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Keyed)]
struct DemoItem {
    id: ItemId,
    name: String,
    version: i32,
    retired: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RetireDemoItem {
    id: ItemId,
    version: i32,
}

#[derive(Debug, PartialEq, Eq, Serialize, Versioned)]
#[versioned(DemoBook, DemoItem, retired)]
struct RetireDemoItemChange {
    id: ItemId,
    version: RowVersion,
    retired: bool,
}

impl Operation<DemoBook> for RetireDemoItem {
    type Change = RetireDemoItemChange;
    const SUBMIT: c1::form::Submit = c1::form::Submit::Current;
    fn bind(&self) -> Action<'_, DemoBook, RetireDemoItemChange> {
        Action::on_row::<DemoItem>(
            self.id,
            "Retire item",
            Policy::Whole(&[DemoAtom::Edit]),
            |item: &DemoItem| {
                if item.version != self.version {
                    return Err(DemoRefusal::Stale);
                }
                Ok(RetireDemoItemChange {
                    id: item.id,
                    version: RowVersion::of(item.version),
                    retired: true,
                })
            },
        )
    }
}

c1::statements! {
    enum RetireDemoSteps {
        @guards DemoBook { Item: DemoItem }
        Retire { id: ItemId, version: RowVersion, retired: bool } =>
            owner_db::items::update().versioned().from_the_row(),
    }
}

impl Persist<DemoBook> for RetireDemoItemChange {
    type Steps = RetireDemoSteps;
    async fn persist(
        self,
        g: Grant<'_, '_, DemoBook, Self>,
    ) -> Result<Write<DemoRefusal, ItemId>, Error> {
        g.finish(RetireDemoSteps::Retire {
            id: self.id,
            version: self.version,
            retired: self.retired,
        })
        .await
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Actions)]
#[serde(rename_all = "snake_case")]
#[actions(DemoBook)]
enum DemoCommand {
    Retire(RetireDemoItem),
}

#[derive(Clone, PartialEq, Serialize, Deserialize, Replicated)]
#[reads]
struct DemoBook {
    title: String,
    actor: String,
    access: Permissions<DemoAtom>,
    #[list]
    items: Rows<DemoItem>,
}

impl Resource for DemoBook {
    type Atom = DemoAtom;
    type Command = DemoCommand;
    type Change = Change;
    type Refusal = DemoRefusal;
    const NAME: &'static str = "demo_retired";
    const DENIED: DemoRefusal = DemoRefusal::Denied;
    const SEES: DemoAtom = DemoAtom::Read;
    const ATOMS: &'static [DemoAtom] = &[DemoAtom::Read, DemoAtom::Edit];
    fn permissions(&self) -> &Permissions<DemoAtom> {
        &self.access
    }
}

impl Screen for DemoBook {
    const SECTION: &'static str = "Demo";
    fn page(&self) -> Page<c1::Form<DemoCommand>> {
        Page::new(&self.title)
    }
    fn refusal(_: &DemoRefusal) -> &'static str {
        "Refused"
    }
}

#[test]
fn versioned_retired_observes_disappeared_row_and_action_check_runs_admission() {
    let item_id = ItemId(Uuid::from_u128(10));
    let other_id = ItemId(Uuid::from_u128(11));
    let book: DemoBook = serde_json::from_value(serde_json::json!({
        "title": "Test",
        "actor": "Alice",
        "access": { "read": true, "edit": true },
        "items": [{ "id": item_id, "name": "Corn", "version": 2, "retired": false }]
    }))
    .unwrap();

    // Action::check runs the exact read-only admission check on a resident model.
    let ok_cmd = RetireDemoItem {
        id: item_id,
        version: 2,
    };
    let change = ok_cmd
        .bind()
        .check(&book)
        .expect("Action::check must admit valid retirement");
    assert_eq!(change.id, item_id);
    assert!(change.retired);

    let stale_cmd = RetireDemoItem {
        id: item_id,
        version: 1,
    };
    assert_eq!(stale_cmd.bind().check(&book), Err(DemoRefusal::Stale));

    let mut read_only = book.clone();
    read_only.access = Permissions::from_map(BTreeMap::from([(DemoAtom::Read, Reach::Whole)]));
    assert_eq!(ok_cmd.bind().check(&read_only), Err(DemoRefusal::Denied));

    // While the row is still present at version 2, observe returns Waiting.
    assert_eq!(change.observe(&book, item_id), Observation::Waiting);

    // Predicted book has version 3 & retired = true -> Applied.
    let predicted = change.predict(&book).expect("predict updates row");
    assert_eq!(change.observe(&predicted, item_id), Observation::Applied);

    // Once `WHERE NOT retired` removes the row from the view (locate == None),
    // `#[versioned(Book, Row, retired)]` observes `Observation::Applied` when `self.retired == true`!
    let after_filter: DemoBook = serde_json::from_value(serde_json::json!({
        "title": "Test",
        "actor": "Alice",
        "access": { "read": true, "edit": true },
        "items": []
    }))
    .unwrap();
    assert_eq!(change.observe(&after_filter, item_id), Observation::Applied);
    // If retired == false, disappearance must return Mismatch (never false Applied).
    let unretire = RetireDemoItemChange {
        id: item_id,
        version: RowVersion::of(2),
        retired: false,
    };
    assert_eq!(
        unretire.observe(&after_filter, item_id),
        Observation::Mismatch
    );
    // A mismatched receipt ID still returns Mismatch even when locate == None.
    assert_eq!(
        change.observe(&after_filter, other_id),
        Observation::Mismatch
    );
}

// ============================================================================
// 2. Single-Owner Atomic Migration (View Cleanup + Table Drop) + `Worker::drain_outbox`
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, c1::fsm::Finite)]
#[serde(rename_all = "snake_case")]
enum OwnerStatus {
    Open,
    Closed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct TestOutboxInput {
    mode: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct TestOutboxOutput {
    receipt: String,
}

struct TestOutboxPort;
impl Port for TestOutboxPort {
    const NAME: &'static str = "test.outbox";
    type Input = TestOutboxInput;
    type Output = TestOutboxOutput;
}

mod owner_db {
    use c1::pg::Column;
    c1::pg_table!(table items {
        target_id: ("uuid", true, Some("targets")),
        id: ("uuid", true, None),
        name: ("text", true, None),
        version: ("integer", true, None),
        retired: ("boolean", true, None),
    });
    c1::pg_table!(table outbox_jobs {
        target_id: ("uuid", true, Some("targets")),
        id: ("uuid", true, None),
        mode: ("text", true, None),
        phase: ("text", true, None),
        receipt: ("text", false, None),
    });
    c1::pg_table!(view read_items {
        target_id: ("uuid", false, None),
        sort_key: ("text", false, None),
        id: ("uuid", false, None),
        name: ("text", false, None),
        version: ("integer", false, None),
        retired: ("boolean", false, None),
    });
    pub const SCHEMA: &[c1::pg::Binding] =
        &[items::BINDING, outbox_jobs::BINDING, read_items::BINDING];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum OwnerAtom {
    Read,
}

#[derive(Clone, PartialEq, Serialize, Deserialize, Replicated)]
#[reads]
struct OwnerBookV1 {
    title: String,
    actor: String,
    access: Permissions<OwnerAtom>,
    #[list]
    items: Rows<DemoItem>,
}

impl Resource for OwnerBookV1 {
    type Atom = OwnerAtom;
    type Command = c1::NoAction;
    type Change = ();
    type Refusal = DemoRefusal;
    const NAME: &'static str = "owner_bin";
    const DENIED: DemoRefusal = DemoRefusal::Denied;
    const SEES: OwnerAtom = OwnerAtom::Read;
    const ATOMS: &'static [OwnerAtom] = &[OwnerAtom::Read];
    fn permissions(&self) -> &Permissions<OwnerAtom> {
        &self.access
    }
}

impl Screen for OwnerBookV1 {
    const SECTION: &'static str = "Owner";
    fn page(&self) -> Page<c1::Form<c1::NoAction>> {
        Page::new(&self.title)
    }
    fn refusal(_: &DemoRefusal) -> &'static str {
        "Refused"
    }
}

const OWNER_M1: &str = "
CREATE TYPE owner_status AS ENUM ('open', 'closed');
CREATE TABLE items (
  target_id uuid NOT NULL REFERENCES targets(id) ON DELETE CASCADE,
  id uuid NOT NULL DEFAULT gen_random_uuid(),
  name text NOT NULL,
  version integer NOT NULL DEFAULT 0,
  retired boolean NOT NULL DEFAULT false,
  PRIMARY KEY (target_id, id)
);
CREATE TABLE obsolete_shadow (
  target_id uuid NOT NULL REFERENCES targets(id) ON DELETE CASCADE,
  id uuid NOT NULL DEFAULT gen_random_uuid(),
  PRIMARY KEY (target_id, id)
);
CREATE TABLE outbox_jobs (
  target_id uuid NOT NULL REFERENCES targets(id) ON DELETE CASCADE,
  id uuid NOT NULL DEFAULT gen_random_uuid(),
  mode text NOT NULL,
  phase text NOT NULL DEFAULT 'queued',
  receipt text,
  PRIMARY KEY (target_id, id)
);
";

const OWNER_M2: &str = "
DROP TABLE obsolete_shadow;
ALTER TABLE items ADD COLUMN note text NOT NULL DEFAULT '';
";

const OWNER_VIEWS_V1: &str = "
CREATE VIEW read_items AS
  SELECT i.target_id, lower(i.name) AS sort_key, i.id, i.name, i.version, i.retired
  FROM items i
  WHERE NOT i.retired;
CREATE VIEW read_obsolete_shadow AS
  SELECT s.target_id, s.id::text AS sort_key, s.id
  FROM obsolete_shadow s;
";

const OWNER_VIEWS_V2: &str = "
CREATE VIEW read_items AS
  SELECT i.target_id, lower(i.name) AS sort_key, i.id, i.name, i.version, i.retired
  FROM items i
  WHERE NOT i.retired;
";

impl Store for OwnerBookV1 {
    const MIGRATIONS: &'static [Migration] = &[Migration {
        name: "0001_owner",
        sql: OWNER_M1,
    }];
    const VIEWS: &'static str = OWNER_VIEWS_V1;
    const SCHEMA: &'static [Binding] = owner_db::SCHEMA;
    const READ: &'static [Relation<OwnerAtom>] = Self::READS;
    fn enums() -> Vec<EnumBinding> {
        vec![EnumBinding::of::<OwnerStatus>("owner_status")]
    }
    fn atom_grants() -> BTreeMap<String, String> {
        BTreeMap::from([("read".into(), "required".into())])
    }
    fn extra_atoms() -> Vec<(String, String, String)> {
        vec![("portal_extra".into(), "".into(), "".into())]
    }
    fn ports() -> Vec<PortSpec> {
        vec![PortSpec::of::<TestOutboxPort>()]
    }
    const WORKERS: &'static [WorkerSpec] = &[WorkerSpec {
        name: "outbox_runner",
        writes: &["outbox_jobs"],
        ports: &["test.outbox"],
    }];
    const OUTBOXES: &'static [&'static str] = &["outbox_jobs"];
}

// V2 drops `obsolete_shadow` (which had a dependent `read_obsolete_shadow` view in V1!).
#[derive(Clone, PartialEq, Serialize, Deserialize, Replicated)]
#[reads]
struct OwnerBookV2 {
    title: String,
    actor: String,
    access: Permissions<OwnerAtom>,
    #[list]
    items: Rows<DemoItem>,
}

impl Resource for OwnerBookV2 {
    type Atom = OwnerAtom;
    type Command = c1::NoAction;
    type Change = ();
    type Refusal = DemoRefusal;
    const NAME: &'static str = "owner_bin";
    const DENIED: DemoRefusal = DemoRefusal::Denied;
    const SEES: OwnerAtom = OwnerAtom::Read;
    const ATOMS: &'static [OwnerAtom] = &[OwnerAtom::Read];
    fn permissions(&self) -> &Permissions<OwnerAtom> {
        &self.access
    }
}

impl Screen for OwnerBookV2 {
    const SECTION: &'static str = "Owner";
    fn page(&self) -> Page<c1::Form<c1::NoAction>> {
        Page::new(&self.title)
    }
    fn refusal(_: &DemoRefusal) -> &'static str {
        "Refused"
    }
}

impl Store for OwnerBookV2 {
    const MIGRATIONS: &'static [Migration] = &[
        Migration {
            name: "0001_owner",
            sql: OWNER_M1,
        },
        Migration {
            name: "0002_drop_shadow",
            sql: OWNER_M2,
        },
    ];
    const VIEWS: &'static str = OWNER_VIEWS_V2;
    const SCHEMA: &'static [Binding] = owner_db::SCHEMA;
    const READ: &'static [Relation<OwnerAtom>] = Self::READS;
    fn enums() -> Vec<EnumBinding> {
        vec![EnumBinding::of::<OwnerStatus>("owner_status")]
    }
    fn atom_grants() -> BTreeMap<String, String> {
        BTreeMap::from([("read".into(), "required".into())])
    }
    const OUTBOXES: &'static [&'static str] = &["outbox_jobs"];
}

#[tokio::test]
async fn atomic_upgrade_drops_obsolete_views_and_drain_outbox_scopes_by_target() {
    let port = std::env::var("KIT_PG_PORT").unwrap_or_else(|_| "5561".into());
    let base_db = format!("postgres://c1:lab_only@127.0.0.1:{port}/c1");
    let schema = format!("shared_schema_{}", Uuid::new_v4().simple());
    let schema_db = format!("{base_db}?options=-csearch_path%3D{schema}");

    let (admin, admin_conn) = tokio_postgres::connect(&base_db, tokio_postgres::NoTls)
        .await
        .expect("Postgres must be running on KIT_PG_PORT (default 5561)");
    tokio::spawn(async move {
        let _ = admin_conn.await;
    });
    admin
        .batch_execute(&format!("CREATE SCHEMA {schema}"))
        .await
        .unwrap();
    unsafe {
        std::env::set_var("C1_DATABASE", &schema_db);
    }

    let test_result = async {
        // 1. Migrate V1 (creates `obsolete_shadow` + `read_obsolete_shadow` + extra_atoms).
        let v1_done = c1::pg::migrate::<OwnerBookV1>().await.unwrap();
        assert!(v1_done.iter().any(|m| m == "0001_owner"));
        assert!(v1_done.iter().any(|m| m == "0005_access_fixes"));
        c1::pg::current::<OwnerBookV1>().await.unwrap();

        let (db, db_conn) = tokio_postgres::connect(&schema_db, tokio_postgres::NoTls)
            .await
            .unwrap();
        tokio::spawn(async move {
            let _ = db_conn.await;
        });
        let extra_exists: bool = db
            .query_one(
                "SELECT EXISTS(SELECT 1 FROM c1_known_atoms WHERE atom='portal_extra')",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        assert!(extra_exists, "extra_atoms must register in c1_known_atoms");

        // 2. Migrate V2: UNDERIVE drops `read_obsolete_shadow` cleanly BEFORE `DROP TABLE obsolete_shadow`
        //    and leaves zero zombie views behind!
        let v2_done = c1::pg::migrate::<OwnerBookV2>().await.unwrap();
        assert_eq!(v2_done, vec!["0002_drop_shadow"]);
        c1::pg::current::<OwnerBookV2>().await.unwrap();
        let zombie_exists: bool = db
            .query_one("SELECT to_regclass('read_obsolete_shadow') IS NOT NULL", &[])
            .await
            .unwrap()
            .get(0);
        assert!(!zombie_exists, "removed views must never persist as zombies");

        // 2b. Verify engine-installed outbox wake trigger (`c1_outbox_outbox_jobs`),
        //     catalog drift detection when disabled, and automatic re-derivation on migrate!
        let trig_enabled: String = db
            .query_one(
                "SELECT g.tgenabled::text FROM pg_trigger g
                 JOIN pg_class c ON c.oid = g.tgrelid
                 WHERE c.relnamespace = current_schema()::regnamespace
                   AND c.relname = 'outbox_jobs'
                   AND g.tgname = 'c1_outbox_outbox_jobs'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(trig_enabled, "O", "c1_outbox_outbox_jobs must be enabled");
        db.batch_execute("ALTER TABLE outbox_jobs DISABLE TRIGGER c1_outbox_outbox_jobs")
            .await
            .unwrap();
        assert!(
            c1::pg::current::<OwnerBookV2>().await.is_err(),
            "current() must detect disabled outbox wake trigger"
        );
        let rederived = c1::pg::migrate::<OwnerBookV2>().await.unwrap();
        assert!(rederived.is_empty());
        c1::pg::current::<OwnerBookV2>().await.unwrap();

        // 3. Worker::drain_outbox enforces composite (target_id, id) + non-tx prepare + OutboxPhase!
        let ws: Uuid = db
            .query_one(
                "INSERT INTO targets(title) VALUES('Outbox Co') RETURNING id",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        let insert_job = |mode: &'static str| {
            let db = &db;
            async move {
                db.query_one(
                    "INSERT INTO outbox_jobs(target_id, mode, phase) VALUES($1, $2, 'queued') RETURNING id",
                    &[&ws, &mode],
                )
                .await
                .unwrap()
                .get::<_, Uuid>(0)
            }
        };
        let id_accept = insert_job("accept").await;
        let id_corrupt = insert_job("corrupt").await;
        let id_decline = insert_job("decline").await;
        let id_preflight = insert_job("preflight").await;
        let id_lost = insert_job("lost").await;
        let id_suppress = insert_job("suppress").await;

        let dir = std::env::temp_dir().join(format!("c1-drain-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("worker.ts");
        std::fs::write(
            &script,
            r#"
process.stdout.write(JSON.stringify({ v: 1 }) + "\n");
for await (const line of console) {
  if (!line.trim()) continue;
  const req = JSON.parse(line);
  const mode = req.input.mode;
  if (mode === "accept") {
    process.stdout.write(JSON.stringify({ id: req.id, event: "Accepted", output: { receipt: "rcpt-1" } }) + "\n");
  } else if (mode === "corrupt") {
    process.stdout.write(JSON.stringify({ id: req.id, event: "Accepted", output: { receipt: "BAD" } }) + "\n");
  } else if (mode === "decline") {
    process.stdout.write(JSON.stringify({ id: req.id, event: "Declined", reason: "no" }) + "\n");
  } else if (mode === "preflight") {
    process.stdout.write(JSON.stringify({ id: req.id, event: "PreflightFailed", reason: "retry" }) + "\n");
  } else if (mode === "lost") {
    process.exit(1);
  }
}
"#,
        )
        .unwrap();

        let worker = Worker::for_store::<OwnerBookV1>("outbox_runner").unwrap();
        let client = PortClient::new(script, vec![]).unwrap();

        // Undeclared table is rejected before any DB query.
        let bad_table = worker
            .drain_outbox::<TestOutboxPort, (), (), _, _, _>(
                &client,
                "items",
                async |_, _| Ok(OutboxClaim::Empty),
                async |_, _, _, phase, _| Ok((phase, ())),
                async |_, _, _, _, _, _| Ok(()),
            )
            .await;
        assert!(bad_table.is_err());

        let captured = worker
            .drain_outbox::<TestOutboxPort, (), Option<String>, _, _, _>(
                &client,
                "outbox_jobs",
                async |tx, skip| {
                    let skip_targets: Vec<Uuid> = skip.iter().map(|(t, _)| *t).collect();
                    let skip_ids: Vec<Uuid> = skip.iter().map(|(_, id)| *id).collect();
                    let Some(row) = tx
                        .query_opt(
                            "SELECT target_id, id, mode FROM outbox_jobs
                             WHERE phase = 'queued'
                               AND NOT ((target_id, id) IN (SELECT * FROM unnest($1::uuid[], $2::uuid[])))
                             ORDER BY id LIMIT 1 FOR UPDATE SKIP LOCKED",
                            &[&skip_targets, &skip_ids],
                        )
                        .await?
                    else {
                        return Ok(OutboxClaim::Empty);
                    };
                    let target_id: Uuid = row.get(0);
                    let id: Uuid = row.get(1);
                    let mode: String = row.get(2);
                    if mode == "suppress" {
                        tx.execute(
                            "UPDATE outbox_jobs SET phase = 'suppressed' WHERE target_id = $1 AND id = $2",
                            &[&target_id, &id],
                        )
                        .await?;
                        return Ok(OutboxClaim::Suppressed);
                    }
                    Ok(OutboxClaim::Claimed {
                        target_id,
                        id,
                        meta: (),
                        input: TestOutboxInput { mode },
                    })
                },
                async |_target_id, _id, &(), phase, outcome| {
                    if phase == OutboxPhase::Captured
                        && let PortOutcome::Accepted { output } = outcome
                    {
                        if !output.receipt.starts_with("rcpt-") {
                            return Ok((OutboxPhase::Refused, None));
                        }
                        return Ok((OutboxPhase::Captured, Some(output.receipt.clone())));
                    }
                    Ok((phase, None))
                },
                async |tx, target_id, id, (), phase, receipt| {
                    if phase == OutboxPhase::Captured
                        && let Some(rcpt) = receipt
                    {
                        tx.execute(
                            "UPDATE outbox_jobs SET receipt = $3 WHERE target_id = $1 AND id = $2",
                            &[&target_id, &id, &rcpt],
                        )
                        .await?;
                    }
                    Ok(())
                },
            )
            .await
            .unwrap();
        client.close().await;
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(captured, 1);
        let phase_of = |id: Uuid| {
            let db = &db;
            async move {
                let row = db
                    .query_one(
                        "SELECT phase, receipt FROM outbox_jobs WHERE target_id = $1 AND id = $2",
                        &[&ws, &id],
                    )
                    .await
                    .unwrap();
                (row.get::<_, String>(0), row.get::<_, Option<String>>(1))
            }
        };
        assert_eq!(
            phase_of(id_accept).await,
            ("captured".into(), Some("rcpt-1".into()))
        );
        assert_eq!(phase_of(id_corrupt).await, ("refused".into(), None));
        assert_eq!(phase_of(id_decline).await, ("refused".into(), None));
        assert_eq!(phase_of(id_preflight).await, ("queued".into(), None));
        assert_eq!(phase_of(id_lost).await, ("uncertain".into(), None));
        assert_eq!(phase_of(id_suppress).await, ("suppressed".into(), None));

        // 4. Verify `c1_outbox_outbox_jobs` wakes an idle `Worker::listen` on committed insert
        //    (and NEVER on a rolled-back insert!).
        let wake_target = ws;
        let wake_job_id = Uuid::new_v4();
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<()>();
        let (woke_tx, mut woke_rx) = tokio::sync::mpsc::unbounded_channel::<Uuid>();
        let worker_for_listen = Worker::for_store::<OwnerBookV1>("outbox_runner").unwrap();
        let listen_thread = std::thread::spawn(move || {
            let mut ready_tx = Some(ready_tx);
            let _ = worker_for_listen.listen(
                Some(move || {
                    if let Some(tx) = ready_tx.take() {
                        let _ = tx.send(());
                    }
                }),
                async move |w| {
                    let found: Option<Uuid> = w
                        .tx(async move |tx| {
                            let row = tx
                                .query_opt(
                                    "UPDATE outbox_jobs
                                     SET phase = 'captured', receipt = 'woken'
                                     WHERE target_id = $1 AND id = $2 AND phase = 'queued'
                                     RETURNING id",
                                    &[&wake_target, &wake_job_id],
                                )
                                .await?;
                            Ok(row.map(|r| r.get(0)))
                        })
                        .await?;
                    if let Some(id) = found {
                        let _ = woke_tx.send(id);
                        return Ok(c1::pg::Pass::Progress);
                    }
                    Ok(c1::pg::Pass::Idle)
                },
            );
        });
        tokio::time::timeout(std::time::Duration::from_secs(10), ready_rx)
            .await
            .expect("idle Worker::listen must signal ready after LISTEN + initial pass")
            .expect("ready channel must not drop");

        // Rolled-back insert must NOT wake the worker.
        let mut db_rb = db;
        {
            let tx = db_rb.transaction().await.unwrap();
            tx.execute(
                "INSERT INTO outbox_jobs(target_id, id, mode, phase) VALUES($1, $2, 'accept', 'queued')",
                &[&ws, &wake_job_id],
            )
            .await
            .unwrap();
            tx.rollback().await.unwrap();
        }
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(250), woke_rx.recv())
                .await
                .is_err(),
            "rolled-back insert must not trigger outbox wake"
        );

        // Committed insert wakes the idle worker immediately via `c1_outbox_outbox_jobs`!
        db_rb
            .execute(
                "INSERT INTO outbox_jobs(target_id, id, mode, phase) VALUES($1, $2, 'accept', 'queued')",
                &[&ws, &wake_job_id],
            )
            .await
            .unwrap();
        let got_id = tokio::time::timeout(std::time::Duration::from_secs(4), woke_rx.recv())
            .await
            .expect("committed insert must wake idle worker via c1_outbox_outbox_jobs")
            .expect("woke channel must yield inserted id");
        assert_eq!(got_id, wake_job_id);
        drop(listen_thread);
    }
    .await;

    let _ = admin
        .batch_execute(&format!(
            "SET client_min_messages=warning; DROP SCHEMA IF EXISTS {schema} CASCADE"
        ))
        .await;
    let () = test_result;
}
