//! Postgres-backed integration tests for Primitive 2: Engine Blob Gate (`StagedBlobId` + Scoped `GET /blobs`).
use c1::{
    Action, Actions, Effect, Keyed, Observation, Operation, Page, Permissions, Policy, Replicated,
    Resource, Rows, Screen, StagedBlob, StagedBlobId,
    pg::{
        Binding, BlobDownload, BlobPolicy, BlobRead, BlobStore, Error, Grant, LocalBlobStore,
        Migration, Persist, Plan, Relation, Store, Writable, Write, sweep_staged,
    },
};
use serde::{Deserialize, Serialize};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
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
id!(AttachmentId);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Atom {
    Read,
    Upload,
    Download,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Keyed)]
struct Account {
    id: AccountId,
    name: String,
    mine: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Keyed)]
struct Attachment {
    id: AttachmentId,
    account_id: AccountId,
    filename: String,
    mime: String,
    mine: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Refusal {
    Denied,
    BlobMissing,
    Aborted,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AttachBlob {
    account_id: AccountId,
    blob_id: StagedBlobId,
    filename: String,
    abort: bool,
}

struct AttachChange {
    account_id: AccountId,
    blob_id: StagedBlobId,
    filename: String,
    abort: bool,
}

impl Effect<Book> for AttachChange {
    type Row = Attachment;
    fn observe(&self, book: &Book, receipt: AttachmentId) -> Observation {
        match book.attachments.get(receipt) {
            Some(row) if row.account_id == self.account_id && row.filename == self.filename => {
                Observation::Applied
            }
            Some(_) => Observation::Mismatch,
            None => Observation::Waiting,
        }
    }
}

impl Operation<Book> for AttachBlob {
    type Change = AttachChange;
    fn bind(&self) -> Action<'_, Book, AttachChange> {
        Action::on_row(
            self.account_id,
            "Attach blob",
            Policy::Covers(&[Atom::Upload]),
            |account: &Account| {
                Ok(AttachChange {
                    account_id: account.id,
                    blob_id: self.blob_id,
                    filename: self.filename.clone(),
                    abort: self.abort,
                })
            },
        )
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Actions)]
#[actions(Book)]
enum Command {
    AttachBlob(AttachBlob),
}

c1::statements! {
    enum AttachSteps {
        @guards Book { Account: Account }
        Save { account_id: AccountId, storage_key: String, filename: String, mime: String } =>
            schema_bindings::attachments::insert().on(schema_bindings::attachments::account_id),
    }
}

impl Persist<Book> for AttachChange {
    type Steps = AttachSteps;
    async fn persist(
        self,
        mut grant: Grant<'_, '_, Book, Self>,
    ) -> Result<Write<Refusal, AttachmentId>, Error> {
        let Some(claimed) = grant.claim_blob(self.blob_id, "receipt_pdf").await? else {
            return Ok(Write::Refused(Refusal::BlobMissing));
        };
        if self.abort {
            return Ok(Write::Refused(Refusal::Aborted));
        }
        grant
            .finish(AttachSteps::Save {
                account_id: self.account_id,
                storage_key: claimed.storage_key,
                filename: self.filename,
                mime: claimed.mime,
            })
            .await
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize, Replicated)]
#[reads]
struct Book {
    title: String,
    actor: String,
    access: Permissions<Atom>,
    #[list]
    accounts: Rows<Account>,
    #[list]
    attachments: Rows<Attachment>,
}

impl Resource for Book {
    type Command = Command;
    type Change = Change;
    type Refusal = Refusal;
    const NAME: &'static str = "blob_demo";
    type Atom = Atom;
    const DENIED: Refusal = Refusal::Denied;
    const SEES: Atom = Atom::Read;
    const ATOMS: &'static [Atom] = &[Atom::Read, Atom::Upload, Atom::Download];
    fn permissions(&self) -> &Permissions<Atom> {
        &self.access
    }
}

impl Screen for Book {
    const SECTION: &'static str = "Blob Demo";
    fn page(&self) -> Page<c1::Form<Command>> {
        Page::new(&self.title)
    }
    fn refusal(reason: &Refusal) -> &'static str {
        match reason {
            Refusal::Denied => "Denied",
            Refusal::BlobMissing => "Staged blob missing",
            Refusal::Aborted => "Aborted after claim",
        }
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
    c1::pg_table!(table attachments {
        target_id: ("uuid", true, None),
        id: ("uuid", true, None),
        account_id: ("uuid", true, Some("accounts")),
        storage_key: ("text", true, None),
        filename: ("text", true, None),
        mime: ("text", true, None),
    });
    c1::pg_table!(view read_accounts {
        target_id: ("uuid", false, None),
        owner_id: ("uuid", false, None),
        sort_key: ("text", false, None),
        id: ("uuid", false, None),
        name: ("text", false, None),
    });
    c1::pg_table!(view read_attachments {
        target_id: ("uuid", false, None),
        owner_id: ("uuid", false, None),
        sort_key: ("integer", false, None),
        id: ("uuid", false, None),
        account_id: ("uuid", false, None),
        storage_key: ("text", false, None),
        filename: ("text", false, None),
        mime: ("text", false, None),
    });
    pub const SCHEMA: &[c1::pg::Binding] = &[
        accounts::BINDING,
        attachments::BINDING,
        read_accounts::BINDING,
        read_attachments::BINDING,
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
CREATE TABLE attachments (
  target_id uuid NOT NULL,
  id uuid NOT NULL DEFAULT gen_random_uuid(),
  account_id uuid NOT NULL,
  storage_key text NOT NULL,
  filename text NOT NULL,
  mime text NOT NULL,
  PRIMARY KEY (target_id, id),
  FOREIGN KEY (target_id, account_id) REFERENCES accounts(target_id, id) ON DELETE CASCADE
);
";

const VIEWS_SQL: &str = "
CREATE VIEW read_accounts AS
  SELECT a.target_id, a.owner_id, lower(a.name) AS sort_key, a.id, a.name
  FROM accounts a;
CREATE VIEW read_attachments AS
  SELECT b.target_id, a.owner_id, 0 AS sort_key, b.id, b.account_id, b.storage_key, b.filename, b.mime
  FROM attachments b
  JOIN accounts a ON (a.target_id, a.id) = (b.target_id, b.account_id);
";

impl Store for Book {
    const MIGRATIONS: &'static [Migration] = &[Migration {
        name: "0001_blob_demo",
        sql: APP_SQL,
    }];
    const VIEWS: &'static str = VIEWS_SQL;
    const SCHEMA: &'static [Binding] = schema_bindings::SCHEMA;
    const READ: &'static [Relation<Atom>] = Self::READS;
    const BLOB_POLICIES: &'static [BlobPolicy<Atom>] = &[
        BlobPolicy {
            name: "receipt_pdf",
            policy: Policy::Covers(&[Atom::Upload]),
            max_bytes: 1024,
            allowed_mimes: &["application/pdf", "image/png"],
        },
        BlobPolicy {
            name: "dealer_logo",
            policy: Policy::Whole(&[Atom::Upload]),
            max_bytes: 1024,
            allowed_mimes: &["image/png"],
        },
    ];
    const BLOB_READS: &'static [BlobRead<Atom>] = &[BlobRead {
        relation: "attachments",
        requires: Some(Atom::Download),
    }];
}

struct CountingBlobStore {
    inner: LocalBlobStore,
    puts: Arc<AtomicUsize>,
    deletes: Arc<AtomicUsize>,
    redirect: Arc<Mutex<Option<String>>>,
}

impl BlobStore for CountingBlobStore {
    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), Error> {
        self.puts.fetch_add(1, Ordering::SeqCst);
        self.inner.put(key, bytes)
    }
    fn delete(&self, key: &str) -> Result<(), Error> {
        self.deletes.fetch_add(1, Ordering::SeqCst);
        self.inner.delete(key)
    }
    fn download_url(&self, key: &str, filename: &str, mime: &str) -> Result<BlobDownload, Error> {
        if let Some(url) = self.redirect.lock().unwrap().clone() {
            Ok(BlobDownload::Redirect(url))
        } else {
            self.inner.download_url(key, filename, mime)
        }
    }
}

// --- Compile-time / Plan::compile rejection tests ---

type NoCmd = c1::NoAction;

macro_rules! blob_book_variant {
    ($mod_name:ident, $schema:expr, $blob_reads:expr) => {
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
                const NAME: &'static str = "bad_blob";
                type Atom = Atom;
                const DENIED: Refusal = Refusal::Denied;
                const SEES: Atom = Atom::Read;
                fn permissions(&self) -> &Permissions<Atom> {
                    &self.access
                }
            }
            impl Screen for M {
                const SECTION: &'static str = "Bad Blob";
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
                const BLOB_READS: &'static [BlobRead<Atom>] = $blob_reads;
            }
        }
    };
}

mod missing_storage_key_schema {
    use c1::pg::Column;
    c1::pg_table!(table accounts {
        target_id: ("uuid", true, Some("targets")),
        id: ("uuid", true, None),
        owner_id: ("uuid", true, Some("actors")),
        name: ("text", true, None),
    });
    c1::pg_table!(table attachments {
        target_id: ("uuid", true, None),
        id: ("uuid", true, None),
        account_id: ("uuid", true, Some("accounts")),
        filename: ("text", true, None),
        mime: ("text", true, None),
    });
    c1::pg_table!(view read_accounts {
        target_id: ("uuid", false, None),
        owner_id: ("uuid", false, None),
        sort_key: ("text", false, None),
        id: ("uuid", false, None),
        name: ("text", false, None),
    });
    c1::pg_table!(view read_attachments {
        target_id: ("uuid", false, None),
        owner_id: ("uuid", false, None),
        id: ("uuid", false, None),
        filename: ("text", false, None),
        mime: ("text", false, None),
    });
    pub const SCHEMA: &[c1::pg::Binding] = &[
        accounts::BINDING,
        attachments::BINDING,
        read_accounts::BINDING,
        read_attachments::BINDING,
    ];
}
blob_book_variant!(
    no_storage_key,
    missing_storage_key_schema::SCHEMA,
    &[BlobRead {
        relation: "attachments",
        requires: None,
    }]
);

mod unowned_blob_schema {
    use c1::pg::Column;
    c1::pg_table!(table accounts {
        target_id: ("uuid", true, Some("targets")),
        id: ("uuid", true, None),
        owner_id: ("uuid", true, Some("actors")),
        name: ("text", true, None),
    });
    c1::pg_table!(table attachments {
        target_id: ("uuid", true, None),
        id: ("uuid", true, None),
        account_id: ("uuid", true, Some("accounts")),
        storage_key: ("text", true, None),
        filename: ("text", true, None),
        mime: ("text", true, None),
    });
    c1::pg_table!(view read_accounts {
        target_id: ("uuid", false, None),
        owner_id: ("uuid", false, None),
        sort_key: ("text", false, None),
        id: ("uuid", false, None),
        name: ("text", false, None),
    });
    c1::pg_table!(view read_attachments {
        target_id: ("uuid", false, None),
        id: ("uuid", false, None),
        storage_key: ("text", false, None),
        filename: ("text", false, None),
        mime: ("text", false, None),
    });
    pub const SCHEMA: &[c1::pg::Binding] = &[
        accounts::BINDING,
        attachments::BINDING,
        read_accounts::BINDING,
        read_attachments::BINDING,
    ];
}
blob_book_variant!(
    unowned_blob,
    unowned_blob_schema::SCHEMA,
    &[BlobRead {
        relation: "attachments",
        requires: None,
    }]
);

mod leaky_blob_schema {
    use c1::pg::Column;
    c1::pg_table!(table accounts {
        target_id: ("uuid", true, Some("targets")),
        id: ("uuid", true, None),
        owner_id: ("uuid", true, Some("actors")),
        name: ("text", true, None),
    });
    c1::pg_table!(view read_accounts {
        target_id: ("uuid", false, None),
        owner_id: ("uuid", false, None),
        sort_key: ("text", false, None),
        id: ("uuid", false, None),
        name: ("text", false, None),
    });
    c1::pg_table!(view read_leaky_blobs {
        target_id: ("uuid", false, None),
        owner_id: ("uuid", false, None),
        id: ("uuid", false, None),
        storage_key: ("text", false, None),
        filename: ("text", false, None),
        mime: ("text", false, None),
    });
    pub const SCHEMA: &[c1::pg::Binding] = &[
        accounts::BINDING,
        read_accounts::BINDING,
        read_leaky_blobs::BINDING,
    ];
}

blob_book_variant!(
    leaky_blob_book,
    leaky_blob_schema::SCHEMA,
    &[BlobRead {
        relation: "leaky_blobs",
        requires: None,
    }]
);

#[test]
fn blob_read_compile_rejects_missing_storage_key_and_unowned_ancestor() {
    Plan::compile::<Book>().expect("valid blob plan should compile");

    let err = Plan::compile::<no_storage_key::M>()
        .err()
        .unwrap()
        .to_string();
    assert!(
        err.contains("storage_key"),
        "expected missing storage_key error, got: {err}"
    );

    let err = Plan::compile::<unowned_blob::M>()
        .err()
        .unwrap()
        .to_string();
    assert!(
        err.contains("must expose owner_id"),
        "expected owned_ancestor error, got: {err}"
    );
}

// --- Tiny HTTP/1.1 helper ---

struct HttpResp {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpResp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

async fn http_req(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    cookie: &str,
    content_type: Option<&str>,
    body: &[u8],
) -> HttpResp {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nCookie: kit_session={cookie}\r\nConnection: close\r\n"
    );
    if let Some(ct) = content_type {
        req.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    if !body.is_empty() || method == "POST" {
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    if !body.is_empty() {
        stream.write_all(body).await.unwrap();
    }
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP header separator");
    let head = String::from_utf8_lossy(&raw[..split]);
    let mut lines = head.lines();
    let status: u16 = lines
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let is_chunked = headers
        .iter()
        .any(|(k, v)| k == "transfer-encoding" && v.to_ascii_lowercase().contains("chunked"));
    let body = if is_chunked {
        let mut data = &raw[split + 4..];
        let mut out = Vec::new();
        while let Some(pos) = data.windows(2).position(|w| w == b"\r\n") {
            let len = usize::from_str_radix(std::str::from_utf8(&data[..pos]).unwrap().trim(), 16)
                .unwrap();
            data = &data[pos + 2..];
            if len == 0 {
                break;
            }
            out.extend_from_slice(&data[..len]);
            data = &data[len + 2..];
        }
        out
    } else {
        raw[split + 4..].to_vec()
    };
    HttpResp {
        status,
        headers,
        body,
    }
}

async fn mk_actor(db: &tokio_postgres::Client, name: &str) -> (Uuid, Uuid, Uuid) {
    let id = Uuid::new_v4();
    let token = Uuid::new_v4();
    db.execute(
        "INSERT INTO actors(id, name) VALUES ($1, $2)",
        &[&id, &name],
    )
    .await
    .unwrap();
    let session_id: Uuid = db
        .query_one(
            "INSERT INTO sessions(actor, token_hash) VALUES ($1, sha256(uuid_send($2))) RETURNING id",
            &[&id, &token],
        )
        .await
        .unwrap()
        .get(0);
    (id, token, session_id)
}

#[tokio::test]
async fn blob_gate_upload_claim_download_acl_and_whose() {
    let port = std::env::var("KIT_PG_PORT").unwrap_or_else(|_| "5561".into());
    let schema = format!("test_blobs_{}", Uuid::new_v4().simple());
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

    let blob_dir = std::env::temp_dir().join(format!("c1-blobs-test-{}", Uuid::new_v4()));

    async {
        c1::pg::migrate::<Book>().await.expect("migrate");
        let plan = Plan::compile::<Book>().expect("compile");
        let (_, covered) = plan.catalog().await.expect("catalog");
        assert!(covered, "blob catalog must be covered");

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

        let (alice_id, alice_tok, alice_sess) = mk_actor(&db, "alice").await;
        let (bob_id, bob_tok, _) = mk_actor(&db, "bob").await;
        let (erin_id, erin_tok, _) = mk_actor(&db, "erin").await;
        let (dave_id, dave_tok, _) = mk_actor(&db, "dave").await;

        // alice: whole read + whole upload + whole download on ws1
        db.execute(
            "INSERT INTO access(actor, target, read_reach) VALUES ($1, $2, 'whole')",
            &[&alice_id, &ws1],
        )
        .await
        .unwrap();
        db.execute(
            "SELECT c1_grant($1, $2, 'upload', 'whole')",
            &[&alice_id, &ws1],
        )
        .await
        .unwrap();
        db.execute(
            "SELECT c1_grant($1, $2, 'download', 'whole')",
            &[&alice_id, &ws1],
        )
        .await
        .unwrap();

        // bob: own read + own download on ws1, NO upload atom
        db.execute(
            "INSERT INTO access(actor, target, read_reach) VALUES ($1, $2, 'own')",
            &[&bob_id, &ws1],
        )
        .await
        .unwrap();
        db.execute(
            "SELECT c1_grant($1, $2, 'download', 'own')",
            &[&bob_id, &ws1],
        )
        .await
        .unwrap();

        // erin: own read + OWN upload on ws1 (allowed for Policy::Covers, forbidden for Policy::Whole!)
        db.execute(
            "INSERT INTO access(actor, target, read_reach) VALUES ($1, $2, 'own')",
            &[&erin_id, &ws1],
        )
        .await
        .unwrap();
        db.execute(
            "SELECT c1_grant($1, $2, 'upload', 'own')",
            &[&erin_id, &ws1],
        )
        .await
        .unwrap();

        // dave: whole read + download on ws2 only
        db.execute(
            "INSERT INTO access(actor, target, read_reach) VALUES ($1, $2, 'whole')",
            &[&dave_id, &ws2],
        )
        .await
        .unwrap();
        db.execute(
            "SELECT c1_grant($1, $2, 'download', 'whole')",
            &[&dave_id, &ws2],
        )
        .await
        .unwrap();

        let acct_alice = Uuid::new_v4();
        let acct_bob = Uuid::new_v4();
        db.execute(
            "INSERT INTO accounts(target_id, id, owner_id, name) VALUES
             ($1, $2, $3, 'Alice Farm'), ($1, $4, $5, 'Bob Farm')",
            &[&ws1, &acct_alice, &alice_id, &acct_bob, &bob_id],
        )
        .await
        .unwrap();

        let puts = Arc::new(AtomicUsize::new(0));
        let deletes = Arc::new(AtomicUsize::new(0));
        let redirect = Arc::new(Mutex::new(None::<String>));
        let store: Arc<dyn BlobStore> = Arc::new(CountingBlobStore {
            inner: LocalBlobStore::new(blob_dir.clone()),
            puts: puts.clone(),
            deletes: deletes.clone(),
            redirect: redirect.clone(),
        });
        let app = c1::pg::app_router::<Book>(Arc::new(plan), store.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let payload = b"%PDF-1.4\nhello C1 blob gate bytes!\n";

        // 1. Unauthorized upload (bob lacks `upload` atom) -> 403 BEFORE any storage write!
        let unauth = http_req(
            addr,
            "POST",
            &format!("/p/bob/{ws1}/blobs?policy=receipt_pdf"),
            &bob_tok.to_string(),
            Some("application/pdf"),
            payload,
        )
        .await;
        assert_eq!(unauth.status, 403);
        assert_eq!(puts.load(Ordering::SeqCst), 0);

        // Policy::Whole rejects Erin (who only has `Own` reach on `upload`) BEFORE storage write!
        let whole_denied = http_req(
            addr,
            "POST",
            &format!("/p/erin/{ws1}/blobs?policy=dealer_logo"),
            &erin_tok.to_string(),
            Some("image/png"),
            payload,
        )
        .await;
        assert_eq!(whole_denied.status, 403);
        assert_eq!(puts.load(Ordering::SeqCst), 0);

        // Disallowed MIME -> 415 BEFORE storage write.
        let bad_mime = http_req(
            addr,
            "POST",
            &format!("/p/alice/{ws1}/blobs?policy=receipt_pdf"),
            &alice_tok.to_string(),
            Some("text/plain"),
            payload,
        )
        .await;
        assert_eq!(bad_mime.status, 415);
        assert_eq!(puts.load(Ordering::SeqCst), 0);

        // Oversized body (> 1024 bytes) -> 413 BEFORE storage write.
        let too_big = vec![b'x'; 2048];
        let big_resp = http_req(
            addr,
            "POST",
            &format!("/p/alice/{ws1}/blobs?policy=receipt_pdf"),
            &alice_tok.to_string(),
            Some("application/pdf"),
            &too_big,
        )
        .await;
        assert_eq!(big_resp.status, 413);
        assert_eq!(puts.load(Ordering::SeqCst), 0);

        // 2. Authorized upload -> StagedBlobId -> claim via real C1 command (`Grant::claim_blob`).
        let up = http_req(
            addr,
            "POST",
            &format!("/p/alice/{ws1}/blobs?policy=receipt_pdf"),
            &alice_tok.to_string(),
            Some("application/pdf"),
            payload,
        )
        .await;
        assert_eq!(up.status, 201);
        assert_eq!(puts.load(Ordering::SeqCst), 1);
        let staged: StagedBlob = serde_json::from_slice(&up.body).unwrap();
        assert_eq!(staged.bytes, payload.len() as u64);
        assert_eq!(staged.mime, "application/pdf");

        let pg_sha: String = db
            .query_one(
                "SELECT encode(sha256($1::bytea), 'hex')",
                &[&payload.as_slice()],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(staged.sha256, pg_sha);

        // 2a. Refusal after `Grant::claim_blob` rolls back via SAVEPOINT before_write!
        let abort_body = serde_json::to_vec(&serde_json::json!({
            "session": alice_sess,
            "target": ws1,
            "intent": {
                "id": Uuid::new_v4(),
                "command": Command::AttachBlob(AttachBlob {
                    account_id: AccountId(acct_alice),
                    blob_id: staged.id,
                    filename: "Tim\u{2019}s Farm.pdf".into(),
                    abort: true,
                }),
            }
        }))
        .unwrap();
        let abort_resp = http_req(
            addr,
            "POST",
            &format!("/p/alice/{ws1}/state"),
            &alice_tok.to_string(),
            Some("application/json"),
            &abort_body,
        )
        .await;
        assert_eq!(abort_resp.status, 200);
        let abort_json: serde_json::Value = serde_json::from_slice(&abort_resp.body).unwrap();
        assert_eq!(abort_json["status"], "rejected");
        assert_eq!(abort_json["reason"], "aborted");

        // 2b. Real C1 command commits using the rolled-back StagedBlobId through `Grant::claim_blob`!
        let commit_body = serde_json::to_vec(&serde_json::json!({
            "session": alice_sess,
            "target": ws1,
            "intent": {
                "id": Uuid::new_v4(),
                "command": Command::AttachBlob(AttachBlob {
                    account_id: AccountId(acct_alice),
                    blob_id: staged.id,
                    filename: "Tim\u{2019}s Farm.pdf".into(),
                    abort: false,
                }),
            }
        }))
        .unwrap();
        let commit_resp = http_req(
            addr,
            "POST",
            &format!("/p/alice/{ws1}/state"),
            &alice_tok.to_string(),
            Some("application/json"),
            &commit_body,
        )
        .await;
        assert_eq!(commit_resp.status, 200);
        let commit_json: serde_json::Value = serde_json::from_slice(&commit_resp.body).unwrap();
        assert_eq!(commit_json["status"], "committed");
        let att_id: Uuid = commit_json["receipt"].as_str().unwrap().parse().unwrap();

        // 2c. Reusing the same StagedBlobId in a second command is rejected (single-use claim!).
        let reuse_body = serde_json::to_vec(&serde_json::json!({
            "session": alice_sess,
            "target": ws1,
            "intent": {
                "id": Uuid::new_v4(),
                "command": Command::AttachBlob(AttachBlob {
                    account_id: AccountId(acct_alice),
                    blob_id: staged.id,
                    filename: "duplicate.pdf".into(),
                    abort: false,
                }),
            }
        }))
        .unwrap();
        let reuse_resp = http_req(
            addr,
            "POST",
            &format!("/p/alice/{ws1}/state"),
            &alice_tok.to_string(),
            Some("application/json"),
            &reuse_body,
        )
        .await;
        let reuse_json: serde_json::Value = serde_json::from_slice(&reuse_resp.body).unwrap();
        assert_eq!(reuse_json["status"], "rejected");
        assert_eq!(reuse_json["reason"], "blob_missing");

        // 3. Download -> 200 with exact bytes + RFC 5987 UTF-8 Content-Disposition + nosniff.
        let dl = http_req(
            addr,
            "GET",
            &format!("/p/alice/{ws1}/blobs/attachments/{att_id}"),
            &alice_tok.to_string(),
            None,
            &[],
        )
        .await;
        assert_eq!(dl.status, 200);
        assert_eq!(dl.body, payload);
        assert_eq!(dl.header("content-type"), Some("application/pdf"));
        assert_eq!(
            dl.header("content-disposition"),
            Some(
                "attachment; filename=\"Tim_s Farm.pdf\"; filename*=UTF-8''Tim%E2%80%99s%20Farm.pdf"
            )
        );
        assert_eq!(dl.header("x-content-type-options"), Some("nosniff"));

        // Safe HTTPS Redirect -> 302 Found; unsafe schemes (`javascript:`, `file://`) -> 502 Bad Gateway!
        *redirect.lock().unwrap() = Some("https://s3.example.test/private/obj".into());
        let redir = http_req(
            addr,
            "GET",
            &format!("/p/alice/{ws1}/blobs/attachments/{att_id}"),
            &alice_tok.to_string(),
            None,
            &[],
        )
        .await;
        assert_eq!(redir.status, 302);
        assert_eq!(
            redir.header("location"),
            Some("https://s3.example.test/private/obj")
        );

        for bad_url in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "http://evil.example/x",
        ] {
            *redirect.lock().unwrap() = Some(bad_url.into());
            let bad_redir = http_req(
                addr,
                "GET",
                &format!("/p/alice/{ws1}/blobs/attachments/{att_id}"),
                &alice_tok.to_string(),
                None,
                &[],
            )
            .await;
            assert_eq!(
                bad_redir.status, 502,
                "unsafe redirect URL {bad_url} must return 502"
            );
        }
        *redirect.lock().unwrap() = None;

        // Malformed DB MIME falls back cleanly to application/octet-stream instead of 500.
        db.execute(
            "UPDATE attachments SET mime = E'bad\\r\\nmime' WHERE target_id=$1 AND id=$2",
            &[&ws1, &att_id],
        )
        .await
        .unwrap();
        let bad_mime_dl = http_req(
            addr,
            "GET",
            &format!("/p/alice/{ws1}/blobs/attachments/{att_id}"),
            &alice_tok.to_string(),
            None,
            &[],
        )
        .await;
        assert_eq!(bad_mime_dl.status, 200);
        assert_eq!(
            bad_mime_dl.header("content-type"),
            Some("application/octet-stream")
        );

        // 4. Non-owner (`Own` reach) and cross-workspace actors MUST get 404.
        for (alias, target, tok) in [
            ("bob", ws1, bob_tok),
            ("dave", ws1, dave_tok),
            ("dave", ws2, dave_tok),
        ] {
            let denied = http_req(
                addr,
                "GET",
                &format!("/p/{alias}/{target}/blobs/attachments/{att_id}"),
                &tok.to_string(),
                None,
                &[],
            )
            .await;
            assert_eq!(denied.status, 404);
            assert!(denied.body.is_empty());
        }

        // 5. Orphan staged blob GC (`sweep_staged`): ages > 1h are deleted from DB AND BlobStore.
        let orphan_up = http_req(
            addr,
            "POST",
            &format!("/p/alice/{ws1}/blobs?policy=receipt_pdf"),
            &alice_tok.to_string(),
            Some("application/pdf"),
            b"orphan-bytes",
        )
        .await;
        assert_eq!(orphan_up.status, 201);
        let orphan: StagedBlob = serde_json::from_slice(&orphan_up.body).unwrap();
        db.execute(
            "UPDATE c1_staged_blobs SET created_at = now() - interval '2 hours' WHERE id=$1",
            &[&orphan.id.0],
        )
        .await
        .unwrap();
        let swept = sweep_staged(&db, store.clone(), Duration::from_secs(3600))
            .await
            .unwrap();
        assert_eq!(swept, 1);
        assert_eq!(deletes.load(Ordering::SeqCst), 1);
        let remaining: i64 = db
            .query_one(
                "SELECT count(*) FROM c1_staged_blobs WHERE id=$1",
                &[&orphan.id.0],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(remaining, 0);

        // 6. `whose.rs` rejects a BlobRead view joining another table without matching target_id.
        db.batch_execute(
            "CREATE VIEW read_leaky_blobs AS
             SELECT b.target_id, a.owner_id, b.id, b.storage_key, b.filename, b.mime
             FROM attachments b JOIN accounts a ON a.id = b.account_id",
        )
        .await
        .unwrap();
        let leaky_plan = Plan::compile::<leaky_blob_book::M>().expect("compile leaky");
        let whose_err = leaky_plan
            .catalog()
            .await
            .expect_err("whose.rs must reject read_leaky_blobs")
            .to_string();
        assert!(
            whose_err.contains("without saying whose"),
            "expected whose.rs rejection, got: {whose_err}"
        );

        server.abort();
    }
    .await;

    let _ = std::fs::remove_dir_all(&blob_dir);
    let _ = admin
        .batch_execute(&format!(
            "SET client_min_messages=warning; DROP SCHEMA IF EXISTS {schema} CASCADE"
        ))
        .await;
}
