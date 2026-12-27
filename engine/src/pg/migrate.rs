//! Ordered, recorded schema changes. The files are the only source of the
//! schema: a new install, an old one and a test all run the same list.
use super::*;

pub struct Migration {
    pub name: &'static str,
    pub sql: &'static str,
}

/// Name the files in `migrations/`, oldest first. A missing file does not compile.
#[macro_export]
macro_rules! migrations {
    ($($name:literal),+ $(,)?) => {
        &[$($crate::pg::Migration {
            name: $name,
            sql: include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/migrations/", $name, ".sql")),
        }),+]
    };
}

/// Concatenate the read-view files in `views/`. A missing file does not compile.
#[macro_export]
macro_rules! views {
    ($($name:literal),+ $(,)?) => {
        concat!(
            $(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/views/", $name, ".sql")), "\n",)+
        )
    };
}

const ENGINE: &[Migration] = crate::migrations![
    "0001_engine",
    "0002_atom_rules",
    "0003_staged_blobs",
    "0004_access_hierarchy",
    "0005_access_fixes"
];
/// Views and update triggers follow from the tables. They are removed before a
/// change and installed after it, so no file has to work around them.
const DERIVED: &str = "derived";
const WATCH: &str = include_str!("../../watch.sql");
const UNDERIVE: &str = "DO $$ DECLARE views text; t record; BEGIN
  SELECT string_agg(format('%I', c.relname), ', ' ORDER BY c.relname) INTO views
  FROM pg_class c
  WHERE c.relnamespace=current_schema()::regnamespace AND c.relkind='v' AND c.relname ~ '^read_';
  IF views IS NOT NULL THEN
    EXECUTE 'DROP VIEW IF EXISTS ' || views;
  END IF;
  FOR t IN SELECT g.tgname,c.oid::regclass AS tbl FROM pg_trigger g JOIN pg_class c ON c.oid=g.tgrelid
    WHERE c.relnamespace=current_schema()::regnamespace AND NOT g.tgisinternal AND g.tgname ~ '^c1_' LOOP
    EXECUTE format('DROP TRIGGER %I ON %s',t.tgname,t.tbl);
  END LOOP;
  END $$";
const CHECKSUM: &str = "SELECT encode(sha256(convert_to($1,'UTF8')),'hex')";
const OUTBOX_TRIGGER_PREFIX: &str = "c1_outbox_";
const MAX_OUTBOX_TABLE_LEN: usize = 53;

/// Build one deterministic SQL script installing `c1_outbox_wake()` and one
/// `AFTER INSERT FOR EACH ROW` trigger per declared outbox table.
pub(super) fn outbox_triggers_sql(outboxes: &[&str]) -> Result<String, Error> {
    let mut unique = std::collections::BTreeSet::new();
    for &table in outboxes {
        reader::identifier(table)?;
        if table.len() > MAX_OUTBOX_TABLE_LEN {
            return Err(format!(
                "Outbox table `{table}` exceeds maximum length {MAX_OUTBOX_TABLE_LEN} for derived trigger"
            )
            .into());
        }
        if !unique.insert(table) {
            return Err(format!("Duplicate Store::OUTBOXES declaration for `{table}`").into());
        }
    }
    if unique.is_empty() {
        return Ok(String::new());
    }
    let mut sql = String::from(
        "CREATE OR REPLACE FUNCTION c1_outbox_wake() RETURNS trigger\n\
         LANGUAGE plpgsql SET search_path FROM CURRENT AS $$\n\
         BEGIN\n\
           PERFORM pg_notify('c1_outbox_' || md5(TG_TABLE_SCHEMA), '');\n\
           RETURN NULL;\n\
         END $$;\n",
    );
    for table in unique {
        sql.push_str(&format!(
            "CREATE TRIGGER \"{OUTBOX_TRIGGER_PREFIX}{table}\" AFTER INSERT ON \"{table}\"\n\
             FOR EACH ROW EXECUTE FUNCTION c1_outbox_wake();\n"
        ));
    }
    Ok(sql)
}

/// Verify enabled local `c1_outbox_*` triggers match `outboxes` exactly:
/// enabled (`tgenabled = 'O'`), `c1_outbox_wake`, `AFTER INSERT FOR EACH ROW` (`tgtype = 5`),
/// zero arguments, and no `WHEN` guard.
pub(super) async fn check_outbox_triggers(
    db: &impl tokio_postgres::GenericClient,
    outboxes: &[&str],
) -> Result<bool, Error> {
    let _ = outbox_triggers_sql(outboxes)?;
    let mut expected: Vec<(String, String)> = outboxes
        .iter()
        .map(|&tbl| (format!("{OUTBOX_TRIGGER_PREFIX}{tbl}"), tbl.to_owned()))
        .collect();
    expected.sort();

    let rows = db
        .query(
            "SELECT g.tgname::text, c.relname::text, g.tgenabled::text, f.proname::text,
                    g.tgtype::int, g.tgnargs::int, g.tgqual IS NULL AS no_guard
             FROM pg_trigger g
             JOIN pg_class c ON c.oid = g.tgrelid
             JOIN pg_proc f ON f.oid = g.tgfoid
             WHERE c.relnamespace = current_schema()::regnamespace
               AND NOT g.tgisinternal
               AND g.tgname LIKE 'c1\\_outbox\\_%' ESCAPE '\\'
             ORDER BY g.tgname, c.relname",
            &[],
        )
        .await?;
    if rows.len() != expected.len() {
        return Ok(false);
    }
    for (row, (exp_tg, exp_tbl)) in rows.iter().zip(expected.iter()) {
        let tgname: String = row.get(0);
        let relname: String = row.get(1);
        let enabled: String = row.get(2);
        let proname: String = row.get(3);
        let tgtype: i32 = row.get(4);
        let tgnargs: i32 = row.get(5);
        let no_guard: bool = row.get(6);
        if tgname != *exp_tg
            || relname != *exp_tbl
            || enabled != "O"
            || proname != "c1_outbox_wake"
            || tgtype != 5
            || tgnargs != 0
            || !no_guard
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[derive(PartialEq, Eq, Debug)]
struct Applied {
    name: String,
    checksum: String,
}

/// What a database still needs. The engine and the app each only ever add to the
/// end of their own list, so either can grow without waiting for the other.
fn pending<'a>(
    engine: &'a [Applied],
    app: &'a [Applied],
    applied: &[Applied],
) -> Result<Vec<&'a Applied>, String> {
    let lists = [engine, app];
    let mut left = lists;
    for old in applied {
        let next = left
            .iter_mut()
            .find(|l| l.first().is_some_and(|n| n.name == old.name));
        match next {
            Some(list) if list[0] == *old => *list = &list[1..],
            Some(_) => {
                return Err(format!(
                    "{} was edited after it ran here. Restore it and add a new file.",
                    old.name
                ));
            }
            None => {
                return Err(
                    match lists.iter().any(|l| l.iter().any(|k| k.name == old.name)) {
                        true => format!("{} ran here out of order", old.name),
                        false => format!("This build does not know {}, which ran here", old.name),
                    },
                );
            }
        }
    }
    Ok(left.into_iter().flatten().collect())
}

fn list(app: &'static [Migration]) -> impl Iterator<Item = &'static Migration> {
    ENGINE.iter().chain(app)
}
async fn checksum(db: &impl tokio_postgres::GenericClient, sql: &str) -> Result<String, Error> {
    Ok(db.query_one(CHECKSUM, &[&sql]).await?.get(0))
}
async fn known(
    db: &impl tokio_postgres::GenericClient,
    app: &'static [Migration],
) -> Result<Vec<Applied>, Error> {
    let mut all = vec![];
    for m in list(app) {
        all.push(Applied {
            name: m.name.into(),
            checksum: checksum(db, m.sql).await?,
        });
    }
    Ok(all)
}
async fn history(db: &impl tokio_postgres::GenericClient) -> Result<Option<Vec<Applied>>, Error> {
    let recorded: bool = db
        .query_one("SELECT to_regclass('c1_migrations') IS NOT NULL", &[])
        .await?
        .get(0);
    if !recorded {
        return Ok(None);
    }
    let rows = db
        .query(
            "SELECT name,checksum FROM c1_migrations WHERE name<>$1 AND name NOT LIKE $2 ORDER BY step",
            &[&DERIVED, &"derived:%"],
        )
        .await?;
    Ok(Some(
        rows.iter()
            .map(|r| Applied {
                name: r.get(0),
                checksum: r.get(1),
            })
            .collect(),
    ))
}
async fn installed(
    db: &impl tokio_postgres::GenericClient,
    applied: &Applied,
) -> Result<(), Error> {
    db.execute(
        "INSERT INTO c1_migrations(name,checksum) VALUES($1,$2)
         ON CONFLICT(name) DO UPDATE SET checksum=excluded.checksum,applied_at=now()",
        &[&applied.name, &applied.checksum],
    )
    .await?;
    Ok(())
}

/// The server never changes a schema. It refuses one it was not built for.
pub(super) async fn current<M: Store>() -> Result<(), Error> {
    let db = connect().await?;
    let Some(applied) = history(&**db).await? else {
        return Err("This database has no recorded migrations. Run ./kit migrate.".into());
    };
    let known = known(&**db, M::MIGRATIONS).await?;
    let (engine, own) = known.split_at(ENGINE.len());
    if let Some(next) = pending(engine, own, &applied)?.first() {
        return Err(format!("{} has not run here. Run ./kit migrate.", next.name).into());
    }
    let outbox_sql = outbox_triggers_sql(M::OUTBOXES)?;
    let expected = checksum(&**db, &[M::VIEWS, WATCH, &outbox_sql].concat()).await?;
    let watch: Option<String> = db
        .query_opt(
            "SELECT checksum FROM c1_migrations WHERE name=$1",
            &[&DERIVED],
        )
        .await?
        .map(|r| r.get(0));
    if watch.as_deref() != Some(expected.as_str()) {
        return Err("The views or update triggers are out of date. Run ./kit migrate.".into());
    }
    if !check_outbox_triggers(&**db, M::OUTBOXES).await? {
        return Err(
            "The outbox wake triggers are out of date or drifted. Run ./kit migrate.".into(),
        );
    }
    Ok(())
}

/// Single-transaction atomic migration: drops all derived `read_*` views and `c1_*` triggers,
/// runs every pending engine + app migration, reinstalls `views`, `watch.sql`, and outbox wake
/// triggers, and commits. Any failure rolls back completely, leaving existing live views and triggers intact.
pub(super) async fn run(
    app: &'static [Migration],
    views: &str,
    outboxes: &[&str],
    atoms: &[(String, String, String)],
) -> Result<Vec<String>, Error> {
    let outbox_sql = outbox_triggers_sql(outboxes)?;
    let mut db = connect().await?;
    let path: String = db.query_one("SHOW search_path", &[]).await?.get(0);
    let schema = reader::identifier(path.split(',').next().unwrap_or_default().trim())?.to_owned();
    if schema == "public" {
        return Err("Choose a dedicated schema with search_path".into());
    }
    db.batch_execute(&format!(
        "SET client_min_messages=warning; CREATE SCHEMA IF NOT EXISTS {schema};
         SELECT pg_advisory_lock(hashtextextended('c1_migrations.{schema}',0))"
    ))
    .await?;
    let result = locked(&mut db, &schema, app, views, outboxes, &outbox_sql, atoms).await;
    let result = result.map_err(|e| match e.downcast::<tokio_postgres::Error>() {
        Ok(db) => explain(&db, "").into(),
        Err(other) => other,
    });
    // A pooled connection would keep both the lock and the setting.
    db.batch_execute(&format!(
        "RESET client_min_messages; SELECT pg_advisory_unlock(hashtextextended('c1_migrations.{schema}',0))"
    ))
    .await?;
    result
}

async fn locked(
    db: &mut tokio_postgres::Client,
    schema: &str,
    app: &'static [Migration],
    views: &str,
    outboxes: &[&str],
    outbox_sql: &str,
    atoms: &[(String, String, String)],
) -> Result<Vec<String>, Error> {
    let mut done = vec![];
    let watch_checksum = checksum(db, &[views, WATCH, outbox_sql].concat()).await?;
    let known = known(db, app).await?;
    if history(db).await?.is_none() {
        let tables: i64 = db
            .query_one(
                "SELECT count(*) FROM pg_class WHERE relnamespace=current_schema()::regnamespace AND relkind='r'",
                &[],
            )
            .await?
            .get(0);
        if tables != 0 {
            return Err(format!(
                "{schema} has tables but no recorded migrations. Choose an empty schema."
            )
            .into());
        }
        db.batch_execute(
            "CREATE TABLE c1_migrations (step integer GENERATED ALWAYS AS IDENTITY,
               name text PRIMARY KEY, checksum text NOT NULL, applied_at timestamptz NOT NULL DEFAULT now())",
        )
        .await?;
    }
    let applied = history(db).await?.unwrap_or_default();
    let (engine, own) = known.split_at(ENGINE.len());
    let todo = pending(engine, own, &applied)?;
    let current_derived: Option<String> = db
        .query_opt(
            "SELECT checksum FROM c1_migrations WHERE name=$1",
            &[&DERIVED],
        )
        .await?
        .map(|r| r.get(0));
    let triggers_ok = check_outbox_triggers(db, outboxes).await?;
    let rederive = !todo.is_empty()
        || current_derived.as_deref() != Some(watch_checksum.as_str())
        || !triggers_ok;

    let tx = db.transaction().await?;
    tx.batch_execute("SET LOCAL lock_timeout = '5s'").await?;
    if rederive {
        tx.batch_execute(UNDERIVE).await?;
    }
    for next in todo {
        let file = list(app)
            .find(|m| m.name == next.name)
            .ok_or("Missing file")?;
        if let Err(error) = tx.batch_execute(file.sql).await {
            return Err(format!("{}: {}", next.name, explain(&error, file.sql)).into());
        }
        installed(&tx, next).await?;
        done.push(next.name.clone());
    }
    if !atoms.is_empty() {
        let names: Vec<&str> = atoms.iter().map(|(a, _, _)| a.as_str()).collect();
        let rules: Vec<&str> = atoms.iter().map(|(_, r, _)| r.as_str()).collect();
        let features: Vec<&str> = atoms.iter().map(|(_, _, f)| f.as_str()).collect();
        tx.execute(
            "INSERT INTO c1_known_atoms(atom, rule, feature)
             SELECT a, r, f FROM unnest($1::text[], $2::text[], $3::text[]) AS t(a, r, f)
             ON CONFLICT(atom) DO UPDATE
             SET rule = excluded.rule, feature = excluded.feature
             WHERE c1_known_atoms.rule IS DISTINCT FROM excluded.rule
                OR c1_known_atoms.feature IS DISTINCT FROM excluded.feature",
            &[&names, &rules, &features],
        )
        .await?;
    }
    if rederive {
        for (name, sql) in [("views.sql", views), ("watch.sql", WATCH)] {
            tx.batch_execute(sql)
                .await
                .map_err(|e| format!("{name}: {}", explain(&e, sql)))?;
        }
        if !outbox_sql.is_empty() {
            tx.batch_execute(outbox_sql)
                .await
                .map_err(|e| format!("outboxes.sql: {}", explain(&e, outbox_sql)))?;
        }
        let watch = Applied {
            name: DERIVED.to_owned(),
            checksum: watch_checksum,
        };
        installed(&tx, &watch).await?;
    }
    tx.commit().await?;
    Ok(done)
}

fn explain(error: &tokio_postgres::Error, sql: &str) -> String {
    let Some(db) = error.as_db_error() else {
        return error.to_string();
    };
    let line = match db.position() {
        Some(tokio_postgres::error::ErrorPosition::Original(at)) => {
            let line = sql
                .chars()
                .take(*at as usize)
                .filter(|c| *c == '\n')
                .count();
            format!("line {}: ", line + 1)
        }
        _ => String::new(),
    };
    let extra = [db.detail(), db.hint(), db.where_()];
    let extra = extra.into_iter().flatten().map(|s| format!("\n  {s}"));
    format!("{line}{}{}", db.message(), extra.collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(all: &[(&str, &str)]) -> Vec<Applied> {
        all.iter()
            .map(|(name, sum)| Applied {
                name: (*name).into(),
                checksum: (*sum).into(),
            })
            .collect()
    }
    #[test]
    fn a_history_is_only_ever_extended() {
        let engine = at(&[("e1", "a"), ("e2", "b")]);
        let app = at(&[("a1", "c"), ("a2", "d")]);
        let left = |applied: &[(&str, &str)]| {
            pending(&engine, &app, &at(applied))
                .map(|l| l.iter().map(|m| m.name.clone()).collect::<Vec<_>>())
        };
        assert_eq!(left(&[]).unwrap(), ["e1", "e2", "a1", "a2"]);
        // Either list may be ahead.
        assert_eq!(left(&[("e1", "a"), ("a1", "c")]).unwrap(), ["e2", "a2"]);
        let ahead = [("e1", "a"), ("a1", "c"), ("a2", "d")];
        assert_eq!(left(&ahead).unwrap(), ["e2"]);
        let all = [("e1", "a"), ("a1", "c"), ("e2", "b"), ("a2", "d")];
        assert!(left(&all).unwrap().is_empty());
        for (wrong, why) in [
            (&[("e1", "x")][..], "edited"),
            (&[("e2", "b")], "out of order"),
            (&[("e1", "a"), ("e1", "a")], "out of order"),
            (&[("e1", "a"), ("other", "b")], "does not know"),
        ] {
            assert!(left(wrong).unwrap_err().contains(why), "{why}");
        }
    }

    #[test]
    fn outbox_triggers_sql_is_sorted_quoted_and_rejects_bad_declarations() {
        assert_eq!(outbox_triggers_sql(&[]).unwrap(), "");
        let sql = outbox_triggers_sql(&["z_jobs", "a_jobs"]).unwrap();
        let a_pos = sql.find("\"c1_outbox_a_jobs\"").unwrap();
        let z_pos = sql.find("\"c1_outbox_z_jobs\"").unwrap();
        assert!(
            a_pos < z_pos,
            "outbox triggers must be deterministically sorted"
        );
        assert!(sql.contains("CREATE OR REPLACE FUNCTION c1_outbox_wake()"));
        assert!(sql.contains("PERFORM pg_notify('c1_outbox_' || md5(TG_TABLE_SCHEMA), '');"));
        assert!(outbox_triggers_sql(&["dup", "dup"]).is_err());
        assert!(outbox_triggers_sql(&["BadName"]).is_err());
        let too_long = "a".repeat(54);
        assert!(outbox_triggers_sql(&[too_long.as_str()]).is_err());
        let max_ok = "a".repeat(53);
        assert!(outbox_triggers_sql(&[max_ok.as_str()]).is_ok());
    }
}
