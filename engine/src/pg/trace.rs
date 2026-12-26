//! Debug harness only. One task-local path per submitted intent, even when
//! two requests race. Never record actor IDs, inputs, SQL or row values.
use super::*;
use std::cell::RefCell;
use std::io::Write as _;

tokio::task_local! {
    static PATH: RefCell<Vec<(&'static str, &'static str)>>;
}

pub(super) fn statement(
    plan: &Compiled,
    result: &Result<Option<tokio_postgres::Row>, tokio_postgres::Error>,
) {
    let _ = PATH.try_with(|path| {
        let edge = match result {
            Err(_) => "error",
            Ok(None) => "miss",
            Ok(Some(row)) if plan.operation == "exists" => match row.try_get::<_, bool>(0) {
                Ok(true) => "yes",
                Ok(false) => "no",
                Err(_) => "error",
            },
            Ok(Some(_)) => "hit",
        };
        path.borrow_mut().push((plan.step, edge));
    });
}

pub(super) fn statement_many(
    plan: &Compiled,
    result: &Result<Vec<tokio_postgres::Row>, tokio_postgres::Error>,
) {
    let _ = PATH.try_with(|path| {
        let edge = match result {
            Err(_) => "error",
            Ok(_) => "hit",
        };
        path.borrow_mut().push((plan.step, edge));
    });
}

pub(super) async fn capture<M, R>(
    action: &'static str,
    request: RequestId,
    run: impl Future<Output = Result<Outcome<M, R>, Error>>,
) -> Result<Outcome<M, R>, Error> {
    let Some(file) = std::env::var_os("C1_TEST_PATHS") else {
        return run.await;
    };
    PATH.scope(RefCell::default(), async move {
        let result = run.await;
        let outcome = match &result {
            Ok(Outcome::Committed { .. }) => "committed",
            Ok(Outcome::Rejected { .. }) => "rejected",
            Ok(Outcome::Conflict { .. }) => "conflict",
            Ok(Outcome::Forbidden) => "forbidden",
            Err(_) => "error",
        };
        let path = PATH.with(RefCell::take);
        let mut line = serde_json::to_vec(
            &serde_json::json!({"request":request,"action":action,"outcome":outcome,"path":path}),
        )?;
        line.push(b'\n');
        if let Some(parent) = std::path::Path::new(&file).parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)?
            .write_all(&line)?;
        result
    })
    .await
}

/// What one open page read, and proof that reading less gave the same book.
/// Numbered by order of opening. Never an actor, an id or a value.
pub(super) struct Page {
    number: usize,
    file: Option<std::ffi::OsString>,
}
impl Page {
    pub fn open() -> Self {
        static OPENED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        Self {
            number: OPENED.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            file: std::env::var_os("C1_TEST_READS"),
        }
    }
    fn write(&self, line: serde_json::Value) {
        if let Some(file) = &self.file {
            if let Some(parent) = std::path::Path::new(file).parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent).expect("create trace directory");
            }
            let written = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(file)
                .and_then(|mut f| f.write_all(format!("{line}\n").as_bytes()));
            written.expect("record a page read");
        }
    }
    pub fn read(&self, how: &str, list: &str) {
        self.write(serde_json::json!({"page":self.number,"read":how,"list":list}));
    }
    /// Read the whole book beside the small read, in the same transaction.
    pub async fn check<M: Store + Screen>(
        &self,
        plan: &Plan,
        tx: &Db<'_>,
        s: &Session,
        found: Option<&live::Found>,
        held: &Projection<M>,
    ) -> Result<(), Error> {
        if self.file.is_none() {
            return Ok(());
        }
        let (Some((_, needs)), Projection::One(held)) = (found, held) else {
            self.read("book", "");
            return Ok(());
        };
        needs.lists.iter().for_each(|list| self.read("list", list));
        needs.rows.keys().for_each(|list| self.read("rows", list));
        // A walk may hold a table to prove that an update leaves it alone.
        tx.batch_execute("SAVEPOINT whole; SET LOCAL lock_timeout='40ms'")
            .await?;
        if let Ok((whole, _)) = super::read::<M>(plan, tx, s).await {
            let mut edits = vec![];
            let same = held.changes(&whole, None, &mut edits).is_some() && edits.is_empty();
            if !same {
                let lists: Vec<_> = edits.iter().map(|e| &e.relation).collect();
                self.write(serde_json::json!({"page":self.number,"stale":lists}));
            }
        }
        tx.batch_execute("ROLLBACK TO SAVEPOINT whole").await?;
        Ok(())
    }
}
