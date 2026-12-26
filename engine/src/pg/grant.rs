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
    ($vis:vis enum $name:ident { $(@inputs $facts:ident)? $(@guards $model:ident { $($guard:ident:$row:ty),+ $(,)? })? $($step:ident { $($k:ident: $ty:ty),* $(,)? } => $stmt:expr),+ $(,)? }) => {
        #[derive(serde::Serialize)]
        #[serde(untagged)]
        $vis enum $name { $($step { $($k:$ty),* }),+ }
        impl $crate::pg::Statements for $name {
            type Inputs = ($($crate::pg::FactSet<$facts>,)? $($($row,)+)?);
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
            returning: None,
            owner: None,
            key: "id",
            output: None,
            locked_parent: authority,
            child_of: None,
            sql,
            bindings: vec!["id"],
            actor: true,
            input: vec!["id"],
        };
        identities.bind(&mut step)?;
        Ok(step)
    }
}

/// What a table says about its rows holds for every command that writes one.
pub(super) fn ways_in(contracts: &[Contract], triggers: &[Trigger]) -> Result<(), Error> {
    let writes = |c: &'_ Contract| -> Vec<(&'static str, &'static str, Vec<&'static str>)> {
        let steps = c.statements.iter();
        let steps = steps.filter(|s| matches!(s.operation, "insert" | "update"));
        steps
            .map(|s| (s.operation, s.table, s.columns.clone()))
            .collect()
    };
    for c in contracts {
        for (operation, table, columns) in writes(c) {
            let stepped = |o: &Contract| o.stepped && o.relation == table;
            if c.relation != table && contracts.iter().any(stepped) {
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
    let writes = |s: &&Compiled| matches!(s.operation, "insert" | "update");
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

pub(super) async fn locked(
    db: &Db<'_>,
    session: &Session,
    contract: &Contract,
    keys: &[crate::policy::RowKey],
) -> Result<Option<Vec<Value>>, Error> {
    let guards = contract
        .statements
        .iter()
        .take_while(|s| s.scope == "guard");
    if guards.clone().count() != keys.len() && !(guards.clone().count() == 2 && keys.len() == 1) {
        return Err("Action and store disagree on guarded inputs".into());
    }
    let mut rows = Vec::new();
    for (plan, key) in guards.zip(keys) {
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
            Some(row) => rows.push(codec::row_to_json(&row, 0)?),
            // Without the first there is nothing to stand on.
            None if rows.is_empty() => return Ok(None),
            None => rows.push(Value::Null),
        }
    }
    Ok(Some(rows))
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
    let updated: Vec<_> = declarations
        .iter()
        .filter_map(|(.., s)| s.updates())
        .collect();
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
        let sees = match spec.probe() && reader::owned::<M>(spec.view()) {
            true => Some(reader::atom(&M::SEES)?),
            false => None,
        };
        // The table alone cannot say that a row is for somebody else.
        let table = spec.table();
        let addressed =
            spec.probe() && reader::addressed::<M>(table.strip_prefix("read_").unwrap_or(table));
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
        schema::bind::<M>(&sql).map_err(|e| format!("{}.{}: {e}", action.action, name))?;
        if !M::SCHEMA.is_empty() {
            identities
                .bind(&mut sql)
                .map_err(|e| format!("{}.{}: {e}", action.action, name))?;
        }
        steps.push(sql);
    }
    // The row an action changes is one it stands on. That row is then locked,
    // scoped, asked about its status, and tells two edits on one page apart.
    let changes = |s: &Compiled| s.operation == "update" && s.table == action.relation;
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
    for s in steps.iter().filter(|s| !M::SCHEMA.is_empty() && !s.probe()) {
        for p in &s.parameters {
            let key = p.name;
            if s.owner != Some(key) && !under_an_owner(M::SCHEMA, s.table, key) {
                continue;
            }
            let held =
                |g: &Compiled| g.scope == "guard" && g.output.is_some_and(|b| b.accepts(p.type_id));
            let fresh = s.child_of.is_some_and(|(_, field)| field == key);
            if !fresh && !steps.iter().any(held) {
                return Err(format!(
                    "{}.{} writes under {key}, but the action does not stand on that row. Name it in its Action and in @guards.",
                    action.action, s.step
                )
                .into());
            }
        }
    }
    if steps.is_empty() {
        return Err(format!("No plan for {}", action.action).into());
    }
    for s in &steps {
        if let Some((table, _)) = s.child_of
            && !steps
                .iter()
                .any(|p| p.table == table && p.operation == "insert" && p.key == "id")
        {
            return Err(format!("Missing parent insert for {}.{}", action.action, s.step).into());
        }
    }
    identities.check_receipt(action, &steps)?;
    Ok(steps)
}

// Issued once by the controller, after authorization, on the rows it holds.
pub struct Admission<'a, 'db> {
    pub(super) db: &'a Db<'db>,
    pub(super) guards: Vec<crate::policy::RowKey>,
    pub(super) scope: &'a Scope,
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
    issued: Vec<(&'static str, Uuid)>,
    written: Vec<(&'static str, Uuid)>,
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
/// A key of a type the action holds must be one of the rows it holds.
fn same_rows(
    plan: &Compiled,
    values: &Value,
    guards: &[crate::policy::RowKey],
) -> Result<(), Error> {
    for param in &plan.parameters {
        if plan.child_of.is_some_and(|(_, field)| field == param.name) {
            // check() already matched this key to a fresh insert.
            continue;
        }
        let keys: Vec<_> = guards
            .iter()
            .filter(|key| key.brand.accepts(param.type_id))
            .collect();
        if keys.is_empty() {
            continue;
        }
        let allowed = |v: &Value| keys.iter().any(|key| *v == serde_json::json!(key.id));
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
    keys: Vec<crate::policy::RowKey>,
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
            admission: self,
            keys: Default::default(),
            marker: std::marker::PhantomData,
        };
        let facts = input.load(&mut probe).await?;
        let Probe {
            keys,
            probed,
            missed,
            ..
        } = probe;
        self.guards.extend(keys);
        Ok((facts, missed || !probed))
    }
    fn statement<K: 'static>(
        &self,
        step: &impl Statements,
        allowed: &[&str],
    ) -> Result<&Compiled, Error> {
        let name = step.step();
        let plan = self
            .contract
            .statements
            .iter()
            .find(|x| x.step == name)
            .ok_or("Unregistered step")?;
        if !allowed.contains(&plan.operation) {
            return Err(format!("Wrong operation for {}", plan.step).into());
        }
        plan.check_output::<K>()?;
        Ok(plan)
    }
    async fn execute(
        &self,
        values: Value,
        params: &std::collections::BTreeMap<&'static str, PgValue>,
        plan: &Compiled,
        issued: &[(&'static str, Uuid)],
    ) -> Result<Option<tokio_postgres::Row>, Error> {
        let auth = self;
        plan.check(&values, issued)?;
        same_rows(plan, &values, &auth.guards)?;
        for (hold, names) in &plan.hold {
            let mut args: Vec<&(dyn ToSql + Sync)> = vec![&auth.scope.target];
            for name in names {
                let param = params.get(name).ok_or_else(|| {
                    format!("Missing parameter {name} for hold on {}", plan.table)
                })?;
                args.push(param.as_ref());
            }
            auth.db.execute(hold, &args).await?;
        }
        let mut args: Vec<&(dyn ToSql + Sync)> = vec![&auth.scope.target];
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
        issued: &[(&'static str, Uuid)],
    ) -> Result<Vec<tokio_postgres::Row>, Error> {
        let auth = self;
        plan.check(&values, issued)?;
        same_rows(plan, &values, &auth.guards)?;
        for (hold, names) in &plan.hold {
            let mut args: Vec<&(dyn ToSql + Sync)> = vec![&auth.scope.target];
            for name in names {
                let param = params.get(name).ok_or_else(|| {
                    format!("Missing parameter {name} for hold on {}", plan.table)
                })?;
                args.push(param.as_ref());
            }
            auth.db.execute(hold, &args).await?;
        }
        let mut args: Vec<&(dyn ToSql + Sync)> = vec![&auth.scope.target];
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
impl<M: Resource, C: Persist<M>> Probe<'_, '_, M, C> {
    /// Authenticated actor for the current transaction.
    pub fn actor(&self) -> Uuid {
        self.admission.scope.actor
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
        let plan = self.admission.statement::<T::Key>(&step, &["lock"])?;
        Self::check_locked_fields::<T>(plan)?;
        let params = step.pg_params()?;
        let values = serde_json::to_value(step)?;
        let id = serde_json::from_value::<Uuid>(values["id"].clone())?;
        let Some(row) = self.admission.execute(values, &params, plan, &[]).await? else {
            self.probed = true;
            self.missed = true;
            return Ok(None);
        };
        let row: T = serde_json::from_value(codec::row_to_json(&row, 0)?)?;
        if row.key().into() != id {
            return Err("Locked row identity mismatch".into());
        }
        self.probed = true;
        self.keys.push(crate::policy::RowKey {
            id,
            relation: plan.table,
            brand: Brand::of::<T::Key>(),
        });
        Ok(Some(row))
    }
    /// Lock every requested row by ID in canonical `id` order. A missing or
    /// unscoped ID allows a domain-specific refusal; an action that ignores it
    /// is still denied.
    pub async fn lock_many<T: DeserializeOwned + Keyed<Key: Into<Uuid> + 'static>>(
        &mut self,
        step: C::Steps,
    ) -> Result<Vec<T>, Error> {
        let plan = self.admission.statement::<T::Key>(&step, &["lock_many"])?;
        Self::check_locked_fields::<T>(plan)?;
        let params = step.pg_params()?;
        let values = serde_json::to_value(step)?;
        let requested: std::collections::BTreeSet<Uuid> =
            serde_json::from_value::<Vec<Uuid>>(values["ids"].clone())?
                .into_iter()
                .collect();
        let raw_rows = self
            .admission
            .execute_many(values, &params, plan, &[])
            .await?;
        let mut rows = Vec::with_capacity(raw_rows.len());
        for raw in &raw_rows {
            rows.push(serde_json::from_value::<T>(codec::row_to_json(raw, 0)?)?);
        }
        let mut seen = std::collections::BTreeSet::new();
        for item in &rows {
            let id = item.key().into();
            if !requested.contains(&id) || !seen.insert(id) {
                return Err("Locked row identity mismatch".into());
            }
            self.keys.push(crate::policy::RowKey {
                id,
                relation: plan.table,
                brand: Brand::of::<T::Key>(),
            });
        }
        self.probed = true;
        if seen.len() != requested.len() {
            self.missed = true;
        }
        Ok(rows)
    }
    /// Lock every child row under a parent in canonical `id` order. An empty
    /// child set is valid and does not mark the probe incomplete.
    pub async fn lock_under<T: DeserializeOwned + Keyed<Key: Into<Uuid> + 'static>>(
        &mut self,
        step: C::Steps,
    ) -> Result<Vec<T>, Error> {
        let plan = self.admission.statement::<T::Key>(&step, &["lock_under"])?;
        Self::check_locked_fields::<T>(plan)?;
        let params = step.pg_params()?;
        let values = serde_json::to_value(step)?;
        let raw_rows = self
            .admission
            .execute_many(values, &params, plan, &[])
            .await?;
        let mut rows = Vec::with_capacity(raw_rows.len());
        for raw in &raw_rows {
            rows.push(serde_json::from_value::<T>(codec::row_to_json(raw, 0)?)?);
        }
        let mut seen = std::collections::BTreeSet::new();
        for item in &rows {
            let id = item.key().into();
            if !seen.insert(id) {
                return Err("Locked row identity mismatch".into());
            }
            self.keys.push(crate::policy::RowKey {
                id,
                relation: plan.table,
                brand: Brand::of::<T::Key>(),
            });
        }
        self.probed = true;
        Ok(rows)
    }
    pub async fn exists(&mut self, step: C::Steps) -> Result<bool, Error> {
        let plan = self.admission.statement::<()>(&step, &["exists"])?;
        let params = step.pg_params()?;
        let found = self
            .admission
            .execute(serde_json::to_value(step)?, &params, plan, &[])
            .await?
            .ok_or("Missing probe")?
            .try_get(0)?;
        self.probed = true;
        Ok(found)
    }
}
impl<M: Resource, C: Persist<M>> Grant<'_, '_, M, C> {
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
    /// Consume the grant after saving child rows under an already-written parent row.
    /// The returned key must have been returned by an earlier `save` on the effect row's table.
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
        if self
            .written
            .iter()
            .any(|&(table, k)| table == M::RELATION && k == id)
        {
            Ok(Write::Applied(key))
        } else {
            Err("finish_saved key was not written in this grant".into())
        }
    }
    async fn write<K: From<Uuid> + 'static>(&mut self, step: C::Steps) -> Result<Option<K>, Error> {
        let plan = self
            .admission
            .statement::<K>(&step, &["insert", "update"])?;
        let params = step.pg_params()?;
        let Some(row) = self
            .admission
            .execute(serde_json::to_value(step)?, &params, plan, &self.issued)
            .await?
        else {
            return Ok(None);
        };
        let id = row.try_get::<_, Uuid>(0)?;
        if plan.key == "id" {
            self.written.push((plan.table, id));
            if plan.operation == "insert" {
                self.issued.push((plan.table, id));
            }
        }
        Ok(Some(K::from(id)))
    }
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
        let args = json!({"item_id":Uuid::from_u128(1),"body":"Hello"});
        assert!(same_rows(&note, &args, &[held(1)]).is_ok());
        assert!(same_rows(&note, &args, &[held(2)]).is_err());
        assert!(same_rows(&note, &args, &[held(2), held(1)]).is_ok());
    }
}
