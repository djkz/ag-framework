use super::writes::{Compiled, Statement};
use super::*;
use serde_json::Value;
use tokio_postgres::types::ToSql;

/// One direct write from the checked change. Derived changes supply their
/// typed fields. Manual changes list them exhaustively.
#[macro_export]
macro_rules! persist {
    (@name $change:ident) => { stringify!($change) };
    (@name $change:ident as $step:ident) => { stringify!($step) };
    (@fields $change:ident) => { $change::__c1_parameters() };
    (@fields $change:ident { $($key:ident),+ }) => {
        vec![$($crate::pg::Parameter::field(stringify!($key), |s:&$change| &s.$key)),+]
    };
    // Generated edits write one column each, all through the same statement.
    ($model:ty, $change:ident @columns { $guard:ident: $row:ty } => $statement:expr $(,)?) => {
        impl $crate::pg::Statements for $change {
            type Inputs = ($row,);
            fn guards() -> Vec<$crate::pg::Guard> {
                vec![$crate::pg::Guard::of::<$model, $row>(stringify!($guard))]
            }
            fn declarations() -> Vec<$crate::pg::Declaration> {
                $change::__c1_columns()
                    .into_iter()
                    .map(|(step, fields)| (step, fields, ($statement).into()))
                    .collect()
            }
            fn step(&self) -> &'static str {
                self.__c1_column()
            }
            fn pg_params(&self) -> Result<::std::collections::BTreeMap<&'static str, $crate::pg::PgValue>, $crate::pg::Error> {
                self.__c1_pg_params()
            }
        }
        $crate::persist!(@finish $model, $change);
    };
    (@pg_params $self:expr) => { $self.__c1_pg_params() };
    (@pg_params $self:expr, { $($key:ident),+ }) => {{
        let mut params = ::std::collections::BTreeMap::new();
        $(params.insert(stringify!($key), $crate::pg::Storage::to_pg(&$self.$key)?);)+
        Ok(params)
    }};
    (@finish $model:ty, $change:ident) => {
        impl $crate::pg::Persist<$model> for $change {
            type Steps = Self;
            async fn persist(self, grant: $crate::pg::Grant<'_, '_, $model, Self>)
                -> Result<$crate::pg::Write<<$model as $crate::Resource>::Refusal,
                <<Self as $crate::Effect<$model>>::Row as $crate::Keyed>::Key>, $crate::pg::Error> {
                grant.finish(self).await
            }
        }
    };
    ($model:ty, $change:ident $({ $($key:ident),+ $(,)? })?
        $(@guards { $($guard:ident:$row:ty),+ $(,)? })? $(as $step:ident)? => $statement:expr $(,)?) => {
        impl $crate::pg::Statements for $change {
            type Inputs = ($($($row,)+)?);
            $(fn guards() -> Vec<$crate::pg::Guard> {
                vec![$($crate::pg::Guard::of::<$model,$row>(stringify!($guard))),+]
            })?
            fn declarations() -> Vec<$crate::pg::Declaration> {
                vec![($crate::persist!(@name $change $(as $step)?),
                    $crate::persist!(@fields $change $({ $($key),+ })?), ($statement).into())]
            }
            fn step(&self) -> &'static str {
                $(let Self { $($key: _),+ } = self;)?
                $crate::persist!(@name $change $(as $step)?)
            }
            fn pg_params(&self) -> Result<::std::collections::BTreeMap<&'static str, $crate::pg::PgValue>, $crate::pg::Error> {
                $crate::persist!(@pg_params self $(, { $($key),+ })?)
            }
        }
        $crate::persist!(@finish $model, $change);
    };
}

/// The enum is both the action-specific capability set and the typed inputs.
/// The fields provide assignments by name, never by argument position.
#[macro_export]
macro_rules! statements {
    ($vis:vis enum $name:ident { $(@inputs $facts:ident)? $(@guards $model:ident { $($guard:ident:$row:ty),+ $(,)? })? $(@generated_probes $generated_probes:literal)? $($step:ident { $($k:ident: $ty:ty),* $(,)? } => $stmt:expr),+ $(,)? }) => {
        #[derive(serde::Serialize)]
        #[serde(untagged)]
        $vis enum $name { $($step { $($k:$ty),* }),+ }
        impl $crate::pg::Statements for $name {
            type Inputs = ($($crate::pg::FactSet<$facts>,)? $($($row,)+)?);
            $(const GENERATED_PROBES: ::core::option::Option<usize> = ::core::option::Option::Some($generated_probes);)?
            $(fn inputs() -> Option<&'static str> { Some(std::any::type_name::<$facts>()) })?
            $(fn guards() -> Vec<$crate::pg::Guard> {
                vec![$($crate::pg::Guard::of::<$model,$row>(stringify!($guard))),+]
            })?
            fn declarations() -> Vec<$crate::pg::Declaration> {
                vec![$((stringify!($step), vec![$($crate::pg::Parameter::of::<$ty>(stringify!($k))),*], ($stmt).into())),+]
            }
            fn step(&self) -> &'static str {
                match self { $(Self::$step { .. } => stringify!($step)),+ }
            }
            fn pg_params(&self) -> Result<::std::collections::BTreeMap<&'static str, $crate::pg::PgValue>, $crate::pg::Error> {
                let mut params = ::std::collections::BTreeMap::new();
                match self {
                    $(Self::$step { $($k),* } => {
                        $(params.insert(stringify!($k), $crate::pg::Storage::to_pg($k)?);)*
                    }),+
                }
                Ok(params)
            }
        }
    }
}
pub type Declaration = (&'static str, Vec<Parameter>, Statement);
pub trait Statements: Serialize + Send + Sync + 'static {
    type Inputs;
    const GENERATED_PROBES: Option<usize> = None;
    fn inputs() -> Option<&'static str> {
        None
    }
    fn guards() -> Vec<Guard> {
        vec![]
    }
    fn declarations() -> Vec<Declaration>;
    fn step(&self) -> &'static str;
    fn pg_params(&self) -> Result<std::collections::BTreeMap<&'static str, PgValue>, Error>;
}

/// Compiled from the resident relation, with precisely the same actor and grant
/// predicate. Guard reads are consumed by the controller before Grant exists.
pub struct Guard {
    step: &'static str,
    relation: &'static str,
    parameter: Parameter,
}
impl Guard {
    pub fn of<M: HasRows<T>, T: Keyed<Key: Storage>>(step: &'static str) -> Self {
        Self {
            step,
            relation: M::RELATION,
            parameter: Parameter::of::<T::Key>("id"),
        }
    }
    fn compile<M: Store>(
        self,
        rows: &std::collections::BTreeMap<&str, String>,
        identities: &identity::Identities,
        updated: &[&'static str],
    ) -> Result<Compiled, Error> {
        let sql = rows
            .get(self.relation)
            .ok_or("Guard requires a lockable mounted read")?
            .clone();
        let has = |t: &schema::Binding, key| t.fields.iter().any(|f| f.name == key);
        let base = |name: &str| M::SCHEMA.iter().find(|t| !t.view && t.name == name);
        let own = base(self.relation)
            .filter(|t| has(t, "target_id") && has(t, "id"))
            .ok_or_else(|| {
                format!(
                    "{} needs a table {0} with target_id and id to hold",
                    self.relation
                )
            })?;
        let table = M::SCHEMA
            .iter()
            .find(|t| t.view && t.name.strip_prefix("read_") == Some(self.relation))
            .ok_or("Missing guard view binding")?;
        let mut hold = vec![(
            writes::hold_row(self.relation, writes::hold(self.relation, updated)),
            vec!["id"],
        )];
        // When the owner is on a parent, so is the permission. Hold that row
        // too, first and shared: it cannot change hands during the edit.
        let mut authority = None;
        if has(table, "owner_id") && !has(own, "owner_id") {
            let (key, parent) = own
                .fields
                .iter()
                .filter_map(|f| Some((f.name, f.parent?)))
                .find(|(_, parent)| base(parent).is_some_and(|t| has(t, "owner_id")))
                .ok_or_else(|| {
                    format!(
                        "{} has an owner, but no parent table with owner_id",
                        self.relation
                    )
                })?;
            hold.insert(
                0,
                (
                    format!(
                        "SELECT FROM {parent} WHERE target_id=$1 AND id=(SELECT {key} FROM {} WHERE target_id=$1 AND id=$2) FOR SHARE",
                        self.relation
                    ),
                    vec!["id"],
                ),
            );
            authority = Some((parent, key, vec![]));
        }
        let mut step = Compiled {
            parameters: vec![self.parameter],
            step: self.step,
            operation: "lock",
            table: table.name,
            columns: table
                .fields
                .iter()
                .map(|f| f.name)
                .filter(|k| !matches!(*k, "target_id" | "owner_id" | "sort_key"))
                .collect(),
            matches: vec![],
            advances_version: false,
            over: None,
            numbered: None,
            hold,
            requires: None,
            absent: None,
            scope: "guard",
            across: None,
            returning: None,
            owner: None,
            key: "id",
            key_col: "id",
            output: None,
            locked_parent: authority,
            child_of: None,
            sql,
            bindings: vec!["id"],
            actor: true,
            owner_scoped: true,
            scoped_lock_many_reqs: vec![],
            requires_remote_parent_probe: false,
            input: vec!["id"],
        };
        identities.bind(&mut step)?;
        Ok(step)
    }
}

/// What a table says about its rows holds for every command that writes one.
pub(super) fn ways_in(contracts: &[Contract], triggers: &[Trigger]) -> Result<(), Error> {
    let writes = |c: &'_ Contract| -> Vec<(&'static str, &'static str, Vec<&'static str>, bool)> {
        let steps = c.statements.iter();
        let steps = steps
            .filter(|s| matches!(s.operation, "insert" | "update" | "delete" | "delete_under"));
        steps
            .map(|s| (s.operation, s.table, s.columns.clone(), s.across.is_some()))
            .collect()
    };
    for c in contracts {
        for (operation, table, columns, is_across) in writes(c) {
            let stepped = |o: &Contract| o.stepped && o.relation == table;
            if !is_across && c.relation != table && contracts.iter().any(stepped) {
                return Err(format!(
                    "{} writes {table}, whose rows have a status, on the way to {}. Make the row its result, so that it names a step.",
                    c.action, c.relation
                )
                .into());
            }
            let missed = triggers.iter().find(|t| {
                let on_change = matches!(t.after, After::UpdateOf(k) if columns.contains(&k));
                let on_arrival = |o: &Trigger| {
                    matches!(o.after, After::Insert) && (o.table, o.function) == (table, t.function)
                };
                operation == "insert"
                    && t.table == table
                    && on_change
                    && !triggers.iter().any(on_arrival)
            });
            if let Some(t) = missed {
                return Err(format!(
                    "{} makes a row of {table} that already has what {} waits for, so {} never runs. Add the same trigger After::Insert.",
                    c.action, t.name, t.function
                )
                .into());
            }
        }
    }
    Ok(())
}

/// A request field named like a column of the row it creates has to reach it.
/// Otherwise the save commits and the column keeps its default.
pub(super) fn stores(
    schema: &[schema::Binding],
    shape: &Value,
    contract: &Contract,
) -> Result<(), Error> {
    let named = |name: &str| {
        let plain = |s: &str| s.replace('_', "").to_lowercase();
        plain(name) == plain(contract.action)
    };
    let open = |v: &Value| match v["$ref"].as_str() {
        Some(at) => shape.pointer(&at[1..]).cloned().unwrap_or_default(),
        None => v.clone(),
    };
    fn collect_choices<'a>(shape: &'a Value, node: &'a Value, out: &mut Vec<&'a Value>) {
        let node = match node["$ref"].as_str() {
            Some(at) => shape.pointer(&at[1..]).unwrap_or(node),
            None => node,
        };
        if let Some(sub) = node["oneOf"]
            .as_array()
            .or_else(|| node["anyOf"].as_array())
        {
            for item in sub {
                collect_choices(shape, item, out);
            }
        } else {
            out.push(node);
        }
    }
    let mut choices = Vec::new();
    collect_choices(shape, shape, &mut choices);
    let Some(request) = choices
        .into_iter()
        .filter_map(|c| c["properties"].as_object()?.iter().find(|(k, _)| named(k)))
        .map(|(_, v)| open(v))
        .next()
    else {
        return match contract.statements.iter().any(|s| s.over.is_some()) {
            true => Err(format!(
                "{}: cannot find its request in the command schema",
                contract.action
            )
            .into()),
            false => Ok(()),
        };
    };
    let input = open(&request["properties"]["input"]);
    let fields = [&request, &input]
        .into_iter()
        .filter_map(|v| v["properties"].as_object())
        .flat_map(|p| p.keys());
    for s in &contract.statements {
        if let Some(over) = s.over.filter(|o| !fields.clone().any(|f| f == o)) {
            return Err(format!(
                "{}.{} says it was made over `{over}`, which its request does not carry.",
                contract.action, s.step
            )
            .into());
        }
    }
    let writes =
        |s: &&Compiled| matches!(s.operation, "insert" | "update" | "delete" | "delete_under");
    let written: Vec<_> = contract.statements.iter().filter(writes).collect();
    let made = |s: &&&Compiled| s.operation == "insert" && s.table == contract.relation;
    let Some(new) = written.iter().find(made) else {
        return Ok(());
    };
    let table = schema.iter().find(|t| t.name == new.table);
    // `id` is whose row it goes under, never the new one.
    for field in fields.filter(|f| *f != "id") {
        let column = table.is_some_and(|t| t.fields.iter().any(|c| c.name == field));
        if column && !written.iter().any(|s| s.columns.iter().any(|c| c == field)) {
            return Err(format!(
                "{} asks for `{field}` and never writes it to {}. The save would commit without it.",
                contract.action, new.table
            )
            .into());
        }
    }
    Ok(())
}

fn record_across_targets(
    contract: &Contract,
    table: &str,
    row_json: &Value,
    out: &mut Vec<(&'static str, &'static str, Uuid)>,
) {
    let base = table.strip_prefix("read_").unwrap_or(table);
    for stmt in &contract.statements {
        if let Some((ct, cc)) = stmt.across
            && ct == base
            && let Some(id) = row_json
                .get(cc)
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<Uuid>().ok())
        {
            let entry = (ct, cc, id);
            if !out.contains(&entry) {
                out.push(entry);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HeldProbe {
    pub step_idx: usize,
    pub target: Uuid,
    pub table: &'static str,
    pub operation: &'static str,
    pub parent_col: Option<&'static str>,
    pub parent_id: Option<Uuid>,
}

fn probe_base_table(plan: &Compiled) -> Option<&'static str> {
    if let Some(base) = plan.table.strip_prefix("read_") {
        (plan.scope == "guard" || !plan.hold.is_empty()).then_some(base)
    } else {
        Some(plan.table)
    }
}

pub(super) async fn locked(
    db: &Db<'_>,
    session: &Session,
    contract: &Contract,
    keys: &[crate::policy::RowKey],
    across_targets: &mut Vec<(&'static str, &'static str, Uuid)>,
    held_probes: &mut Vec<HeldProbe>,
) -> Result<Option<Vec<Value>>, Error> {
    let guards = contract
        .statements
        .iter()
        .enumerate()
        .take_while(|(_, s)| s.scope == "guard");
    if guards.clone().count() != keys.len() && !(guards.clone().count() == 2 && keys.len() == 1) {
        return Err("Action and store disagree on guarded inputs".into());
    }
    let mut rows = Vec::new();
    for ((step_idx, plan), key) in guards.zip(keys) {
        if plan.table.strip_prefix("read_") != Some(key.relation)
            || plan.output.is_none_or(|b| b.id != key.brand.id)
        {
            return Err("Guard row type differs from its registered lock".into());
        }
        let scope = &session.scope;
        // Two statements: the read has to see what the lock waited for.
        for (hold, _) in &plan.hold {
            db.execute(hold, &[&scope.target, &key.id]).await?;
        }
        let result = db
            .query_opt(
                &plan.sql,
                &[
                    &scope.target,
                    &scope.actor,
                    &session.whole_atoms,
                    &session.own_atoms,
                    &session.group_owners,
                    &key.id,
                ],
            )
            .await;
        #[cfg(debug_assertions)]
        super::trace::statement(plan, &result);
        match result? {
            Some(row) => {
                let json = codec::row_to_json(&row, 0)?;
                record_across_targets(contract, plan.table, &json, across_targets);
                if let Some(table) = probe_base_table(plan) {
                    held_probes.push(HeldProbe {
                        step_idx,
                        target: scope.target,
                        table,
                        operation: "lock",
                        parent_col: None,
                        parent_id: Some(key.id),
                    });
                }
                rows.push(json);
            }
            // Without the first there is nothing to stand on.
            None if rows.is_empty() => return Ok(None),
            None => rows.push(Value::Null),
        }
    }
    Ok(Some(rows))
}

/// Return the base table referenced by `table.column` via a scoped/shared FK or paired FK.
fn referenced_relation(
    schema: &[schema::Binding],
    table: &str,
    column: &str,
) -> Option<&'static str> {
    let base_name = table.strip_prefix("read_").unwrap_or(table);
    schema
        .iter()
        .find(|t| !t.view && t.name == base_name)
        .and_then(|t| t.fields.iter().find(|f| f.name == column))
        .and_then(|f| f.parent.or_else(|| f.via.map(|(tbl, _)| tbl)))
}

fn resolve_relation<'a>(sources: &[(&'static str, &'static str)], name: &'a str) -> &'a str {
    match name.strip_prefix("read_") {
        Some(view_rel) => sources
            .iter()
            .find_map(|(rel, base)| (*rel == view_rel).then_some(*base))
            .unwrap_or(view_rel),
        None => name,
    }
}

/// Does a candidate table/view satisfy the relation expected by `plan.table`'s `param_name`?
fn param_matches_relation(
    schema: &[schema::Binding],
    relation_sources: &[(&'static str, &'static str)],
    plan: &Compiled,
    param_name: &str,
    candidate_table: &str,
) -> bool {
    if schema.is_empty() {
        return true;
    }
    let cand_base = resolve_relation(relation_sources, candidate_table);
    let plan_base = resolve_relation(relation_sources, plan.table);
    let col_name = if plan.operation == "lock_many" && param_name == "ids" {
        plan.key_col
    } else {
        param_name
    };
    let ref_rel = referenced_relation(schema, plan_base, col_name);
    if col_name == plan.key_col {
        cand_base == plan_base || ref_rel == Some(cand_base)
    } else if let Some(rel) = ref_rel {
        cand_base == rel
    } else {
        true
    }
}

/// Does this column name a row that belongs to a person?
fn under_an_owner(schema: &[schema::Binding], table: &str, column: &str) -> bool {
    let base = |name: &str| schema.iter().find(|t| !t.view && t.name == name);
    base(table)
        .and_then(|t| t.fields.iter().find(|f| f.name == column))
        .and_then(|f| base(f.parent?))
        .is_some_and(|parent| parent.fields.iter().any(|f| f.name == "owner_id"))
}

pub(super) fn compile<M: Store>(
    action: &Contract,
    identities: &identity::Identities,
    rows: &std::collections::BTreeMap<&str, String>,
) -> Result<Vec<Compiled>, Error> {
    let mut steps = Vec::new();
    let declarations = (action.declarations)();
    let mut updated: Vec<_> = declarations
        .iter()
        .filter_map(|(.., s)| s.updates())
        .collect();
    // Serialize fenced balance writers on their parent lock (`FOR NO KEY UPDATE`),
    // even when a command inserts child rows only.
    for fence in M::FENCES {
        if let Some((parent_tbl, _)) = fence.parent
            && declarations
                .iter()
                .any(|(.., s)| !s.probe() && s.table() == fence.writing)
            && !updated.contains(&parent_tbl)
        {
            updated.push(parent_tbl);
        }
    }
    for (rel, base) in M::RELATION_SOURCES {
        if updated.contains(base) && !updated.contains(rel) {
            updated.push(rel);
        }
    }
    for guard in (action.guards)() {
        if steps.iter().any(|s: &Compiled| s.step == guard.step) {
            return Err("Duplicate guard".into());
        }
        steps.push(guard.compile::<M>(rows, identities, &updated)?);
    }
    action.verify_probes(&declarations)?;
    for (name, parameters, spec) in declarations {
        if steps.iter().any(|s: &Compiled| s.step == name) {
            return Err(format!("Duplicate step {name}").into());
        }
        if !M::SCHEMA.is_empty() && spec.binding.is_none() {
            return Err(format!(
                "{}.{}: use a generated table from store/db.rs",
                action.action, name
            )
            .into());
        }
        let sees = match !spec.is_across() && spec.probe() && reader::owned::<M>(spec.view()) {
            true => Some(reader::atom(&M::SEES)?),
            false => None,
        };
        // The table alone cannot say that a row is for somebody else.
        let table = spec.table();
        let addressed = !spec.is_across()
            && spec.probe()
            && reader::addressed::<M>(table.strip_prefix("read_").unwrap_or(table));
        if addressed && spec.view().is_empty() {
            let step = format!("{}.{name}", action.action);
            return Err(
                format!("{step}: some {table} are for one person. Use read_{table}.").into(),
            );
        }
        let over = spec.made_over(&parameters).map_err(|column| {
            format!(
                "{0}.{name} saves {table}.{column} whatever was there, so of two people at once the first is lost without a word. Send what the person saw as c1::Was and save what `then` returns. If the new value comes from the row itself, say from_the_row().",
                action.action
            )
        })?;
        let view = spec.view();
        let has_base = M::SCHEMA.is_empty()
            || view.is_empty()
            || M::SCHEMA.iter().any(|t| !t.view && t.name == view);
        let mut sql = spec
            .held_among(&updated)
            .addressed(addressed)
            .has_base(has_base)
            .compile(
                &parameters.iter().map(|p| p.name).collect::<Vec<_>>(),
                action.field.as_ref().map(|f| f.name),
                sees.as_deref(),
            )
            .map_err(|e| format!("{}.{}: {e}", action.action, name))?;
        sql.step = name;
        sql.parameters = parameters;
        sql.over = over;
        if let Some((crossing_table, crossing_col)) = sql.across {
            if M::SCHEMA.is_empty() {
                return Err(format!(
                    "{}.{}: .across({crossing_table}.{crossing_col}) requires Store::SCHEMA",
                    action.action, name
                )
                .into());
            }
            let cross = M::SCHEMA
                .iter()
                .find(|t| !t.view && t.name == crossing_table)
                .ok_or_else(|| {
                    format!(
                        "{}.{}: .across({crossing_table}.{crossing_col}) references unknown base table {crossing_table}",
                        action.action, name
                    )
                })?;
            let col = cross
                .fields
                .iter()
                .find(|f| f.name == crossing_col)
                .ok_or_else(|| {
                    format!(
                        "{}.{}: .across({crossing_table}.{crossing_col}) references unknown column",
                        action.action, name
                    )
                })?;
            if col.parent != Some("targets") {
                return Err(format!(
                    "{}.{}: .across({crossing_table}.{crossing_col}) requires a foreign key to targets(id)",
                    action.action, name
                )
                .into());
            }
            let locked_crossing = steps.iter().any(|prior| {
                prior.across.is_none()
                    && matches!(prior.operation, "lock" | "lock_many" | "lock_under")
                    && prior.table.strip_prefix("read_").unwrap_or(prior.table) == crossing_table
                    && prior.columns.contains(&crossing_col)
            });
            if !locked_crossing {
                return Err(format!(
                    "{}.{}: .across({crossing_table}.{crossing_col}) requires locking {crossing_table} (projecting {crossing_col}) in this workspace first",
                    action.action, name
                )
                .into());
            }
            if sql.operation == "insert" {
                let locked_target_row = steps.iter().any(|prior| {
                    prior.across == Some((crossing_table, crossing_col))
                        && matches!(prior.operation, "lock" | "lock_many" | "lock_under")
                });
                let allowed_across_outbox =
                    M::ACROSS_OUTBOXES.contains(&(sql.table, crossing_table, crossing_col));
                let locked_target_parent = sql.child_of.is_some()
                    || (locked_target_row && (sql.owner.is_some() || allowed_across_outbox));
                if !locked_target_parent {
                    return Err(format!(
                        "{}.{}: insert().across({crossing_table}.{crossing_col}) on {} requires .child_of(...) or .on(...) (or explicit Store::ACROSS_OUTBOXES) after locking a row with the same .across()",
                        action.action, name, sql.table
                    )
                    .into());
                }
                if sql.child_of.is_none() {
                    sql.requires_remote_parent_probe = true;
                }
            }
            if matches!(sql.operation, "update" | "delete" | "delete_under") {
                let locked_target_row = steps.iter().any(|prior| {
                    prior.across == Some((crossing_table, crossing_col))
                        && matches!(
                            prior.operation,
                            "lock" | "lock_many" | "lock_under" | "insert"
                        )
                        && prior.table == sql.table
                });
                if !locked_target_row {
                    return Err(format!(
                        "{}.{}: {}.across({crossing_table}.{crossing_col}) on {} requires locking {} with the same .across() first",
                        action.action, name, sql.operation, sql.table, sql.table
                    )
                    .into());
                }
            }
        }
        schema::bind::<M>(&sql).map_err(|e| format!("{}.{}: {e}", action.action, name))?;
        if !M::SCHEMA.is_empty() {
            identities
                .bind(&mut sql)
                .map_err(|e| format!("{}.{}: {e}", action.action, name))?;
        }
        steps.push(sql);
    }
    // The row an action changes or deletes is one it stands on. That row is then locked,
    // scoped, asked about its status, and tells two edits on one page apart.
    let changes =
        |s: &Compiled| matches!(s.operation, "update" | "delete") && s.table == action.relation;
    let stands =
        |s: &Compiled| s.scope == "guard" && s.table.strip_prefix("read_") == Some(action.relation);
    let new = !steps.iter().any(|s| s.scope == "guard");
    if !new && steps.iter().any(changes) && !steps.iter().any(stands) {
        return Err(format!(
            "{} changes a row of {1} it does not stand on. Name that row in its Action and in @guards.",
            action.action, action.relation
        )
        .into());
    }
    // A write under a parent stands on that parent, or created it just before.
    // Only a row an action stands on is asked whose it is. Another row that shares
    // its key, such as the account's selling terms, says nothing about that.
    if !M::SCHEMA.is_empty() {
        type ScopedLockManyReq = (&'static str, &'static str, Vec<usize>);
        let mut reqs_by_step: Vec<(usize, Vec<ScopedLockManyReq>)> = Vec::new();
        for (s_idx, s) in steps.iter().enumerate() {
            if s.probe() || s.across.is_some() {
                continue;
            }
            let mut step_reqs = Vec::new();
            for p in &s.parameters {
                let key = p.name;
                if s.owner != Some(key) && !under_an_owner(M::SCHEMA, s.table, key) {
                    continue;
                }
                let fresh = s.child_of.is_some_and(|(_, field)| field == key);
                if fresh {
                    continue;
                }
                let parent_rel = referenced_relation(M::SCHEMA, s.table, key);
                let has_guard = steps.iter().any(|g| {
                    g.scope == "guard"
                        && g.output.is_some_and(|b| b.accepts(p.type_id))
                        && parent_rel.is_none_or(|rel| g.table.strip_prefix("read_") == Some(rel))
                });
                if has_guard {
                    continue;
                }
                let scoped_steps: Vec<(usize, &'static str)> = steps[..s_idx]
                    .iter()
                    .enumerate()
                    .filter_map(|(g_idx, g)| {
                        let base = g.table.strip_prefix("read_")?;
                        if g.operation == "lock_many"
                            && g.owner_scoped
                            && g.across.is_none()
                            && g.output.is_some_and(|b| b.accepts(p.type_id))
                            && parent_rel.is_none_or(|rel| base == rel)
                        {
                            Some((g_idx, base))
                        } else {
                            None
                        }
                    })
                    .collect();
                if scoped_steps.is_empty() {
                    return Err(format!(
                        "{}.{} writes under {key}, but the action does not stand on that row. Name it in its Action and in @guards.",
                        action.action, s.step
                    )
                    .into());
                }
                let req_rel = parent_rel.unwrap_or(scoped_steps[0].1);
                let indices: Vec<usize> = scoped_steps.into_iter().map(|(i, _)| i).collect();
                step_reqs.push((key, req_rel, indices));
            }
            if !step_reqs.is_empty() {
                reqs_by_step.push((s_idx, step_reqs));
            }
        }
        for (s_idx, reqs) in reqs_by_step {
            steps[s_idx].scoped_lock_many_reqs = reqs;
        }
    }
    if steps.is_empty() {
        return Err(format!("No plan for {}", action.action).into());
    }
    for s in &steps {
        if let Some((table, _)) = s.child_of
            && !steps
                .iter()
                .any(|p| p.table == table && p.operation == "insert" && p.key == p.key_col)
        {
            return Err(format!("Missing parent insert for {}.{}", action.action, s.step).into());
        }
    }
    identities.check_receipt(action, &steps)?;
    Ok(steps)
}

/// Authorized row membership recorded by one completed actor-scoped `read_*::lock_many`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ScopedSet {
    pub step_idx: usize,
    pub target: Uuid,
    pub base_relation: &'static str,
    pub brand_id: std::any::TypeId,
    pub ids: std::collections::BTreeSet<Uuid>,
}

/// Primary key written or issued during a `Grant` execution.
#[derive(Clone, Copy, Debug)]
pub(super) struct WrittenKey {
    pub target: Uuid,
    pub table: &'static str,
    pub brand: Brand,
    pub id: Uuid,
}

// Issued once by the controller, after authorization, on the rows it holds.
pub struct Admission<'a, 'db> {
    pub(super) db: &'a Db<'db>,
    pub(super) fences: &'static [Fence],
    pub(super) schema: &'static [schema::Binding],
    pub(super) relation_sources: &'static [(&'static str, &'static str)],
    pub(super) guards: Vec<crate::policy::RowKey>,
    pub(super) scoped_guards: Vec<(Uuid, crate::policy::RowKey)>,
    pub(super) scoped_sets: Vec<ScopedSet>,
    pub(super) across_targets: Vec<(&'static str, &'static str, Uuid)>,
    pub(super) held_probes: Vec<HeldProbe>,
    pub(super) scope: &'a Scope,
    pub(super) session: &'a Session,
    pub(super) contract: &'a Contract,
}
/// Persistence can only write the checked result. It cannot move a lookup
/// behind the shared decision.
///
/// ```compile_fail,E0599
/// use c1::{Resource, pg::{Grant, Persist}};
/// async fn load_in_writer<M: Resource, C: Persist<M>>(db: Grant<'_, '_, M, C>, step: C::Steps) {
///     db.exists(step).await;
/// }
/// ```
pub struct Grant<'a, 'db, M, C> {
    admission: Admission<'a, 'db>,
    issued: Vec<WrittenKey>,
    written: Vec<WrittenKey>,
    marker: std::marker::PhantomData<(M, C)>,
}
impl Admission<'_, '_> {
    #[doc(hidden)]
    pub async fn apply<M: Resource, C: Persist<M>>(
        self,
        change: C,
    ) -> Result<Write<M::Refusal>, Error> {
        if self.contract.change_id != std::any::TypeId::of::<C>() {
            return Err("Mismatched action plan".into());
        }
        Ok(change
            .persist(Grant {
                admission: self,
                issued: vec![],
                written: vec![],
                marker: std::marker::PhantomData,
            })
            .await?
            .receipt())
    }
}
/// A key of a type the action holds in `target` must be one of the rows it holds in `target`,
/// matching the exact referenced relation and key brand.
fn same_rows(
    plan: &Compiled,
    values: &Value,
    target: Uuid,
    guards: &[(Uuid, crate::policy::RowKey)],
    issued: &[WrittenKey],
    schema: &[schema::Binding],
    relation_sources: &[(&'static str, &'static str)],
) -> Result<(), Error> {
    for param in &plan.parameters {
        if plan.child_of.is_some_and(|(_, field)| field == param.name) {
            // check() already matched this key to a fresh insert.
            continue;
        }
        if plan.across.is_some() && param.name == "across_target" {
            continue;
        }
        if matches!(plan.operation, "update" | "delete")
            && param.name == plan.key_col
            && serde_json::from_value::<Uuid>(values[plan.key_col].clone())
                .ok()
                .is_some_and(|id| {
                    issued.iter().any(|w| {
                        w.target == target
                            && w.table == plan.table
                            && w.brand.accepts(param.type_id)
                            && w.id == id
                    })
                })
        {
            continue;
        }
        let keys: Vec<_> = guards
            .iter()
            .filter(|(t, key)| {
                *t == target
                    && key.brand.accepts(param.type_id)
                    && param_matches_relation(
                        schema,
                        relation_sources,
                        plan,
                        param.name,
                        key.relation,
                    )
            })
            .collect();
        if keys.is_empty() {
            if param.name == plan.key_col
                && (plan.operation == "delete"
                    || (plan.across.is_some() && plan.operation == "update"))
            {
                return Err(format!(
                    "{}.{} requires a locked row in target workspace before {}",
                    plan.table, param.name, plan.operation
                )
                .into());
            }
            continue;
        }
        let allowed = |v: &Value| {
            keys.iter().any(|(_, key)| *v == serde_json::json!(key.id))
                || (plan.operation == "insert"
                    && issued.iter().any(|w| {
                        w.target == target
                            && w.brand.accepts(param.type_id)
                            && param_matches_relation(
                                schema,
                                relation_sources,
                                plan,
                                param.name,
                                w.table,
                            )
                            && *v == serde_json::json!(w.id)
                    }))
        };
        let ok = if param.many {
            values[param.name]
                .as_array()
                .is_some_and(|items| items.iter().all(allowed))
        } else {
            allowed(&values[param.name])
        };
        if !ok {
            return Err(
                format!("{}.{} differs from the guarded row", plan.table, param.name).into(),
            );
        }
    }
    Ok(())
}

/// Shared runtime enforcement for writes authorized by an actor-scoped `read_*::lock_many`.
/// Verifies every scalar or vector element against the completed probe's authorized ID set.
fn verify_scoped_lock_many(
    plan: &Compiled,
    values: &Value,
    target_uuid: Uuid,
    scoped_sets: &[ScopedSet],
) -> Result<(), Error> {
    if plan.probe() || plan.across.is_some() {
        return Ok(());
    }
    for (param_name, req_relation, allowed_steps) in &plan.scoped_lock_many_reqs {
        let Some(param) = plan.parameters.iter().find(|p| p.name == *param_name) else {
            return Err(format!(
                "{}.{} missing parameter metadata for scoped lock_many",
                plan.table, param_name
            )
            .into());
        };
        let matching_sets: Vec<&ScopedSet> = scoped_sets
            .iter()
            .filter(|s| {
                allowed_steps.contains(&s.step_idx)
                    && s.target == target_uuid
                    && s.base_relation == *req_relation
            })
            .collect();
        let in_set = |v: &Value| {
            serde_json::from_value::<Uuid>(v.clone())
                .ok()
                .is_some_and(|id| matching_sets.iter().any(|s| s.ids.contains(&id)))
        };
        let ok = if param.many {
            values[*param_name]
                .as_array()
                .is_some_and(|items| !items.is_empty() && items.iter().all(in_set))
        } else {
            in_set(&values[*param_name])
        };
        if !ok {
            return Err(format!(
                "{}.{} requires a locked row from read_{req_relation}::lock_many",
                plan.table, param_name
            )
            .into());
        }
    }
    Ok(())
}
/// Read-only capabilities for an operation's declared SQL inputs. A Probe
/// never escapes the load call. Only a successful decision can receive Grant.
///
/// ```compile_fail,E0599
/// use c1::{Resource, pg::{Probe, Persist}};
/// async fn write_in_loader<M: Resource, C: Persist<M>>(db: &mut Probe<'_, '_, M, C>, step: C::Steps) {
///     db.finish(step).await;
/// }
/// ```
pub struct Probe<'a, 'db, M, C> {
    admission: &'a Admission<'a, 'db>,
    keys: Vec<(Uuid, crate::policy::RowKey)>,
    scoped_sets: Vec<ScopedSet>,
    across_targets: Vec<(&'static str, &'static str, Uuid)>,
    held_probes: Vec<HeldProbe>,
    last_step: Option<usize>,
    probed: bool,
    missed: bool,
    marker: std::marker::PhantomData<(M, C)>,
}
pub use crate::policy::FactSet;

pub trait Load<M: Resource>: Inputs<M, Change: Persist<M>> {
    fn load(
        &self,
        db: &mut Probe<'_, '_, M, Self::Change>,
    ) -> impl Future<Output = Result<Self::Facts, Error>> + Send;
}

impl Admission<'_, '_> {
    pub(crate) async fn load<M: Resource, T: Load<M>>(
        &mut self,
        input: &T,
    ) -> Result<(T::Facts, bool), Error> {
        if self.contract.change_id != std::any::TypeId::of::<T::Change>() {
            return Err("Mismatched operation inputs".into());
        }
        let mut probe = Probe {
            // The row it changes is already held. Further facts can be optional.
            probed: self.guards.len() > 1,
            missed: false,
            last_step: None,
            admission: self,
            keys: Default::default(),
            scoped_sets: Default::default(),
            across_targets: Default::default(),
            held_probes: Default::default(),
            marker: std::marker::PhantomData,
        };
        let facts = input.load(&mut probe).await?;
        let Probe {
            keys,
            scoped_sets,
            across_targets,
            held_probes,
            probed,
            missed,
            ..
        } = probe;
        self.guards.extend(keys.iter().map(|(_, k)| *k));
        self.scoped_guards.extend(keys);
        self.scoped_sets.extend(scoped_sets);
        self.across_targets.extend(across_targets);
        self.held_probes.extend(held_probes);
        Ok((facts, missed || !probed))
    }
    fn statement_indexed<K: 'static>(
        &self,
        step: &impl Statements,
        allowed: &[&str],
    ) -> Result<(usize, &Compiled), Error> {
        let name = step.step();
        let (idx, plan) = self
            .contract
            .statements
            .iter()
            .enumerate()
            .find(|(_, x)| x.step == name)
            .ok_or("Unregistered step")?;
        if !allowed.contains(&plan.operation) {
            return Err(format!("Wrong operation for {}", plan.step).into());
        }
        plan.check_output::<K>()?;
        Ok((idx, plan))
    }
    fn resolve_target<'a>(
        &'a self,
        plan: &Compiled,
        values: &Value,
        params: &'a std::collections::BTreeMap<&'static str, PgValue>,
        extra_across: &[(&'static str, &'static str, Uuid)],
    ) -> Result<(Uuid, &'a (dyn ToSql + Sync)), Error> {
        if let Some((ct, cc)) = plan.across {
            let target = serde_json::from_value::<Uuid>(values["across_target"].clone())?;
            let allowed = self.across_targets.contains(&(ct, cc, target))
                || extra_across.contains(&(ct, cc, target));
            if !allowed {
                return Err(format!(
                    "{}.{}: across_target does not match any locked {ct}.{cc}",
                    plan.table, plan.step
                )
                .into());
            }
            let arg = params
                .get("across_target")
                .ok_or_else(|| {
                    format!(
                        "Missing parameter across_target for {}.{}",
                        plan.table, plan.step
                    )
                })?
                .as_ref();
            Ok((target, arg))
        } else {
            Ok((self.scope.target, &self.scope.target))
        }
    }
    async fn execute(
        &self,
        values: Value,
        params: &std::collections::BTreeMap<&'static str, PgValue>,
        plan: &Compiled,
        issued: &[WrittenKey],
        extra_across: &[(&'static str, &'static str, Uuid)],
    ) -> Result<Option<tokio_postgres::Row>, Error> {
        let auth = self;
        let (target_uuid, target_arg) = auth.resolve_target(plan, &values, params, extra_across)?;
        let target_issued: Vec<(&'static str, Uuid)> = issued
            .iter()
            .filter(|w| w.target == target_uuid)
            .map(|w| (w.table, w.id))
            .collect();
        plan.check(&values, &target_issued)?;
        same_rows(
            plan,
            &values,
            target_uuid,
            &auth.scoped_guards,
            issued,
            auth.schema,
            auth.relation_sources,
        )?;
        verify_scoped_lock_many(plan, &values, target_uuid, &auth.scoped_sets)?;
        for (hold, names) in &plan.hold {
            let mut args: Vec<&(dyn ToSql + Sync)> = vec![target_arg];
            for name in names {
                let param = params.get(name).ok_or_else(|| {
                    format!("Missing parameter {name} for hold on {}", plan.table)
                })?;
                args.push(param.as_ref());
            }
            auth.db.execute(hold, &args).await?;
        }
        let mut args: Vec<&(dyn ToSql + Sync)> = vec![target_arg];
        for name in &plan.bindings {
            let param = params.get(name).ok_or_else(|| {
                format!("Missing parameter {name} for {}.{}", plan.table, plan.step)
            })?;
            args.push(param.as_ref());
        }
        if plan.actor {
            args.push(&auth.scope.actor)
        }
        let result = auth.db.query_opt(&plan.sql, &args).await;
        #[cfg(debug_assertions)]
        super::trace::statement(plan, &result);
        let row = result?;
        if let (Some(field), Some(r)) = (plan.returning, &row)
            && !r.try_get::<_, bool>(2)?
        {
            return Err(
                format!("{}.{} differs from the validated change", plan.table, field).into(),
            );
        }
        Ok(row)
    }
    async fn execute_many(
        &self,
        values: Value,
        params: &std::collections::BTreeMap<&'static str, PgValue>,
        plan: &Compiled,
        issued: &[WrittenKey],
        extra_across: &[(&'static str, &'static str, Uuid)],
    ) -> Result<Vec<tokio_postgres::Row>, Error> {
        let auth = self;
        let (target_uuid, target_arg) = auth.resolve_target(plan, &values, params, extra_across)?;
        let target_issued: Vec<(&'static str, Uuid)> = issued
            .iter()
            .filter(|w| w.target == target_uuid)
            .map(|w| (w.table, w.id))
            .collect();
        plan.check(&values, &target_issued)?;
        same_rows(
            plan,
            &values,
            target_uuid,
            &auth.scoped_guards,
            issued,
            auth.schema,
            auth.relation_sources,
        )?;
        verify_scoped_lock_many(plan, &values, target_uuid, &auth.scoped_sets)?;
        for (hold, names) in &plan.hold {
            let mut args: Vec<&(dyn ToSql + Sync)> = vec![target_arg];
            for name in names {
                let param = params.get(name).ok_or_else(|| {
                    format!("Missing parameter {name} for hold on {}", plan.table)
                })?;
                args.push(param.as_ref());
            }
            auth.db.execute(hold, &args).await?;
        }
        let mut args: Vec<&(dyn ToSql + Sync)> = vec![target_arg];
        for name in &plan.bindings {
            let param = params.get(name).ok_or_else(|| {
                format!("Missing parameter {name} for {}.{}", plan.table, plan.step)
            })?;
            args.push(param.as_ref());
        }
        if plan.actor {
            args.push(&auth.scope.actor)
        }
        let result = auth.db.query(&plan.sql, &args).await;
        #[cfg(debug_assertions)]
        super::trace::statement_many(plan, &result);
        Ok(result?)
    }
}
fn check_monotonic_probe_step(
    action: &str,
    statements: &[Compiled],
    last_step: &mut Option<usize>,
    idx: usize,
) -> Result<(), Error> {
    if let Some(prev) = *last_step
        && idx < prev
    {
        return Err(format!(
            "{action}: probe step `{}` ran after `{}` (backward lock order)",
            statements[idx].step, statements[prev].step
        )
        .into());
    }
    *last_step = Some(idx);
    Ok(())
}

impl<M: Resource, C: Persist<M>> Probe<'_, '_, M, C> {
    /// Authenticated actor for the current transaction.
    pub fn actor(&self) -> Uuid {
        self.admission.scope.actor
    }
    /// Admitted workspace target identity for the current transaction.
    pub fn target(&self) -> crate::TargetId {
        crate::TargetId::new(self.admission.scope.target)
    }
    /// Domain key for a target-scoped singleton table in the admitted workspace.
    pub fn singleton_key<K: From<Uuid>>(&self) -> K {
        self.target().singleton_key()
    }
    /// True if the authenticated actor holds `atom` with reach covering `owner_id`
    /// (`Whole`, `Own` when `owner_id == actor`, or a group grant covering `owner_id`).
    pub fn covers(&self, atom: &str, owner_id: Option<Uuid>) -> bool {
        self.admission.session.covers(atom, owner_id)
    }
    fn record_step(&mut self, idx: usize) -> Result<(), Error> {
        check_monotonic_probe_step(
            self.admission.contract.action,
            &self.admission.contract.statements,
            &mut self.last_step,
            idx,
        )
    }
    /// Verify every non-`may_be_absent` field of `T` is actually projected by the
    /// locked query, so an omitted nullable column can never silently read as empty.
    fn check_locked_fields<T: Keyed>(plan: &Compiled) -> Result<(), Error> {
        let may_be_absent = T::may_be_absent();
        let parent_cols = plan
            .locked_parent
            .as_ref()
            .map(|(.., cols)| cols.as_slice())
            .unwrap_or(&[]);
        for (name, ..) in T::fields() {
            if name != "mine"
                && !may_be_absent.contains(&name)
                && !plan.columns.contains(&name)
                && !parent_cols.contains(&name)
            {
                return Err(format!(
                    "{}.{} omits `{name}`, which its locked Rust row reads",
                    plan.table, plan.step
                )
                .into());
            }
        }
        Ok(())
    }
    /// A missing lock allows a domain-specific refusal. An action that
    /// ignores the miss will still be denied. Use exists for negative facts.
    pub async fn lock<T: DeserializeOwned + Keyed<Key: Into<Uuid> + 'static>>(
        &mut self,
        step: C::Steps,
    ) -> Result<Option<T>, Error> {
        let (idx, plan) = self
            .admission
            .statement_indexed::<T::Key>(&step, &["lock"])?;
        self.record_step(idx)?;
        Self::check_locked_fields::<T>(plan)?;
        let params = step.pg_params()?;
        let values = serde_json::to_value(step)?;
        let id = serde_json::from_value::<Uuid>(values[plan.key_col].clone())?;
        let target_uuid = if plan.across.is_some() {
            serde_json::from_value::<Uuid>(values["across_target"].clone())?
        } else {
            self.admission.scope.target
        };
        let Some(row) = self
            .admission
            .execute(values, &params, plan, &[], &self.across_targets)
            .await?
        else {
            self.probed = true;
            self.missed = true;
            return Ok(None);
        };
        let json = codec::row_to_json(&row, 0)?;
        if plan.across.is_none() {
            record_across_targets(
                self.admission.contract,
                plan.table,
                &json,
                &mut self.across_targets,
            );
        }
        let row: T = serde_json::from_value(json)?;
        if row.key().into() != id {
            return Err("Locked row identity mismatch".into());
        }
        self.probed = true;
        if let Some(table) = probe_base_table(plan) {
            self.held_probes.push(HeldProbe {
                step_idx: idx,
                target: target_uuid,
                table,
                operation: "lock",
                parent_col: None,
                parent_id: Some(id),
            });
        }
        self.keys.push((
            target_uuid,
            crate::policy::RowKey {
                id,
                relation: plan.table,
                brand: Brand::of::<T::Key>(),
            },
        ));
        Ok(Some(row))
    }
    /// Lock every requested row by ID in canonical `id` order. A missing or
    /// unscoped ID allows a domain-specific refusal; an action that ignores it
    /// is still denied.
    pub async fn lock_many<T: DeserializeOwned + Keyed<Key: Into<Uuid> + 'static>>(
        &mut self,
        step: C::Steps,
    ) -> Result<Vec<T>, Error> {
        let (idx, plan) = self
            .admission
            .statement_indexed::<T::Key>(&step, &["lock_many"])?;
        self.record_step(idx)?;
        Self::check_locked_fields::<T>(plan)?;
        let params = step.pg_params()?;
        let values = serde_json::to_value(step)?;
        let target_uuid = if plan.across.is_some() {
            serde_json::from_value::<Uuid>(values["across_target"].clone())?
        } else {
            self.admission.scope.target
        };
        let requested: std::collections::BTreeSet<Uuid> =
            serde_json::from_value::<Vec<Uuid>>(values["ids"].clone())?
                .into_iter()
                .collect();
        let raw_rows = self
            .admission
            .execute_many(values, &params, plan, &[], &self.across_targets)
            .await?;
        let mut rows = Vec::with_capacity(raw_rows.len());
        for raw in &raw_rows {
            let json = codec::row_to_json(raw, 0)?;
            if plan.across.is_none() {
                record_across_targets(
                    self.admission.contract,
                    plan.table,
                    &json,
                    &mut self.across_targets,
                );
            }
            rows.push(serde_json::from_value::<T>(json)?);
        }
        let mut seen = std::collections::BTreeSet::new();
        for item in &rows {
            let id = item.key().into();
            if !requested.contains(&id) || !seen.insert(id) {
                return Err("Locked row identity mismatch".into());
            }
            self.keys.push((
                target_uuid,
                crate::policy::RowKey {
                    id,
                    relation: plan.table,
                    brand: Brand::of::<T::Key>(),
                },
            ));
        }
        self.probed = true;
        if plan.owner_scoped
            && plan.across.is_none()
            && let Some(base_relation) = plan.table.strip_prefix("read_")
        {
            self.scoped_sets.push(ScopedSet {
                step_idx: idx,
                target: target_uuid,
                base_relation,
                brand_id: std::any::TypeId::of::<T::Key>(),
                ids: seen.clone(),
            });
        }
        if seen.len() != requested.len() {
            self.missed = true;
        } else if !rows.is_empty()
            && let Some(table) = probe_base_table(plan)
        {
            self.held_probes.push(HeldProbe {
                step_idx: idx,
                target: target_uuid,
                table,
                operation: "lock_many",
                parent_col: None,
                parent_id: None,
            });
        }
        Ok(rows)
    }
    /// Lock every child row under a parent in canonical `id` order. An empty
    /// child set is valid and does not mark the probe incomplete.
    pub async fn lock_under<T: DeserializeOwned + Keyed<Key: Into<Uuid> + 'static>>(
        &mut self,
        step: C::Steps,
    ) -> Result<Vec<T>, Error> {
        let (idx, plan) = self
            .admission
            .statement_indexed::<T::Key>(&step, &["lock_under"])?;
        self.record_step(idx)?;
        Self::check_locked_fields::<T>(plan)?;
        let params = step.pg_params()?;
        let values = serde_json::to_value(step)?;
        let target_uuid = if plan.across.is_some() {
            serde_json::from_value::<Uuid>(values["across_target"].clone())?
        } else {
            self.admission.scope.target
        };
        let parent_id = plan
            .owner
            .map(|col| serde_json::from_value::<Uuid>(values[col].clone()))
            .transpose()?;
        let raw_rows = self
            .admission
            .execute_many(values, &params, plan, &[], &self.across_targets)
            .await?;
        let mut rows = Vec::with_capacity(raw_rows.len());
        for raw in &raw_rows {
            let json = codec::row_to_json(raw, 0)?;
            if plan.across.is_none() {
                record_across_targets(
                    self.admission.contract,
                    plan.table,
                    &json,
                    &mut self.across_targets,
                );
            }
            rows.push(serde_json::from_value::<T>(json)?);
        }
        let mut seen = std::collections::BTreeSet::new();
        for item in &rows {
            let id = item.key().into();
            if !seen.insert(id) {
                return Err("Locked row identity mismatch".into());
            }
            self.keys.push((
                target_uuid,
                crate::policy::RowKey {
                    id,
                    relation: plan.table,
                    brand: Brand::of::<T::Key>(),
                },
            ));
        }
        // An empty lock_under still executed the range lock on the parent key.
        if let Some(table) = probe_base_table(plan) {
            self.held_probes.push(HeldProbe {
                step_idx: idx,
                target: target_uuid,
                table,
                operation: "lock_under",
                parent_col: plan.owner,
                parent_id,
            });
        }
        self.probed = true;
        Ok(rows)
    }
    pub async fn exists(&mut self, step: C::Steps) -> Result<bool, Error> {
        let (idx, plan) = self.admission.statement_indexed::<()>(&step, &["exists"])?;
        self.record_step(idx)?;
        let params = step.pg_params()?;
        let found = self
            .admission
            .execute(
                serde_json::to_value(step)?,
                &params,
                plan,
                &[],
                &self.across_targets,
            )
            .await?
            .ok_or("Missing probe")?
            .try_get(0)?;
        self.probed = true;
        Ok(found)
    }
}
impl<M: Store, C: Persist<M>> Grant<'_, '_, M, C> {
    /// Return the admission transaction's single consistent UTC instant and
    /// business civil day in `M::BUSINESS_TIMEZONE` (`transaction_timestamp()`).
    pub async fn posting_time(&self) -> Result<(crate::Instant, crate::CivilDay), Error> {
        let row = self
            .admission
            .db
            .query_one(
                "SELECT transaction_timestamp(), (transaction_timestamp() AT TIME ZONE $1)::date",
                &[&M::BUSINESS_TIMEZONE],
            )
            .await?;
        let instant: crate::Instant = row.try_get(0)?;
        let day: crate::CivilDay = row.try_get(1)?;
        Ok((instant, day))
    }
    /// Consume the grant after saving child rows under an already-written parent row.
    /// The returned key must have been written to the effect row's canonical table
    /// (including explicit `Store::RELATION_SOURCES` aliases) in the expected target
    /// with the exact key brand.
    pub fn finish_saved(
        self,
        key: <C::Row as Keyed>::Key,
    ) -> Result<Write<M::Refusal, <C::Row as Keyed>::Key>, Error>
    where
        <C::Row as Keyed>::Key: Into<Uuid> + Copy,
        M: HasRows<C::Row>,
    {
        const {
            assert!(
                C::RECEIPT_CHECK.is_none(),
                "Generated changes require a single final write via Grant::finish"
            );
        }
        let id: Uuid = key.into();
        let expected_table = M::effect_table(M::RELATION);
        let expected_type = std::any::TypeId::of::<<C::Row as Keyed>::Key>();
        verify_finish_saved(
            expected_table,
            expected_type,
            id,
            self.admission.scope.target,
            &self.admission.across_targets,
            self.admission.contract,
            &self.written,
        )?;
        Ok(Write::Applied(key))
    }
}
impl<M: Resource, C: Persist<M>> Grant<'_, '_, M, C> {
    /// Admitted workspace target identity for the current transaction.
    pub fn target(&self) -> crate::TargetId {
        crate::TargetId::new(self.admission.scope.target)
    }
    /// Domain key for a target-scoped singleton table in the admitted workspace.
    pub fn singleton_key<K: From<Uuid>>(&self) -> K {
        self.target().singleton_key()
    }
    /// Atomically claim a staged blob owned by the authenticated actor in this workspace.
    /// Automatically rolls back if the command returns `Write::Refused`.
    pub async fn claim_blob(
        &mut self,
        id: crate::StagedBlobId,
        policy: &'static str,
    ) -> Result<Option<super::ClaimedBlob>, Error> {
        super::blobs::claim_staged_blob(
            self.admission.db,
            self.admission.scope.target,
            self.admission.scope.actor,
            id,
            policy,
        )
        .await
    }
    pub async fn save<K: From<Uuid> + 'static>(&mut self, step: C::Steps) -> Result<K, Error> {
        const {
            assert!(
                C::RECEIPT_CHECK.is_none(),
                "Generated changes require a single final write via Grant::finish"
            );
        }
        self.write(step)
            .await?
            .ok_or_else(|| "Required write did not return a key".into())
    }
    /// Execute a guarded single-row `delete()` statement, returning the deleted row's key if present.
    pub async fn delete<K: From<Uuid> + 'static>(
        &mut self,
        step: C::Steps,
    ) -> Result<Option<K>, Error> {
        const {
            assert!(
                C::RECEIPT_CHECK.is_none(),
                "Generated changes require a single final write via Grant::finish"
            );
        }
        let (write_idx, plan) = self.admission.statement_indexed::<K>(&step, &["delete"])?;
        let params = step.pg_params()?;
        let values = serde_json::to_value(step)?;
        let (target_uuid, _) = self.admission.resolve_target(plan, &values, &params, &[])?;
        verify_fence_evidence(
            self.admission.contract.action,
            write_idx,
            plan,
            &values,
            target_uuid,
            self.admission.fences,
            &self.admission.held_probes,
        )?;
        let Some(row) = self
            .admission
            .execute(values, &params, plan, &self.issued, &[])
            .await?
        else {
            return Ok(None);
        };
        let id = row.try_get::<_, Uuid>(0)?;
        Ok(Some(K::from(id)))
    }
    /// Execute a guarded `delete_under()` statement, returning every deleted child row's key.
    pub async fn delete_under<K: From<Uuid> + 'static>(
        &mut self,
        step: C::Steps,
    ) -> Result<Vec<K>, Error> {
        const {
            assert!(
                C::RECEIPT_CHECK.is_none(),
                "Generated changes require a single final write via Grant::finish"
            );
        }
        let (write_idx, plan) = self
            .admission
            .statement_indexed::<K>(&step, &["delete_under"])?;
        let params = step.pg_params()?;
        let values = serde_json::to_value(step)?;
        let (target_uuid, _) = self.admission.resolve_target(plan, &values, &params, &[])?;
        verify_fence_evidence(
            self.admission.contract.action,
            write_idx,
            plan,
            &values,
            target_uuid,
            self.admission.fences,
            &self.admission.held_probes,
        )?;
        verify_delete_under_evidence(
            self.admission.contract.action,
            write_idx,
            plan,
            &values,
            target_uuid,
            &self.admission.held_probes,
            &self.admission.scoped_guards,
            self.admission.schema,
        )?;
        let rows = self
            .admission
            .execute_many(values, &params, plan, &self.issued, &[])
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(K::from(row.try_get::<_, Uuid>(0)?));
        }
        Ok(out)
    }
    /// Consume the grant at the final write. Its key is the effect row's key.
    pub async fn finish(
        mut self,
        step: C::Steps,
    ) -> Result<Write<M::Refusal, <C::Row as Keyed>::Key>, Error> {
        match self.write(step).await? {
            Some(key) => Ok(Write::Applied(key)),
            None => match C::ON_MISS {
                Some(reason) => Ok(Write::Refused(reason)),
                None => Err("Required write did not return a key".into()),
            },
        }
    }
    async fn write<K: From<Uuid> + 'static>(&mut self, step: C::Steps) -> Result<Option<K>, Error> {
        let (write_idx, plan) = self
            .admission
            .statement_indexed::<K>(&step, &["insert", "update"])?;
        let params = step.pg_params()?;
        let values = serde_json::to_value(step)?;
        let (target_uuid, _) = self.admission.resolve_target(plan, &values, &params, &[])?;
        verify_fence_evidence(
            self.admission.contract.action,
            write_idx,
            plan,
            &values,
            target_uuid,
            self.admission.fences,
            &self.admission.held_probes,
        )?;
        verify_across_insert_evidence(
            self.admission.contract.action,
            write_idx,
            plan,
            target_uuid,
            &self.admission.held_probes,
        )?;
        let Some(row) = self
            .admission
            .execute(values, &params, plan, &self.issued, &[])
            .await?
        else {
            return Ok(None);
        };
        let id = row.try_get::<_, Uuid>(0)?;
        if plan.key == plan.key_col {
            let key = WrittenKey {
                target: target_uuid,
                table: plan.table,
                brand: Brand::of::<K>(),
                id,
            };
            self.written.push(key);
            if plan.operation == "insert" {
                self.issued.push(key);
            }
        }
        Ok(Some(K::from(id)))
    }
}

fn verify_finish_saved(
    expected_table: &'static str,
    expected_type: std::any::TypeId,
    expected_id: Uuid,
    local_target: Uuid,
    across_targets: &[(&'static str, &'static str, Uuid)],
    contract: &Contract,
    written: &[WrittenKey],
) -> Result<(), Error> {
    let local_writes_effect = contract.statements.iter().any(|s| {
        matches!(s.operation, "insert" | "update")
            && s.table == expected_table
            && s.across.is_none()
    });
    let across_crossings: Vec<(&'static str, &'static str)> = contract
        .statements
        .iter()
        .filter(|s| matches!(s.operation, "insert" | "update") && s.table == expected_table)
        .filter_map(|s| s.across)
        .collect();
    let target_ok = |t: Uuid| {
        (local_writes_effect && t == local_target)
            || across_crossings
                .iter()
                .any(|&(ct, cc)| across_targets.contains(&(ct, cc, t)))
    };
    if written.iter().any(|w| {
        w.table == expected_table
            && w.brand.id == expected_type
            && w.id == expected_id
            && target_ok(w.target)
    }) {
        Ok(())
    } else {
        Err(format!(
            "finish_saved key was not written to `{expected_table}` in this grant's authorized target"
        )
        .into())
    }
}

#[allow(clippy::too_many_arguments)]
fn verify_delete_under_evidence(
    action: &str,
    write_idx: usize,
    plan: &Compiled,
    values: &Value,
    target_uuid: Uuid,
    held: &[HeldProbe],
    scoped_guards: &[(Uuid, crate::policy::RowKey)],
    schema: &[schema::Binding],
) -> Result<(), Error> {
    let parent_col = plan.owner.ok_or_else(|| {
        format!(
            "{action}.{} delete_under on {} missing parent column",
            plan.step, plan.table
        )
    })?;
    let parent_id = serde_json::from_value::<Uuid>(values[parent_col].clone()).map_err(|_| {
        format!(
            "{action}.{} delete_under on {} missing parent UUID `{parent_col}`",
            plan.step, plan.table
        )
    })?;
    let has_range_lock = held.iter().any(|p| {
        p.step_idx < write_idx
            && p.target == target_uuid
            && p.table == plan.table
            && p.operation == "lock_under"
            && p.parent_col == Some(parent_col)
            && p.parent_id == Some(parent_id)
    });
    if !has_range_lock {
        return Err(format!(
            "{action}.{} delete_under on {} requires prior executed lock_under({parent_col}={parent_id}) in target workspace",
            plan.step, plan.table
        )
        .into());
    }
    let parent_rel = referenced_relation(schema, plan.table, parent_col);
    let has_parent = held.iter().any(|p| {
        p.step_idx < write_idx
            && p.target == target_uuid
            && p.operation == "lock"
            && p.parent_id == Some(parent_id)
            && parent_rel.is_none_or(|rel| p.table == rel)
    }) || scoped_guards.iter().any(|(t, rk)| {
        *t == target_uuid
            && rk.id == parent_id
            && parent_rel
                .is_none_or(|rel| rk.relation.strip_prefix("read_").unwrap_or(rk.relation) == rel)
    });
    if !has_parent {
        return Err(format!(
            "{action}.{} delete_under on {} requires locked parent `{parent_col}`={parent_id} in target workspace",
            plan.step, plan.table
        )
        .into());
    }
    Ok(())
}

fn verify_across_insert_evidence(
    action: &str,
    write_idx: usize,
    plan: &Compiled,
    target_uuid: Uuid,
    held: &[HeldProbe],
) -> Result<(), Error> {
    if !plan.requires_remote_parent_probe {
        return Ok(());
    }
    let has_remote_parent = held.iter().any(|p| {
        p.step_idx < write_idx
            && p.target == target_uuid
            && matches!(p.operation, "lock" | "lock_many")
    });
    if !has_remote_parent {
        return Err(format!(
            "{action}.{} insert().across() on {} requires an executed remote parent lock in target {target_uuid}",
            plan.step, plan.table
        )
        .into());
    }
    Ok(())
}

fn verify_fence_evidence(
    action: &str,
    write_idx: usize,
    plan: &Compiled,
    values: &Value,
    target_uuid: Uuid,
    fences: &[Fence],
    held: &[HeldProbe],
) -> Result<(), Error> {
    for fence in fences {
        if fence.writing != plan.table {
            continue;
        }
        if let Some((parent_tbl, fk_col)) = fence.parent {
            // An insert using `.child_of(fk_col)` into a parent row created in this same
            // uncommitted transaction is verified against `self.issued` in `execute()`;
            // no other transaction can observe the brand-new parent row until commit.
            if plan.operation == "insert" && plan.child_of == Some((parent_tbl, fk_col)) {
                continue;
            }
            let parent_id =
                serde_json::from_value::<Uuid>(values[fk_col].clone()).map_err(|_| {
                    format!(
                        "{action}.{} writes {} without required parent key `{fk_col}`",
                        plan.step, fence.writing
                    )
                })?;
            let Some(parent_probe) = held.iter().find(|p| {
                p.step_idx < write_idx
                    && p.target == target_uuid
                    && p.table == parent_tbl
                    && p.operation == "lock"
                    && p.parent_id == Some(parent_id)
            }) else {
                return Err(format!(
                    "{action}.{} writes {} without runtime parent lock on {parent_tbl} ({parent_id})",
                    plan.step, fence.writing
                )
                .into());
            };
            for &req in fence.must_hold {
                if req == parent_tbl {
                    continue;
                }
                let ok = held.iter().any(|p| {
                    p.step_idx > parent_probe.step_idx
                        && p.step_idx < write_idx
                        && p.target == target_uuid
                        && p.table == req
                        && p.operation == "lock_under"
                        && p.parent_col == Some(fk_col)
                        && p.parent_id == Some(parent_id)
                });
                if !ok {
                    return Err(format!(
                        "{action}.{} writes {} without runtime range lock on {req} under {fk_col}={parent_id}",
                        plan.step, fence.writing
                    )
                    .into());
                }
            }
        } else {
            for &req in fence.must_hold {
                let ok = held.iter().any(|p| {
                    p.step_idx < write_idx
                        && p.target == target_uuid
                        && p.table == req
                        && matches!(p.operation, "lock" | "lock_many" | "lock_under")
                });
                if !ok {
                    return Err(format!(
                        "{action}.{} writes {} without runtime lock on {req}",
                        plan.step, fence.writing
                    )
                    .into());
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pg::{Brand, Statement};
    use serde_json::json;
    #[derive(Copy, Clone, Serialize)]
    struct ItemId;
    crate::storage! { Uuid => [ItemId] }
    #[test]
    fn a_write_names_the_row_the_action_holds() {
        let mut note = Statement::insert("notes")
            .on("item_id")
            .compile(&["item_id", "body"], None, None)
            .unwrap();
        note.parameters = vec![Parameter::of::<ItemId>("item_id")];
        let held = |n| crate::policy::RowKey {
            relation: "items",
            id: Uuid::from_u128(n),
            brand: Brand::of::<ItemId>(),
        };
        let ws_a = Uuid::from_u128(100);
        let ws_b = Uuid::from_u128(200);
        let args = json!({"item_id":Uuid::from_u128(1),"body":"Hello"});
        assert!(same_rows(&note, &args, ws_a, &[(ws_a, held(1))], &[], &[], &[]).is_ok());
        assert!(same_rows(&note, &args, ws_a, &[(ws_a, held(2))], &[], &[], &[]).is_err());
        assert!(
            same_rows(
                &note,
                &args,
                ws_a,
                &[(ws_a, held(2)), (ws_a, held(1))],
                &[],
                &[],
                &[]
            )
            .is_ok()
        );
        // Cross-target isolation: holding item 1 in ws_b + item 2 in ws_a MUST NOT allow item 1 in ws_a!
        assert!(
            same_rows(
                &note,
                &args,
                ws_a,
                &[(ws_a, held(2)), (ws_b, held(1))],
                &[],
                &[],
                &[]
            )
            .is_err()
        );
    }

    #[test]
    fn negative_security_checks_for_issued_rows_finish_saved_scoped_lock_many_delete_under_and_across()
     {
        crate::pg_table!(table items {
            target_id: ("uuid", true, Some("targets")),
            id: ("uuid", true, None),
        });
        crate::pg_table!(table decoys {
            target_id: ("uuid", true, Some("targets")),
            id: ("uuid", true, None),
        });
        crate::pg_table!(table notes {
            target_id: ("uuid", true, Some("targets")),
            id: ("uuid", true, None),
            item_id: ("uuid", true, Some("items")),
            body: ("text", true, None),
        });
        let schema = [items::BINDING, decoys::BINDING, notes::BINDING];
        let ws_a = Uuid::from_u128(10);
        let ws_b = Uuid::from_u128(20);
        let id1 = Uuid::from_u128(1);
        let id2 = Uuid::from_u128(2);

        // 1. Unrelated same-brand issued row MUST be rejected in same_rows().
        let mut ins_note = Statement::insert("notes")
            .on("item_id")
            .compile(&["item_id", "body"], None, None)
            .unwrap();
        ins_note.parameters = vec![Parameter::of::<ItemId>("item_id")];
        let guard_id2 = crate::policy::RowKey {
            relation: "items",
            id: id2,
            brand: Brand::of::<ItemId>(),
        };
        let issued_decoy = WrittenKey {
            target: ws_a,
            table: "decoys",
            brand: Brand::of::<ItemId>(),
            id: id1,
        };
        let issued_wrong_target = WrittenKey {
            target: ws_b,
            table: "items",
            brand: Brand::of::<ItemId>(),
            id: id1,
        };
        let issued_real = WrittenKey {
            target: ws_a,
            table: "items",
            brand: Brand::of::<ItemId>(),
            id: id1,
        };
        let args = json!({"item_id": id1, "body": "ok"});
        assert!(
            same_rows(
                &ins_note,
                &args,
                ws_a,
                &[(ws_a, guard_id2)],
                &[issued_decoy],
                &schema,
                &[]
            )
            .is_err()
        );
        assert!(
            same_rows(
                &ins_note,
                &args,
                ws_a,
                &[(ws_a, guard_id2)],
                &[issued_wrong_target],
                &schema,
                &[]
            )
            .is_err()
        );
        assert!(
            same_rows(
                &ins_note,
                &args,
                ws_a,
                &[(ws_a, guard_id2)],
                &[issued_real],
                &schema,
                &[]
            )
            .is_ok()
        );

        // 2. Local delete() without a locked row MUST fail.
        let mut del_item = Statement::delete("items")
            .compile(&["id"], None, None)
            .unwrap();
        del_item.parameters = vec![Parameter::of::<ItemId>("id")];
        assert!(same_rows(&del_item, &json!({"id": id1}), ws_a, &[], &[], &schema, &[]).is_err());
        assert!(
            same_rows(
                &del_item,
                &json!({"id": id1}),
                ws_a,
                &[(ws_b, guard_id2)],
                &[],
                &schema,
                &[]
            )
            .is_err()
        );
        assert!(
            same_rows(
                &del_item,
                &json!({"id": id2}),
                ws_a,
                &[(ws_a, guard_id2)],
                &[],
                &schema,
                &[]
            )
            .is_ok()
        );

        // 3. Unverified delete_under (missing lock_under, wrong parent, wrong target) MUST fail.
        let mut del_under = Statement::delete_under("notes", "item_id")
            .compile(&["item_id"], None, None)
            .unwrap();
        del_under.step = "ClearNotes";
        let probes_valid = vec![
            HeldProbe {
                step_idx: 0,
                target: ws_a,
                table: "items",
                operation: "lock",
                parent_col: None,
                parent_id: Some(id1),
            },
            HeldProbe {
                step_idx: 1,
                target: ws_a,
                table: "notes",
                operation: "lock_under",
                parent_col: Some("item_id"),
                parent_id: Some(id1),
            },
        ];
        // Missing range lock fails.
        assert!(
            verify_delete_under_evidence(
                "Test",
                2,
                &del_under,
                &json!({"item_id": id1}),
                ws_a,
                &probes_valid[..1],
                &[],
                &schema
            )
            .is_err()
        );
        // Wrong parent fails.
        assert!(
            verify_delete_under_evidence(
                "Test",
                2,
                &del_under,
                &json!({"item_id": id2}),
                ws_a,
                &probes_valid,
                &[],
                &schema
            )
            .is_err()
        );
        // Wrong target fails.
        assert!(
            verify_delete_under_evidence(
                "Test",
                2,
                &del_under,
                &json!({"item_id": id1}),
                ws_b,
                &probes_valid,
                &[],
                &schema
            )
            .is_err()
        );
        // Exact parent + range lock in same target passes.
        assert!(
            verify_delete_under_evidence(
                "Test",
                2,
                &del_under,
                &json!({"item_id": id1}),
                ws_a,
                &probes_valid,
                &[],
                &schema
            )
            .is_ok()
        );

        // 4. Scoped lock_many: skipped/empty probe, wrong relation, wrong target, and partial vector MUST fail.
        let mut batch_write = Statement::insert("notes")
            .on("item_id")
            .compile(&["item_id", "body"], None, None)
            .unwrap();
        batch_write.parameters = vec![Parameter::of::<Vec<ItemId>>("item_id")];
        batch_write.scoped_lock_many_reqs = vec![("item_id", "items", vec![0])];
        let mut allowed_ids = std::collections::BTreeSet::new();
        allowed_ids.insert(id1);
        let good_set = ScopedSet {
            step_idx: 0,
            target: ws_a,
            base_relation: "items",
            brand_id: std::any::TypeId::of::<ItemId>(),
            ids: allowed_ids.clone(),
        };
        let wrong_rel_set = ScopedSet {
            step_idx: 0,
            target: ws_a,
            base_relation: "decoys",
            brand_id: std::any::TypeId::of::<ItemId>(),
            ids: allowed_ids.clone(),
        };
        // Skipped/empty probe rejected.
        assert!(
            verify_scoped_lock_many(&batch_write, &json!({"item_id": [id1]}), ws_a, &[]).is_err()
        );
        // Wrong base_relation rejected.
        assert!(
            verify_scoped_lock_many(
                &batch_write,
                &json!({"item_id": [id1]}),
                ws_a,
                &[wrong_rel_set]
            )
            .is_err()
        );
        // Wrong target rejected.
        assert!(
            verify_scoped_lock_many(
                &batch_write,
                &json!({"item_id": [id1]}),
                ws_b,
                std::slice::from_ref(&good_set)
            )
            .is_err()
        );
        // Vector containing one authorized + one unauthorized element rejected.
        assert!(
            verify_scoped_lock_many(
                &batch_write,
                &json!({"item_id": [id1, id2]}),
                ws_a,
                std::slice::from_ref(&good_set)
            )
            .is_err()
        );
        // All elements authorized in exact target + relation passes.
        assert!(
            verify_scoped_lock_many(&batch_write, &json!({"item_id": [id1]}), ws_a, &[good_set])
                .is_ok()
        );

        // 5. Across insert without executed remote parent probe MUST fail.
        let mut across_outbox = Statement::insert("finance_jobs")
            .across("grower_links", "seller")
            .compile(&["across_target", "kind"], None, None)
            .unwrap();
        across_outbox.requires_remote_parent_probe = true;
        // Skipped probe rejected.
        assert!(verify_across_insert_evidence("Test", 2, &across_outbox, ws_b, &[]).is_err());
        // Probe on wrong target (ws_a instead of ws_b) rejected.
        assert!(
            verify_across_insert_evidence("Test", 2, &across_outbox, ws_b, &probes_valid).is_err()
        );
        // Executed lock_under alone (could be empty!) rejected.
        let only_under = vec![HeldProbe {
            step_idx: 1,
            target: ws_b,
            table: "notes",
            operation: "lock_under",
            parent_col: Some("item_id"),
            parent_id: Some(id1),
        }];
        assert!(
            verify_across_insert_evidence("Test", 2, &across_outbox, ws_b, &only_under).is_err()
        );
        // Executed remote parent lock on ws_b passes.
        let remote_lock = vec![HeldProbe {
            step_idx: 1,
            target: ws_b,
            table: "items",
            operation: "lock",
            parent_col: None,
            parent_id: Some(id1),
        }];
        assert!(
            verify_across_insert_evidence("Test", 2, &across_outbox, ws_b, &remote_lock).is_ok()
        );

        // 6. finish_saved rejects unrelated same-brand table AND wrong target!
        let plan = across_tests::valid_across::Book::contracts_for_test();
        let deal_id = Uuid::from_u128(42);
        let deal_ty = std::any::TypeId::of::<across_tests::DealId>();
        let wrong_table = WrittenKey {
            target: ws_b,
            table: "decoys",
            brand: Brand::of::<across_tests::DealId>(),
            id: deal_id,
        };
        let wrong_target = WrittenKey {
            target: ws_a,
            table: "deals",
            brand: Brand::of::<across_tests::DealId>(),
            id: deal_id,
        };
        let good_write = WrittenKey {
            target: ws_b,
            table: "deals",
            brand: Brand::of::<across_tests::DealId>(),
            id: deal_id,
        };
        let crossings = vec![("grower_links", "seller", ws_b)];
        assert!(
            verify_finish_saved(
                "deals",
                deal_ty,
                deal_id,
                ws_a,
                &crossings,
                &plan,
                &[wrong_table]
            )
            .is_err()
        );
        assert!(
            verify_finish_saved(
                "deals",
                deal_ty,
                deal_id,
                ws_a,
                &crossings,
                &plan,
                &[wrong_target]
            )
            .is_err()
        );
        assert!(
            verify_finish_saved(
                "deals",
                deal_ty,
                deal_id,
                ws_a,
                &crossings,
                &plan,
                &[good_write]
            )
            .is_ok()
        );
    }

    #[test]
    fn probe_step_index_allows_forward_and_contiguous_batches_but_rejects_backward_moves() {
        let mut s0 = Statement::lock("recipe_specs", ["id"])
            .compile(&["id"], None, None)
            .unwrap();
        s0.step = "LockRecipe";
        let mut s1 = Statement::lock_under("recipe_components", "recipe_id", ["id"])
            .compile(&["recipe_id"], None, None)
            .unwrap();
        s1.step = "LockComponents";
        let mut s2 = Statement::lock_many("sale_catalog_items", ["id"])
            .compile(&["ids"], None, None)
            .unwrap();
        s2.step = "LockItems";
        let stmts = [s0, s1, s2];

        let mut last = None;
        check_monotonic_probe_step("RecordProductionRun", &stmts, &mut last, 0).unwrap();
        // Contiguous repeat of the same step (parent batch loop) is allowed.
        check_monotonic_probe_step("RecordProductionRun", &stmts, &mut last, 1).unwrap();
        check_monotonic_probe_step("RecordProductionRun", &stmts, &mut last, 1).unwrap();
        check_monotonic_probe_step("RecordProductionRun", &stmts, &mut last, 2).unwrap();
        // Backward move back to an earlier step is rejected.
        let err = check_monotonic_probe_step("RecordProductionRun", &stmts, &mut last, 0)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("LockRecipe") && err.contains("LockItems") && err.contains("backward"),
            "{err}"
        );
    }

    #[allow(dead_code)]
    mod across_tests {
        use super::*;
        use crate::pg::{Binding, Column, Migration, Plan, Relation, Store, Writable};

        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum Atom {
            Read,
            Accept,
        }
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum Refusal {
            Denied,
        }
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct LinkId(Uuid);
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct DealId(Uuid);
        impl From<Uuid> for LinkId {
            fn from(id: Uuid) -> Self {
                Self(id)
            }
        }
        impl From<LinkId> for Uuid {
            fn from(id: LinkId) -> Self {
                id.0
            }
        }
        impl From<Uuid> for DealId {
            fn from(id: Uuid) -> Self {
                Self(id)
            }
        }
        impl From<DealId> for Uuid {
            fn from(id: DealId) -> Self {
                id.0
            }
        }
        crate::storage! { Uuid => [LinkId, DealId] }

        #[derive(Clone, PartialEq, Serialize, Deserialize, crate::Keyed)]
        pub struct LinkRow {
            id: LinkId,
            seller: Uuid,
            label: String,
        }
        #[derive(Clone, PartialEq, Serialize, Deserialize, crate::Keyed)]
        pub struct DealRow {
            id: DealId,
            state: String,
        }

        crate::pg_table!(table grower_links {
            target_id: ("uuid", true, Some("targets")),
            id: ("uuid", true, None),
            seller: ("uuid", true, Some("targets")),
            label: ("text", true, None),
        });
        crate::pg_table!(table deals {
            target_id: ("uuid", true, Some("targets")),
            id: ("uuid", true, None),
            state: ("text", true, None),
        });
        crate::pg_table!(view read_grower_links {
            target_id: ("uuid", false, None),
            id: ("uuid", false, None),
            seller: ("uuid", false, None),
            label: ("text", false, None),
        });
        crate::pg_table!(view read_deals {
            target_id: ("uuid", false, None),
            id: ("uuid", false, None),
            state: ("text", false, None),
        });

        const SCHEMA: &[Binding] = &[
            grower_links::BINDING,
            deals::BINDING,
            read_grower_links::BINDING,
            read_deals::BINDING,
        ];

        macro_rules! across_harness {
            ($mod_name:ident, $steps:item) => {
                pub mod $mod_name {
                    use super::*;
                    #[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
                    pub struct Cmd {
                        pub link_id: LinkId,
                        pub deal_id: DealId,
                    }
                    pub struct Chg;
                    pub struct Facts;
                    impl crate::Inputs<Book> for Cmd {
                        type Facts = Facts;
                        fn resident(&self, _model: &Book) -> Facts {
                            Facts
                        }
                    }
                    impl Load<Book> for Cmd {
                        async fn load(
                            &self,
                            _db: &mut Probe<'_, '_, Book, Self::Change>,
                        ) -> Result<Facts, Error> {
                            Ok(Facts)
                        }
                    }
                    impl crate::Effect<Book> for Chg {
                        type Row = DealRow;
                        fn observe(&self, _model: &Book, _receipt: DealId) -> crate::Observation {
                            crate::Observation::Applied
                        }
                    }
                    $steps
                    impl Persist<Book> for Chg {
                        type Steps = Steps;
                        async fn persist(
                            self,
                            _g: Grant<'_, '_, Book, Self>,
                        ) -> Result<Write<Refusal, DealId>, Error> {
                            Ok(Write::Applied(DealId(Uuid::nil())))
                        }
                    }
                    impl crate::Operation<Book> for Cmd {
                        type Change = Chg;
                        fn bind(&self) -> crate::Action<'_, Book, Chg> {
                            crate::Action::create_with(
                                "Accept",
                                crate::Policy::Whole(&[Atom::Accept]),
                                self,
                                |_| Ok(Chg),
                            )
                        }
                    }
                    #[derive(Clone, PartialEq, Eq, Serialize, Deserialize, crate::Actions)]
                    #[serde(rename_all = "snake_case")]
                    #[actions(Book)]
                    pub enum Command {
                        Accept(Cmd),
                    }
                    #[derive(Clone, PartialEq, Serialize, Deserialize, crate::Replicated)]
                    #[reads]
                    pub struct Book {
                        access: crate::Permissions<Atom>,
                        #[list]
                        grower_links: crate::Rows<LinkRow>,
                        #[list]
                        deals: crate::Rows<DealRow>,
                    }
                    impl crate::Resource for Book {
                        type Atom = Atom;
                        type Command = Command;
                        type Change = Change;
                        type Refusal = Refusal;
                        const NAME: &'static str = stringify!($mod_name);
                        const DENIED: Refusal = Refusal::Denied;
                        const SEES: Atom = Atom::Read;
                        const ATOMS: &'static [Atom] = &[Atom::Read, Atom::Accept];
                        fn permissions(&self) -> &crate::Permissions<Atom> {
                            &self.access
                        }
                    }
                    impl crate::Screen for Book {
                        const SECTION: &'static str = "Across";
                        fn page(&self) -> crate::Page<crate::Form<Command>> {
                            crate::Page::new("Across")
                        }
                        fn refusal(_: &Refusal) -> &'static str {
                            "Denied"
                        }
                    }
                    impl Store for Book {
                        const MIGRATIONS: &'static [Migration] = &[];
                        const SCHEMA: &'static [Binding] = SCHEMA;
                        const OUTBOXES: &'static [&'static str] = &["deals"];
                        const READ: &'static [Relation<Atom>] = Self::READS;
                    }
                }
            };
        }

        // 1. Non-targets(id) column MUST fail Plan::compile.
        across_harness!(
            non_target_fk,
            crate::statements! {
                pub enum Steps {
                    @inputs Facts
                    Link { id: LinkId } => grower_links::lock(&[grower_links::id, grower_links::label]),
                    Accept { across_target: Uuid, id: DealId, state: String } =>
                        deals::update().across(grower_links::label).from_the_row(),
                }
            }
        );

        // 2. Missing prior crossing-table lock MUST fail Plan::compile.
        across_harness!(
            missing_crossing_lock,
            crate::statements! {
                pub enum Steps {
                    @inputs Facts
                    WrongLock { id: DealId } => deals::lock(&[deals::id]),
                    Accept { across_target: Uuid, id: DealId, state: String } =>
                        deals::update().across(grower_links::seller).from_the_row(),
                }
            }
        );

        // 3. Crossing-table lock that omits the crossing column MUST fail Plan::compile.
        across_harness!(
            missing_crossing_col,
            crate::statements! {
                pub enum Steps {
                    @inputs Facts
                    Link { id: LinkId } => grower_links::lock(&[grower_links::id]),
                    Accept { across_target: Uuid, id: DealId, state: String } =>
                        deals::update().across(grower_links::seller).from_the_row(),
                }
            }
        );

        // 4. update().across() without prior .across() lock on the target table MUST fail Plan::compile.
        across_harness!(
            unlocked_across_update,
            crate::statements! {
                pub enum Steps {
                    @inputs Facts
                    Link { id: LinkId } => grower_links::lock(&[grower_links::id, grower_links::seller]),
                    Accept { across_target: Uuid, id: DealId, state: String } =>
                        deals::update().across(grower_links::seller).from_the_row(),
                }
            }
        );

        // 5. Valid lock of grower_links(seller) followed by .across(grower_links::seller) lock + update compiles cleanly!
        across_harness!(
            valid_across,
            crate::statements! {
                pub enum Steps {
                    @inputs Facts
                    Link { id: LinkId } => grower_links::lock(&[grower_links::id, grower_links::seller]),
                    Deal { across_target: Uuid, id: DealId } =>
                        deals::lock(&[deals::id, deals::state]).across(grower_links::seller),
                    Accept { across_target: Uuid, id: DealId, state: String } =>
                        deals::update().across(grower_links::seller).from_the_row(),
                }
            }
        );

        // 6. Probe declared after @generated_probes prefix MUST fail Plan::compile.
        across_harness!(
            probe_in_generated_tail,
            crate::statements! {
                pub enum Steps {
                    @inputs Facts
                    @generated_probes 1
                    Link { id: LinkId } => grower_links::lock(&[grower_links::id, grower_links::seller]),
                    SneakyProbe { id: DealId } => deals::lock(&[deals::id]),
                    UpdateDeal { id: DealId, state: String } => deals::update().from_the_row(),
                }
            }
        );

        // 7. OUTBOXES alone MUST NOT authorize ownerless insert().across()!
        across_harness!(
            outbox_not_across_insert,
            crate::statements! {
                pub enum Steps {
                    @inputs Facts
                    Link { id: LinkId } => grower_links::lock(&[grower_links::id, grower_links::seller]),
                    Deal { across_target: Uuid, id: DealId } =>
                        deals::lock(&[deals::id, deals::state]).across(grower_links::seller),
                    RogueOutboxInsert { across_target: Uuid, state: String } =>
                        deals::insert().across(grower_links::seller),
                }
            }
        );

        #[test]
        fn outboxes_alone_never_authorizes_across_insert() {
            let err = Plan::compile::<outbox_not_across_insert::Book>()
                .err()
                .expect("Store::OUTBOXES alone must NOT authorize ownerless insert().across()")
                .to_string();
            assert!(err.contains("ACROSS_OUTBOXES"), "{err}");
        }

        #[test]
        fn generated_probes_rejects_probe_in_write_tail() {
            let err = Plan::compile::<probe_in_generated_tail::Book>()
                .err()
                .expect("probe after @generated_probes prefix must fail")
                .to_string();
            assert!(
                err.contains("SneakyProbe") && err.contains("write-only"),
                "{err}"
            );
        }

        #[test]
        fn across_enforces_targets_fk_and_prior_crossing_lock_at_compile_time() {
            let err1 = Plan::compile::<non_target_fk::Book>()
                .err()
                .expect("non-targets(id) column must fail")
                .to_string();
            assert!(err1.contains("foreign key to targets(id)"), "{err1}");

            let err2 = Plan::compile::<missing_crossing_lock::Book>()
                .err()
                .expect("missing crossing lock must fail")
                .to_string();
            assert!(err2.contains("requires locking grower_links"), "{err2}");

            let err3 = Plan::compile::<missing_crossing_col::Book>()
                .err()
                .expect("crossing lock omitting seller must fail")
                .to_string();
            assert!(err3.contains("projecting seller"), "{err3}");

            let err4 = Plan::compile::<unlocked_across_update::Book>()
                .err()
                .expect("unlocked .across() update must fail")
                .to_string();
            assert!(
                err4.contains("requires locking deals with the same .across()"),
                "{err4}"
            );

            let plan = Plan::compile::<valid_across::Book>().expect("valid .across must compile");
            let contract = &plan.contracts[0];
            assert_eq!(contract.holds.rows, vec!["grower_links", "deals"]);
            let deal_lock = contract
                .statements
                .iter()
                .find(|s| s.step == "Deal")
                .unwrap();
            assert_eq!(deal_lock.scope, "across");
            assert_eq!(deal_lock.across, Some(("grower_links", "seller")));
            assert!(deal_lock.sql.contains("WHERE t.target_id=$1 AND t.id=$2"));
            let accept = contract
                .statements
                .iter()
                .find(|s| s.step == "Accept")
                .unwrap();
            assert_eq!(accept.scope, "across");
            assert_eq!(accept.across, Some(("grower_links", "seller")));
            assert!(accept.sql.contains("WHERE t.target_id=$1 AND t.id=$3"));
        }

        impl valid_across::Book {
            pub fn contracts_for_test() -> Contract {
                let mut plan = Plan::compile::<valid_across::Book>().unwrap();
                plan.contracts.remove(0)
            }
        }
    }

    #[allow(dead_code)]
    mod fence_tests {
        use super::*;
        use crate::pg::{
            After, Binding, Column, Fence, Migration, Plan, Relation, Store, Trigger, Worker,
            WorkerSpec, Writable, lock_order,
        };

        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum Atom {
            Read,
            Pay,
        }
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum Refusal {
            Denied,
        }
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct DealId(Uuid);
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct PayId(Uuid);
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct AttemptId(Uuid);
        impl From<Uuid> for DealId {
            fn from(id: Uuid) -> Self {
                Self(id)
            }
        }
        impl From<DealId> for Uuid {
            fn from(id: DealId) -> Self {
                id.0
            }
        }
        impl From<Uuid> for PayId {
            fn from(id: Uuid) -> Self {
                Self(id)
            }
        }
        impl From<PayId> for Uuid {
            fn from(id: PayId) -> Self {
                id.0
            }
        }
        impl From<Uuid> for AttemptId {
            fn from(id: Uuid) -> Self {
                Self(id)
            }
        }
        impl From<AttemptId> for Uuid {
            fn from(id: AttemptId) -> Self {
                id.0
            }
        }
        crate::storage! { Uuid => [DealId, PayId, AttemptId] }

        #[derive(Clone, PartialEq, Serialize, Deserialize, crate::Keyed)]
        pub struct DealRow {
            id: DealId,
        }
        #[derive(Clone, PartialEq, Serialize, Deserialize, crate::Keyed)]
        pub struct PayRow {
            id: PayId,
            deal_id: DealId,
        }

        crate::pg_table!(table deals {
            target_id: ("uuid", true, Some("targets")),
            id: ("uuid", true, None),
        });
        crate::pg_table!(table deal_payments {
            target_id: ("uuid", true, Some("targets")),
            id: ("uuid", true, None),
            deal_id: ("uuid", true, Some("deals")),
        });
        crate::pg_table!(table invoice_payment_attempts {
            target_id: ("uuid", true, Some("targets")),
            id: ("uuid", true, None),
            deal_id: ("uuid", true, Some("deals")),
        });
        crate::pg_table!(view read_deals {
            target_id: ("uuid", false, None),
            id: ("uuid", false, None),
        });
        crate::pg_table!(view read_deal_payments {
            target_id: ("uuid", false, None),
            id: ("uuid", false, None),
            deal_id: ("uuid", false, None),
        });

        const SCHEMA: &[Binding] = &[
            deals::BINDING,
            deal_payments::BINDING,
            invoice_payment_attempts::BINDING,
            read_deals::BINDING,
            read_deal_payments::BINDING,
        ];
        const BALANCE: &[&str] = &["deals", "deal_payments", "invoice_payment_attempts"];
        const FENCES: &[Fence] = &[Fence {
            writing: "deal_payments",
            must_hold: BALANCE,
            parent: Some(("deals", "deal_id")),
        }];

        macro_rules! fence_harness {
            ($mod_name:ident, $fences:expr, $workers:expr, $triggers:expr, $steps:item) => {
                mod $mod_name {
                    use super::*;
                    #[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
                    pub struct Cmd {
                        pub deal_id: DealId,
                    }
                    pub struct Chg;
                    pub struct Facts;
                    impl crate::Inputs<Book> for Cmd {
                        type Facts = Facts;
                        fn resident(&self, _model: &Book) -> Facts {
                            Facts
                        }
                    }
                    impl Load<Book> for Cmd {
                        async fn load(
                            &self,
                            _db: &mut Probe<'_, '_, Book, Self::Change>,
                        ) -> Result<Facts, Error> {
                            Ok(Facts)
                        }
                    }
                    impl crate::Effect<Book> for Chg {
                        type Row = PayRow;
                        fn observe(&self, _model: &Book, _receipt: PayId) -> crate::Observation {
                            crate::Observation::Applied
                        }
                    }
                    $steps
                    impl Persist<Book> for Chg {
                        type Steps = Steps;
                        async fn persist(
                            self,
                            _g: Grant<'_, '_, Book, Self>,
                        ) -> Result<Write<Refusal, PayId>, Error> {
                            Ok(Write::Applied(PayId(Uuid::nil())))
                        }
                    }
                    impl crate::Operation<Book> for Cmd {
                        type Change = Chg;
                        fn bind(&self) -> crate::Action<'_, Book, Chg> {
                            crate::Action::on_row_with::<DealRow, _>(
                                self.deal_id,
                                "RecordInvoicePayment",
                                crate::Policy::Whole(&[Atom::Pay]),
                                self,
                                |_, _| Ok(Chg),
                            )
                        }
                    }
                    #[derive(Clone, PartialEq, Eq, Serialize, Deserialize, crate::Actions)]
                    #[serde(rename_all = "snake_case")]
                    #[actions(Book)]
                    pub enum Command {
                        RecordInvoicePayment(Cmd),
                    }
                    #[derive(Clone, PartialEq, Serialize, Deserialize, crate::Replicated)]
                    #[reads]
                    pub struct Book {
                        access: crate::Permissions<Atom>,
                        #[list]
                        deals: crate::Rows<DealRow>,
                        #[list]
                        deal_payments: crate::Rows<PayRow>,
                    }
                    impl crate::Resource for Book {
                        type Atom = Atom;
                        type Command = Command;
                        type Change = Change;
                        type Refusal = Refusal;
                        const NAME: &'static str = stringify!($mod_name);
                        const DENIED: Refusal = Refusal::Denied;
                        const SEES: Atom = Atom::Read;
                        const ATOMS: &'static [Atom] = &[Atom::Read, Atom::Pay];
                        fn permissions(&self) -> &crate::Permissions<Atom> {
                            &self.access
                        }
                    }
                    impl crate::Screen for Book {
                        const SECTION: &'static str = "Fence";
                        fn page(&self) -> crate::Page<crate::Form<Command>> {
                            crate::Page::new("Fence")
                        }
                        fn refusal(_: &Refusal) -> &'static str {
                            "Denied"
                        }
                    }
                    impl Store for Book {
                        fn keys() -> Vec<crate::pg::Key> {
                            vec![crate::pg::Key::of::<AttemptId>(
                                invoice_payment_attempts::id,
                            )]
                        }
                        const MIGRATIONS: &'static [Migration] = &[];
                        const SCHEMA: &'static [Binding] = SCHEMA;
                        const READ: &'static [Relation<Atom>] = Self::READS;
                        const FENCES: &'static [Fence] = $fences;
                        const WORKERS: &'static [WorkerSpec] = $workers;
                        const TRIGGERS: &'static [Trigger] = $triggers;
                    }
                }
            };
        }

        // Omitting invoice_payment_attempts lock MUST fail Plan::compile.
        fence_harness!(
            missing_attempt_lock,
            FENCES,
            &[],
            &[],
            crate::statements! {
                pub enum Steps {
                    @inputs Facts
                    @guards Book { Deal: DealRow }
                    Payments { deal_id: DealId } => deal_payments::lock_under(deal_payments::deal_id, &[deal_payments::id]),
                    AddPayment { deal_id: DealId } => deal_payments::insert().on(deal_payments::deal_id),
                }
            }
        );

        // Valid fenced writer locks parent deals (upgraded to FOR NO KEY UPDATE) then all child sets.
        fence_harness!(
            valid_fenced,
            FENCES,
            &[],
            &[],
            crate::statements! {
                pub enum Steps {
                    @inputs Facts
                    @guards Book { Deal: DealRow }
                    Payments { deal_id: DealId } => deal_payments::lock_under(deal_payments::deal_id, &[deal_payments::id]),
                    Attempts { deal_id: DealId } => invoice_payment_attempts::lock_under(invoice_payment_attempts::deal_id, &[invoice_payment_attempts::id]),
                    AddPayment { deal_id: DealId } => deal_payments::insert().on(deal_payments::deal_id),
                }
            }
        );

        // Unfenced secondary surface sharing schema must fail unified lock_order!
        fence_harness!(
            unfenced_peer,
            &[],
            &[],
            &[],
            crate::statements! {
                pub enum Steps {
                    @inputs Facts
                    @guards Book { Deal: DealRow }
                    Payments { deal_id: DealId } => deal_payments::lock_under(deal_payments::deal_id, &[deal_payments::id]),
                    Attempts { deal_id: DealId } => invoice_payment_attempts::lock_under(invoice_payment_attempts::deal_id, &[invoice_payment_attempts::id]),
                    AddPayment { deal_id: DealId } => deal_payments::insert().on(deal_payments::deal_id),
                }
            }
        );

        // Worker declaring write to fenced table MUST fail Plan::compile AND Worker::for_store.
        fence_harness!(
            worker_writes_fenced,
            FENCES,
            &[WorkerSpec {
                name: "rogue_pay",
                writes: &["deal_payments"],
                ports: &[],
            }],
            &[],
            crate::statements! {
                pub enum Steps {
                    @inputs Facts
                    @guards Book { Deal: DealRow }
                    Payments { deal_id: DealId } => deal_payments::lock_under(deal_payments::deal_id, &[deal_payments::id]),
                    Attempts { deal_id: DealId } => invoice_payment_attempts::lock_under(invoice_payment_attempts::deal_id, &[invoice_payment_attempts::id]),
                    AddPayment { deal_id: DealId } => deal_payments::insert().on(deal_payments::deal_id),
                }
            }
        );

        // Worker declaring write to protected parent (`deals`) MUST fail Plan::compile.
        fence_harness!(
            worker_writes_parent,
            FENCES,
            &[WorkerSpec {
                name: "rogue_deal",
                writes: &["deals"],
                ports: &[],
            }],
            &[],
            crate::statements! {
                pub enum Steps {
                    @inputs Facts
                    @guards Book { Deal: DealRow }
                    Payments { deal_id: DealId } => deal_payments::lock_under(deal_payments::deal_id, &[deal_payments::id]),
                    Attempts { deal_id: DealId } => invoice_payment_attempts::lock_under(invoice_payment_attempts::deal_id, &[invoice_payment_attempts::id]),
                    AddPayment { deal_id: DealId } => deal_payments::insert().on(deal_payments::deal_id),
                }
            }
        );

        // Trigger targeting fenced table MUST fail Plan::compile.
        fence_harness!(
            trigger_targets_fenced,
            FENCES,
            &[],
            &[Trigger {
                table: "deal_payments",
                after: After::Insert,
                name: "rogue_trig",
                function: "rogue_fn",
                guarded: false,
                destination: "deal_payments",
            }],
            crate::statements! {
                pub enum Steps {
                    @inputs Facts
                    @guards Book { Deal: DealRow }
                    Payments { deal_id: DealId } => deal_payments::lock_under(deal_payments::deal_id, &[deal_payments::id]),
                    Attempts { deal_id: DealId } => invoice_payment_attempts::lock_under(invoice_payment_attempts::deal_id, &[invoice_payment_attempts::id]),
                    AddPayment { deal_id: DealId } => deal_payments::insert().on(deal_payments::deal_id),
                }
            }
        );

        #[test]
        fn fences_reject_missing_locks_rogue_workers_triggers_and_runtime_omissions() {
            // (a) Omitting a fenced lock fails Plan::compile with exact message.
            let err = Plan::compile::<missing_attempt_lock::Book>()
                .err()
                .expect("omitting required fenced lock must fail")
                .to_string();
            assert_eq!(
                err,
                "RecordInvoicePayment.AddPayment writes deal_payments without required lock on invoice_payment_attempts (local)"
            );

            // Valid fenced writer compiles and upgrades parent `deals` lock to FOR NO KEY UPDATE!
            let valid_plan = Plan::compile::<valid_fenced::Book>().expect("valid fenced plan");
            let deal_stmt = valid_plan.contracts[0]
                .statements
                .iter()
                .find(|s| s.step == "Deal")
                .unwrap();
            assert!(
                deal_stmt
                    .hold
                    .iter()
                    .any(|(sql, _)| sql.contains("FOR NO KEY UPDATE")),
                "Fence parent lock must upgrade to FOR NO KEY UPDATE: {:?}",
                deal_stmt.hold
            );

            // Inconsistent fences across shared surfaces fail unified lock_order.
            let peer_plan = Plan::compile::<unfenced_peer::Book>().unwrap();
            let mismatch = lock_order(&[&valid_plan, &peer_plan])
                .expect_err("inconsistent fences across shared plans must fail")
                .to_string();
            assert!(mismatch.contains("Store::FENCES"), "{mismatch}");

            // (b) Worker writing fenced table or parent table fails Plan::compile & Worker::for_store.
            let w_err = Plan::compile::<worker_writes_fenced::Book>()
                .err()
                .expect("worker writing fenced table must fail")
                .to_string();
            assert!(
                w_err.contains("rogue_pay") && w_err.contains("deal_payments"),
                "{w_err}"
            );
            assert!(Worker::for_store::<worker_writes_fenced::Book>("rogue_pay").is_err());

            let p_err = Plan::compile::<worker_writes_parent::Book>()
                .err()
                .expect("worker writing fence parent table must fail")
                .to_string();
            assert!(
                p_err.contains("rogue_deal") && p_err.contains("deals"),
                "{p_err}"
            );

            // Trigger targeting fenced table fails Plan::compile.
            let t_err = Plan::compile::<trigger_targets_fenced::Book>()
                .err()
                .expect("trigger targeting fenced table must fail")
                .to_string();
            assert!(t_err.contains("rogue_trig"), "{t_err}");

            // Runtime proof: verify_fence_evidence rejects skipped probe or mismatched deal_id!
            let write_stmt = valid_plan.contracts[0]
                .statements
                .iter()
                .enumerate()
                .find(|(_, s)| s.step == "AddPayment")
                .unwrap();
            let ws = Uuid::from_u128(1);
            let deal_a = Uuid::from_u128(10);
            let deal_b = Uuid::from_u128(20);
            let write_vals = json!({ "deal_id": deal_a });
            let full_probes = vec![
                HeldProbe {
                    step_idx: 0,
                    target: ws,
                    table: "deals",
                    operation: "lock",
                    parent_col: None,
                    parent_id: Some(deal_a),
                },
                HeldProbe {
                    step_idx: 1,
                    target: ws,
                    table: "deal_payments",
                    operation: "lock_under",
                    parent_col: Some("deal_id"),
                    parent_id: Some(deal_a),
                },
                HeldProbe {
                    step_idx: 2,
                    target: ws,
                    table: "invoice_payment_attempts",
                    operation: "lock_under",
                    parent_col: Some("deal_id"),
                    parent_id: Some(deal_a),
                },
            ];
            assert!(
                verify_fence_evidence(
                    "RecordInvoicePayment",
                    write_stmt.0,
                    write_stmt.1,
                    &write_vals,
                    ws,
                    FENCES,
                    &full_probes,
                )
                .is_ok()
            );
            // Skipping invoice_payment_attempts at runtime MUST be rejected before SQL!
            let missing_probe = &full_probes[..2];
            assert!(
                verify_fence_evidence(
                    "RecordInvoicePayment",
                    write_stmt.0,
                    write_stmt.1,
                    &write_vals,
                    ws,
                    FENCES,
                    missing_probe,
                )
                .is_err()
            );
            // Locking deal_b while writing deal_a MUST be rejected before SQL!
            let wrong_deal_vals = json!({ "deal_id": deal_b });
            assert!(
                verify_fence_evidence(
                    "RecordInvoicePayment",
                    write_stmt.0,
                    write_stmt.1,
                    &wrong_deal_vals,
                    ws,
                    FENCES,
                    &full_probes,
                )
                .is_err()
            );
        }
    }
}
