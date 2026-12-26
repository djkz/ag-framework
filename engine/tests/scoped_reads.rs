//! Postgres-backed integration tests for Primitive 1: Key-Scoped On-Demand Reads (`c1::Scoped<M>`).
use c1::{
    Keyed, Page, Permissions, Replicated, Resource, Rows, Scoped, ScopedPage, Screen,
    pg::{Binding, LocalBlobStore, Migration, Plan, Relation, ScopedPlan, Store},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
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
    };
}

id!(AccountId);
id!(HistoryId);
id!(OtherId);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Atom {
    Read,
    History,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Keyed)]
struct Account {
    id: AccountId,
    name: String,
    mine: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Keyed)]
struct AccountHistory {
    id: HistoryId,
    account_id: AccountId,
    seq: i32,
    body: String,
    mine: bool,
}

impl Scoped<Book> for AccountHistory {
    type By = AccountId;
    const RELATION: &'static str = "account_history";
    const COLUMN: &'static str = "account_id";
    const REQUIRES: Option<Atom> = Some(Atom::History);
    const LIMIT: usize = 100;
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Refusal {
    Denied,
}

type NoCmd = c1::NoAction;

#[derive(Clone, PartialEq, Serialize, Deserialize, Replicated)]
#[reads]
struct Book {
    title: String,
    actor: String,
    access: Permissions<Atom>,
    #[list]
    accounts: Rows<Account>,
}

impl Resource for Book {
    type Command = NoCmd;
    type Change = ();
    type Refusal = Refusal;
    const NAME: &'static str = "scoped_demo";
    type Atom = Atom;
    const DENIED: Refusal = Refusal::Denied;
    const SEES: Atom = Atom::Read;
    const ATOMS: &'static [Atom] = &[Atom::Read, Atom::History];
    fn permissions(&self) -> &Permissions<Atom> {
        &self.access
    }
}

impl Screen for Book {
    const SECTION: &'static str = "Scoped Demo";
    fn page(&self) -> Page<c1::Form<NoCmd>> {
        Page::new(&self.title)
    }
    fn refusal(_: &Refusal) -> &'static str {
        "Denied"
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
    c1::pg_table!(table account_history {
        target_id: ("uuid", true, None),
        id: ("uuid", true, None),
        account_id: ("uuid", true, Some("accounts")),
        seq: ("integer", true, None),
        body: ("text", true, None),
    });
    c1::pg_table!(view read_accounts {
        target_id: ("uuid", false, None),
        owner_id: ("uuid", false, None),
        sort_key: ("text", false, None),
        id: ("uuid", false, None),
        name: ("text", false, None),
    });
    c1::pg_table!(view read_account_history {
        target_id: ("uuid", false, None),
        owner_id: ("uuid", false, None),
        sort_key: ("integer", false, None),
        id: ("uuid", false, None),
        account_id: ("uuid", false, None),
        seq: ("integer", false, None),
        body: ("text", false, None),
    });
    pub const SCHEMA: &[c1::pg::Binding] = &[
        accounts::BINDING,
        account_history::BINDING,
        read_accounts::BINDING,
        read_account_history::BINDING,
    ];
}

const APP_SQL: &str = "
CREATE TABLE accounts (
  target_id uuid NOT NULL REFERENCES targets(id) ON DELETE CASCADE,
  id uuid NOT NULL DEFAULT gen_random_uuid(),
  owner_id uuid NOT NULL REFERENCES actors(id),
  name text NOT NULL,
  PRIMARY KEY (target_id, id)
);
CREATE TABLE account_history (
  target_id uuid NOT NULL,
  id uuid NOT NULL DEFAULT gen_random_uuid(),
  account_id uuid NOT NULL,
  seq integer NOT NULL,
  body text NOT NULL,
  PRIMARY KEY (target_id, id),
  FOREIGN KEY (target_id, account_id) REFERENCES accounts(target_id, id) ON DELETE CASCADE
);
CREATE INDEX account_history_keyset ON account_history(target_id, account_id, seq, id);
";

const VIEWS_SQL: &str = "
CREATE VIEW read_accounts AS
  SELECT a.target_id, a.owner_id, lower(a.name) AS sort_key, a.id, a.name
  FROM accounts a;
CREATE VIEW read_account_history AS
  SELECT h.target_id, a.owner_id, h.seq AS sort_key, h.id, h.account_id, h.seq, h.body
  FROM account_history h
  JOIN accounts a ON (a.target_id, a.id) = (h.target_id, h.account_id);
";

impl Store for Book {
    const MIGRATIONS: &'static [Migration] = &[Migration {
        name: "0001_scoped_demo",
        sql: APP_SQL,
    }];
    const VIEWS: &'static str = VIEWS_SQL;
    const SCHEMA: &'static [Binding] = schema_bindings::SCHEMA;
    const READ: &'static [Relation<Atom>] = Self::READS;
    const SCOPED: &'static [ScopedPlan<Atom>] = &[ScopedPlan::of::<Book, AccountHistory>()];
}

// --- Compile-time / Plan::compile rejection tests ---

macro_rules! bad_book {
    ($mod_name:ident, $schema:expr, $scoped_type:ty) => {
        mod $mod_name {
            use super::*;
            #[derive(Clone, PartialEq, Serialize, Deserialize, Replicated)]
            #[reads]
            pub(super) struct M {
                title: String,
                actor: String,
                access: Permissions<Atom>,
                #[list]
                accounts: Rows<Account>,
            }
            impl Resource for M {
                type Command = NoCmd;
                type Change = ();
                type Refusal = Refusal;
                const NAME: &'static str = "bad";
                type Atom = Atom;
                const DENIED: Refusal = Refusal::Denied;
                const SEES: Atom = Atom::Read;
                fn permissions(&self) -> &Permissions<Atom> {
                    &self.access
                }
            }
            impl Screen for M {
                const SECTION: &'static str = "Bad";
                fn page(&self) -> Page<c1::Form<NoCmd>> {
                    Page::new(&self.title)
                }
                fn refusal(_: &Refusal) -> &'static str {
                    "Denied"
                }
            }
            impl Store for M {
                const MIGRATIONS: &'static [Migration] = &[];
                const SCHEMA: &'static [Binding] = $schema;
                const READ: &'static [Relation<Atom>] = Self::READS;
                const SCOPED: &'static [ScopedPlan<Atom>] = &[ScopedPlan::of::<M, $scoped_type>()];
            }
        }
    };
}

mod unowned_schema {
    use c1::pg::Column;
    c1::pg_table!(table accounts {
        target_id: ("uuid", true, Some("targets")),
        id: ("uuid", true, None),
        owner_id: ("uuid", true, Some("actors")),
        name: ("text", true, None),
    });
    c1::pg_table!(table account_history {
        target_id: ("uuid", true, None),
        id: ("uuid", true, None),
        account_id: ("uuid", true, Some("accounts")),
        seq: ("integer", true, None),
        body: ("text", true, None),
    });
    c1::pg_table!(view read_accounts {
        target_id: ("uuid", false, None),
        owner_id: ("uuid", false, None),
        sort_key: ("text", false, None),
        id: ("uuid", false, None),
        name: ("text", false, None),
    });
    c1::pg_table!(view read_account_history {
        target_id: ("uuid", false, None),
        sort_key: ("integer", false, None),
        id: ("uuid", false, None),
        account_id: ("uuid", false, None),
        seq: ("integer", false, None),
        body: ("text", false, None),
    });
    pub const SCHEMA: &[c1::pg::Binding] = &[
        accounts::BINDING,
        account_history::BINDING,
        read_accounts::BINDING,
        read_account_history::BINDING,
    ];
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Keyed)]
struct WrongBrandRow {
    id: HistoryId,
    seq: i32,
    body: String,
    mine: bool,
}
bad_book!(wrong_brand, schema_bindings::SCHEMA, WrongBrandRow);
impl Scoped<wrong_brand::M> for WrongBrandRow {
    type By = OtherId;
    const RELATION: &'static str = "account_history";
    const COLUMN: &'static str = "account_id";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Keyed)]
struct BareUuidRow {
    id: HistoryId,
    seq: i32,
    body: String,
    mine: bool,
}
bad_book!(bare_uuid, schema_bindings::SCHEMA, BareUuidRow);
impl Scoped<bare_uuid::M> for BareUuidRow {
    type By = Uuid;
    const RELATION: &'static str = "account_history";
    const COLUMN: &'static str = "account_id";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Keyed)]
struct MissingColRow {
    id: HistoryId,
    seq: i32,
    body: String,
    mine: bool,
}
bad_book!(missing_col, schema_bindings::SCHEMA, MissingColRow);
impl Scoped<missing_col::M> for MissingColRow {
    type By = AccountId;
    const RELATION: &'static str = "account_history";
    const COLUMN: &'static str = "no_such_col";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Keyed)]
struct UnownedRow {
    id: HistoryId,
    account_id: AccountId,
    seq: i32,
    body: String,
}
bad_book!(unowned_view, unowned_schema::SCHEMA, UnownedRow);
impl Scoped<unowned_view::M> for UnownedRow {
    type By = AccountId;
    const RELATION: &'static str = "account_history";
    const COLUMN: &'static str = "account_id";
}

#[test]
fn scoped_compile_checks_column_brand_and_owned_ancestor() {
    Plan::compile::<Book>().expect("valid scoped plan should compile");

    let err = Plan::compile::<wrong_brand::M>().err().unwrap().to_string();
    assert!(
        err.contains("has identity") && err.contains("OtherId"),
        "expected brand mismatch error, got: {err}"
    );

    let err = Plan::compile::<bare_uuid::M>().err().unwrap().to_string();
    assert!(
        err.contains("bare Uuid"),
        "expected bare Uuid error, got: {err}"
    );

    let err = Plan::compile::<missing_col::M>().err().unwrap().to_string();
    assert!(
        err.contains("does not expose scoped column"),
        "expected missing column error, got: {err}"
    );

    let err = Plan::compile::<unowned_view::M>()
        .err()
        .unwrap()
        .to_string();
    assert!(
        err.contains("must expose owner_id"),
        "expected owned_ancestor error, got: {err}"
    );
}

// --- Tiny zero-dep HTTP/1.1 client helper for loopback Axum tests ---

struct HttpResp {
    status: u16,
    headers: String,
    body: Vec<u8>,
}

async fn http_get(addr: std::net::SocketAddr, path: &str, cookie: &str) -> HttpResp {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nCookie: kit_session={cookie}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP header separator");
    let head = String::from_utf8_lossy(&raw[..split]);
    let status: u16 = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let is_chunked = head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked");
    let body = if is_chunked {
        decode_chunked(&raw[split + 4..])
    } else {
        raw[split + 4..].to_vec()
    };
    HttpResp {
        status,
        headers: head.into_owned(),
        body,
    }
}

fn decode_chunked(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(pos) = data.windows(2).position(|w| w == b"\r\n") {
        let len_str = std::str::from_utf8(&data[..pos]).unwrap().trim();
        let len = usize::from_str_radix(len_str, 16).unwrap();
        data = &data[pos + 2..];
        if len == 0 {
            break;
        }
        out.extend_from_slice(&data[..len]);
        data = &data[len + 2..];
    }
    out
}

async fn next_sse_data(reader: &mut BufReader<TcpStream>) -> serde_json::Value {
    loop {
        let mut line = String::new();
        let n = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            reader.read_line(&mut line),
        )
        .await
        .expect("timed out waiting for SSE event")
        .unwrap();
        assert!(n > 0, "SSE stream closed unexpectedly");
        let trimmed = line.trim();
        if let Some(payload) = trimmed.strip_prefix("data:") {
            return serde_json::from_str(payload.trim()).unwrap();
        }
    }
}

async fn mk_actor(db: &tokio_postgres::Client, name: &str) -> (Uuid, Uuid) {
    let id = Uuid::new_v4();
    let token = Uuid::new_v4();
    db.execute(
        "INSERT INTO actors(id, name) VALUES ($1, $2)",
        &[&id, &name],
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO sessions(actor, token_hash) VALUES ($1, sha256(uuid_send($2)))",
        &[&id, &token],
    )
    .await
    .unwrap();
    (id, token)
}

#[tokio::test]
async fn scoped_reads_5000_rows_bounded_memory_and_touched() {
    let port = std::env::var("KIT_PG_PORT").unwrap_or_else(|_| "5561".into());
    let schema = format!("test_scoped_{}", Uuid::new_v4().simple());
    let base_url = format!("postgres://c1:lab_only@127.0.0.1:{port}/c1");
    let db_url = format!("{base_url}?options=-csearch_path%3D{schema}");
    unsafe {
        std::env::set_var("C1_DATABASE", &db_url);
    }

    let (admin, conn) = tokio_postgres::connect(&base_url, tokio_postgres::NoTls)
        .await
        .expect("connect to Postgres on KIT_PG_PORT");
    tokio::spawn(async move {
        let _ = conn.await;
    });

    async {
        c1::pg::migrate::<Book>().await.expect("migrate");
        let plan = Plan::compile::<Book>().expect("compile plan");
        let (_, covered) = plan.catalog().await.expect("catalog");
        assert!(covered, "catalog must be fully covered");

        let (db, db_conn) = tokio_postgres::connect(&db_url, tokio_postgres::NoTls)
            .await
            .unwrap();
        tokio::spawn(async move {
            let _ = db_conn.await;
        });

        let ws1 = Uuid::new_v4();
        let ws2 = Uuid::new_v4();
        db.execute(
            "INSERT INTO targets(id, title) VALUES ($1, 'WS1'), ($2, 'WS2')",
            &[&ws1, &ws2],
        )
        .await
        .unwrap();

        let (alice_id, alice_tok) = mk_actor(&db, "alice").await;
        let (bob_id, bob_tok) = mk_actor(&db, "bob").await;
        let (carol_id, carol_tok) = mk_actor(&db, "carol").await;
        let (dave_id, dave_tok) = mk_actor(&db, "dave").await;

        db.execute(
            "INSERT INTO access(actor, target, read_reach) VALUES ($1, $2, 'whole')",
            &[&alice_id, &ws1],
        )
        .await
        .unwrap();
        db.execute(
            "SELECT c1_grant($1, $2, 'history', 'whole')",
            &[&alice_id, &ws1],
        )
        .await
        .unwrap();

        db.execute(
            "INSERT INTO access(actor, target, read_reach) VALUES ($1, $2, 'own')",
            &[&bob_id, &ws1],
        )
        .await
        .unwrap();
        db.execute(
            "SELECT c1_grant($1, $2, 'history', 'own')",
            &[&bob_id, &ws1],
        )
        .await
        .unwrap();

        db.execute(
            "INSERT INTO access(actor, target, read_reach) VALUES ($1, $2, 'whole')",
            &[&carol_id, &ws1],
        )
        .await
        .unwrap();

        db.execute(
            "INSERT INTO access(actor, target, read_reach) VALUES ($1, $2, 'whole')",
            &[&dave_id, &ws2],
        )
        .await
        .unwrap();
        db.execute(
            "SELECT c1_grant($1, $2, 'history', 'whole')",
            &[&dave_id, &ws2],
        )
        .await
        .unwrap();

        let acct_alice = Uuid::new_v4();
        let acct_bob = Uuid::new_v4();
        let acct_dave = Uuid::new_v4();
        db.execute(
            "INSERT INTO accounts(target_id, id, owner_id, name) VALUES
             ($1, $2, $3, 'Alice Farm'),
             ($1, $4, $5, 'Bob Farm'),
             ($6, $7, $8, 'Dave Farm')",
            &[
                &ws1,
                &acct_alice,
                &alice_id,
                &acct_bob,
                &bob_id,
                &ws2,
                &acct_dave,
                &dave_id,
            ],
        )
        .await
        .unwrap();

        // Seed 5,000 rows under acct_alice, 5 under acct_bob, 5 under acct_dave.
        db.execute(
            "INSERT INTO account_history(target_id, account_id, seq, body)
             SELECT $1, $2, g, 'hist-row-' || lpad(g::text, 4, '0')
             FROM generate_series(1, 5000) g",
            &[&ws1, &acct_alice],
        )
        .await
        .unwrap();
        db.execute(
            "INSERT INTO account_history(target_id, account_id, seq, body)
             SELECT $1, $2, g, 'bob-row-' || g::text
             FROM generate_series(1, 5) g",
            &[&ws1, &acct_bob],
        )
        .await
        .unwrap();
        db.execute(
            "INSERT INTO account_history(target_id, account_id, seq, body)
             SELECT $1, $2, g, 'dave-row-' || g::text
             FROM generate_series(1, 5) g",
            &[&ws2, &acct_dave],
        )
        .await
        .unwrap();

        let blob_dir = std::env::temp_dir().join(format!("c1-scoped-test-{}", Uuid::new_v4()));
        let app = c1::pg::app_router::<Book>(Arc::new(plan), Arc::new(LocalBlobStore::new(blob_dir)));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // 1. Initial Book /state contains 0 bytes of the 5,000 scoped rows.
        let state = http_get(addr, &format!("/p/alice/{ws1}/state"), &alice_tok.to_string()).await;
        assert_eq!(state.status, 200);
        assert!(
            state
                .headers
                .to_ascii_lowercase()
                .contains("x-c1-release: "),
            "expected x-c1-release header on /state, got:\n{}",
            state.headers
        );
        let state_text = String::from_utf8(state.body).unwrap();
        assert!(
            state_text.contains(r#""release":"#),
            "expected release fence in Snapshot JSON: {state_text}"
        );
        assert!(state_text.contains("Alice Farm"));
        assert!(
            !state_text.contains("hist-row-") && !state_text.contains("account_history"),
            "Book /state must contain 0 bytes of scoped rows, got {} bytes",
            state_text.len()
        );

        // 2. Page 1 -> 100 rows, has_more=true; Page 2 (?after=<100th id>) -> next 100 distinct rows.
        let p1_resp = http_get(
            addr,
            &format!("/p/alice/{ws1}/read/account_history?key={acct_alice}"),
            &alice_tok.to_string(),
        )
        .await;
        assert_eq!(p1_resp.status, 200);
        let p1: ScopedPage<AccountHistory> = serde_json::from_slice(&p1_resp.body).unwrap();
        assert_eq!(p1.rows.len(), 100);
        assert!(p1.has_more);
        assert_eq!(
            p1.rows.iter().map(|r| r.seq).collect::<Vec<_>>(),
            (1..=100).collect::<Vec<_>>()
        );
        assert!(p1.rows.iter().all(|r| r.mine));

        let cursor = p1.rows.last().unwrap().id.0;
        let p2_resp = http_get(
            addr,
            &format!("/p/alice/{ws1}/read/account_history?key={acct_alice}&after={cursor}"),
            &alice_tok.to_string(),
        )
        .await;
        assert_eq!(p2_resp.status, 200);
        let p2: ScopedPage<AccountHistory> = serde_json::from_slice(&p2_resp.body).unwrap();
        assert_eq!(p2.rows.len(), 100);
        assert!(p2.has_more);
        assert_eq!(
            p2.rows.iter().map(|r| r.seq).collect::<Vec<_>>(),
            (101..=200).collect::<Vec<_>>()
        );
        let p1_ids: BTreeSet<_> = p1.rows.iter().map(|r| r.id).collect();
        assert!(
            p2.rows.iter().all(|r| !p1_ids.contains(&r.id)),
            "zero overlap"
        );

        let missing = http_get(
            addr,
            &format!("/p/alice/{ws1}/read/no_such_view?key={acct_alice}"),
            &alice_tok.to_string(),
        )
        .await;
        assert_eq!(missing.status, 404);

        // 3. Own reach isolation & missing REQUIRES atom (403) & cross-workspace (403).
        let bob_other = http_get(
            addr,
            &format!("/p/bob/{ws1}/read/account_history?key={acct_alice}"),
            &bob_tok.to_string(),
        )
        .await;
        assert_eq!(bob_other.status, 200);
        let bob_other_page: ScopedPage<AccountHistory> =
            serde_json::from_slice(&bob_other.body).unwrap();
        assert!(bob_other_page.rows.is_empty());
        assert!(!bob_other_page.has_more);

        let bob_own = http_get(
            addr,
            &format!("/p/bob/{ws1}/read/account_history?key={acct_bob}"),
            &bob_tok.to_string(),
        )
        .await;
        assert_eq!(bob_own.status, 200);
        let bob_own_page: ScopedPage<AccountHistory> =
            serde_json::from_slice(&bob_own.body).unwrap();
        assert_eq!(bob_own_page.rows.len(), 5);
        assert!(!bob_own_page.has_more);
        assert!(bob_own_page.rows.iter().all(|r| r.mine));

        let carol_denied = http_get(
            addr,
            &format!("/p/carol/{ws1}/read/account_history?key={acct_alice}"),
            &carol_tok.to_string(),
        )
        .await;
        assert_eq!(carol_denied.status, 403);

        let dave_cross = http_get(
            addr,
            &format!("/p/dave/{ws1}/read/account_history?key={acct_alice}"),
            &dave_tok.to_string(),
        )
        .await;
        assert_eq!(dave_cross.status, 403);

        // 4. Live SSE stream: Snapshot has 0 scoped rows; insert emits Delta with touched=["account_history"].
        let mut sse = TcpStream::connect(addr).await.unwrap();
        let sse_req = format!(
            "GET /p/alice/{ws1}/state HTTP/1.1\r\nHost: {addr}\r\nAccept: text/event-stream\r\nCookie: kit_session={alice_tok}\r\n\r\n"
        );
        sse.write_all(sse_req.as_bytes()).await.unwrap();
        let mut reader = BufReader::new(sse);
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            if line == "\r\n" {
                break;
            }
        }
        let first_event = next_sse_data(&mut reader).await;
        assert!(
            first_event.get("Snapshot").is_some(),
            "expected Snapshot, got {first_event}"
        );
        assert!(
            !first_event.to_string().contains("hist-row-"),
            "Watch<Book> Snapshot must contain 0 scoped rows"
        );

        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        db.execute(
            "INSERT INTO account_history(target_id, account_id, seq, body) VALUES ($1, $2, 5001, 'hist-row-5001')",
            &[&ws1, &acct_alice],
        )
        .await
        .unwrap();

        let delta_event = next_sse_data(&mut reader).await;
        let delta = delta_event
            .get("Delta")
            .unwrap_or_else(|| panic!("expected Delta event, got {delta_event}"));
        assert_eq!(delta["edits"], serde_json::json!([]));
        assert_eq!(delta["touched"], serde_json::json!(["account_history"]));

        // Tail keyset cursor reads row #5001 cleanly.
        let row_5000: Uuid = db
            .query_one(
                "SELECT id FROM account_history WHERE target_id=$1 AND account_id=$2 AND seq=5000",
                &[&ws1, &acct_alice],
            )
            .await
            .unwrap()
            .get(0);
        let tail_resp = http_get(
            addr,
            &format!("/p/alice/{ws1}/read/account_history?key={acct_alice}&after={row_5000}"),
            &alice_tok.to_string(),
        )
        .await;
        assert_eq!(tail_resp.status, 200);
        let tail: ScopedPage<AccountHistory> = serde_json::from_slice(&tail_resp.body).unwrap();
        assert_eq!(tail.rows.len(), 1);
        assert_eq!(tail.rows[0].seq, 5001);
        assert!(!tail.has_more);

        // 5. Cursor at true end of list (exists) -> 200 empty; deleted cursor -> 409 Conflict!
        let row_5001 = tail.rows[0].id.0;
        let end_resp = http_get(
            addr,
            &format!("/p/alice/{ws1}/read/account_history?key={acct_alice}&after={row_5001}"),
            &alice_tok.to_string(),
        )
        .await;
        assert_eq!(end_resp.status, 200);
        let end_page: ScopedPage<AccountHistory> = serde_json::from_slice(&end_resp.body).unwrap();
        assert!(end_page.rows.is_empty());
        assert!(!end_page.has_more);

        db.execute(
            "DELETE FROM account_history WHERE target_id=$1 AND id=$2",
            &[&ws1, &row_5000],
        )
        .await
        .unwrap();
        let gone_cursor = http_get(
            addr,
            &format!("/p/alice/{ws1}/read/account_history?key={acct_alice}&after={row_5000}"),
            &alice_tok.to_string(),
        )
        .await;
        assert_eq!(
            gone_cursor.status, 409,
            "deleted `after` cursor must return 409 Conflict instead of silent truncation"
        );

        server.abort();
    }
    .await;

    let _ = admin
        .batch_execute(&format!(
            "SET client_min_messages=warning; DROP SCHEMA IF EXISTS {schema} CASCADE"
        ))
        .await;
}
