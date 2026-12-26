//! Postgres-backed integration tests for Access Hierarchy (`target_features`,
//! live `roles`/`role_atoms`/`user_roles`, `groups`/`group_members`, `Reach::Owners`),
//! `America/Chicago` business timezone, and single-transaction atomic migrations.
use c1::{
    Action, Actions, Effect, Keyed, Observation, Operation, Page, Permissions, Policy, Reach,
    Replicated, Resource, Rows, Scoped, Screen,
    pg::{
        Binding, Error, Grant, LocalBlobStore, Migration, Persist, Plan, Relation, ScopedPlan,
        Store, Writable, Write,
    },
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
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

id!(AccountId);
id!(ContractId);
id!(GrainLogId);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Atom {
    Read,
    EditAccount,
    Grain,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Keyed)]
#[serde(deny_unknown_fields)]
struct Account {
    id: AccountId,
    owner_id: Uuid,
    name: String,
    mine: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Keyed)]
#[serde(deny_unknown_fields)]
struct GrainContract {
    id: ContractId,
    commodity: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Keyed)]
#[serde(deny_unknown_fields)]
struct GrainLog {
    id: GrainLogId,
    contract_id: ContractId,
    note: String,
}

impl Scoped<Book> for GrainLog {
    type By = ContractId;
    const RELATION: &'static str = "grain_logs";
    const COLUMN: &'static str = "contract_id";
    const REQUIRES: Option<Atom> = Some(Atom::Grain);
    const LIMIT: usize = 50;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Refusal {
    Denied,
    BlankName,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RenameAccount {
    account_id: AccountId,
    name: String,
}

struct RenameChange {
    id: AccountId,
    name: String,
}

impl Effect<Book> for RenameChange {
    type Row = Account;
    fn observe(&self, book: &Book, receipt: AccountId) -> Observation {
        match book.accounts.get(receipt) {
            Some(row) if row.name == self.name => Observation::Applied,
            Some(_) => Observation::Mismatch,
            None => Observation::Waiting,
        }
    }
}

impl Operation<Book> for RenameAccount {
    type Change = RenameChange;
    fn bind(&self) -> Action<'_, Book, RenameChange> {
        Action::on_row(
            self.account_id,
            "Rename account",
            Policy::Covers(&[Atom::EditAccount]),
            |account: &Account| {
                let name = self.name.trim();
                if name.is_empty() {
                    return Err(Refusal::BlankName);
                }
                Ok(RenameChange {
                    id: account.id,
                    name: name.to_owned(),
                })
            },
        )
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AddGrainContract {
    commodity: String,
}

struct AddGrainChange {
    commodity: String,
}

impl Effect<Book> for AddGrainChange {
    type Row = GrainContract;
    fn observe(&self, book: &Book, receipt: ContractId) -> Observation {
        match book.grain_contracts.get(receipt) {
            Some(row) if row.commodity == self.commodity => Observation::Applied,
            Some(_) => Observation::Mismatch,
            None => Observation::Waiting,
        }
    }
}

impl Operation<Book> for AddGrainContract {
    type Change = AddGrainChange;
    fn bind(&self) -> Action<'_, Book, AddGrainChange> {
        Action::create("Add grain contract", Policy::Whole(&[Atom::Grain]), || {
            let c = self.commodity.trim();
            if c.is_empty() {
                return Err(Refusal::BlankName);
            }
            Ok(AddGrainChange {
                commodity: c.to_owned(),
            })
        })
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Actions)]
#[serde(rename_all = "snake_case")]
#[actions(Book)]
enum Command {
    RenameAccount(RenameAccount),
    AddGrainContract(AddGrainContract),
}

#[derive(Clone, PartialEq, Serialize, Deserialize, Replicated)]
#[reads]
struct Book {
    title: String,
    actor: String,
    access: Permissions<Atom>,
    #[list]
    accounts: Rows<Account>,
    #[requires(Atom::Grain)]
    grain_contracts: Rows<GrainContract>,
}

impl Resource for Book {
    type Command = Command;
    type Change = Change;
    type Refusal = Refusal;
    const NAME: &'static str = "access_hierarchy_demo";
    type Atom = Atom;
    const DENIED: Refusal = Refusal::Denied;
    const SEES: Atom = Atom::Read;
    const ATOMS: &'static [Atom] = &[Atom::Read, Atom::EditAccount, Atom::Grain];
    fn permissions(&self) -> &Permissions<Atom> {
        &self.access
    }
}

impl Screen for Book {
    const SECTION: &'static str = "Access Hierarchy Demo";
    fn page(&self) -> Page<c1::Form<Command>> {
        Page::new(&self.title)
    }
    fn refusal(_: &Refusal) -> &'static str {
        "Refused"
    }
}

mod schema_bindings {
    use c1::pg::Column;
    c1::pg_table!(table accounts {
        target_id: ("uuid", true, Some("targets")),
        id: ("uuid", true, None),
        owner_id: ("uuid", true, Some("actors")),
        name: ("text", true, None),
    });
    c1::pg_table!(table grain_contracts {
        target_id: ("uuid", true, Some("targets")),
        id: ("uuid", true, None),
        commodity: ("text", true, None),
    });
    c1::pg_table!(table grain_logs {
        target_id: ("uuid", true, None),
        id: ("uuid", true, None),
        contract_id: ("uuid", true, Some("grain_contracts")),
        note: ("text", true, None),
    });
    c1::pg_table!(view read_accounts {
        target_id: ("uuid", false, None),
        owner_id: ("uuid", false, None),
        sort_key: ("text", false, None),
        id: ("uuid", false, None),
        name: ("text", false, None),
    });
    c1::pg_table!(view read_grain_contracts {
        target_id: ("uuid", false, None),
        sort_key: ("text", false, None),
        id: ("uuid", false, None),
        commodity: ("text", false, None),
    });
    c1::pg_table!(view read_grain_logs {
        target_id: ("uuid", false, None),
        sort_key: ("text", false, None),
        id: ("uuid", false, None),
        contract_id: ("uuid", false, None),
        note: ("text", false, None),
    });
    pub const SCHEMA: &[c1::pg::Binding] = &[
        accounts::BINDING,
        grain_contracts::BINDING,
        grain_logs::BINDING,
        read_accounts::BINDING,
        read_grain_contracts::BINDING,
        read_grain_logs::BINDING,
    ];
}

c1::statements! {
    enum RenameSteps {
        @guards Book { Account: Account }
        Save { id: AccountId, name: String } => schema_bindings::accounts::update().from_the_row(),
    }
}

impl Persist<Book> for RenameChange {
    type Steps = RenameSteps;
    async fn persist(
        self,
        g: Grant<'_, '_, Book, Self>,
    ) -> Result<Write<Refusal, AccountId>, Error> {
        g.finish(RenameSteps::Save {
            id: self.id,
            name: self.name,
        })
        .await
    }
}

c1::statements! {
    enum AddGrainSteps {
        Create { commodity: String } => schema_bindings::grain_contracts::insert(),
    }
}

impl Persist<Book> for AddGrainChange {
    type Steps = AddGrainSteps;
    async fn persist(
        self,
        g: Grant<'_, '_, Book, Self>,
    ) -> Result<Write<Refusal, ContractId>, Error> {
        g.finish(AddGrainSteps::Create {
            commodity: self.commodity,
        })
        .await
    }
}

const APP_SQL: &str = "
CREATE TABLE accounts (
  target_id uuid NOT NULL REFERENCES targets(id) ON DELETE CASCADE,
  id uuid NOT NULL DEFAULT gen_random_uuid(),
  owner_id uuid NOT NULL REFERENCES actors(id),
  name text NOT NULL,
  PRIMARY KEY (target_id, id)
);
CREATE TABLE grain_contracts (
  target_id uuid NOT NULL REFERENCES targets(id) ON DELETE CASCADE,
  id uuid NOT NULL DEFAULT gen_random_uuid(),
  commodity text NOT NULL,
  PRIMARY KEY (target_id, id)
);
CREATE TABLE grain_logs (
  target_id uuid NOT NULL,
  id uuid NOT NULL DEFAULT gen_random_uuid(),
  contract_id uuid NOT NULL,
  note text NOT NULL,
  PRIMARY KEY (target_id, id),
  FOREIGN KEY (target_id, contract_id) REFERENCES grain_contracts(target_id, id) ON DELETE CASCADE
);
";

const VIEWS_SQL: &str = "
CREATE VIEW read_accounts AS
  SELECT a.target_id, a.owner_id, lower(a.name) AS sort_key, a.id, a.name
  FROM accounts a;
CREATE VIEW read_grain_contracts AS
  SELECT g.target_id, lower(g.commodity) AS sort_key, g.id, g.commodity
  FROM grain_contracts g;
CREATE VIEW read_grain_logs AS
  SELECT l.target_id, lower(l.note) AS sort_key, l.id, l.contract_id, l.note
  FROM grain_logs l;
";

impl Store for Book {
    const MIGRATIONS: &'static [Migration] = &[Migration {
        name: "0001_access_demo",
        sql: APP_SQL,
    }];
    const VIEWS: &'static str = VIEWS_SQL;
    const SCHEMA: &'static [Binding] = schema_bindings::SCHEMA;
    const READ: &'static [Relation<Atom>] = Self::READS;
    const SCOPED: &'static [ScopedPlan<Atom>] = &[ScopedPlan::of::<Book, GrainLog>()];
    fn atom_features() -> BTreeMap<String, String> {
        BTreeMap::from([("grain".into(), "grain".into())])
    }
}

// Second Store used to verify single-transaction atomic rollback on a failing migration.
#[derive(Clone, PartialEq, Serialize, Deserialize, Replicated)]
#[reads]
struct BrokenBook {
    title: String,
    actor: String,
    access: Permissions<Atom>,
    #[list]
    accounts: Rows<Account>,
}

impl Resource for BrokenBook {
    type Command = c1::NoAction;
    type Change = ();
    type Refusal = Refusal;
    const NAME: &'static str = "broken_demo";
    type Atom = Atom;
    const DENIED: Refusal = Refusal::Denied;
    const SEES: Atom = Atom::Read;
    const ATOMS: &'static [Atom] = &[Atom::Read, Atom::EditAccount, Atom::Grain];
    fn permissions(&self) -> &Permissions<Atom> {
        &self.access
    }
}

impl Screen for BrokenBook {
    const SECTION: &'static str = "Broken";
    fn page(&self) -> Page<c1::Form<c1::NoAction>> {
        Page::new(&self.title)
    }
    fn refusal(_: &Refusal) -> &'static str {
        "Refused"
    }
}

impl Store for BrokenBook {
    const MIGRATIONS: &'static [Migration] = &[
        Migration {
            name: "0001_access_demo",
            sql: APP_SQL,
        },
        Migration {
            name: "0002_broken",
            sql: "CREATE TABLE should_rollback (id uuid PRIMARY KEY); SELECT 1 / 0;",
        },
    ];
    const VIEWS: &'static str = VIEWS_SQL;
    const SCHEMA: &'static [Binding] = schema_bindings::SCHEMA;
    const READ: &'static [Relation<Atom>] = Self::READS;
    fn atom_features() -> BTreeMap<String, String> {
        BTreeMap::from([("grain".into(), "grain".into())])
    }
}

// --- HTTP & SSE test helpers ---

struct HttpResp {
    status: u16,
    body: Vec<u8>,
}

async fn http_request(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    token: &str,
    body: Option<&[u8]>,
) -> HttpResp {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nCookie: kit_session={token}\r\nConnection: close\r\n"
    );
    if let Some(bytes) = body {
        req.push_str(&format!(
            "Origin: http://{addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
            bytes.len()
        ));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    if let Some(bytes) = body {
        stream.write_all(bytes).await.unwrap();
    }
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP header separator");
    let head = String::from_utf8(raw[..split].to_vec()).unwrap();
    let status: u16 = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let mut body = raw[split + 4..].to_vec();
    if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        body = decode_chunked(&body);
    }
    HttpResp { status, body }
}

fn decode_chunked(mut src: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(pos) = src.windows(2).position(|w| w == b"\r\n") {
        let len_str = std::str::from_utf8(&src[..pos])
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .trim();
        let len = usize::from_str_radix(len_str, 16).unwrap();
        src = &src[pos + 2..];
        if len == 0 {
            break;
        }
        out.extend_from_slice(&src[..len]);
        src = &src[len + 2..];
    }
    out
}

async fn open_sse(addr: std::net::SocketAddr, path: &str, token: Uuid) -> BufReader<TcpStream> {
    let mut sse = TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nAccept: text/event-stream\r\nCookie: kit_session={token}\r\n\r\n"
    );
    sse.write_all(req.as_bytes()).await.unwrap();
    let mut reader = BufReader::new(sse);
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        if line == "\r\n" {
            break;
        }
    }
    reader
}

async fn next_sse_data(reader: &mut BufReader<TcpStream>) -> serde_json::Value {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let mut line = String::new();
            let n = reader.read_line(&mut line).await.unwrap();
            assert!(n > 0, "SSE stream closed unexpectedly");
            if let Some(data) = line.strip_prefix("data:") {
                return serde_json::from_str(data.trim()).unwrap();
            }
        }
    })
    .await
    .expect("timed out waiting for SSE event")
}

async fn fetch_state(
    addr: std::net::SocketAddr,
    alias: &str,
    ws: Uuid,
    token: Uuid,
) -> (Uuid, Book) {
    let resp = http_request(
        addr,
        "GET",
        &format!("/p/{alias}/{ws}/state"),
        &token.to_string(),
        None,
    )
    .await;
    assert_eq!(resp.status, 200, "GET /state failed");
    let snap: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    let session: Uuid = serde_json::from_value(snap["session"].clone()).unwrap();
    let model: Book = serde_json::from_value(snap["model"].clone()).unwrap();
    (session, model)
}

async fn post_command(
    addr: std::net::SocketAddr,
    alias: &str,
    ws: Uuid,
    token: Uuid,
    session: Uuid,
    command: &Command,
) -> serde_json::Value {
    let body = serde_json::json!({
        "session": session,
        "target": ws,
        "intent": {
            "id": Uuid::new_v4(),
            "command": command,
        }
    });
    let bytes = serde_json::to_vec(&body).unwrap();
    let resp = http_request(
        addr,
        "POST",
        &format!("/p/{alias}/{ws}/state"),
        &token.to_string(),
        Some(&bytes),
    )
    .await;
    assert_eq!(resp.status, 200, "POST /state HTTP error");
    serde_json::from_slice(&resp.body).unwrap()
}

async fn seed_actor(
    db: &tokio_postgres::Client,
    name: &str,
    ws: Uuid,
    read_reach: &str,
) -> (Uuid, Uuid) {
    let actor: Uuid = db
        .query_one("INSERT INTO actors(name) VALUES($1) RETURNING id", &[&name])
        .await
        .unwrap()
        .get(0);
    let tok = Uuid::new_v4();
    db.execute(
        "INSERT INTO sessions(actor, token_hash) VALUES($1, sha256(uuid_send($2)))",
        &[&actor, &tok],
    )
    .await
    .unwrap();
    db.execute(
        &format!("INSERT INTO access(actor, target, read_reach) VALUES($1, $2, '{read_reach}')"),
        &[&actor, &ws],
    )
    .await
    .unwrap();
    (actor, tok)
}

#[tokio::test]
async fn access_hierarchy_features_roles_groups_and_atomic_migrate() {
    let port = std::env::var("KIT_PG_PORT").unwrap_or_else(|_| "5561".into());
    let base_db = format!("postgres://c1:lab_only@127.0.0.1:{port}/c1");
    let schema = format!("access_hier_{}", Uuid::new_v4().simple());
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
        // Migrate schema with Book (includes 0004_access_hierarchy + c1_known_atoms.feature='grain').
        let applied = c1::pg::migrate::<Book>().await.unwrap();
        assert!(applied.iter().any(|m| m == "0004_access_hierarchy"));
        assert!(applied.iter().any(|m| m == "0001_access_demo"));

        // Verify Plan::compile + Plan::catalog (checks triggers on new authority tables, feature parity, and America/Chicago timezone).
        let plan = Arc::new(Plan::compile::<Book>().unwrap());
        let (report, covered) = plan.catalog().await.unwrap();
        assert!(covered, "catalog not covered: {report}");

        let (db, db_conn) = tokio_postgres::connect(&schema_db, tokio_postgres::NoTls)
            .await
            .unwrap();
        tokio::spawn(async move {
            let _ = db_conn.await;
        });

        let ws: Uuid = db
            .query_one("INSERT INTO targets(title) VALUES('Coop HQ') RETURNING id", &[])
            .await
            .unwrap()
            .get(0);

        // Seed actors: admin, rep_a, rep_b, manager.
        let (admin_id, admin_tok) = seed_actor(&db, "admin", ws, "whole").await;
        let (rep_a_id, rep_a_tok) = seed_actor(&db, "repa", ws, "own").await;
        let (rep_b_id, _rep_b_tok) = seed_actor(&db, "repb", ws, "own").await;
        let (mgr_id, mgr_tok) = seed_actor(&db, "mgr", ws, "own").await;

        // Admin gets Whole grant on Grain and EditAccount.
        db.execute("SELECT c1_grant($1, $2, 'grain', 'whole')", &[&admin_id, &ws])
            .await
            .unwrap();
        db.execute(
            "SELECT c1_grant($1, $2, 'edit_account', 'whole')",
            &[&admin_id, &ws],
        )
        .await
        .unwrap();

        // Seed one grain contract + scoped log, and two owned accounts (Rep A & Rep B).
        let grain_id: Uuid = db
            .query_one(
                "INSERT INTO grain_contracts(target_id, commodity) VALUES($1, 'Corn') RETURNING id",
                &[&ws],
            )
            .await
            .unwrap()
            .get(0);
        db.execute(
            "INSERT INTO grain_logs(target_id, contract_id, note) VALUES($1, $2, 'Spot bid')",
            &[&ws, &grain_id],
        )
        .await
        .unwrap();
        let acct_a: Uuid = db
            .query_one(
                "INSERT INTO accounts(target_id, owner_id, name) VALUES($1, $2, 'Alpha Farm') RETURNING id",
                &[&ws, &rep_a_id],
            )
            .await
            .unwrap()
            .get(0);
        let acct_b: Uuid = db
            .query_one(
                "INSERT INTO accounts(target_id, owner_id, name) VALUES($1, $2, 'Beta Farm') RETURNING id",
                &[&ws, &rep_b_id],
            )
            .await
            .unwrap()
            .get(0);

        let blobs: Arc<dyn c1::pg::BlobStore> = Arc::new(LocalBlobStore::default_dir());
        let app = c1::pg::app_router::<Book>(plan.clone(), blobs);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        // =====================================================================
        // 1. Tenant Feature Switch (`target_features`) + SSE Wake
        // =====================================================================
        // target_features does NOT yet have 'grain', so even admin with Whole grant gets 0 rows & 403/denied.
        let (admin_sess, book) = fetch_state(addr, "admin", ws, admin_tok).await;
        assert_eq!(book.access.reach(Atom::Grain), Reach::Nothing);
        assert_eq!(book.grain_contracts.iter().count(), 0);

        let scoped_denied = http_request(
            addr,
            "GET",
            &format!("/p/admin/{ws}/read/grain_logs?key={grain_id}"),
            &admin_tok.to_string(),
            None,
        )
        .await;
        assert_eq!(scoped_denied.status, 403);

        let add_grain_denied = post_command(
            addr,
            "admin",
            ws,
            admin_tok,
            admin_sess,
            &Command::AddGrainContract(AddGrainContract {
                commodity: "Soybeans".into(),
            }),
        )
        .await;
        assert_eq!(add_grain_denied["status"], "rejected");
        assert_eq!(add_grain_denied["reason"], "denied");

        // Open SSE stream for admin, then enable 'grain' in target_features -> immediate SSE wake!
        let mut admin_sse = open_sse(addr, &format!("/p/admin/{ws}/state"), admin_tok).await;
        let snap1 = next_sse_data(&mut admin_sse).await;
        assert!(snap1.get("Snapshot").is_some(), "expected Snapshot: {snap1}");
        assert_eq!(
            snap1["Snapshot"]["model"]["grain_contracts"]
                .as_array()
                .unwrap()
                .len(),
            0
        );

        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        db.execute(
            "INSERT INTO target_features(target_id, feature) VALUES($1, 'grain')",
            &[&ws],
        )
        .await
        .unwrap();

        let snap2 = next_sse_data(&mut admin_sse).await;
        let model2 = &snap2["Snapshot"]["model"];
        assert_eq!(
            model2["access"]["grain"], true,
            "SSE must expose grain=true: {snap2}"
        );
        assert_eq!(model2["grain_contracts"].as_array().unwrap().len(), 1);
        drop(admin_sse);

        // Now scoped read returns 200 and mutation commits!
        let scoped_ok = http_request(
            addr,
            "GET",
            &format!("/p/admin/{ws}/read/grain_logs?key={grain_id}"),
            &admin_tok.to_string(),
            None,
        )
        .await;
        assert_eq!(scoped_ok.status, 200);
        let add_grain_ok = post_command(
            addr,
            "admin",
            ws,
            admin_tok,
            admin_sess,
            &Command::AddGrainContract(AddGrainContract {
                commodity: "Soybeans".into(),
            }),
        )
        .await;
        assert_eq!(
            add_grain_ok["status"], "committed",
            "expected committed after feature switch enabled: {add_grain_ok}"
        );

        // =====================================================================
        // 2. Live Role + Additive Override + Revocation Strips Owner Rights
        // =====================================================================
        db.execute("INSERT INTO roles(name) VALUES('sales_rep')", &[])
            .await
            .unwrap();
        db.execute(
            "INSERT INTO role_atoms(role, atom, reach) VALUES('sales_rep', 'edit_account', 'own')",
            &[],
        )
        .await
        .unwrap();
        db.execute(
            "INSERT INTO user_roles(actor, target, role) VALUES($1, $2, 'sales_rep')",
            &[&rep_a_id, &ws],
        )
        .await
        .unwrap();

        // Rep A holds edit_account='own' via role and can mutate their own account.
        let (repa_sess, repa_book) = fetch_state(addr, "repa", ws, rep_a_tok).await;
        assert_eq!(repa_book.access.reach(Atom::EditAccount), Reach::Own);
        assert_eq!(repa_book.access.reach(Atom::Grain), Reach::Nothing);
        assert_eq!(repa_book.accounts.iter().count(), 1);
        let acct_a_row = repa_book.accounts.get(AccountId(acct_a)).unwrap();
        assert_eq!(acct_a_row.owner(), Some(rep_a_id));
        assert!(acct_a_row.mine());

        let rename_own_ok = post_command(
            addr,
            "repa",
            ws,
            rep_a_tok,
            repa_sess,
            &Command::RenameAccount(RenameAccount {
                account_id: AccountId(acct_a),
                name: "Alpha Acres".into(),
            }),
        )
        .await;
        assert_eq!(
            rename_own_ok["status"], "committed",
            "expected committed for Rep A own account: {rename_own_ok}"
        );

        // Additive override: direct access_atoms grant composes with role_atoms.
        db.execute(
            "SELECT c1_grant($1, $2, 'grain', 'own')",
            &[&rep_a_id, &ws],
        )
        .await
        .unwrap();
        let (_, repa_override) = fetch_state(addr, "repa", ws, rep_a_tok).await;
        assert_eq!(repa_override.access.reach(Atom::EditAccount), Reach::Own);
        assert_eq!(repa_override.access.reach(Atom::Grain), Reach::Own);
        db.execute("SELECT c1_revoke($1, $2, 'grain')", &[&rep_a_id, &ws])
            .await
            .unwrap();

        // Live Role update: adding 'grain' to sales_rep flows immediately without per-user backfill!
        db.execute(
            "INSERT INTO role_atoms(role, atom, reach) VALUES('sales_rep', 'grain', 'whole')",
            &[],
        )
        .await
        .unwrap();
        let (_, repa_book2) = fetch_state(addr, "repa", ws, rep_a_tok).await;
        assert_eq!(repa_book2.access.reach(Atom::Grain), Reach::Whole);
        assert_eq!(repa_book2.grain_contracts.iter().count(), 2);

        // Revoking the role strips rights EVEN on rows the actor owns (owner_id == actor grants nothing without the atom!).
        db.execute(
            "DELETE FROM user_roles WHERE actor=$1 AND target=$2 AND role='sales_rep'",
            &[&rep_a_id, &ws],
        )
        .await
        .unwrap();
        let (repa_sess3, repa_book3) = fetch_state(addr, "repa", ws, rep_a_tok).await;
        assert_eq!(repa_book3.access.reach(Atom::EditAccount), Reach::Nothing);
        assert_eq!(repa_book3.access.reach(Atom::Grain), Reach::Nothing);
        let rename_after_revoke = post_command(
            addr,
            "repa",
            ws,
            rep_a_tok,
            repa_sess3,
            &Command::RenameAccount(RenameAccount {
                account_id: AccountId(acct_a),
                name: "Should Be Denied".into(),
            }),
        )
        .await;
        assert_eq!(rename_after_revoke["status"], "rejected");
        assert_eq!(rename_after_revoke["reason"], "denied");

        // =====================================================================
        // 3. Sub-Team Branch Group (`Reach::Owners`) + Live SSE Membership Update
        // =====================================================================
        let north_branch: Uuid = db
            .query_one(
                "INSERT INTO groups(target_id, name) VALUES($1, 'North Branch') RETURNING id",
                &[&ws],
            )
            .await
            .unwrap()
            .get(0);
        let south_branch: Uuid = db
            .query_one(
                "INSERT INTO groups(target_id, name) VALUES($1, 'South Branch') RETURNING id",
                &[&ws],
            )
            .await
            .unwrap()
            .get(0);
        db.execute(
            "INSERT INTO group_members(target_id, group_id, actor) VALUES($1, $2, $3)",
            &[&ws, &north_branch, &rep_a_id],
        )
        .await
        .unwrap();
        db.execute(
            "INSERT INTO group_members(target_id, group_id, actor) VALUES($1, $2, $3)",
            &[&ws, &south_branch, &rep_b_id],
        )
        .await
        .unwrap();

        db.execute("INSERT INTO roles(name) VALUES('branch_manager')", &[])
            .await
            .unwrap();
        db.execute(
            "INSERT INTO role_atoms(role, atom, reach) VALUES('branch_manager', 'read', 'whole'), ('branch_manager', 'edit_account', 'whole')",
            &[],
        )
        .await
        .unwrap();
        db.execute(
            "INSERT INTO user_roles(actor, target, role, scope_group) VALUES($1, $2, 'branch_manager', $3)",
            &[&mgr_id, &ws, &north_branch],
        )
        .await
        .unwrap();

        let (mgr_sess, mgr_book) = fetch_state(addr, "mgr", ws, mgr_tok).await;
        assert_eq!(
            mgr_book.access.reach(Atom::Read),
            Reach::Owners(BTreeSet::from([rep_a_id]))
        );
        assert_eq!(
            mgr_book.access.reach(Atom::EditAccount),
            Reach::Owners(BTreeSet::from([rep_a_id]))
        );
        // Manager sees Rep A's account (North Branch) and NOT Rep B's (South Branch).
        assert_eq!(mgr_book.accounts.iter().count(), 1);
        assert!(mgr_book.accounts.get(AccountId(acct_a)).is_some());
        assert!(mgr_book.accounts.get(AccountId(acct_b)).is_none());

        // Manager CAN mutate Rep A's account (200 Committed).
        let mgr_edit_a = post_command(
            addr,
            "mgr",
            ws,
            mgr_tok,
            mgr_sess,
            &Command::RenameAccount(RenameAccount {
                account_id: AccountId(acct_a),
                name: "Alpha North Managed".into(),
            }),
        )
        .await;
        assert_eq!(
            mgr_edit_a["status"], "committed",
            "expected manager to mutate North Branch account: {mgr_edit_a}"
        );

        // Manager CANNOT mutate Rep B's account (filtered out / denied).
        let mgr_edit_b = post_command(
            addr,
            "mgr",
            ws,
            mgr_tok,
            mgr_sess,
            &Command::RenameAccount(RenameAccount {
                account_id: AccountId(acct_b),
                name: "Beta Hijacked".into(),
            }),
        )
        .await;
        assert_eq!(mgr_edit_b["status"], "rejected");
        assert_eq!(mgr_edit_b["reason"], "denied");

        // Even if Manager is given whole read_reach, Rust Reach::Owners STILL blocks editing Rep B!
        db.execute(
            "UPDATE access SET read_reach='whole' WHERE actor=$1 AND target=$2",
            &[&mgr_id, &ws],
        )
        .await
        .unwrap();
        let (_, mgr_whole_read) = fetch_state(addr, "mgr", ws, mgr_tok).await;
        assert_eq!(mgr_whole_read.accounts.iter().count(), 2);
        let mgr_edit_b_still_denied = post_command(
            addr,
            "mgr",
            ws,
            mgr_tok,
            mgr_sess,
            &Command::RenameAccount(RenameAccount {
                account_id: AccountId(acct_b),
                name: "Beta Hijacked 2".into(),
            }),
        )
        .await;
        assert_eq!(mgr_edit_b_still_denied["status"], "rejected");
        assert_eq!(mgr_edit_b_still_denied["reason"], "denied");
        // Restore read_reach='own' for live SSE branch membership test.
        db.execute(
            "UPDATE access SET read_reach='own' WHERE actor=$1 AND target=$2",
            &[&mgr_id, &ws],
        )
        .await
        .unwrap();

        // Open SSE stream for Manager; adding & removing Rep B in North Branch wakes SSE live!
        let mut mgr_sse = open_sse(addr, &format!("/p/mgr/{ws}/state"), mgr_tok).await;
        let sse_init = next_sse_data(&mut mgr_sse).await;
        assert_eq!(
            sse_init["Snapshot"]["model"]["accounts"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        db.execute(
            "INSERT INTO group_members(target_id, group_id, actor) VALUES($1, $2, $3)",
            &[&ws, &north_branch, &rep_b_id],
        )
        .await
        .unwrap();
        let sse_added = next_sse_data(&mut mgr_sse).await;
        let added_model: Book =
            serde_json::from_value(sse_added["Snapshot"]["model"].clone()).unwrap();
        assert_eq!(
            added_model.access.reach(Atom::Read),
            Reach::Owners(BTreeSet::from([rep_a_id, rep_b_id]))
        );
        assert_eq!(added_model.accounts.iter().count(), 2);

        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        db.execute(
            "DELETE FROM group_members WHERE target_id=$1 AND group_id=$2 AND actor=$3",
            &[&ws, &north_branch, &rep_b_id],
        )
        .await
        .unwrap();
        let sse_removed = next_sse_data(&mut mgr_sse).await;
        let removed_model: Book =
            serde_json::from_value(sse_removed["Snapshot"]["model"].clone()).unwrap();
        assert_eq!(
            removed_model.access.reach(Atom::Read),
            Reach::Owners(BTreeSet::from([rep_a_id]))
        );
        assert_eq!(removed_model.accounts.iter().count(), 1);
        drop(mgr_sse);

        // =====================================================================
        // 3b. P0 Regression: Group-Scoped `role_atoms(reach='own')` NEVER Escalates
        // =====================================================================
        // Lattice law: 'own' ⊓ group = 'own' (NOT Owners(group)).
        let (rep_c_id, rep_c_tok) = seed_actor(&db, "repc", ws, "own").await;
        let acct_c: Uuid = db
            .query_one(
                "INSERT INTO accounts(target_id, owner_id, name) VALUES($1, $2, 'Gamma Farm') RETURNING id",
                &[&ws, &rep_c_id],
            )
            .await
            .unwrap()
            .get(0);
        db.execute("INSERT INTO roles(name) VALUES('own_only_rep')", &[])
            .await
            .unwrap();
        db.execute(
            "INSERT INTO role_atoms(role, atom, reach) VALUES('own_only_rep', 'read', 'own'), ('own_only_rep', 'edit_account', 'own')",
            &[],
        )
        .await
        .unwrap();
        // Assign 'own_only_rep' scoped to north_branch (which contains rep_a_id).
        db.execute(
            "INSERT INTO user_roles(actor, target, role, scope_group) VALUES($1, $2, 'own_only_rep', $3)",
            &[&rep_c_id, &ws, &north_branch],
        )
        .await
        .unwrap();
        let (repc_sess, repc_book) = fetch_state(addr, "repc", ws, rep_c_tok).await;
        assert_eq!(repc_book.access.reach(Atom::Read), Reach::Own);
        assert_eq!(repc_book.access.reach(Atom::EditAccount), Reach::Own);
        // Rep C sees ONLY their own Gamma Farm — NEVER Rep A's Alpha Farm!
        assert_eq!(repc_book.accounts.iter().count(), 1);
        assert!(repc_book.accounts.get(AccountId(acct_c)).is_some());
        assert!(repc_book.accounts.get(AccountId(acct_a)).is_none());
        // Rep C CANNOT mutate Rep A's account.
        let repc_hijack = post_command(
            addr,
            "repc",
            ws,
            rep_c_tok,
            repc_sess,
            &Command::RenameAccount(RenameAccount {
                account_id: AccountId(acct_a),
                name: "Hijacked Via Own Role".into(),
            }),
        )
        .await;
        assert_eq!(repc_hijack["status"], "rejected");
        assert_eq!(repc_hijack["reason"], "denied");
        // Rep C CAN still mutate their own account.
        let repc_own_ok = post_command(
            addr,
            "repc",
            ws,
            rep_c_tok,
            repc_sess,
            &Command::RenameAccount(RenameAccount {
                account_id: AccountId(acct_c),
                name: "Gamma Acres".into(),
            }),
        )
        .await;
        assert_eq!(repc_own_ok["status"], "committed");

        // =====================================================================
        // 3c. P1 Regression: Live SSE Wake on `role_atoms` Downgrade & Delete
        // =====================================================================
        db.execute("INSERT INTO roles(name) VALUES('grain_desk')", &[])
            .await
            .unwrap();
        db.execute(
            "INSERT INTO role_atoms(role, atom, reach) VALUES('grain_desk', 'grain', 'whole')",
            &[],
        )
        .await
        .unwrap();
        db.execute(
            "INSERT INTO user_roles(actor, target, role) VALUES($1, $2, 'grain_desk')",
            &[&rep_c_id, &ws],
        )
        .await
        .unwrap();
        let mut repc_sse = open_sse(addr, &format!("/p/repc/{ws}/state"), rep_c_tok).await;
        let repc_init = next_sse_data(&mut repc_sse).await;
        assert_eq!(repc_init["Snapshot"]["model"]["access"]["grain"], true);
        assert_eq!(
            repc_init["Snapshot"]["model"]["grain_contracts"]
                .as_array()
                .unwrap()
                .len(),
            2
        );

        // Downgrading role_atoms reach from 'whole' -> 'own' wakes SSE immediately!
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        db.execute(
            "UPDATE role_atoms SET reach='own' WHERE role='grain_desk' AND atom='grain'",
            &[],
        )
        .await
        .unwrap();
        let repc_downgraded = next_sse_data(&mut repc_sse).await;
        assert_eq!(
            repc_downgraded["Snapshot"]["model"]["access"]["grain"],
            "own",
            "expected SSE wake on role_atoms downgrade: {repc_downgraded}"
        );

        // Deleting role_atoms row wakes SSE immediately and revokes access + strips rows!
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        db.execute(
            "DELETE FROM role_atoms WHERE role='grain_desk' AND atom='grain'",
            &[],
        )
        .await
        .unwrap();
        let repc_deleted = next_sse_data(&mut repc_sse).await;
        assert!(
            repc_deleted["Snapshot"]["model"]["access"]
                .get("grain")
                .is_none(),
            "expected SSE wake removing grain atom: {repc_deleted}"
        );
        assert_eq!(
            repc_deleted["Snapshot"]["model"]["grain_contracts"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        drop(repc_sse);

        // =====================================================================
        // 3d. P1 Regression: `c1_has()` Feature Switch & Live `user_roles` Parity
        // =====================================================================
        db.execute(
            "INSERT INTO role_atoms(role, atom, reach) VALUES('grain_desk', 'grain', 'whole')",
            &[],
        )
        .await
        .unwrap();
        // Feature 'grain' is currently enabled -> c1_has via live user_roles returns true!
        let has_grain_role: bool = db
            .query_one("SELECT c1_has($1, $2, 'grain', 'whole')", &[&rep_c_id, &ws])
            .await
            .unwrap()
            .get(0);
        assert!(has_grain_role, "c1_has must see live global user_roles");
        // Group-scoped branch_manager has edit_account='whole' ONLY scoped to north_branch -> NOT whole!
        let mgr_has_whole: bool = db
            .query_one(
                "SELECT c1_has($1, $2, 'edit_account', 'whole')",
                &[&mgr_id, &ws],
            )
            .await
            .unwrap()
            .get(0);
        assert!(
            !mgr_has_whole,
            "group-scoped user_roles must NOT satisfy c1_has(..., 'whole')"
        );
        // Disabling target_features('grain') makes c1_has return false for BOTH direct grant and user_roles!
        db.execute(
            "DELETE FROM target_features WHERE target_id=$1 AND feature='grain'",
            &[&ws],
        )
        .await
        .unwrap();
        let admin_has_disabled: bool = db
            .query_one("SELECT c1_has($1, $2, 'grain', 'whole')", &[&admin_id, &ws])
            .await
            .unwrap()
            .get(0);
        let role_has_disabled: bool = db
            .query_one("SELECT c1_has($1, $2, 'grain', 'whole')", &[&rep_c_id, &ws])
            .await
            .unwrap()
            .get(0);
        assert!(
            !admin_has_disabled && !role_has_disabled,
            "c1_has must return false when target_features disables the atom's feature"
        );
        // Re-enable feature 'grain' for Reach::Owners unowned test below.
        db.execute(
            "INSERT INTO target_features(target_id, feature) VALUES($1, 'grain')",
            &[&ws],
        )
        .await
        .unwrap();

        // =====================================================================
        // 3e. P1 Regression: Rust-vs-SQL `Reach::Owners` Parity (owned & unowned)
        // =====================================================================
        // Manager is NOT a member of north_branch, yet owns an account of their own.
        // Rust Reach::Owners::covers(mine=true, owner) is true; SQL must ALSO return mgr's own account!
        let acct_mgr: Uuid = db
            .query_one(
                "INSERT INTO accounts(target_id, owner_id, name) VALUES($1, $2, 'Manager Own Farm') RETURNING id",
                &[&ws, &mgr_id],
            )
            .await
            .unwrap()
            .get(0);
        // Grant mgr `grain` via access_group_atoms (Reach::Owners([rep_a_id])) to test owned == false!
        db.execute(
            "INSERT INTO access_group_atoms(actor, target, atom, group_id) VALUES($1, $2, 'grain', $3)",
            &[&mgr_id, &ws, &north_branch],
        )
        .await
        .unwrap();
        let (mgr_sess2, mgr_parity) = fetch_state(addr, "mgr", ws, mgr_tok).await;
        assert_eq!(
            mgr_parity.access.reach(Atom::Read),
            Reach::Owners(BTreeSet::from([rep_a_id]))
        );
        assert_eq!(
            mgr_parity.access.reach(Atom::Grain),
            Reach::Owners(BTreeSet::from([rep_a_id]))
        );
        // owned == true: sees BOTH mgr's own account (even though mgr is NOT in north_branch) AND rep_a's account!
        assert_eq!(mgr_parity.accounts.iter().count(), 2);
        assert!(mgr_parity.accounts.get(AccountId(acct_mgr)).is_some());
        assert!(mgr_parity.accounts.get(AccountId(acct_a)).is_some());
        assert!(mgr_parity.accounts.get(AccountId(acct_b)).is_none());
        // owned == false: unowned read_grain_contracts & scoped read_grain_logs both work with Reach::Owners!
        assert_eq!(mgr_parity.grain_contracts.iter().count(), 2);
        let mgr_scoped_grain = http_request(
            addr,
            "GET",
            &format!("/p/mgr/{ws}/read/grain_logs?key={grain_id}"),
            &mgr_tok.to_string(),
            None,
        )
        .await;
        assert_eq!(mgr_scoped_grain.status, 200);
        // Manager can mutate their own account under Reach::Owners!
        let mgr_edit_own = post_command(
            addr,
            "mgr",
            ws,
            mgr_tok,
            mgr_sess2,
            &Command::RenameAccount(RenameAccount {
                account_id: AccountId(acct_mgr),
                name: "Manager Own Acres".into(),
            }),
        )
        .await;
        assert_eq!(mgr_edit_own["status"], "committed");

        // Regression: c1_has(..., 'own') MUST stay monotonic when a group-scoped role
        // has ra.reach='whole' (not 'own') AND MUST honor access_group_atoms!
        let has_mgr_grain_own: bool = db
            .query_one("SELECT c1_has($1, $2, 'grain', 'own')", &[&mgr_id, &ws])
            .await
            .unwrap()
            .get(0);
        assert!(
            has_mgr_grain_own,
            "c1_has(..., 'own') must be true for group-scoped user_roles with ra.reach='whole'"
        );
        let has_mgr_grain_whole: bool = db
            .query_one("SELECT c1_has($1, $2, 'grain', 'whole')", &[&mgr_id, &ws])
            .await
            .unwrap()
            .get(0);
        assert!(
            !has_mgr_grain_whole,
            "c1_has(..., 'whole') must remain false for group-scoped user_roles"
        );
        let grp_only_id = Uuid::new_v4();
        db.execute(
            "INSERT INTO actors(id, name) VALUES($1, 'grp_only')",
            &[&grp_only_id],
        )
        .await
        .unwrap();
        db.execute(
            "INSERT INTO access(actor, target, read_reach) VALUES($1, $2, 'own')",
            &[&grp_only_id, &ws],
        )
        .await
        .unwrap();
        db.execute(
            "INSERT INTO access_group_atoms(actor, target, group_id, atom) VALUES($1, $2, $3, 'grain')",
            &[&grp_only_id, &ws, &north_branch],
        )
        .await
        .unwrap();
        let has_aga_own: bool = db
            .query_one("SELECT c1_has($1, $2, 'grain', 'own')", &[&grp_only_id, &ws])
            .await
            .unwrap()
            .get(0);
        assert!(
            has_aga_own,
            "c1_has(..., 'own') must return true for access_group_atoms on non-empty group"
        );
        let has_aga_whole: bool = db
            .query_one(
                "SELECT c1_has($1, $2, 'grain', 'whole')",
                &[&grp_only_id, &ws],
            )
            .await
            .unwrap()
            .get(0);
        assert!(!has_aga_whole);

        // =====================================================================
        // 4. Single-Transaction Atomic Migration Rollback
        // =====================================================================
        let err = c1::pg::migrate::<BrokenBook>()
            .await
            .expect_err("broken migration must fail");
        assert!(
            err.to_string().contains("0002_broken"),
            "expected error naming 0002_broken, got: {err}"
        );

        // Rolled-back DDL table must NOT exist, and 0002_broken must NOT be recorded.
        let bad_table_exists: bool = db
            .query_one("SELECT to_regclass('should_rollback') IS NOT NULL", &[])
            .await
            .unwrap()
            .get(0);
        assert!(!bad_table_exists, "should_rollback must have rolled back");
        let recorded_broken: i64 = db
            .query_one(
                "SELECT count(*) FROM c1_migrations WHERE name='0002_broken'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(recorded_broken, 0);

        // Live read_* views and c1_* triggers must remain 100% intact and queryable!
        let acct_count: i64 = db
            .query_one("SELECT count(*) FROM read_accounts", &[])
            .await
            .unwrap()
            .get(0);
        assert_eq!(acct_count, 4);
        let (_, still_covered) = Plan::compile::<Book>().unwrap().catalog().await.unwrap();
        assert!(
            still_covered,
            "all read_* views and c1_* triggers must remain intact after rollback"
        );

        server.abort();
    }
    .await;

    let _ = admin
        .batch_execute(&format!(
            "SET client_min_messages=warning; DROP SCHEMA IF EXISTS {schema} CASCADE"
        ))
        .await;
    let () = test_result;
}
