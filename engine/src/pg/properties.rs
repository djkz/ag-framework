//! Prepare the same statements that persist a change. RETURNING must refer
//! to the real stored property, including its physical type, not a SQL alias.
use super::*;
use serde_json::{Value, json};
use tokio_postgres::types::{ToSql, Type};

pub type PgValue = Box<dyn ToSql + Sync + Send>;

pub trait Storage: 'static {
    type Stored: ToSql + Sync + Send;
    const NULLABLE: bool = false;
    /// A list of stored values (for Postgres arrays or multi-row locks).
    const MANY: bool = false;
    /// It was compared with what the person saw.
    #[doc(hidden)]
    const SEEN: bool = false;
    fn element_accepts(ty: &Type) -> bool {
        Self::Stored::accepts(ty)
    }
    fn document() -> Option<Value> {
        None
    }
    fn to_stored(&self) -> Result<Self::Stored, Error>;
    fn to_pg(&self) -> Result<PgValue, Error> {
        Ok(Box::new(self.to_stored()?))
    }
}
impl<T: Storage> Storage for Option<T> {
    type Stored = T::Stored;
    const NULLABLE: bool = true;
    fn document() -> Option<Value> {
        T::document()
    }
    fn to_stored(&self) -> Result<Self::Stored, Error> {
        self.as_ref()
            .ok_or_else(|| "Unexpected NULL for required storage value".into())
            .and_then(T::to_stored)
    }
    fn to_pg(&self) -> Result<PgValue, Error> {
        let value: Option<T::Stored> = self.as_ref().map(T::to_stored).transpose()?;
        Ok(Box::new(value))
    }
}
impl<T: Storage> Storage for Vec<T>
where
    T::Stored: Sync + Send,
{
    type Stored = Vec<T::Stored>;
    const MANY: bool = true;
    fn element_accepts(ty: &Type) -> bool {
        T::Stored::accepts(ty)
    }
    fn document() -> Option<Value> {
        T::document()
    }
    fn to_stored(&self) -> Result<Self::Stored, Error> {
        self.iter().map(T::to_stored).collect()
    }
}

#[macro_export]
macro_rules! storage {
    ($($stored:ty => [$($ty:ty),+ $(,)?]),+ $(,)?) => {
        $($(impl $crate::pg::Storage for $ty {
            type Stored = $stored;
            fn to_stored(&self) -> Result<$stored, $crate::pg::Error> {
                let raw = ::serde_json::to_value(self)?;
                Ok(::serde_json::from_value(raw)?)
            }
        })+)+
    };
}
crate::storage! { String=>[String], i32=>[i32], i64=>[i64], bool=>[bool], Uuid=>[Uuid], Value=>[Value] }

#[derive(Serialize)]
pub struct Parameter {
    pub name: &'static str,
    pub rust: &'static str,
    pub nullable: bool,
    #[serde(skip)]
    pub(super) many: bool,
    #[serde(skip)]
    pub(super) type_id: std::any::TypeId,
    #[serde(skip)]
    pub(super) seen: bool,
    #[serde(skip)]
    pub accepts: fn(&Type) -> bool,
    #[serde(skip)]
    pub(super) element_accepts: fn(&Type) -> bool,
    #[serde(skip)]
    pub document: fn() -> Option<Value>,
}
impl Parameter {
    pub fn of<T: Storage>(name: &'static str) -> Self {
        Self {
            name,
            rust: std::any::type_name::<T>(),
            nullable: T::NULLABLE,
            many: T::MANY,
            type_id: std::any::TypeId::of::<T>(),
            seen: T::SEEN,
            accepts: T::Stored::accepts,
            element_accepts: T::element_accepts,
            document: T::document,
        }
    }
    pub fn field<F, T: Storage>(name: &'static str, _: fn(&F) -> &T) -> Self {
        Self::of::<T>(name)
    }
}

impl Field {
    pub fn typed<T: Storage + crate::input::Codec + 'static>(
        name: &'static str,
        label: &'static str,
    ) -> Self {
        Self {
            name,
            label,
            codec: std::any::type_name::<T>(),
            accepts: T::Stored::accepts,
            storage: std::any::type_name::<T::Stored>(),
            examples: T::EXAMPLES.len(),
            verify: crate::input::verify::<T>,
        }
    }
}

// Validate declared parents against the actual FK.
async fn check_links(
    tx: &Db<'_>,
    action: &Contract,
    relation_sources: &[(&'static str, &'static str)],
) -> Result<(), Error> {
    for step in &action.statements {
        if let Some((crossing_table, crossing_col)) = step.across {
            let valid: bool = tx
                .query_one(
                    "SELECT EXISTS (
                     SELECT FROM pg_constraint fk
                     JOIN pg_attribute child ON child.attrelid=fk.conrelid AND child.attname=$2
                     JOIN pg_attribute parent ON parent.attrelid=fk.confrelid AND parent.attname='id'
                     WHERE fk.contype='f' AND fk.convalidated AND NOT fk.condeferrable
                       AND fk.conrelid=to_regclass($1) AND fk.confrelid=to_regclass('targets')
                       AND fk.conkey=ARRAY[child.attnum] AND fk.confkey=ARRAY[parent.attnum]
                       AND child.atttypid='uuid'::regtype)",
                    &[&crossing_table, &crossing_col],
                )
                .await?
                .try_get(0)?;
            if !valid {
                return Err(format!(
                    "{}.{}: .across({crossing_table}.{crossing_col}) needs FK {crossing_table}.{crossing_col} → targets.id",
                    action.action, step.step
                )
                .into());
            }
        }
        let named = [
            step.child_of,
            step.locked_parent
                .as_ref()
                .map(|(table, key, _)| (*table, *key)),
        ];
        let named = named.into_iter().flatten().map(|(t, k)| (Some(t), k));
        for (parent, key) in named.chain(step.owner.map(|key| (None, key))) {
            // A row created under a key made in the same action.
            if key == "id" && parent.is_some() {
                continue;
            }
            let table_name = match step.table.strip_prefix("read_") {
                Some(view_rel) => relation_sources
                    .iter()
                    .find_map(|(rel, base)| (*rel == view_rel).then_some(*base))
                    .unwrap_or(view_rel),
                None => step.table,
            };
            let valid:bool=tx.query_one(
                "SELECT EXISTS (
                 SELECT FROM pg_constraint fk
                 JOIN pg_attribute child ON child.attrelid=fk.conrelid AND child.attname=$2
                 JOIN pg_attribute parent ON parent.attrelid=fk.confrelid AND parent.attname='id'
                 JOIN pg_attribute src ON src.attrelid=fk.conrelid AND src.attname='target_id'
                 JOIN pg_attribute dest ON dest.attrelid=fk.confrelid AND dest.attname='target_id'
                 WHERE fk.contype='f' AND fk.convalidated AND NOT fk.condeferrable
                   AND fk.conrelid=to_regclass($1) AND ($3::text IS NULL OR fk.confrelid=to_regclass($3))
                   AND fk.conkey=ARRAY[src.attnum,child.attnum] AND fk.confkey=ARRAY[dest.attnum,parent.attnum]
                   AND child.atttypid='uuid'::regtype)",
                &[&table_name,&key,&parent]).await?.try_get(0)?;
            if !valid {
                return Err(format!(
                    "{}.{} needs scoped FK {}.{key} → {}.id",
                    action.action,
                    step.step,
                    step.table,
                    parent.unwrap_or("parent")
                )
                .into());
            }
        }
    }
    Ok(())
}

pub(super) async fn inspect(
    tx: &Db<'_>,
    actions: &[Contract],
    relation_sources: &[(&'static str, &'static str)],
) -> Result<Vec<Value>, Error> {
    let mut evidence = vec![];
    for action in actions {
        check_links(tx, action, relation_sources).await?;
        for step in action.statements.iter().filter(|s| {
            action.field.is_none()
                || matches!(s.operation, "lock" | "lock_many" | "lock_under" | "exists")
        }) {
            let prepared = tx
                .prepare(&step.sql)
                .await
                .map_err(|e| format!("{}.{}: {e:?}", action.action, step.step))?;
            match step.operation {
                "lock" | "lock_many" | "lock_under" => {
                    if prepared.columns().is_empty() {
                        return Err(format!(
                            "{}.{} expects at least one locked column",
                            action.action, step.step
                        )
                        .into());
                    }
                }
                "exists" => {
                    if !matches!(prepared.columns(), [column] if column.type_() == &Type::BOOL) {
                        return Err(format!("{}.{} expects bool", action.action, step.step).into());
                    }
                }
                _ => {
                    if !matches!(prepared.columns(), [column] if column.type_() == &Type::UUID) {
                        return Err(format!("{}.{} expects uuid", action.action, step.step).into());
                    }
                }
            }
        }
        let Some(field) = &action.field else {
            evidence.push(
                json!({"action":action.action,"inputs":action.inputs,"coverage":"scoped","conditional":action.conditional,"steps":action.statements}),
            );
            continue;
        };
        let table = action.relation;
        let label = format!("{} → {table}.{}", action.action, field.name);
        let column = tx
            .query_opt(
                "SELECT attrelid, attnum, format_type(atttypid,atttypmod),
                ARRAY(SELECT pg_get_constraintdef(oid) FROM pg_constraint
                    WHERE conrelid=attrelid AND contype='c' AND attnum=ANY(conkey) ORDER BY oid),
                (SELECT k.attnum FROM pg_attribute k WHERE k.attrelid=a.attrelid AND k.attname='id' AND NOT k.attisdropped),
                atttypid
             FROM pg_attribute a WHERE attrelid=to_regclass($1) AND attname=$2
             AND attnum>0 AND NOT attisdropped",
                &[&table, &field.name],
            )
            .await?
            .ok_or_else(|| format!("Missing property {label}"))?;
        let oid = column.try_get::<_, u32>(0)?;
        let att = column.try_get::<_, i16>(1)?;
        let id = column.try_get::<_, i16>(4)?;
        {
            let view = format!("read_{}", action.relation);
            let projected:Option<u32>=tx.query_opt(
                "SELECT atttypid FROM pg_attribute WHERE attrelid=to_regclass($1) AND attname=$2 AND NOT attisdropped",
                &[&view,&field.name]).await?.map(|r|r.try_get(0)).transpose()?;
            if projected != Some(column.try_get(5)?) {
                return Err(format!("{label} missing or incompatible in {view}").into());
            }
        }
        let mut operations = vec![];
        for step in action
            .statements
            .iter()
            .filter(|s| matches!(s.operation, "insert" | "update"))
        {
            let operation = step.operation;
            let sql = &step.sql;
            let statement = tx
                .prepare(sql)
                .await
                .map_err(|e| format!("{label} {operation}: {e:?}"))?;
            let [key, property, _] = statement.columns() else {
                return Err(
                    format!("{label} {operation} needs RETURNING id, {}", field.name).into(),
                );
            };
            if step.returning != Some(field.name)
                || key.name() != "id"
                || key.type_() != &Type::UUID
                || key.table_oid() != Some(oid)
                || key.column_id() != Some(id)
                || property.table_oid() != Some(oid)
                || property.column_id() != Some(att)
                || !(field.accepts)(property.type_())
            {
                return Err(format!(
                    "Incompatible RETURNING for {label} {operation} ({})",
                    field.codec
                )
                .into());
            }
            operations.push(operation);
        }
        if operations.is_empty() {
            return Err(format!("No write statement for {label}").into());
        }
        evidence.push(
            json!({"action":action.action,"inputs":action.inputs,"coverage":"returning","table":table,"column":field.name,
            "type":column.try_get::<_,String>(2)?,"constraints":column.try_get::<_,Vec<String>>(3)?,
            "statements":operations,"conditional":action.conditional,"steps":action.statements}),
        );
    }
    Ok(evidence)
}
