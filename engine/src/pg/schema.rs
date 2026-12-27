//! Generate offline bindings from the active schema. No row values or database OIDs in source.
use super::{Db, Error, connect, reader::identifier};
use std::collections::BTreeMap;
use std::fmt::Write;

/// Maps a Postgres `ENUM` type in the app's schema to a finite Rust enum so
/// `./kit db-check` and startup refuse any drift in either direction.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct EnumBinding {
    pub sql: &'static str,
    pub labels: Vec<String>,
}
impl EnumBinding {
    pub fn of<E: crate::fsm::Finite + serde::Serialize>(sql: &'static str) -> Self {
        let labels = E::ALL
            .iter()
            .map(|v| {
                serde_json::to_value(v)
                    .ok()
                    .and_then(|j| j.as_str().map(str::to_owned))
                    .unwrap_or_default()
            })
            .collect();
        Self { sql, labels }
    }
}

pub(super) fn check_enum_parity(
    actual: &BTreeMap<String, Vec<String>>,
    declared: &[EnumBinding],
) -> Result<(), Error> {
    use std::collections::BTreeSet;
    let mut expected: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    expected.insert("c1_reach", vec!["own", "whole"]);
    for binding in declared {
        if expected
            .insert(
                binding.sql,
                binding.labels.iter().map(String::as_str).collect(),
            )
            .is_some()
        {
            return Err(format!("Duplicate Store::enums() binding for `{}`", binding.sql).into());
        }
    }
    for (sql, want) in &expected {
        let Some(have) = actual.get(*sql) else {
            return Err(format!("Postgres enum `{sql}` does not exist in this schema").into());
        };
        let want_set: BTreeSet<&str> = want.iter().copied().collect();
        let have_set: BTreeSet<&str> = have.iter().map(String::as_str).collect();
        let missing: Vec<&str> = want_set.difference(&have_set).copied().collect();
        let extra: Vec<&str> = have_set.difference(&want_set).copied().collect();
        if !missing.is_empty() || !extra.is_empty() {
            return Err(format!(
                "Postgres enum `{sql}` disagrees with Rust enum (missing in DB: {missing:?}, extra in DB: {extra:?})"
            )
            .into());
        }
    }
    for name in actual.keys() {
        if !expected.contains_key(name.as_str()) {
            return Err(
                format!("Postgres enum `{name}` has no Rust binding in Store::enums()").into(),
            );
        }
    }
    Ok(())
}

pub(super) async fn verify_enums(tx: &Db<'_>, declared: &[EnumBinding]) -> Result<(), Error> {
    let mut actual = BTreeMap::new();
    for row in tx
        .query(
            "SELECT t.typname::text, array_agg(e.enumlabel::text ORDER BY e.enumsortorder)
             FROM pg_type t JOIN pg_enum e ON e.enumtypid=t.oid
             WHERE t.typnamespace=current_schema()::regnamespace
             GROUP BY t.typname ORDER BY t.typname",
            &[],
        )
        .await?
    {
        let name: String = row.try_get(0)?;
        let labels: Vec<String> = row.try_get(1)?;
        actual.insert(name, labels);
    }
    check_enum_parity(&actual, declared)
}

#[derive(serde::Serialize, Debug, PartialEq)]
pub struct Physical<S> {
    pub name: S,
    pub sql: S,
    pub required: bool,
    pub parent: Option<S>,
    // A composite FK can prove the identity of one component without
    // authorizing a parent lock or establishing a scoped child relation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<(S, S)>,
}
pub struct CatalogRelation {
    pub view: bool,
    pub pk: Vec<String>,
    pub fields: Vec<(u32, Physical<String>)>,
}
pub type Catalog = BTreeMap<String, CatalogRelation>;
pub async fn inspect(tx: &Db<'_>) -> Result<Catalog, Error> {
    let mut schema = Catalog::new();
    for row in tx.query(include_str!("schema.sql"), &[]).await? {
        let parent: Option<String> = row.try_get(6)?;
        let via = match row.try_get::<_, Option<Vec<String>>>(7)? {
            Some(pair) if parent.is_none() => {
                let [table, field] = pair.try_into().map_err(|_| "Invalid foreign key pair")?;
                Some((table, field))
            }
            _ => None,
        };
        let pk: Vec<String> = row
            .try_get::<_, Option<Vec<String>>>(8)?
            .unwrap_or_default();
        schema
            .entry(row.try_get(0)?)
            .or_insert(CatalogRelation {
                view: row.try_get(1)?,
                pk,
                fields: vec![],
            })
            .fields
            .push((
                row.try_get(5)?,
                Physical {
                    name: row.try_get(2)?,
                    sql: row.try_get(3)?,
                    required: row.try_get(4)?,
                    parent,
                    via,
                },
            ));
    }
    Ok(schema)
}

pub async fn generate() -> Result<String, Error> {
    let mut db = connect().await?;
    let tx = db.build_transaction().read_only(true).start().await?;
    let mut out = String::from(
        "// Generated by ./kit schema. Regenerate after migrating the local schema.\nuse c1::pg::Column;\n",
    );
    let mut names = vec![];
    for (name, rel) in inspect(&tx).await? {
        // Only relations that can participate in a scoped read or write or shared identity.
        if !rel
            .fields
            .iter()
            .any(|(_, c)| c.name == "target_id" || c.name == "id")
        {
            continue;
        }
        identifier(&name)?;
        names.push(name.clone());
        let is_singleton = !rel.view
            && rel.pk.as_slice() == ["target_id"]
            && !rel.fields.iter().any(|(_, c)| c.name == "id");
        let kind = if rel.view {
            "view"
        } else if is_singleton {
            "singleton"
        } else {
            "table"
        };
        writeln!(out, "c1::pg_table!({kind} {name} {{")?;
        for (_, f) in rel.fields {
            identifier(&f.name)?;
            let parent = match f.parent {
                Some(p) => format!("Some({p:?})"),
                None => "None".into(),
            };
            let via = f
                .via
                .map(|(table, field)| format!(", ({table:?}, {field:?})"))
                .unwrap_or_default();
            writeln!(
                out,
                "    {}: ({:?}, {}, {parent}{via}),",
                f.name, f.sql, f.required
            )?;
        }
        writeln!(out, "}});")?;
    }
    writeln!(out, "pub const SCHEMA: &[c1::pg::Binding] = &[")?;
    for name in names {
        writeln!(out, "    {name}::BINDING,")?;
    }
    writeln!(out, "];")?;
    Ok(out)
}

pub type Name = &'static str;

#[derive(Clone, Copy)]
pub struct Binding {
    pub name: Name,
    pub view: bool,
    pub singleton: bool,
    pub fields: &'static [Physical<Name>],
}
impl Binding {
    pub const fn pk_col(self) -> Name {
        if self.singleton { "target_id" } else { "id" }
    }
}

#[macro_export]
macro_rules! pg_table {
    ($kind:ident $table:ident { $($field:ident: ($sql:literal, $required:literal, $parent:expr $(, $via:expr)?),)* }) => {
        #[allow(non_camel_case_types,dead_code)]
        #[derive(Clone, Copy)]
        pub enum $table { $($field),* }
        #[allow(dead_code)]
        impl $table {
            pub const fn key(self) -> &'static str {match self {$(Self::$field=>stringify!($field)),*}}
        }
        impl $crate::pg::Column for $table {
            const BINDING: $crate::pg::Binding = $crate::pg::Binding {
                name:stringify!($table),
                view:$crate::pg_table!(@view $kind),
                singleton:$crate::pg_table!(@singleton $kind),
                fields: &[$($crate::pg::Physical {name:stringify!($field),sql:$sql,required:$required,parent:$parent, via:$crate::pg_table!(@via $($via)?)}),*],
            };
            fn name(self) -> &'static str { self.key() }
        }
        $crate::pg_table!(@write $kind $table);
    };
    (@via)=>{None};
    (@via $pair:expr)=>{Some($pair)};
    (@view table)=>{false};
    (@view singleton)=>{false};
    (@view view)=>{true};
    (@singleton table)=>{false};
    (@singleton singleton)=>{true};
    (@singleton view)=>{false};
    (@write table $table:ident)=>{ impl $crate::pg::Writable for $table {} };
    (@write singleton $table:ident)=>{ impl $crate::pg::Writable for $table {} };
    (@write view $table:ident)=>{};
}

use super::{Match, Statement, ValueOf};
use std::marker::PhantomData;

/// A column enum is also its table's namespace. Type erasure happens only
/// when the complete statement enters the existing scoped SQL compiler.
///
/// ```compile_fail,E0308
/// use c1::pg::{Column,Writable};
/// c1::pg_table!(table notes { account_id: ("uuid",true,None), });
/// c1::pg_table!(table accounts { account_id: ("uuid",true,None), });
/// notes::insert().on(accounts::account_id);
/// ```
///
/// ```compile_fail,E0599
/// use c1::pg::{Column,Writable};
/// c1::pg_table!(view read_notes { id: ("uuid",false,None), });
/// read_notes::update();
/// ```
pub trait Column: Copy + 'static {
    const BINDING: Binding;
    fn name(self) -> Name;
    /// Project every field declared on a `Keyed` Rust row type. Any non-optional
    /// missing column stays in the list so schema verification and Postgres
    /// `PREPARE` reject it loudly instead of silently reading empty.
    fn row_columns<T: crate::Keyed>() -> Vec<Name> {
        let may_be_absent = T::may_be_absent();
        T::fields()
            .into_iter()
            .map(|(name, ..)| name)
            .filter(|name| {
                *name != "mine"
                    && (!may_be_absent.contains(name)
                        || Self::BINDING.fields.iter().any(|f| f.name == *name))
            })
            .collect()
    }
    fn lock(fields: &[Self]) -> Query<Self> {
        let stmt = Statement::lock(
            Self::BINDING.name,
            fields.iter().map(|f| f.name()).collect::<Vec<_>>(),
        );
        Query::new(if Self::BINDING.singleton {
            stmt.key_col("target_id")
        } else {
            stmt
        })
    }
    fn lock_as<T: crate::Keyed>() -> Query<Self> {
        let stmt = Statement::lock(Self::BINDING.name, Self::row_columns::<T>());
        Query::new(if Self::BINDING.singleton {
            stmt.key_col("target_id")
        } else {
            stmt
        })
    }
    fn lock_many(fields: &[Self]) -> Query<Self> {
        Query::new(Statement::lock_many(
            Self::BINDING.name,
            fields.iter().map(|f| f.name()).collect::<Vec<_>>(),
        ))
    }
    fn lock_many_as<T: crate::Keyed>() -> Query<Self> {
        Query::new(Statement::lock_many(
            Self::BINDING.name,
            Self::row_columns::<T>(),
        ))
    }
    fn lock_under(parent: Self, fields: &[Self]) -> Query<Self> {
        Query::new(Statement::lock_under(
            Self::BINDING.name,
            parent.name(),
            fields.iter().map(|f| f.name()).collect::<Vec<_>>(),
        ))
    }
    /// Lock every child row under `parent` in canonical `id` order, projecting
    /// every column declared on `T` so an added field can never be omitted.
    ///
    /// ```
    /// use c1::pg::Column;
    /// use uuid::Uuid;
    /// #[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize)]
    /// struct LineId(Uuid);
    /// #[derive(c1::Keyed)]
    /// struct Line { id: LineId, deal_id: Uuid, pinned: Option<String> }
    /// c1::pg_table!(table deal_lines {
    ///     target_id: ("uuid", true, None),
    ///     id: ("uuid", true, None),
    ///     deal_id: ("uuid", true, None),
    ///     pinned: ("text", false, None),
    /// });
    /// let stmt: c1::pg::Statement = deal_lines::lock_under_as::<Line>(deal_lines::deal_id).into();
    /// let _ = stmt;
    /// ```
    fn lock_under_as<T: crate::Keyed>(parent: Self) -> Query<Self> {
        Query::new(Statement::lock_under(
            Self::BINDING.name,
            parent.name(),
            Self::row_columns::<T>(),
        ))
    }
    fn exists(keys: &[Match<Self>]) -> Query<Self> {
        Query::new(Statement::exists(
            Self::BINDING.name,
            keys.iter()
                .map(|m| match m {
                    Match::Equal(c) => Match::Equal(c.name()),
                    Match::Folded(c) => Match::Folded(c.name()),
                    Match::UsPhone(c) => Match::UsPhone(c.name()),
                })
                .collect::<Vec<_>>(),
        ))
    }
}
pub trait Writable: Column {
    fn insert() -> Query<Self> {
        let stmt = Statement::insert(Self::BINDING.name);
        Query::new(if Self::BINDING.singleton {
            stmt.key_col("target_id")
        } else {
            stmt
        })
    }
    fn update() -> Query<Self> {
        let stmt = Statement::update(Self::BINDING.name);
        Query::new(if Self::BINDING.singleton {
            stmt.key_col("target_id")
        } else {
            stmt
        })
    }
    fn delete() -> Query<Self> {
        let stmt = Statement::delete(Self::BINDING.name);
        Query::new(if Self::BINDING.singleton {
            stmt.key_col("target_id")
        } else {
            stmt
        })
    }
    fn delete_under(parent: Self) -> Query<Self> {
        Query::new(Statement::delete_under(Self::BINDING.name, parent.name()))
    }
}
pub struct Query<C>(Statement, PhantomData<C>);
impl<C: Column> From<Query<C>> for Statement {
    fn from(mut q: Query<C>) -> Self {
        q.0.binding = Some(C::BINDING.name);
        q.0
    }
}
impl<C: Column> Query<C> {
    fn new(step: Statement) -> Self {
        Self(step, PhantomData)
    }
    pub fn on(self, key: C) -> Self {
        Self::new(self.0.on(key.name()))
    }
    pub fn absent(self, key: C) -> Self {
        Self::new(self.0.absent(key.name()))
    }
    pub fn key_col(self, key: C) -> Self {
        Self::new(self.0.key_col(key.name()))
    }
    pub fn key(self, key: C) -> Self {
        Self::new(self.0.key(key.name()))
    }
    pub fn matching(self, key: C) -> Self {
        Self::new(self.0.matching(&[key.name()]))
    }
    pub fn versioned(self) -> Self {
        Self::new(self.0.versioned())
    }
    /// The rule compares this field of the request with the row, and refuses an
    /// edit made over something else. For a value kept inside a document.
    pub fn over(self, field: &'static str) -> Self {
        Self::new(self.0.over(field))
    }
    /// The new values are worked out from the row as it is now, such as a sum or
    /// an ending. Two people at once are both right, or the rule refuses one.
    pub fn from_the_row(self) -> Self {
        Self::new(self.0.from_the_row())
    }
    pub fn requiring<P: Column>(self, parent: P) -> Self {
        Self::new(self.0.requiring(P::BINDING.name, parent.name()))
    }
    pub fn child_of(self, key: C) -> Self {
        let parent = C::BINDING
            .fields
            .iter()
            .find(|f| f.name == key.name())
            .and_then(|f| f.parent)
            .unwrap_or("");
        Self::new(self.0.child_of(parent, key.name()))
    }
    pub fn with_parent<P: Column>(self, key: C, extra: &[P]) -> Self {
        Self::new(self.0.with_parent(
            P::BINDING.name,
            key.name(),
            extra.iter().map(|f| f.name()).collect::<Vec<_>>(),
        ))
    }
    pub fn set(self, key: C, value: ValueOf) -> Self {
        Self::new(self.0.set(key.name(), value))
    }
    /// Opt-in cross-workspace lock or write authorized by a crossing column
    /// referencing `targets(id)` (e.g. `grower_links::seller`).
    pub fn across<X: Column>(self, crossing: X) -> Self {
        Self::new(self.0.across(X::BINDING.name, crossing.name()))
    }
}

use super::{Compiled, Contract, Store};
use tokio_postgres::types::Type;

fn is_civil_day_param(type_id: std::any::TypeId) -> bool {
    use std::any::TypeId;
    super::Brand::of::<crate::CivilDay>().accepts(type_id)
        || type_id == TypeId::of::<crate::Checked<crate::CivilDay>>()
        || type_id == TypeId::of::<crate::Checked<Option<crate::CivilDay>>>()
}

fn is_instant_param(type_id: std::any::TypeId) -> bool {
    use std::any::TypeId;
    super::Brand::of::<crate::Instant>().accepts(type_id)
        || type_id == TypeId::of::<crate::Checked<crate::Instant>>()
        || type_id == TypeId::of::<crate::Checked<Option<crate::Instant>>>()
}

fn binding(schema: &[Binding], name: &str) -> Result<Binding, Error> {
    schema
        .iter()
        .find(|t| t.name == name)
        .copied()
        .ok_or_else(|| format!("Missing generated relation {name}").into())
}

pub(super) fn bind<M: Store>(s: &Compiled) -> Result<(), Error> {
    if M::SCHEMA.is_empty() {
        return Ok(());
    }
    check_parameters(M::SCHEMA, s)
}
fn check_parameters(schema: &[Binding], s: &Compiled) -> Result<(), Error> {
    let t = binding(schema, s.table)?;
    if t.view && matches!(s.operation, "insert" | "update" | "delete" | "delete_under") {
        return Err(format!("Cannot write view {}", t.name).into());
    }
    if t.view && s.across.is_some() {
        return Err(format!("Cannot use .across() on view {}", t.name).into());
    }
    if s.key_col != "id" {
        let base_name = if t.view {
            t.name.strip_prefix("read_").unwrap_or(t.name)
        } else {
            t.name
        };
        if let Some(base) = schema.iter().find(|b| !b.view && b.name == base_name) {
            let key_field = base
                .fields
                .iter()
                .find(|c| c.name == s.key_col)
                .ok_or_else(|| {
                    format!(
                        "Custom key_col {}.{} does not exist on base table {}",
                        t.name, s.key_col, base.name
                    )
                })?;
            if !key_field.required {
                return Err(format!(
                    "Custom key_col {}.{} must be NOT NULL on base table {}",
                    t.name, s.key_col, base.name
                )
                .into());
            }
        }
    }
    if let Some((parent, key, _)) = &s.locked_parent
        && !t
            .fields
            .iter()
            .any(|c| c.name == *key && c.parent == Some(*parent))
    {
        return Err(format!("{}.{} does not reference {}", t.name, key, parent).into());
    }
    for name in s.columns.iter().chain(&s.input).chain(s.absent.iter()) {
        let column = if s.operation == "lock_many" && *name == "ids" {
            s.key_col
        } else if s.across.is_some() && *name == "across_target" {
            "target_id"
        } else {
            *name
        };
        let c = t
            .fields
            .iter()
            .find(|c| c.name == column)
            .ok_or_else(|| format!("Missing {}.{column} in generated schema", t.name))?;
        if let Some(p) = s.parameters.iter().find(|p| p.name == *name) {
            if s.operation == "lock_many" && *name == "ids" && !p.many {
                return Err(
                    format!("{} must be a Vec for lock_many on {}.id", p.rust, t.name).into(),
                );
            }
            if p.nullable && c.required {
                return Err(format!("{} cannot supply NULL to {}.{column}", p.rust, t.name).into());
            }
            match c.sql {
                "date" if !is_civil_day_param(p.type_id) => {
                    return Err(format!(
                        "{} cannot bind {}.{column} (date requires c1::CivilDay)",
                        p.rust, t.name
                    )
                    .into());
                }
                "timestamp with time zone" if !is_instant_param(p.type_id) => {
                    return Err(format!(
                        "{} cannot bind {}.{column} (timestamptz requires c1::Instant)",
                        p.rust, t.name
                    )
                    .into());
                }
                "timestamp without time zone" => {
                    return Err(format!(
                        "{}.{column} uses unsupported timestamp without time zone; use date or timestamptz",
                        t.name
                    )
                    .into());
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// Verify that a table declared `singleton` actually has `PRIMARY KEY (target_id)`
/// (single-column primary key on `target_id`) in Postgres, catching composite-key drift.
pub(super) fn check_singleton_pk(
    table: &str,
    declared_singleton: bool,
    is_view: bool,
    live_pk: &[String],
) -> Result<(), Error> {
    if declared_singleton {
        if is_view {
            return Err(format!("View {table} cannot be declared `singleton`").into());
        }
        if live_pk != ["target_id"] {
            return Err(format!(
                "Table {table} declared `singleton` must have PRIMARY KEY (target_id), found {live_pk:?}"
            )
            .into());
        }
    }
    Ok(())
}

/// Verify that a custom `.key_col(col)` on `base_table` is `NOT NULL` and backed
/// by a valid, non-partial, non-expression unique index scoped to `(target_id, col)` or `(col)`.
pub(super) fn check_unique_key_col(
    base_table: &str,
    key_col: &str,
    required: bool,
    unique_indexes: &[Vec<String>],
) -> Result<(), Error> {
    if !required {
        return Err(format!("Custom key_col {base_table}.{key_col} must be NOT NULL").into());
    }
    let has_unique = unique_indexes.iter().any(|cols| {
        (cols.len() == 1 && cols[0] == key_col)
            || (cols.len() == 2
                && ((cols[0] == "target_id" && cols[1] == key_col)
                    || (cols[0] == key_col && cols[1] == "target_id")))
    });
    if !has_unique {
        return Err(format!(
            "Custom key_col {base_table}.{key_col} requires a NOT NULL unique index on ({key_col}) or (target_id, {key_col})"
        )
        .into());
    }
    Ok(())
}

// Check only mounted projections and statement sources. Unrelated schema changes
// and additional app-only columns must not invalidate an application.
pub(super) async fn verify(
    tx: &Db<'_>,
    schema: &[Binding],
    views: &[String],
    actions: &[Contract],
    identities: &super::identity::Identities,
) -> Result<serde_json::Value, Error> {
    if schema.is_empty() {
        return Ok(serde_json::Value::Null);
    }
    let db = inspect(tx).await?;
    let mut unique_indexes: BTreeMap<String, Vec<Vec<String>>> = BTreeMap::new();
    for row in tx
        .query(
            "SELECT c.relname::text, array_agg(a.attname::text ORDER BY u.ord)
             FROM pg_index i
             JOIN pg_class c ON c.oid=i.indrelid
             CROSS JOIN LATERAL unnest(i.indkey::int2[]) WITH ORDINALITY AS u(attnum, ord)
             JOIN pg_attribute a ON a.attrelid=c.oid AND a.attnum=u.attnum
             WHERE c.relnamespace=current_schema()::regnamespace
               AND c.relkind='r'
               AND i.indisunique
               AND i.indisvalid
               AND i.indpred IS NULL
               AND i.indexprs IS NULL
             GROUP BY c.relname, i.indexrelid",
            &[],
        )
        .await?
    {
        let table: String = row.try_get(0)?;
        let cols: Vec<String> = row.try_get(1)?;
        unique_indexes.entry(table).or_default().push(cols);
    }
    // Nothing but the insert itself gives these a value.
    let needed: Vec<(String, String)> = tx
        .query(
            "SELECT c.relname::text,a.attname::text FROM pg_attribute a JOIN pg_class c ON c.oid=a.attrelid
             WHERE c.relnamespace=current_schema()::regnamespace AND c.relkind='r' AND a.attnum>0
               AND a.attnotnull AND NOT a.attisdropped AND NOT a.atthasdef AND a.attidentity=''",
            &[],
        )
        .await?
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    let mut used = BTreeMap::new();
    let mut check = |name: &str| -> Result<(), Error> {
        if used.contains_key(name) {
            return Ok(());
        }
        let t = binding(schema, name)?;
        let rel = db
            .get(name)
            .ok_or_else(|| format!("Missing relation {name}"))?;
        if rel.view != t.view {
            return Err(format!("Relation kind changed for {name}").into());
        }
        check_singleton_pk(name, t.singleton, rel.view, &rel.pk)?;
        for c in t.fields {
            let (_, live) = rel
                .fields
                .iter()
                .find(|(_, a)| a.name == c.name)
                .ok_or_else(|| format!("Missing {name}.{}", c.name))?;
            if c.sql != live.sql
                || c.required != live.required
                || c.parent != live.parent.as_deref()
                || c.via != live.via.as_ref().map(|(t, k)| (t.as_str(), k.as_str()))
            {
                return Err(format!(
                    "Schema drift {name}.{}: expected {c:?}, found {live:?}",
                    c.name
                )
                .into());
            }
        }
        used.insert(t.name, t.fields);
        Ok(())
    };
    // Validate every declared singleton against the live PG primary key catalog,
    // even if no mounted view or command touched it yet.
    for t in schema.iter().filter(|t| t.singleton) {
        let rel = db
            .get(t.name)
            .ok_or_else(|| format!("Missing relation {}", t.name))?;
        check_singleton_pk(t.name, t.singleton, rel.view, &rel.pk)?;
    }
    // A read view may hide the source column that established the identity.
    for table in identities.tables() {
        check(table)?;
    }
    for name in views {
        check(name)?;
    }
    for action in actions {
        for s in &action.statements {
            check(s.table)?;
            if let Some((crossing_table, _)) = s.across {
                check(crossing_table)?;
            }
            if let Some((parent, _, _)) = &s.locked_parent {
                check(parent)?
            }
            if let Some((parent, _)) = s.requires {
                check(parent)?
            }
            if s.key_col != "id" {
                let base_name = if db[s.table].view {
                    s.table.strip_prefix("read_").unwrap_or(s.table)
                } else {
                    s.table
                };
                if let Some(base_rel) = db.get(base_name)
                    && !base_rel.view
                {
                    let required = base_rel
                        .fields
                        .iter()
                        .find(|(_, c)| c.name == s.key_col)
                        .map(|(_, c)| c.required)
                        .unwrap_or(false);
                    let idxs = unique_indexes
                        .get(base_name)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    check_unique_key_col(base_name, s.key_col, required, idxs)
                        .map_err(|e| format!("{}.{}: {e}", action.action, s.step))?;
                }
            }
            if s.operation == "insert"
                && let Some((_, column)) = needed.iter().find(|(table, column)| {
                    table == s.table
                        && column != "target_id"
                        && !s.columns.iter().any(|k| k == column)
                })
            {
                return Err(format!(
                    "{}.{} creates {} without {column}, which cannot be empty. Every save would fail.",
                    action.action, s.step, s.table
                )
                .into());
            }
            for p in &s.parameters {
                let ids = s.operation == "lock_many" && p.name == "ids";
                let column = if ids {
                    s.key_col
                } else if s.across.is_some() && p.name == "across_target" {
                    "target_id"
                } else {
                    p.name
                };
                let (oid, c) = db[s.table]
                    .fields
                    .iter()
                    .find(|(_, c)| c.name == column)
                    .ok_or_else(|| format!("Missing {}.{column}", s.table))?;
                let accepts = if ids { p.element_accepts } else { p.accepts };
                let pg_type = Type::from_oid(*oid);
                if !pg_type.as_ref().is_some_and(accepts) {
                    return Err(format!(
                        "{}.{}: {} cannot bind {}.{column} ({})",
                        action.action, s.step, p.rust, s.table, c.sql
                    )
                    .into());
                }
                if pg_type == Some(Type::DATE) && !is_civil_day_param(p.type_id) {
                    return Err(format!(
                        "{}.{}: {}.{column} (date) requires c1::CivilDay, got {}",
                        action.action, s.step, s.table, p.rust
                    )
                    .into());
                }
                if pg_type == Some(Type::TIMESTAMPTZ) && !is_instant_param(p.type_id) {
                    return Err(format!(
                        "{}.{}: {}.{column} (timestamptz) requires c1::Instant, got {}",
                        action.action, s.step, s.table, p.rust
                    )
                    .into());
                }
                if pg_type == Some(Type::TIMESTAMP) {
                    return Err(format!(
                        "{}.{}: {}.{column} uses unsupported timestamp without time zone",
                        action.action, s.step, s.table
                    )
                    .into());
                }
            }
        }
    }
    Ok(serde_json::to_value(used)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pg::Parameter;
    crate::pg_table!(table items { id: ("uuid",true,None), units: ("integer",true,None), });
    #[test]
    fn required_column_rejects_optional_argument_before_sql() {
        let spec: Statement = items::insert().into();
        let mut step = spec.compile(&["units"], None, None).unwrap();
        step.parameters = vec![Parameter::of::<Option<i32>>("units")];
        assert!(
            check_parameters(&[items::BINDING], &step)
                .unwrap_err()
                .to_string()
                .contains("NULL to items.units")
        );
        step.parameters = vec![Parameter::of::<i32>("units")];
        check_parameters(&[items::BINDING], &step).unwrap();

        let many: Statement = items::lock_many(&[items::id, items::units]).into();
        let mut step = many.compile(&["ids"], None, None).unwrap();
        step.parameters = vec![Parameter::of::<uuid::Uuid>("ids")];
        assert!(
            check_parameters(&[items::BINDING], &step)
                .unwrap_err()
                .to_string()
                .contains("must be a Vec")
        );
        step.parameters = vec![Parameter::of::<Vec<uuid::Uuid>>("ids")];
        check_parameters(&[items::BINDING], &step).unwrap();
    }

    #[test]
    fn custom_key_col_requires_not_null_and_target_scoped_unique_index() {
        crate::pg_table!(table custom_rows {
            target_id: ("uuid", true, Some("targets")),
            id: ("uuid", true, None),
            nullable_key: ("uuid", false, None),
            non_unique_key: ("uuid", true, None),
        });
        let nullable_step = Statement::from(
            custom_rows::lock(&[custom_rows::nullable_key]).key_col(custom_rows::nullable_key),
        )
        .compile(&["nullable_key"], None, None)
        .unwrap();
        let err = check_parameters(&[custom_rows::BINDING], &nullable_step)
            .unwrap_err()
            .to_string();
        assert!(err.contains("NOT NULL"), "{err}");

        // Non-unique key_col fails check_unique_key_col.
        let err = check_unique_key_col(
            "custom_rows",
            "non_unique_key",
            true,
            &[vec!["target_id".into(), "id".into()]],
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("unique index"), "{err}");

        // Extra column in composite unique index does NOT satisfy target-scoped uniqueness.
        assert!(
            check_unique_key_col(
                "custom_rows",
                "non_unique_key",
                true,
                &[vec![
                    "target_id".into(),
                    "non_unique_key".into(),
                    "extra".into()
                ]],
            )
            .is_err()
        );

        // Nullable column rejected even if unique index exists.
        assert!(
            check_unique_key_col(
                "custom_rows",
                "nullable_key",
                false,
                &[vec!["target_id".into(), "nullable_key".into()]],
            )
            .is_err()
        );

        // Valid NOT NULL unique index on (target_id, key_col) or (key_col) succeeds.
        check_unique_key_col(
            "custom_rows",
            "non_unique_key",
            true,
            &[vec!["target_id".into(), "non_unique_key".into()]],
        )
        .unwrap();
        check_unique_key_col(
            "custom_rows",
            "non_unique_key",
            true,
            &[vec!["non_unique_key".into()]],
        )
        .unwrap();
    }

    #[test]
    fn temporal_columns_require_civil_day_and_instant_brands() {
        crate::pg_table!(table events {
            id: ("uuid", true, None),
            day: ("date", true, None),
            recorded_at: ("timestamp with time zone", false, None),
            legacy_ts: ("timestamp without time zone", false, None),
        });
        // DATE requires c1::CivilDay
        let mut step = Statement::from(events::insert())
            .compile(&["day"], None, None)
            .unwrap();
        step.parameters = vec![Parameter::of::<String>("day")];
        assert!(
            check_parameters(&[events::BINDING], &step)
                .unwrap_err()
                .to_string()
                .contains("date requires c1::CivilDay")
        );
        step.parameters = vec![Parameter::of::<crate::Instant>("day")];
        assert!(
            check_parameters(&[events::BINDING], &step)
                .unwrap_err()
                .to_string()
                .contains("date requires c1::CivilDay")
        );
        step.parameters = vec![Parameter::of::<crate::CivilDay>("day")];
        check_parameters(&[events::BINDING], &step).unwrap();

        // TIMESTAMPTZ requires c1::Instant / Option<c1::Instant>
        let mut step = Statement::from(events::insert())
            .compile(&["recorded_at"], None, None)
            .unwrap();
        step.parameters = vec![Parameter::of::<Option<String>>("recorded_at")];
        assert!(
            check_parameters(&[events::BINDING], &step)
                .unwrap_err()
                .to_string()
                .contains("timestamptz requires c1::Instant")
        );
        step.parameters = vec![Parameter::of::<Option<crate::CivilDay>>("recorded_at")];
        assert!(
            check_parameters(&[events::BINDING], &step)
                .unwrap_err()
                .to_string()
                .contains("timestamptz requires c1::Instant")
        );
        step.parameters = vec![Parameter::of::<Option<crate::Instant>>("recorded_at")];
        check_parameters(&[events::BINDING], &step).unwrap();

        // TIMESTAMP without time zone is always rejected
        let mut step = Statement::from(events::insert())
            .compile(&["legacy_ts"], None, None)
            .unwrap();
        step.parameters = vec![Parameter::of::<Option<crate::Instant>>("legacy_ts")];
        assert!(
            check_parameters(&[events::BINDING], &step)
                .unwrap_err()
                .to_string()
                .contains("timestamp without time zone")
        );
    }
    #[test]
    fn pg_enum_parity_catches_missing_extra_and_unbound_enums() {
        #[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, crate::fsm::Finite)]
        #[serde(rename_all = "snake_case")]
        enum DemoStep {
            Open,
            Cancel,
        }
        let mut actual = BTreeMap::new();
        actual.insert("c1_reach".into(), vec!["own".into(), "whole".into()]);
        actual.insert("demo_step".into(), vec!["open".into(), "cancel".into()]);
        let binding = EnumBinding::of::<DemoStep>("demo_step");

        // Unbound PG enum fails.
        assert!(
            check_enum_parity(&actual, &[])
                .unwrap_err()
                .to_string()
                .contains("no Rust binding")
        );
        // Matching enum passes.
        check_enum_parity(&actual, std::slice::from_ref(&binding)).unwrap();

        // Missing label in Postgres fails.
        let mut missing = actual.clone();
        missing.insert("demo_step".into(), vec!["open".into()]);
        let err = check_enum_parity(&missing, std::slice::from_ref(&binding))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("missing in DB") && err.contains("cancel"),
            "{err}"
        );

        // Extra label in Postgres fails.
        let mut extra = actual.clone();
        extra.insert(
            "demo_step".into(),
            vec!["open".into(), "cancel".into(), "stale".into()],
        );
        let err = check_enum_parity(&extra, std::slice::from_ref(&binding))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("extra in DB") && err.contains("stale"),
            "{err}"
        );
    }

    #[test]
    fn singleton_catalog_check_requires_exact_target_id_primary_key() {
        check_singleton_pk("dealer_settings", true, false, &["target_id".into()]).unwrap();
        check_singleton_pk("reps", false, false, &["target_id".into(), "rep_id".into()]).unwrap();
        // Composite keys declared as singleton MUST fail catalog verification.
        for (tbl, pk) in [
            ("reps", vec!["target_id".into(), "rep_id".into()]),
            (
                "organizations",
                vec!["target_id".into(), "account_id".into()],
            ),
            (
                "underwriting",
                vec!["target_id".into(), "application_id".into()],
            ),
            ("wallet_yield", vec!["target_id".into(), "wallet_id".into()]),
            ("orders", vec!["target_id".into(), "id".into()]),
            ("no_pk", vec![]),
        ] {
            let err = check_singleton_pk(tbl, true, false, &pk)
                .unwrap_err()
                .to_string();
            assert!(err.contains("PRIMARY KEY (target_id)"), "{tbl}: {err}");
        }
        assert!(
            check_singleton_pk("read_dealer_settings", true, true, &["target_id".into()])
                .unwrap_err()
                .to_string()
                .contains("View")
        );
    }
}
