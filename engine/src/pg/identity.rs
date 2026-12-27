//! Compile once, before any transaction. Rust owns nominal identity, Postgres
//! owns key relationships. A matching UUID type alone proves neither.
use super::*;
use std::any::{TypeId, type_name};
use std::collections::{BTreeMap, BTreeSet};

type Name = &'static str;
type Slot = (Name, Name);

#[derive(Clone, Copy, Debug)]
pub struct Brand {
    pub rust: Name,
    pub(super) id: TypeId,
    optional: TypeId,
    many: TypeId,
}
impl Brand {
    pub fn of<T: 'static>() -> Self {
        Self {
            rust: type_name::<T>(),
            id: TypeId::of::<T>(),
            optional: TypeId::of::<Option<T>>(),
            many: TypeId::of::<Vec<T>>(),
        }
    }
    pub(super) fn accepts(self, ty: TypeId) -> bool {
        self.id == ty || self.optional == ty || self.many == ty
    }
}
impl Serialize for Brand {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.rust)
    }
}

pub struct Key {
    slot: Slot,
    brand: Brand,
}
impl Key {
    /// Explicit root for a server-only table without a resident Rows<T>.
    pub fn of<T: From<Uuid> + 'static>(column: impl Column) -> Self {
        fn slot<C: Column>(c: C) -> Slot {
            (C::BINDING.name, c.name())
        }
        Self {
            slot: slot(column),
            brand: Brand::of::<T>(),
        }
    }
}

/// A field's name and type, and whether a column's kind of value is one it can never read.
#[doc(hidden)]
pub type RowField = (Name, Brand, fn(serde_json::Value) -> bool);
#[doc(hidden)]
pub fn cannot_read<T: serde::de::DeserializeOwned>(sample: serde_json::Value) -> bool {
    // "invalid value" is a rule of the domain. "invalid type" is the wrong column.
    serde_json::from_value::<T>(sample).is_err_and(|e| e.to_string().starts_with("invalid type"))
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StepGraph {
    pub steps: Vec<String>,
    pub standings: Vec<String>,
    pub edges: BTreeMap<String, Vec<(Option<String>, String)>>,
}
impl StepGraph {
    pub fn of<T>() -> Self
    where
        T: crate::Transitions,
        T::Step: Copy + PartialEq + crate::fsm::Finite + serde::Serialize,
    {
        let label = |v: serde_json::Value| v.as_str().unwrap_or_default().to_owned();
        let standings = <T::Standing as crate::fsm::Finite>::ALL
            .iter()
            .map(|s| label(serde_json::to_value(s).unwrap()))
            .collect();
        let mut steps = vec![];
        let mut edges = BTreeMap::new();
        for &step in <T::Step as crate::fsm::Finite>::ALL {
            let name = label(serde_json::to_value(step).unwrap());
            let list = T::transitions(step)
                .iter()
                .map(|(from, to)| {
                    (
                        from.map(|s| label(serde_json::to_value(s).unwrap())),
                        label(serde_json::to_value(to).unwrap()),
                    )
                })
                .collect();
            steps.push(name.clone());
            edges.insert(name, list);
        }
        Self {
            steps,
            standings,
            edges,
        }
    }
    /// Every declared step must allow at least one transition and be wired to
    /// at least one command. Every stepped command must name at least one step.
    pub fn verify(&self, relation: &str, commands: &[(&str, &[String])]) -> Result<(), Error> {
        let mut wired = BTreeSet::new();
        for (action, steps) in commands {
            if steps.is_empty() {
                return Err(format!(
                    "{action} targets stepped relation `{relation}` without declaring Operation::STEPS"
                )
                .into());
            }
            for step in *steps {
                if !self.edges.contains_key(step) {
                    return Err(
                        format!("{action} names unknown step `{step}` on `{relation}`").into(),
                    );
                }
                wired.insert(step.as_str());
            }
        }
        for step in &self.steps {
            let list = self.edges.get(step).map(Vec::as_slice).unwrap_or(&[]);
            if list.is_empty() {
                return Err(format!(
                    "{relation}: step `{step}` has no transitions (no standing allows it and it leads to no standing)"
                )
                .into());
            }
            if !wired.contains(step.as_str()) {
                return Err(format!(
                    "{relation}: step `{step}` is not declared by any command's Operation::STEPS"
                )
                .into());
            }
        }
        Ok(())
    }
}

#[doc(hidden)]
pub struct RowTypes {
    relation: Name,
    key: Brand,
    fields: Vec<RowField>,
    may_be_absent: &'static [Name],
    steps: Option<StepGraph>,
}
impl RowTypes {
    pub fn of<T: Keyed<Key: 'static>>(relation: Name) -> Self {
        Self {
            relation,
            key: Brand::of::<T::Key>(),
            fields: T::fields(),
            may_be_absent: T::may_be_absent(),
            steps: T::step_graph(),
        }
    }
    pub(super) fn step_graph(&self) -> Option<&StepGraph> {
        self.steps.as_ref()
    }
    pub(super) fn has(&self, field: Name) -> bool {
        self.fields.iter().any(|(name, ..)| *name == field)
    }
    pub(super) fn relation(&self) -> Name {
        self.relation
    }
    /// Exactly the row's own columns, from its view, as native typed SQL columns.
    pub(super) fn columns(&self, schema: &[Binding], also: &[Name]) -> String {
        let view = format!("read_{}", self.relation);
        let view = schema.iter().find(|t| t.name == view);
        let sent = |name: &&Name| {
            **name != "mine"
                && (also.contains(name)
                    || view.is_none_or(|v| v.fields.iter().any(|f| f.name == **name)))
        };
        let cols: Vec<_> = self
            .fields
            .iter()
            .map(|(name, ..)| name)
            .filter(sent)
            .map(|name| format!("r.{name}"))
            .collect();
        cols.join(",")
    }
    /// A row column its view does not return reads as empty without an error,
    /// when the column may be empty. The page then shows a fact as absent.
    pub(super) fn covered(&self, schema: &[Binding], also: &[Name]) -> Result<(), Error> {
        let view = format!("read_{}", self.relation);
        let Some(view) = schema.iter().find(|t| t.name == view) else {
            return Ok(());
        };
        for (name, brand, cannot_read) in &self.fields {
            let Some(column) = view.fields.iter().find(|f| f.name == *name) else {
                if also.contains(name) || self.may_be_absent.contains(name) {
                    continue;
                }
                let view = view.name;
                return Err(
                    format!("{view} does not return {name}, which its Rust row reads").into(),
                );
            };
            match column.sql {
                "date" => {
                    if !Brand::of::<crate::CivilDay>().accepts(brand.id) {
                        let (view, sql, rust) = (view.name, column.sql, brand.rust);
                        return Err(format!(
                            "{view}.{name} is {sql}, which requires c1::CivilDay, got {rust}"
                        )
                        .into());
                    }
                    continue;
                }
                "timestamp with time zone" => {
                    if !Brand::of::<crate::Instant>().accepts(brand.id) {
                        let (view, sql, rust) = (view.name, column.sql, brand.rust);
                        return Err(format!(
                            "{view}.{name} is {sql}, which requires c1::Instant, got {rust}"
                        )
                        .into());
                    }
                    continue;
                }
                "timestamp without time zone" => {
                    let (view, sql, rust) = (view.name, column.sql, brand.rust);
                    return Err(format!(
                        "{view}.{name} is {sql} (unsupported; use date or timestamptz), got {rust}"
                    )
                    .into());
                }
                _ => {}
            }
            let sample = match column.sql {
                "boolean" => true.into(),
                "integer" | "bigint" => 1.into(),
                "text" => "".into(),
                "uuid" => Uuid::nil().to_string().into(),
                _ => continue,
            };
            if cannot_read(sample) {
                let (view, sql, rust) = (view.name, column.sql, brand.rust);
                return Err(format!("{view}.{name} is {sql}, which {rust} cannot read").into());
            }
        }
        Ok(())
    }
}

/// Equality comparisons generated by the effect derive. The key comes from
/// the receipt. A versioned edit compares values only at the next revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "fields", rename_all = "snake_case")]
pub enum ReceiptCheck {
    Inserted(&'static [Name]),
    Versioned(&'static [Name]),
    /// One of these columns, each written alone.
    Column(&'static [Name]),
}

#[derive(Default)]
pub(super) struct Identities {
    slots: BTreeMap<Name, BTreeMap<Name, Brand>>,
    singletons: BTreeSet<Name>,
}
impl Serialize for Identities {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.slots.serialize(serializer)
    }
}
// A generated insert compares every checked field. Values supplied by SQL
// (for example, the signed-in author) are columns but not change inputs.
fn inserted_receipt(relation: Name, pk: Name, fields: &[Name], steps: &[Compiled]) -> bool {
    matches!(steps, [guards @ .., s]
        if guards.iter().all(|g| g.scope == "guard" && g.operation == "lock")
        && s.operation == "insert" && s.table == relation && s.key == pk
        && s.input.len() == fields.len() && fields.iter().all(|f| s.input.contains(f)))
}

// Compares the old version and must write exactly the observed edits.
fn versioned_receipt(relation: Name, pk: Name, fields: &[Name], steps: &[Compiled]) -> bool {
    matches!(steps, [g, s] if guarded(relation, g, s) && advances(s, pk, fields))
}
fn guarded(relation: Name, g: &Compiled, s: &Compiled) -> bool {
    g.operation == "lock"
        && g.scope == "guard"
        && g.table.strip_prefix("read_") == Some(relation)
        && s.table == relation
        && s.scope == "target"
        && s.owner.is_none()
}
// Another column cannot ride along with an edit of this one.
fn column_receipt(relation: Name, pk: Name, fields: &[Name], steps: &[Compiled]) -> bool {
    matches!(steps, [g, writes @ ..] if writes.len() == fields.len()
        && fields.iter().zip(writes).all(|(f, s)| guarded(relation, g, s) && advances(s, pk, &[f])))
}
fn advances(write: &Compiled, pk: Name, fields: &[Name]) -> bool {
    write.operation == "update"
        && write.key == pk
        && write.matches == [pk, "version"]
        && write.advances_version
        && write.columns.len() == fields.len() + 1
        && write.input.len() == fields.len() + 2
        && fields
            .iter()
            .all(|f| write.input.contains(f) && write.columns.contains(f))
}

impl Identities {
    pub(super) fn get(&self, (t, c): Slot) -> Option<Brand> {
        self.slots.get(t)?.get(c).copied()
    }
    fn add(&mut self, (t, c): Slot, key: Brand) -> Result<bool, Error> {
        if key.id == TypeId::of::<Uuid>() {
            return Err(format!("{t}.{c} needs a domain key type, found bare Uuid").into());
        }
        if let Some(old) = self.get((t, c)) {
            if old.id != key.id {
                return Err(format!(
                    "Conflicting identity at {t}.{c}: {} vs {}",
                    old.rust, key.rust
                )
                .into());
            }
            return Ok(false);
        }
        self.slots.entry(t).or_default().insert(c, key);
        Ok(true)
    }
    pub fn tables(&self) -> impl Iterator<Item = Name> + '_ {
        self.slots.keys().copied()
    }
    fn pk_col(&self, relation: Name) -> Name {
        if self.singletons.contains(relation) {
            "target_id"
        } else {
            "id"
        }
    }
    pub fn compile<M: Store + Screen>() -> Result<Self, Error> {
        let mut rows = M::row_types();
        let mut scoped_cols = Vec::new();
        for sp in M::SCOPED {
            rows.push((sp.row_types)());
            scoped_cols.push((sp.relation, sp.column));
        }
        Self::build_with(M::SCHEMA, rows, M::keys(), &scoped_cols)
    }
    #[cfg(test)]
    fn build(schema: &[Binding], rows: Vec<RowTypes>, extra: Vec<Key>) -> Result<Self, Error> {
        Self::build_with(schema, rows, extra, &[])
    }
    fn build_with(
        schema: &[Binding],
        rows: Vec<RowTypes>,
        extra: Vec<Key>,
        scoped_cols: &[(Name, Name)],
    ) -> Result<Self, Error> {
        let mut out = Self::default();
        if schema.is_empty() {
            return Ok(out);
        }
        let mut links = Vec::new();
        let mut columns = BTreeSet::new();
        for t in schema {
            if t.singleton {
                if t.view {
                    return Err(format!("View {} cannot be declared `singleton`", t.name).into());
                }
                out.singletons.insert(t.name);
            }
            for c in t.fields.iter().filter(|c| c.sql == "uuid") {
                let here = (t.name, c.name);
                columns.insert(here);
                // Only declared target-singletons hold a resident row key on `target_id`
                // and must not propagate that brand back into `targets.id`.
                // Ordinary tables preserve full FK / via link propagation.
                if !(t.singleton && c.name == "target_id")
                    && let Some(other) = c.parent.map(|p| (p, "id")).or(c.via)
                {
                    links.push((here, other));
                }
            }
        }
        for &(relation, col) in scoped_cols {
            let view = format!("read_{relation}");
            if let Some(v) = schema.iter().find(|t| t.view && t.name == view)
                && columns.contains(&(v.name, col))
                && columns.contains(&(relation, col))
            {
                links.push(((v.name, col), (relation, col)));
            }
        }
        let roots: Vec<_> = rows
            .iter()
            .map(|r| r.key)
            .chain(extra.iter().map(|r| r.brand))
            .collect();
        for Key {
            slot: (t, c),
            brand,
        } in extra
        {
            if !columns.contains(&(t, c)) {
                return Err(format!("Missing UUID column {t}.{c}").into());
            }
            out.add((t, c), brand)?;
        }
        let mut consumers = vec![];
        for row in &rows {
            let view = format!("read_{}", row.relation);
            for t in schema
                .iter()
                .filter(|t| t.name == row.relation || t.name == view)
            {
                if !t.view && t.singleton {
                    if !columns.contains(&(t.name, "target_id")) {
                        return Err(format!(
                            "Singleton table {} requires uuid column target_id",
                            t.name
                        )
                        .into());
                    }
                    out.add((t.name, "target_id"), row.key)?;
                } else if columns.contains(&(t.name, "id")) {
                    out.add((t.name, "id"), row.key)?;
                }
                for &(name, field, _) in &row.fields {
                    let slot = (t.name, name);
                    if !columns.contains(&slot) {
                        continue;
                    }
                    // Include non-FK fields when they consume a known key (e.g. a join).
                    if let Some(root) = roots.iter().find(|r| r.accepts(field.id)) {
                        out.add(slot, *root)?;
                    }
                    consumers.push((slot, field));
                    if t.view && columns.contains(&(row.relation, name)) {
                        links.push((slot, (row.relation, name)));
                    }
                }
            }
        }
        // Shared IDs can point away from the resident row. Resolve in both
        // directions and stop once no new column acquired a type.
        loop {
            let mut changed = false;
            for &(a, b) in &links {
                if let Some(key) = out.get(a).or_else(|| out.get(b)) {
                    changed |= out.add(a, key)?;
                    changed |= out.add(b, key)?;
                }
            }
            if !changed {
                break;
            }
        }
        for ((t, c), field) in consumers {
            out.check(t, c, field.id, field.rust)?;
        }
        Ok(out)
    }
    pub fn check_receipt(&self, action: &Contract, steps: &[Compiled]) -> Result<(), Error> {
        let pk = self.pk_col(action.relation);
        let is_singleton = self.singletons.contains(action.relation);
        if let Some(ReceiptCheck::Inserted(fields)) = action.receipt_check
            && !inserted_receipt(action.relation, pk, fields, steps)
        {
            return Err(format!(
                "{}: Inserted requires one insert returning {}.{pk} with inputs {:?}",
                action.action, action.relation, fields
            )
            .into());
        }
        if let Some(ReceiptCheck::Versioned(fields)) = action.receipt_check
            && !versioned_receipt(action.relation, pk, fields, steps)
        {
            return Err(format!(
                "{}: Versioned requires one guarded update of {} by {pk} and version, advancing version and writing {:?}",
                action.action, action.relation, fields
            ).into());
        }
        if let Some(ReceiptCheck::Column(fields)) = action.receipt_check
            && !column_receipt(action.relation, pk, fields, steps)
        {
            return Err(format!(
                "{}: Edits requires one guarded update of {} per column, by {pk} and version, writing only it: {:?}",
                action.action, action.relation, fields
            )
            .into());
        }
        if let Some(key) = self.get((action.relation, pk))
            && !steps
                .iter()
                .filter(|s| matches!(s.operation, "insert" | "update"))
                .filter(|s| !is_singleton || (s.table == action.relation && s.key == pk))
                .filter_map(|s| s.output)
                .any(|k| k.id == key.id)
        {
            return Err(format!(
                "{}: no statement returns the receipt {}",
                action.action, key.rust
            )
            .into());
        }
        Ok(())
    }
    fn check(&self, t: Name, c: Name, id: TypeId, rust: Name) -> Result<(), Error> {
        if let Some(key) = self.get((t, c))
            && !key.accepts(id)
        {
            return Err(format!("{t}.{c} expects {}, got {rust}", key.rust).into());
        }
        Ok(())
    }
    pub fn bind(&self, s: &mut Compiled) -> Result<(), Error> {
        for p in &s.parameters {
            let column = if s.operation == "lock_many" && p.name == "ids" {
                s.key_col
            } else if s.across.is_some() && p.name == "across_target" {
                "target_id"
            } else {
                p.name
            };
            self.check(s.table, column, p.type_id, p.rust)?;
        }
        if matches!(
            s.operation,
            "lock" | "lock_many" | "lock_under" | "insert" | "update" | "delete" | "delete_under"
        ) {
            s.output = Some(self.get((s.table, s.key)).ok_or_else(|| {
                format!(
                    "No identity for {}.{}: declare the row key in Store::keys",
                    s.table, s.key
                )
            })?);
        }
        Ok(())
    }
}
impl Compiled {
    pub(super) fn check_output<K: 'static>(&self) -> Result<(), Error> {
        if let Some(key) = self.output
            && key.id != TypeId::of::<K>()
        {
            return Err(format!(
                "{} returns {}.{} as {}, requested {}",
                self.step,
                self.table,
                self.key,
                key.rust,
                type_name::<K>()
            )
            .into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pg::{Column, Parameter, Writable};
    #[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize)]
    struct OrderId;
    #[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize)]
    struct InvoiceId;
    crate::storage! { Uuid => [OrderId,InvoiceId] }
    #[derive(crate::Keyed)]
    struct Order {
        id: OrderId,
    }
    #[derive(crate::Keyed, serde::Serialize)]
    struct Invoice {
        id: InvoiceId,
        order_id: Option<OrderId>,
    }
    crate::pg_table!(table orders {
        id: ("uuid",true,Some("shared_orders")),
    });
    crate::pg_table!(table shared_orders {
        id: ("uuid",true,None),
    });
    crate::pg_table!(table invoices {
        id: ("uuid",true,None),
        order_id: ("uuid",false,Some("orders")),
    });
    crate::pg_table!(table lines {
        invoice_id: ("uuid",true,None,("invoices","id")),
        order_id: ("uuid",true,None,("invoices","order_id")),
    });
    const SCHEMA: &[Binding] = &[
        lines::BINDING,
        shared_orders::BINDING,
        orders::BINDING,
        invoices::BINDING,
    ];
    fn graph() -> Identities {
        Identities::build(
            SCHEMA,
            vec![
                RowTypes::of::<Order>("orders"),
                RowTypes::of::<Invoice>("invoices"),
            ],
            vec![],
        )
        .unwrap()
    }
    #[test]
    fn a_field_must_be_able_to_read_its_column() {
        /// Refuses most text. That is a rule of the domain, not a wrong column.
        #[derive(serde::Deserialize)]
        #[serde(try_from = "String")]
        struct Crop;
        impl TryFrom<String> for Crop {
            type Error = &'static str;
            fn try_from(_: String) -> Result<Self, &'static str> {
                Err("unknown crop")
            }
        }
        assert!(cannot_read::<bool>(1.into()));
        assert!(cannot_read::<Option<i32>>("".into()));
        assert!(cannot_read::<Crop>(true.into()));
        assert!(!cannot_read::<Crop>("".into()));
        assert!(!cannot_read::<Option<bool>>(true.into()));
    }
    #[test]
    fn keys_follow_shared_and_composite_links_without_granting_parent_locks() {
        let ids = graph();
        for slot in [
            ("shared_orders", "id"),
            ("invoices", "order_id"),
            ("lines", "order_id"),
        ] {
            assert_eq!(ids.get(slot).unwrap().id, TypeId::of::<OrderId>());
        }
        assert_eq!(
            ids.get(("lines", "invoice_id")).unwrap().id,
            TypeId::of::<InvoiceId>()
        );
        assert_eq!(lines::BINDING.fields[0].parent, None);
        let wrong = Key {
            slot: ("orders", "id"),
            brand: Brand::of::<InvoiceId>(),
        };
        assert!(
            Identities::build(SCHEMA, vec![RowTypes::of::<Order>("orders")], vec![wrong]).is_err()
        );
    }
    #[test]
    fn locks_and_writes_check_the_returned_key() {
        let ids = graph();
        let lock: Statement = orders::lock(&[orders::id]).into();
        let mut s = lock.compile(&["id"], None, None).unwrap();
        s.parameters = vec![Parameter::of::<OrderId>("id")];
        ids.bind(&mut s).unwrap();
        s.check_output::<OrderId>().unwrap();
        assert!(s.check_output::<InvoiceId>().is_err());
        let many: Statement = orders::lock_many(&[orders::id]).into();
        let mut s = many.compile(&["ids"], None, None).unwrap();
        s.parameters = vec![Parameter::of::<Vec<InvoiceId>>("ids")];
        assert!(ids.bind(&mut s).is_err());
        s.parameters = vec![Parameter::of::<Vec<OrderId>>("ids")];
        ids.bind(&mut s).unwrap();
        s.check_output::<OrderId>().unwrap();
        let under: Statement = invoices::lock_under(invoices::order_id, &[invoices::id]).into();
        let mut s = under.compile(&["order_id"], None, None).unwrap();
        s.parameters = vec![Parameter::of::<InvoiceId>("order_id")];
        assert!(ids.bind(&mut s).is_err());
        s.parameters = vec![Parameter::of::<OrderId>("order_id")];
        ids.bind(&mut s).unwrap();
        s.check_output::<InvoiceId>().unwrap();
        let mut raw = RowTypes::of::<Order>("orders");
        raw.key = Brand::of::<Uuid>();
        let error = Identities::build(SCHEMA, vec![raw], vec![]).err().unwrap();
        assert!(error.to_string().contains("bare Uuid"));
    }
    #[test]
    fn inserted_receipt_requires_the_same_write_and_inputs() {
        let compile = |s: Statement, fields: &[Name]| s.compile(fields, None, None).unwrap();
        let inserts = [compile(
            Statement::insert("invoices").set("author_id", ValueOf::Actor),
            &["order_id", "amount"],
        )];
        let fields = &["amount", "order_id"];
        assert!(inserted_receipt("invoices", "id", fields, &inserts));
        assert!(!inserted_receipt("orders", "id", fields, &inserts));
        assert!(!inserted_receipt("invoices", "id", &["amount"], &inserts));
        assert!(!inserted_receipt(
            "invoices",
            "id",
            &["amount", "author_id"],
            &inserts
        ));
        let [insert] = inserts;
        let lock = compile(Statement::lock("orders", ["id"]), &["id"]);
        let mut steps = vec![lock, insert];
        assert!(!inserted_receipt("invoices", "id", fields, &steps));
        steps[0].scope = "guard";
        assert!(inserted_receipt("invoices", "id", fields, &steps));
        steps.push(compile(Statement::insert("invoices"), fields));
        assert!(!inserted_receipt("invoices", "id", fields, &steps));
        let updates = [compile(Statement::update("invoices"), &["id", "amount"])];
        assert!(!inserted_receipt(
            "invoices",
            "id",
            &["id", "amount"],
            &updates
        ));
    }

    #[test]
    fn versioned_receipt_requires_the_scoped_row_edits_and_increment() {
        let compile = |s: Statement, fields: &[Name]| s.compile(fields, None, None).unwrap();
        let columns = &["id", "version", "amount"];
        let fields = &["amount"];
        let guard = compile(Statement::lock("read_invoices", ["id"]), &["id"]);
        let mut steps = [
            guard,
            compile(Statement::update("invoices").versioned(), columns),
        ];
        let valid = |steps: &[Compiled]| versioned_receipt("invoices", "id", fields, steps);
        assert!(!valid(&steps));
        steps[0].scope = "guard";
        assert!(valid(&steps));
        assert!(!valid(&steps[1..]));
        assert!(!versioned_receipt(
            "invoices",
            "id",
            &["amount", "due"],
            &steps
        ));
        assert!(!versioned_receipt("invoices", "id", &["due"], &steps));
        steps[1] = compile(Statement::update("orders").versioned(), columns);
        assert!(!valid(&steps));
        steps[1] = compile(
            Statement::update("invoices")
                .matching(&["version"])
                .set("version", ValueOf::Clear),
            columns,
        );
        assert!(!valid(&steps));
    }
    #[test]
    fn a_view_returns_every_column_its_row_reads() {
        #[derive(crate::Keyed, serde::Serialize, serde::Deserialize)]
        #[allow(dead_code)]
        struct Held {
            id: BillId,
            held: Option<String>,
            #[serde(default)]
            #[may_be_absent]
            review: Option<String>,
        }
        #[derive(
            Copy, Clone, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize,
        )]
        struct BillId(Uuid);
        let row = RowTypes::of::<Held>("bills");
        mod short {
            crate::pg_table!(view read_bills { id: ("uuid",false,None), });
        }
        mod whole {
            crate::pg_table!(view read_bills { id: ("uuid",false,None), held: ("text",false,None), });
        }
        let (short, whole) = (short::read_bills::BINDING, whole::read_bills::BINDING);
        let error = row.covered(&[short], &[]).unwrap_err().to_string();
        assert_eq!(
            error,
            "read_bills does not return held, which its Rust row reads"
        );
        assert!(row.covered(&[whole], &[]).is_ok());
        assert!(
            row.covered(&[short::read_bills::BINDING], &["held"])
                .is_ok()
        );
    }

    #[test]
    fn covered_checks_temporal_column_brands_explicitly() {
        #[derive(
            Copy, Clone, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize,
        )]
        struct LogId(Uuid);
        #[derive(crate::Keyed, serde::Serialize, serde::Deserialize)]
        #[allow(dead_code)]
        struct TypedLog {
            id: LogId,
            day: crate::CivilDay,
            recorded_at: Option<crate::Instant>,
        }
        #[derive(crate::Keyed, serde::Serialize, serde::Deserialize)]
        #[allow(dead_code)]
        struct StringLog {
            id: LogId,
            day: String,
            recorded_at: Option<String>,
        }
        mod good_view {
            crate::pg_table!(view read_logs {
                id: ("uuid", false, None),
                day: ("date", false, None),
                recorded_at: ("timestamp with time zone", false, None),
            });
        }
        mod naive_ts_view {
            crate::pg_table!(view read_logs {
                id: ("uuid", false, None),
                day: ("date", false, None),
                recorded_at: ("timestamp without time zone", false, None),
            });
        }
        RowTypes::of::<TypedLog>("logs")
            .covered(&[good_view::read_logs::BINDING], &[])
            .unwrap();
        let err = RowTypes::of::<StringLog>("logs")
            .covered(&[good_view::read_logs::BINDING], &[])
            .unwrap_err()
            .to_string();
        assert!(err.contains("requires c1::CivilDay"), "{err}");
        let err2 = RowTypes::of::<TypedLog>("logs")
            .covered(&[naive_ts_view::read_logs::BINDING], &[])
            .unwrap_err()
            .to_string();
        assert!(err2.contains("timestamp without time zone"), "{err2}");
    }
    #[test]
    fn a_column_edit_writes_nothing_else() {
        let compile = |s: Statement, fields: &[Name]| s.compile(fields, None, None).unwrap();
        let mut guard = compile(Statement::lock("read_invoices", ["id"]), &["id"]);
        guard.scope = "guard";
        let update = |fields: &[Name]| compile(Statement::update("invoices").versioned(), fields);
        let steps = [
            guard,
            update(&["id", "version", "amount"]),
            update(&["id", "version", "due"]),
        ];
        let valid =
            |fields: &[Name], steps: &[Compiled]| column_receipt("invoices", "id", fields, steps);
        assert!(valid(&["amount", "due"], &steps));
        assert!(!valid(&["due", "amount"], &steps));
        assert!(!valid(&["amount"], &steps));
        assert!(!column_receipt("orders", "id", &["amount", "due"], &steps));
        let [guard, _, due] = steps;
        let steps = [guard, update(&["id", "version", "amount", "due"]), due];
        assert!(!valid(&["amount", "due"], &steps));
    }
    #[test]
    fn swapped_and_erased_keys_fail_before_sql() {
        let ids = graph();
        let spec: Statement = invoices::update().into();
        let mut s = spec.compile(&["id", "order_id"], None, None).unwrap();
        s.parameters = vec![
            Parameter::of::<InvoiceId>("id"),
            Parameter::of::<Option<OrderId>>("order_id"),
        ];
        ids.bind(&mut s).unwrap();
        s.check_output::<InvoiceId>().unwrap();
        assert!(s.check_output::<OrderId>().is_err());
        assert!(s.check_output::<Uuid>().is_err());
        for wrong in [
            Parameter::of::<InvoiceId>("order_id"),
            Parameter::of::<Uuid>("order_id"),
            Parameter::of::<Option<InvoiceId>>("order_id"),
        ] {
            s.parameters[1] = wrong;
            let error = ids.bind(&mut s).unwrap_err().to_string();
            assert!(
                error.contains("invoices.order_id") && error.contains("OrderId"),
                "{error}"
            );
        }
    }
    #[test]
    fn foreign_key_rejects_an_erased_read_even_when_optional() {
        let mut row = RowTypes::of::<Invoice>("invoices");
        row.fields[1].1 = Brand::of::<Option<Uuid>>();
        let error = Identities::build(SCHEMA, vec![RowTypes::of::<Order>("orders"), row], vec![])
            .err()
            .unwrap();
        assert!(error.to_string().contains("invoices.order_id"));
    }
    #[test]
    fn step_graph_rejects_empty_transitions_unwired_steps_and_empty_commands() {
        let mut edges = BTreeMap::new();
        edges.insert(
            "open".into(),
            vec![
                (None, "draft".into()),
                (Some("draft".into()), "open".into()),
            ],
        );
        edges.insert("cancel".into(), vec![]);
        let graph = StepGraph {
            steps: vec!["open".into(), "cancel".into()],
            standings: vec!["draft".into(), "open".into(), "cancelled".into()],
            edges,
        };
        let open = vec!["open".into()];
        let cancel = vec!["cancel".into()];
        let empty: Vec<String> = vec![];
        // Empty transitions rejected even if wired to a command.
        assert!(
            graph
                .verify("deals", &[("Open", &open), ("Cancel", &cancel)])
                .unwrap_err()
                .to_string()
                .contains("no transitions")
        );
        // With transitions added, an unwired step is still rejected.
        let mut wired = graph.clone();
        wired.edges.insert(
            "cancel".into(),
            vec![(Some("open".into()), "cancelled".into())],
        );
        assert!(
            wired
                .verify("deals", &[("Open", &open)])
                .unwrap_err()
                .to_string()
                .contains("not declared by any command")
        );
        // A stepped command without Operation::STEPS is rejected.
        assert!(
            wired
                .verify("deals", &[("Open", &open), ("Cancel", &empty)])
                .unwrap_err()
                .to_string()
                .contains("Operation::STEPS")
        );
        // Complete graph passes.
        wired
            .verify("deals", &[("Open", &open), ("Cancel", &cancel)])
            .unwrap();
    }

    #[test]
    fn target_singleton_table_carries_row_key_and_composite_key_tables_never_misbrand_target_id() {
        #[derive(
            Copy, Clone, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize,
        )]
        struct SettingsId(Uuid);
        #[derive(
            Copy, Clone, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize,
        )]
        struct UserId(Uuid);
        #[derive(
            Copy, Clone, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize,
        )]
        struct AccountId(Uuid);
        #[derive(
            Copy, Clone, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize,
        )]
        struct ApplicationId(Uuid);
        #[derive(
            Copy, Clone, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize,
        )]
        struct WalletId(Uuid);
        #[derive(crate::Keyed)]
        #[allow(dead_code)]
        struct SettingsRow {
            id: SettingsId,
            version: i32,
        }
        #[derive(crate::Keyed)]
        #[allow(dead_code)]
        struct RepRow {
            id: UserId,
            rep_id: UserId,
        }
        #[derive(crate::Keyed)]
        #[allow(dead_code)]
        struct OrgRow {
            id: AccountId,
            account_id: AccountId,
        }
        #[derive(crate::Keyed)]
        #[allow(dead_code)]
        struct UnderwritingRow {
            id: ApplicationId,
            application_id: ApplicationId,
        }
        #[derive(crate::Keyed)]
        #[allow(dead_code)]
        struct WalletYieldRow {
            id: WalletId,
            wallet_id: WalletId,
        }
        crate::pg_table!(table targets {
            id: ("uuid", true, None),
        });
        crate::pg_table!(singleton dealer_settings {
            target_id: ("uuid", true, Some("targets")),
            version: ("integer", true, None),
        });
        crate::pg_table!(view read_dealer_settings {
            target_id: ("uuid", false, None),
            id: ("uuid", false, None),
            version: ("integer", false, None),
        });
        // Four composite-key tables (no `id` column, non-singleton) that MUST NOT brand `target_id`.
        crate::pg_table!(table reps {
            target_id: ("uuid", true, Some("targets")),
            rep_id: ("uuid", true, None),
        });
        crate::pg_table!(view read_reps {
            target_id: ("uuid", false, None),
            id: ("uuid", false, None),
            rep_id: ("uuid", false, None),
        });
        crate::pg_table!(table organizations {
            target_id: ("uuid", true, Some("targets")),
            account_id: ("uuid", true, None),
        });
        crate::pg_table!(view read_organizations {
            target_id: ("uuid", false, None),
            id: ("uuid", false, None),
            account_id: ("uuid", false, None),
        });
        crate::pg_table!(table underwriting {
            target_id: ("uuid", true, Some("targets")),
            application_id: ("uuid", true, None),
        });
        crate::pg_table!(view read_underwriting {
            target_id: ("uuid", false, None),
            id: ("uuid", false, None),
            application_id: ("uuid", false, None),
        });
        crate::pg_table!(table wallet_yield {
            target_id: ("uuid", true, Some("targets")),
            wallet_id: ("uuid", true, None),
        });
        crate::pg_table!(view read_wallet_yield {
            target_id: ("uuid", false, None),
            id: ("uuid", false, None),
            wallet_id: ("uuid", false, None),
        });
        crate::pg_table!(table other_rows {
            target_id: ("uuid", true, Some("targets")),
            id: ("uuid", true, None),
        });
        const SCHEMA: &[Binding] = &[
            targets::BINDING,
            dealer_settings::BINDING,
            read_dealer_settings::BINDING,
            reps::BINDING,
            read_reps::BINDING,
            organizations::BINDING,
            read_organizations::BINDING,
            underwriting::BINDING,
            read_underwriting::BINDING,
            wallet_yield::BINDING,
            read_wallet_yield::BINDING,
            other_rows::BINDING,
        ];
        let ids = Identities::build(
            SCHEMA,
            vec![
                RowTypes::of::<SettingsRow>("dealer_settings"),
                RowTypes::of::<RepRow>("reps"),
                RowTypes::of::<OrgRow>("organizations"),
                RowTypes::of::<UnderwritingRow>("underwriting"),
                RowTypes::of::<WalletYieldRow>("wallet_yield"),
            ],
            vec![],
        )
        .expect("explicit singleton and composite-key tables bind cleanly");
        assert_eq!(
            ids.get(("dealer_settings", "target_id")).map(|b| b.id),
            Some(TypeId::of::<SettingsId>())
        );
        assert_eq!(
            ids.get(("read_dealer_settings", "id")).map(|b| b.id),
            Some(TypeId::of::<SettingsId>())
        );
        // None of the four composite-key tables may brand `target_id`!
        for tbl in [
            "reps",
            "organizations",
            "underwriting",
            "wallet_yield",
            "other_rows",
        ] {
            assert!(
                ids.get((tbl, "target_id")).is_none(),
                "{tbl}.target_id must NOT be branded"
            );
        }
        assert!(ids.get(("targets", "id")).is_none());
        // Composite-key real key columns stay cleanly branded.
        assert_eq!(
            ids.get(("reps", "rep_id")).map(|b| b.id),
            Some(TypeId::of::<UserId>())
        );
        assert_eq!(
            ids.get(("organizations", "account_id")).map(|b| b.id),
            Some(TypeId::of::<AccountId>())
        );
        assert_eq!(
            ids.get(("underwriting", "application_id")).map(|b| b.id),
            Some(TypeId::of::<ApplicationId>())
        );
        assert_eq!(
            ids.get(("wallet_yield", "wallet_id")).map(|b| b.id),
            Some(TypeId::of::<WalletId>())
        );

        // Singleton receipt check accepts insert returning dealer_settings.target_id,
        // and rejects writes to another table even if they happen to return SettingsId.
        let mut ok_insert = Statement::from(dealer_settings::insert())
            .compile(&["version"], None, None)
            .unwrap();
        ids.bind(&mut ok_insert).unwrap();
        let mk_contract = |receipt_check| Contract {
            action: "SaveSettings",
            submit: crate::form::Submit::Changed,
            input: "SaveSettings",
            change_id: TypeId::of::<()>(),
            conditional: false,
            inputs: None,
            change: "SaveSettingsChange",
            receipt: "SettingsId",
            result: "SettingsRow",
            relation: "dealer_settings",
            stepped: false,
            steps: vec![],
            landed: None,
            receipt_check,
            field: None,
            draft: None,
            trace_inputs: || Ok(vec![]),
            traces: vec![],
            protocols: || Ok(vec![]),
            generated_probes: None,
            declarations: Vec::new,
            holds: crate::pg::Holds::default(),
            statements: vec![],
            guards: Vec::new,
        };
        ids.check_receipt(
            &mk_contract(Some(ReceiptCheck::Inserted(&["version"]))),
            &[ok_insert],
        )
        .unwrap();

        let mut wrong_table = Statement::from(other_rows::insert())
            .compile(&["id"], None, None)
            .unwrap();
        wrong_table.output = Some(Brand::of::<SettingsId>());
        assert!(
            ids.check_receipt(&mk_contract(None), &[wrong_table])
                .is_err(),
            "singleton receipt check must require writing the singleton table returning target_id"
        );
    }
}
