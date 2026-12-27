//! Scoped statement compiler. The store supplies identifiers and domain
//! values. Authority, predicates, parameter encoding and execution stay here.
use super::*;

type Name = &'static str;
#[derive(Clone, Copy)]
pub enum ValueOf {
    Input,
    Actor,
    Clear,
    Next,
    AfterMax,
}
#[derive(Clone, Copy)]
pub enum Match<C = Name> {
    Equal(C),
    /// Rust trim() followed by eq_ignore_ascii_case(), regardless of database locale.
    Folded(C),
    UsPhone(C),
}

// PostgreSQL btrim() defaults to ordinary spaces. Keep the literal in SQL
// Unicode escape form so prepared queries stay on a single readable line.
const WHITE_SPACE_SQL: &str = concat!(
    r"\0009\000a\000b\000c\000d\0020\0085\00a0\1680",
    r"\2000\2001\2002\2003\2004\2005\2006\2007\2008\2009\200a",
    r"\2028\2029\202f\205f\3000",
);

fn folded(value: &str) -> String {
    format!(r#"lower(btrim({value}, U&'{WHITE_SPACE_SQL}') COLLATE "C")"#)
}

enum Kind {
    Lock(Vec<Name>),
    LockMany(Vec<Name>),
    LockUnder(Name, Vec<Name>),
    Exists(Vec<Match>),
    Insert,
    Update,
    Delete,
    DeleteUnder(Name),
}
pub struct Statement {
    pub(super) binding: Option<Name>,
    table: Name,
    kind: Kind,
    values: Vec<(Name, ValueOf)>,
    keys: Vec<Name>,
    on: Option<Name>,
    fresh: Option<(Name, Name)>,
    parent: Option<(Name, Name)>,
    lookup: Option<(Name, Name, Vec<Name>)>,
    absent: Option<Name>,
    key_col: Name,
    returning: Option<Name>,
    hold: Name,
    /// Some of its rows are for one person.
    addressed: bool,
    /// Whether a `read_<name>` view has a local base table `<name>` to pre-hold.
    has_base: bool,
    /// Optional opt-in cross-workspace crossing `(table, column)` referencing `targets(id)`.
    across: Option<(Name, Name)>,
    over: Over,
}
/// What an update was made over, when its columns do not say so themselves.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Over {
    Unsaid,
    /// The rule compared this field of the request.
    Request(Name),
    /// The new values come from the locked row.
    Row,
}
/// An action has the rows it writes to itself. What it only decides from may be
/// read by others at the same time, but not changed.
pub(super) fn hold(table: &str, updated: &[Name]) -> Name {
    match updated.contains(&table.strip_prefix("read_").unwrap_or(table)) {
        true => "FOR NO KEY UPDATE",
        false => "FOR SHARE",
    }
}
impl Statement {
    pub(crate) fn probe(&self) -> bool {
        matches!(
            self.kind,
            Kind::Lock(_) | Kind::LockMany(_) | Kind::LockUnder(..) | Kind::Exists(_)
        )
    }
    /// The table this updates or deletes from, if it does.
    pub(super) fn updates(&self) -> Option<Name> {
        matches!(
            self.kind,
            Kind::Update | Kind::Delete | Kind::DeleteUnder(_)
        )
        .then_some(self.table)
    }
    pub(super) fn held_among(mut self, updated: &[Name]) -> Self {
        self.hold = hold(self.table, updated);
        self
    }
    pub(super) fn addressed(mut self, addressed: bool) -> Self {
        self.addressed = addressed;
        self
    }
    pub(super) fn has_base(mut self, has_base: bool) -> Self {
        self.has_base = has_base;
        self
    }
    pub(super) fn table(&self) -> Name {
        self.table
    }
    pub(super) fn view(&self) -> &'static str {
        self.table.strip_prefix("read_").unwrap_or_default()
    }
    fn new(table: Name, kind: Kind) -> Self {
        Self {
            table,
            binding: None,
            kind,
            values: vec![],
            keys: vec![],
            on: None,
            fresh: None,
            parent: None,
            lookup: None,
            absent: None,
            key_col: "id",
            returning: None,
            hold: "FOR SHARE",
            addressed: false,
            has_base: true,
            across: None,
            over: Over::Unsaid,
        }
    }
    pub fn lock(view: Name, columns: impl AsRef<[Name]>) -> Self {
        Self::new(view, Kind::Lock(columns.as_ref().to_vec()))
    }
    /// Lock every row named by `ids` in canonical `id` order so concurrent
    /// multi-row actions cannot deadlock.
    pub fn lock_many(view: Name, columns: impl AsRef<[Name]>) -> Self {
        Self::new(view, Kind::LockMany(columns.as_ref().to_vec()))
    }
    /// Lock every child row under `parent` in canonical `id` order.
    pub fn lock_under(view: Name, parent: Name, columns: impl AsRef<[Name]>) -> Self {
        Self::new(view, Kind::LockUnder(parent, columns.as_ref().to_vec())).on(parent)
    }
    pub fn exists(table: Name, any: impl AsRef<[Match]>) -> Self {
        Self::new(table, Kind::Exists(any.as_ref().to_vec()))
    }
    pub fn insert(table: Name) -> Self {
        Self::new(table, Kind::Insert)
    }
    pub fn update(table: Name) -> Self {
        Self::new(table, Kind::Update)
    }
    pub fn delete(table: Name) -> Self {
        Self::new(table, Kind::Delete)
    }
    pub fn delete_under(table: Name, parent: Name) -> Self {
        Self::new(table, Kind::DeleteUnder(parent)).on(parent)
    }
    /// The parent this row belongs to. An update cannot find it under another one.
    pub fn on(mut self, key: Name) -> Self {
        self.on = Some(key);
        self
    }
    pub fn set(mut self, field: Name, value: ValueOf) -> Self {
        self.values.push((field, value));
        self
    }
    pub fn over(mut self, field: Name) -> Self {
        self.over = Over::Request(field);
        self
    }
    pub fn from_the_row(mut self) -> Self {
        self.over = Over::Row;
        self
    }
    /// Opt-in cross-workspace lock/write authorized by a crossing column
    /// referencing `targets(id)` (e.g. `grower_links::seller`).
    pub fn across(mut self, crossing_table: Name, crossing_column: Name) -> Self {
        self.across = Some((crossing_table, crossing_column));
        self
    }
    pub(super) fn is_across(&self) -> bool {
        self.across.is_some()
    }
    /// The field of the request that says what it was made over, if it needs one.
    /// Err names the column nothing was compared for.
    pub(super) fn made_over(&self, parameters: &[Parameter]) -> Result<Option<Name>, Name> {
        if !matches!(self.kind, Kind::Update) || self.absent.is_some() {
            return Ok(None);
        }
        match self.over {
            Over::Request(field) => Ok(Some(field)),
            Over::Row => Ok(None),
            Over::Unsaid => {
                let kept = |p: &&Parameter| {
                    p.name != self.key_col
                        && !(self.across.is_some() && p.name == "across_target")
                        && !self.keys.contains(&p.name)
                };
                let columns = parameters.iter().filter(kept);
                match columns
                    .filter(|p| Some(p.name) != self.on)
                    .find(|p| !p.seen)
                {
                    Some(p) => Err(p.name),
                    None => Ok(None),
                }
            }
        }
    }
    /// Match the submitted version and advance it in the same update.
    pub fn versioned(self) -> Self {
        self.matching(&["version"]).set("version", ValueOf::Next)
    }
    pub fn matching(mut self, keys: &[Name]) -> Self {
        self.keys.extend(keys);
        self
    }
    pub fn absent(mut self, column: Name) -> Self {
        self.absent = Some(column);
        self
    }
    /// Lock the parent selected by the child's scoped FK. Only the named
    /// columns join the existing projection. Callers cannot supply a parent ID.
    pub fn with_parent(mut self, table: Name, key: Name, fields: impl AsRef<[Name]>) -> Self {
        self.lookup = Some((table, key, fields.as_ref().to_vec()));
        self
    }
    pub fn requiring(mut self, relation: Name, column: Name) -> Self {
        self.parent = Some((relation, column));
        self
    }
    pub fn child_of(mut self, table: Name, field: Name) -> Self {
        self.fresh = Some((table, field));
        self
    }
    /// Primary key column for singletons or non-`id` tables (defaults to `"id"`).
    /// Governs `WHERE`, `ORDER BY`, `RETURNING` (unless overridden by `.key()`), and hold probes.
    pub fn key_col(mut self, col: Name) -> Self {
        self.key_col = col;
        self
    }
    pub fn key(mut self, key: Name) -> Self {
        self.returning = Some(key);
        self
    }
}

#[derive(Serialize)]
pub struct Compiled {
    pub parameters: Vec<Parameter>,
    pub step: Name,
    pub operation: Name,
    pub table: Name,
    pub columns: Vec<Name>,
    pub matches: Vec<Name>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub advances_version: bool,
    /// The field of the request the rule compares with the row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub over: Option<Name>,
    /// The column that takes the next number in this workspace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub numbered: Option<Name>,
    /// The locks a guard takes before its view is read, with their positional parameter names.
    #[serde(skip)]
    pub(super) hold: Vec<(String, Vec<Name>)>,
    pub requires: Option<(Name, Name)>,
    pub absent: Option<Name>,
    pub scope: Name,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub across: Option<(Name, Name)>,
    pub returning: Option<Name>,
    pub owner: Option<Name>,
    pub key: Name,
    #[serde(skip)]
    pub key_col: Name,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) output: Option<Brand>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locked_parent: Option<(Name, Name, Vec<Name>)>,
    pub child_of: Option<(Name, Name)>,
    pub sql: String,
    #[serde(skip)]
    pub(super) bindings: Vec<Name>,
    #[serde(skip)]
    pub(super) actor: bool,
    /// True only when a `read_*` probe had the actor/owner `sees` reach predicate injected
    /// (distinct from `addressed`/`only_for`).
    #[serde(skip)]
    pub(super) owner_scoped: bool,
    /// Non-probe local writes authorized by an actor-scoped `read_*::lock_many`:
    /// `(param_name, required_base_relation, allowed_lock_many_step_indices)`.
    #[serde(skip)]
    pub(super) scoped_lock_many_reqs: Vec<(Name, Name, Vec<usize>)>,
    /// True for `.across()` inserts that do not use `.child_of(...)`, requiring an
    /// executed remote parent `HeldProbe` in `target_uuid` before SQL execution.
    #[serde(skip)]
    pub(super) requires_remote_parent_probe: bool,
    pub(super) input: Vec<Name>,
}

fn ident(name: &str) -> Result<&str, Error> {
    reader::identifier(name)
}
/// Locks a view's own row in its table. The view is read in the next statement,
/// which sees what this one waited for, however the view is written.
pub(super) fn hold_row(relation: &str, hold: Name) -> String {
    format!("SELECT FROM {relation} WHERE target_id=$1 AND id=$2 {hold}")
}
fn hold_probe_row(
    relation: &str,
    pk: Name,
    hold: Name,
    parent: Option<Name>,
) -> (String, Vec<Name>) {
    match parent {
        Some(p) => (
            format!("SELECT FROM {relation} WHERE target_id=$1 AND {pk}=$2 AND {p}=$3 {hold}"),
            vec![pk, p],
        ),
        None => (
            format!("SELECT FROM {relation} WHERE target_id=$1 AND {pk}=$2 {hold}"),
            vec![pk],
        ),
    }
}
fn hold_probe_many(
    relation: &str,
    pk: Name,
    hold: Name,
    parent: Option<Name>,
) -> (String, Vec<Name>) {
    match parent {
        Some(p) => (
            format!(
                "SELECT FROM {relation} WHERE target_id=$1 AND {pk}=ANY($2) AND {p}=$3 ORDER BY {pk} {hold}"
            ),
            vec!["ids", p],
        ),
        None => (
            format!(
                "SELECT FROM {relation} WHERE target_id=$1 AND {pk}=ANY($2) ORDER BY {pk} {hold}"
            ),
            vec!["ids"],
        ),
    }
}
fn hold_probe_under(relation: &str, pk: Name, parent: Name, hold: Name) -> (String, Vec<Name>) {
    (
        format!("SELECT FROM {relation} WHERE target_id=$1 AND {parent}=$2 ORDER BY {pk} {hold}"),
        vec![parent],
    )
}
fn slot(bindings: &mut Vec<Name>, name: Name) -> String {
    let index = match bindings.iter().position(|&b| b == name) {
        Some(i) => i,
        None => {
            bindings.push(name);
            bindings.len() - 1
        }
    };
    format!("${}", index + 2)
}
impl Statement {
    pub(super) fn compile(
        mut self,
        fields: &[Name],
        edited: Option<Name>,
        // The permission whose reach decides who sees a row of this view.
        sees: Option<&str>,
    ) -> Result<Compiled, Error> {
        use Kind::*;
        let pk = self.key_col;
        let ret_col = self.returning.unwrap_or(pk);
        if matches!(self.kind, Update | Delete)
            && let Some(key) = self.on
            && key != pk
            && !self.keys.contains(&key)
        {
            self.keys.push(key);
        }
        let table = self.table;
        if self.binding.is_some_and(|t| t != table) {
            return Err(format!("Wrong table for {table}").into());
        }
        ident(table)?;
        ident(pk)?;
        ident(ret_col)?;
        if self.absent.is_some()
            && !matches!(self.kind, Update | Delete | DeleteUnder(_) | Exists(_))
            || !self.keys.is_empty() && !matches!(self.kind, Update | Delete | DeleteUnder(_))
        {
            return Err("Unexpected predicate".into());
        }
        let lookup = self.probe();
        let edited = if lookup { None } else { edited };
        if (lookup || matches!(self.kind, Delete | DeleteUnder(_))) && !self.values.is_empty() {
            return Err("Cannot assign a field on a lookup or delete".into());
        }
        if self.lookup.is_some() && !matches!(self.kind, Lock(_) | LockMany(_) | LockUnder(..)) {
            return Err("Parent projection requires a lock".into());
        }
        let mut input = vec![];
        if let Some((crossing_table, crossing_col)) = self.across {
            ident(crossing_table)?;
            ident(crossing_col)?;
            if !matches!(
                self.kind,
                Lock(_) | LockMany(_) | LockUnder(..) | Insert | Update | Delete | DeleteUnder(_)
            ) {
                return Err("Unsupported .across() on this statement".into());
            }
            input.push("across_target");
        }
        let mut bindings = vec![];
        let mut columns = vec![];
        let mut matches = vec![];
        let mut advances_version = false;
        let mut numbered = None;
        let mut held = vec![];
        let mut actor = false;
        let owner_scoped = sees.is_some();
        let mut conditions = vec!["t.target_id=$1".to_owned()];
        // A row chosen by the request is one this person could have opened.
        if let Some(sees) = sees {
            actor = true;
            let atom = ident(sees)?;
            conditions.push(format!(
                "((t.owner_id={{actor}} \
                 OR EXISTS(SELECT FROM access g WHERE g.actor={{actor}} AND g.target=$1 AND g.read_reach='whole') \
                 OR EXISTS(SELECT FROM access_atoms aa WHERE aa.actor={{actor}} AND aa.target=$1 AND aa.atom='{atom}' AND aa.reach='whole') \
                 OR EXISTS(SELECT FROM user_roles ur JOIN role_atoms ra ON ra.role=ur.role WHERE ur.actor={{actor}} AND ur.target=$1 AND ur.scope_group IS NULL AND ra.atom='{atom}' AND ra.reach='whole') \
                 OR EXISTS(SELECT FROM timed_grants g WHERE g.actor={{actor}} AND g.target=$1 AND g.atom='{atom}' AND g.starts_at<=statement_timestamp() AND g.ends_at>statement_timestamp()) \
                 OR EXISTS(SELECT FROM access_group_atoms aga JOIN group_members gm ON gm.target_id=aga.target AND gm.group_id=aga.group_id WHERE aga.actor={{actor}} AND aga.target=$1 AND aga.atom='{atom}' AND gm.actor=t.owner_id) \
                 OR EXISTS(SELECT FROM user_roles ur JOIN role_atoms ra ON ra.role=ur.role JOIN group_members gm ON gm.target_id=ur.target AND gm.group_id=ur.scope_group WHERE ur.actor={{actor}} AND ur.target=$1 AND ur.scope_group IS NOT NULL AND ra.atom='{atom}' AND ra.reach='whole' AND gm.actor=t.owner_id)) \
                 AND EXISTS(SELECT 1 FROM (VALUES ('{atom}')) AS u(atom) LEFT JOIN c1_known_atoms ka ON ka.atom=u.atom WHERE coalesce(ka.feature,'')='' OR EXISTS(SELECT 1 FROM target_features tf WHERE tf.target_id=$1 AND tf.feature=ka.feature)))"
            ));
        }
        if self.addressed {
            actor = true;
            conditions.push("(t.only_for IS NULL OR t.only_for={actor})".into());
        }
        if let Some(column) = self.absent {
            conditions.push(format!("t.{} IS NULL", ident(column)?));
        }
        if let Some((relation, key)) = self.parent {
            ident(relation)?;
            ident(key)?;
            let pred = match self.kind {
                Exists(_) => format!("p.{key}=t.id"),
                Insert => {
                    let arg = slot(&mut bindings, key);
                    format!("p.{key}={arg}")
                }
                _ => return Err("Unsupported parent predicate".into()),
            };
            conditions.push(format!(
                "EXISTS(SELECT FROM {relation} p WHERE p.target_id=$1 AND {pred})"
            ));
        }
        let (operation, sql) = match self.kind {
            kind @ (Lock(_) | LockMany(_) | LockUnder(..)) => {
                let (op, many, under_parent, fields) = match kind {
                    Lock(fields) => ("lock", false, None, fields),
                    LockMany(fields) => ("lock_many", true, None, fields),
                    LockUnder(parent, fields) => ("lock_under", true, Some(parent), fields),
                    _ => unreachable!(),
                };
                if let Some(parent) = under_parent {
                    if parent == pk {
                        return Err(format!("lock_under requires a parent column, not {pk}").into());
                    }
                    if self.on != Some(parent) {
                        return Err("lock_under cannot override its parent with .on()".into());
                    }
                    input.push(parent);
                    matches.push(parent);
                    let parent_col = ident(parent)?;
                    let arg = slot(&mut bindings, parent);
                    conditions.push(format!("t.{parent_col}={arg}"));
                } else {
                    if many {
                        input.push("ids");
                        let arg = slot(&mut bindings, "ids");
                        conditions.push(format!("t.{pk}=ANY({arg})"));
                    } else {
                        input.push(pk);
                        let arg = slot(&mut bindings, pk);
                        conditions.push(format!("t.{pk}={arg}"));
                    }
                    if let Some(parent) = self.on
                        && parent != pk
                    {
                        input.push(parent);
                        matches.push(parent);
                        let parent_col = ident(parent)?;
                        let arg = slot(&mut bindings, parent);
                        conditions.push(format!("t.{parent_col}={arg}"));
                    }
                }
                let mut projection = fields
                    .iter()
                    .map(|f| Ok(format!("t.{}", ident(f)?)))
                    .collect::<Result<Vec<_>, Error>>()?;
                if projection.is_empty() {
                    return Err("Missing locked projection".into());
                }
                columns.extend_from_slice(&fields);
                let mut from = format!("{table} t");
                // A parent is only read. Everyone under it may read it at once.
                let mut shared = "";
                if let Some((relation, key, ref extra)) = self.lookup {
                    let parent = ident(relation)?;
                    let fk = ident(key)?;
                    if extra.is_empty() {
                        return Err("Missing parent projection".into());
                    }
                    for field in extra {
                        if fields.contains(field) {
                            return Err("Ambiguous lock field".into());
                        }
                        projection.push(format!("p.{}", ident(field)?));
                    }
                    from.push_str(&format!(
                        " JOIN {parent} p ON p.target_id=t.target_id AND p.id=t.{fk}"
                    ));
                    shared = " FOR SHARE OF p";
                }
                let on_parent = self.on.filter(|&p| p != pk);
                let locking = match table.strip_prefix("read_").filter(|_| self.has_base) {
                    Some(own) => {
                        held.push(match (many, under_parent) {
                            (false, _) => hold_probe_row(own, pk, self.hold, on_parent),
                            (true, None) => hold_probe_many(own, pk, self.hold, on_parent),
                            (true, Some(p)) => hold_probe_under(own, pk, p, self.hold),
                        });
                        shared.to_owned()
                    }
                    None => format!(" {} OF t{shared}", self.hold),
                };
                let sql = if many {
                    format!(
                        "SELECT {} FROM {from} WHERE {} ORDER BY t.{pk}{locking}",
                        projection.join(","),
                        conditions.join(" AND ")
                    )
                } else {
                    format!(
                        "SELECT {} FROM {from} WHERE {}{locking}",
                        projection.join(","),
                        conditions.join(" AND ")
                    )
                };
                (op, sql)
            }
            Exists(any) => {
                let mut tests = vec![];
                for m in &any {
                    let key = match m {
                        Match::Equal(k) | Match::Folded(k) | Match::UsPhone(k) => *k,
                    };
                    ident(key)?;
                    input.push(key);
                    columns.push(key);
                    let v = slot(&mut bindings, key);
                    tests.push(match m {
                        Match::Equal(_) => format!("t.{key}={v}"),
                        Match::Folded(_) => format!("({v}<>'' AND {}={})", folded(&format!("t.{key}")), folded(&v)),
                        Match::UsPhone(_) => format!("({v}<>'' AND regexp_replace(t.{key},'[^0-9]','','g') IN ({v},'1'||{v}))"),
                    });
                }
                if tests.is_empty() {
                    return Err("Missing lookup predicate".into());
                }
                conditions.push(format!("({})", tests.join(" OR ")));
                (
                    "exists",
                    format!(
                        "SELECT EXISTS(SELECT FROM {table} t WHERE {}) AS found",
                        conditions.join(" AND ")
                    ),
                )
            }
            Insert | Update => {
                let insert = matches!(self.kind, Insert);
                let mut values = fields
                    .iter()
                    .filter(|&&k| {
                        !(self.across.is_some() && k == "across_target")
                            && (insert || (k != pk && !self.keys.contains(&k)))
                    })
                    .map(|&k| (k, ValueOf::Input))
                    .collect::<Vec<_>>();
                values.extend(self.values);
                if values.is_empty() {
                    return Err("Empty write".into());
                }
                let mut expressions = vec![];

                for (field, value) in values {
                    ident(field)?;
                    if field == "target_id"
                        || columns.contains(&field)
                        || (!insert && (field == pk || field == "id"))
                    {
                        return Err(format!("Invalid assignment {table}.{field}").into());
                    }
                    columns.push(field);
                    expressions.push(match value{
                        ValueOf::Input=>{
                            input.push(field);
                            slot(&mut bindings, field)
                        },
                        ValueOf::Actor=>{actor=true;"{actor}".into()},
                        ValueOf::Clear=>"NULL".into(),
                        ValueOf::Next if !insert=>{
                            advances_version |= field == "version";
                            format!("t.{field}+1")
                        },
                        ValueOf::AfterMax if insert => {
                            numbered = Some(field);
                            if self.across.is_some() {
                                held.push((format!("SELECT c1_hold($1,'{table}.{field}')"), vec![]));
                            }
                            format!(
                                "(SELECT coalesce(max({field}),0)+1 FROM {table} WHERE target_id=$1)"
                            )
                        }
                        _=>return Err(format!("Invalid calculation {field}").into())
                    });
                }
                let mut ret = format!("t.{ret_col}");
                if let Some(field) = edited {
                    if !input.contains(&field) {
                        return Err("Returned field must be written".into());
                    }
                    let arg = slot(&mut bindings, field);
                    ret.push_str(&format!(
                        ",t.{field},(t.{field} IS NOT DISTINCT FROM {arg})"
                    ));
                }
                if insert {
                    conditions.remove(0);
                    let pred = if conditions.is_empty() {
                        String::new()
                    } else {
                        format!(" WHERE {}", conditions.join(" AND "))
                    };
                    (
                        "insert",
                        format!(
                            "INSERT INTO {table} AS t (target_id,{}) SELECT $1,{}{pred} RETURNING {ret}",
                            columns.join(","),
                            expressions.join(",")
                        ),
                    )
                } else {
                    input.push(pk);
                    matches.push(pk);
                    let id_arg = slot(&mut bindings, pk);
                    conditions.push(format!("t.{pk}={id_arg}"));
                    for k in self.keys {
                        ident(k)?;
                        input.push(k);
                        matches.push(k);
                        let arg = slot(&mut bindings, k);
                        conditions.push(format!("t.{k}={arg}"));
                    }
                    let assigns = columns
                        .iter()
                        .zip(expressions)
                        .map(|(c, v)| format!("{c}={v}"))
                        .collect::<Vec<_>>()
                        .join(",");
                    (
                        "update",
                        format!(
                            "UPDATE {table} t SET {assigns} WHERE {} RETURNING {ret}",
                            conditions.join(" AND ")
                        ),
                    )
                }
            }
            Delete => {
                input.push(pk);
                matches.push(pk);
                let pk_arg = slot(&mut bindings, pk);
                conditions.push(format!("t.{pk}={pk_arg}"));
                for k in self.keys {
                    ident(k)?;
                    input.push(k);
                    matches.push(k);
                    let arg = slot(&mut bindings, k);
                    conditions.push(format!("t.{k}={arg}"));
                }
                (
                    "delete",
                    format!(
                        "DELETE FROM {table} t WHERE {} RETURNING t.{ret_col}",
                        conditions.join(" AND ")
                    ),
                )
            }
            DeleteUnder(parent) => {
                if parent == pk {
                    return Err(format!("delete_under requires a parent column, not {pk}").into());
                }
                if self.on != Some(parent) {
                    return Err("delete_under cannot override its parent with .on()".into());
                }
                ident(parent)?;
                input.push(parent);
                matches.push(parent);
                let parent_arg = slot(&mut bindings, parent);
                conditions.push(format!("t.{parent}={parent_arg}"));
                for k in self.keys {
                    if k == parent {
                        continue;
                    }
                    ident(k)?;
                    input.push(k);
                    matches.push(k);
                    let arg = slot(&mut bindings, k);
                    conditions.push(format!("t.{k}={arg}"));
                }
                (
                    "delete_under",
                    format!(
                        "DELETE FROM {table} t WHERE {} RETURNING t.{ret_col}",
                        conditions.join(" AND ")
                    ),
                )
            }
        };
        let sql = if actor {
            sql.replace("{actor}", &format!("${}", bindings.len() + 2))
        } else {
            sql
        };
        if fields.len() != input.len() || fields.iter().any(|k| !input.contains(k)) {
            return Err(format!("Expected {input:?} for {table}, got {fields:?}").into());
        }
        if let Some((parent, key)) = self.fresh {
            if parent.is_empty() {
                return Err(format!("No generated parent for {table}.{key}").into());
            }
            ident(parent)?;
            if !input.contains(&key) || !matches!(operation, "insert" | "update") {
                return Err("Invalid parent key".into());
            }
        }
        if let Some(key) = self.on {
            ident(key)?;
            if !input.contains(&key) || (operation == "update" && columns.contains(&key)) {
                return Err(format!("Parent {key} must constrain the write").into());
            }
        }
        Ok(Compiled {
            matches,
            advances_version,
            over: None,
            numbered,
            hold: held,
            requires: self.parent,
            absent: self.absent,
            owner: self.on,
            key: ret_col,
            key_col: pk,
            output: None,
            child_of: self.fresh,
            locked_parent: self.lookup,
            parameters: vec![],
            step: "",
            operation,
            table,
            columns,
            scope: if self.across.is_some() {
                "across"
            } else {
                "target"
            },
            across: self.across,
            returning: edited,
            sql,
            bindings,
            actor,
            owner_scoped,
            scoped_lock_many_reqs: vec![],
            requires_remote_parent_probe: false,
            input,
        })
    }
}

impl Compiled {
    pub(super) fn probe(&self) -> bool {
        matches!(
            self.operation,
            "lock" | "lock_many" | "lock_under" | "exists"
        )
    }
    pub(super) fn check(
        &self,
        values: &serde_json::Value,
        issued: &[(Name, Uuid)],
    ) -> Result<(), Error> {
        let fields = values.as_object().ok_or("Expected named parameters")?;
        if fields.len() != self.input.len() || self.input.iter().any(|k| !fields.contains_key(*k)) {
            return Err(format!("Unexpected parameters for {}", self.step).into());
        }
        let key = |k: Name| serde_json::from_value::<Uuid>(values[k].clone());
        if let Some((table, field)) = self.child_of
            && !issued.contains(&(table, key(field)?))
        {
            return Err(format!("{} requires a new {table} parent", self.step).into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn folded_match_trims_exactly_rust_whitespace() {
        let expected: String = (char::MIN..=char::MAX)
            .filter(|c| c.is_whitespace())
            .map(|c| format!("\\{:04x}", c as u32))
            .collect();
        assert_eq!(WHITE_SPACE_SQL, expected);
    }

    #[test]
    fn scope_is_issued_by_the_engine() {
        let compile = |statement: Statement, fields: &[Name]| statement.compile(fields, None, None);
        assert!(compile(Statement::insert("notes"), &["target_id", "body"]).is_err());
        let child = compile(
            Statement::lock("items", ["id"]).on("account_id"),
            &["id", "account_id"],
        )
        .unwrap();
        assert!(child.sql.contains("t.account_id="));
        let owner = compile(
            Statement::lock("items", ["id"])
                .on("id")
                .with_parent("stores", "store_id", ["name"]),
            &["id"],
        )
        .unwrap();
        assert!(
            owner
                .sql
                .contains("p.target_id=t.target_id AND p.id=t.store_id")
        );
        assert!(owner.sql.contains("FOR SHARE OF t FOR SHARE OF p"));
        let mine = Statement::lock("items", ["id"]).held_among(&["items"]);
        assert!(
            compile(mine, &["id"])
                .unwrap()
                .sql
                .contains("FOR NO KEY UPDATE OF t")
        );
        assert!(
            compile(
                Statement::lock("items", ["id"]).with_parent("stores", "store_id", ["id"]),
                &["id"]
            )
            .is_err()
        );
        let edit = compile(
            Statement::update("notes").on("item_id"),
            &["id", "item_id", "body"],
        )
        .unwrap();
        assert_eq!(edit.columns, ["body"]);
        assert!(edit.sql.contains("t.item_id=$4"));
        assert!(!edit.sql.contains("jsonb_populate_record"));
        let many = compile(
            Statement::lock_many("items", ["id", "price"]).on("catalog_id"),
            &["ids", "catalog_id"],
        )
        .unwrap();
        assert_eq!(many.operation, "lock_many");
        assert!(!many.sql.contains("jsonb"));
        assert!(many.sql.contains("SELECT t.id,t.price FROM items t"));
        assert!(many.sql.contains("ORDER BY t.id FOR SHARE OF t"));
        assert!(many.sql.contains("t.catalog_id="));
        let under = compile(
            Statement::lock_under("lines", "deal_id", ["id", "quantity"]).held_among(&["lines"]),
            &["deal_id"],
        )
        .unwrap();
        assert_eq!(under.operation, "lock_under");
        assert!(under.sql.contains("t.deal_id="));
        assert!(under.sql.contains("ORDER BY t.id FOR NO KEY UPDATE OF t"));
        assert!(compile(Statement::lock_under("lines", "id", ["id"]), &["id"]).is_err());
        let view_many = compile(
            Statement::lock_many("read_items", ["id"]).held_among(&["items"]),
            &["ids"],
        )
        .unwrap();
        assert_eq!(view_many.hold.len(), 1);
        assert!(
            view_many.hold[0]
                .0
                .contains("ORDER BY id FOR NO KEY UPDATE")
        );
    }

    #[test]
    fn a_chosen_row_is_one_the_person_can_see() {
        let lock = || Statement::lock("read_items", ["id"]);
        let open = lock().compile(&["id"], None, None).unwrap();
        assert!(!open.actor && !open.sql.contains("owner_id"));
        let held = lock().compile(&["id"], None, Some("read")).unwrap();
        assert!(held.actor && held.sql.contains("t.owner_id=$3 OR EXISTS"));
        assert!(held.sql.contains("g.read_reach='whole'"));
        assert!(held.sql.contains("AND ra.reach='whole'"));
        assert!(held.sql.contains("target_features"));
    }

    #[test]
    fn across_scopes_write_and_lock_to_explicit_across_target() {
        let upd = Statement::update("deals")
            .across("grower_links", "seller")
            .compile(&["across_target", "id", "state"], None, None)
            .unwrap();
        assert_eq!(upd.scope, "across");
        assert_eq!(upd.across, Some(("grower_links", "seller")));
        assert_eq!(upd.columns, ["state"]);
        assert!(upd.sql.contains("WHERE t.target_id=$1 AND t.id=$3"));

        let ins = Statement::insert("deal_notes")
            .across("grower_links", "seller")
            .compile(&["across_target", "body"], None, None)
            .unwrap();
        assert_eq!(ins.scope, "across");
        assert_eq!(ins.columns, ["body"]);
        assert!(
            ins.sql
                .contains("INSERT INTO deal_notes AS t (target_id,body) SELECT $1,$2")
        );

        let lck = Statement::lock("deals", ["id", "state"])
            .across("grower_links", "seller")
            .compile(&["across_target", "id"], None, None)
            .unwrap();
        assert_eq!(lck.scope, "across");
        assert!(lck.sql.contains("WHERE t.target_id=$1 AND t.id=$2"));

        assert!(
            Statement::exists("deals", [Match::Equal("state")])
                .across("grower_links", "seller")
                .compile(&["across_target", "state"], None, None)
                .is_err()
        );
    }

    #[test]
    fn key_col_and_guarded_delete_compile_for_singleton_and_child_tables() {
        // Singleton table keyed by `(target_id, applicant_id)`.
        let vault_lock = Statement::lock("gov_id_vault", ["applicant_id", "generation"])
            .key_col("applicant_id")
            .held_among(&["gov_id_vault"])
            .compile(&["applicant_id"], None, None)
            .unwrap();
        assert_eq!(vault_lock.key, "applicant_id");
        assert_eq!(vault_lock.key_col, "applicant_id");
        assert!(vault_lock.sql.contains("t.applicant_id=$2"));
        assert!(!vault_lock.sql.contains("t.id"));

        let vault_under = Statement::lock_under(
            "gov_id_vault",
            "application_id",
            ["applicant_id", "generation"],
        )
        .key_col("applicant_id")
        .held_among(&["gov_id_vault"])
        .compile(&["application_id"], None, None)
        .unwrap();
        assert!(
            vault_under
                .sql
                .contains("ORDER BY t.applicant_id FOR NO KEY UPDATE OF t")
        );
        assert!(!vault_under.sql.contains("ORDER BY t.id"));

        let vault_upd = Statement::update("gov_id_vault")
            .key_col("applicant_id")
            .compile(&["applicant_id", "key_id"], None, None)
            .unwrap();
        assert_eq!(vault_upd.columns, ["key_id"]);
        assert!(
            vault_upd
                .sql
                .contains("WHERE t.target_id=$1 AND t.applicant_id=$3 RETURNING t.applicant_id")
        );
        assert!(!vault_upd.sql.contains("t.id"));

        // Physical `id` stays immutable on update even when `.key_col` != `"id"`.
        let id_overwrite = Statement::update("gov_id_vault")
            .key_col("applicant_id")
            .compile(&["applicant_id", "id", "key_id"], None, None);
        assert!(
            id_overwrite
                .err()
                .expect("updating physical id under custom key_col must fail")
                .to_string()
                .contains("Invalid assignment gov_id_vault.id")
        );

        let vault_del = Statement::delete("gov_id_vault")
            .key_col("applicant_id")
            .compile(&["applicant_id"], None, None)
            .unwrap();
        assert_eq!(vault_del.operation, "delete");
        assert_eq!(vault_del.key, "applicant_id");
        assert_eq!(
            vault_del.sql,
            "DELETE FROM gov_id_vault t WHERE t.target_id=$1 AND t.applicant_id=$2 RETURNING t.applicant_id"
        );

        let figs_del = Statement::delete_under("applicant_figures", "applicant_id")
            .compile(&["applicant_id"], None, None)
            .unwrap();
        assert_eq!(figs_del.operation, "delete_under");
        assert_eq!(figs_del.owner, Some("applicant_id"));
        assert_eq!(
            figs_del.sql,
            "DELETE FROM applicant_figures t WHERE t.target_id=$1 AND t.applicant_id=$2 RETURNING t.id"
        );
    }

    #[test]
    fn child_needs_the_exact_parent_insert() {
        let child = Statement::insert("notes")
            .child_of("items", "item_id")
            .compile(&["item_id"], None, None)
            .unwrap();
        let id = Uuid::nil();
        let args = json!({"item_id":id});
        assert!(child.check(&args, &[]).is_err());
        assert!(child.check(&args, &[("names", id)]).is_err());
        assert!(
            child
                .check(&args, &[("items", Uuid::from_u128(1))])
                .is_err()
        );
        assert!(child.check(&args, &[("items", id)]).is_ok());
    }
}
