//! Compile declared projections once. No subject, session or grant lives in the plan.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation<A> {
    Detail(&'static str),
    List(&'static str),
    /// The first page is read-only even if the complete model accepts commands.
    Preview(&'static str, usize),
    Granted(&'static str, A),
}

/// Const registration entry for a `Scoped<M>` on-demand read projection.
#[derive(Clone, Copy)]
pub struct ScopedPlan<A: 'static> {
    pub relation: &'static str,
    pub column: &'static str,
    pub requires: Option<A>,
    pub limit: usize,
    pub(super) row_types: fn() -> RowTypes,
    pub(super) by_brand: fn() -> Brand,
    pub(super) validate: fn(serde_json::Value) -> Result<serde_json::Value, String>,
}
impl<A: 'static> ScopedPlan<A> {
    pub const fn of<M: Resource<Atom = A>, T: Scoped<M>>() -> Self
    where
        T::Key: 'static,
    {
        Self {
            relation: T::RELATION,
            column: T::COLUMN,
            requires: T::REQUIRES,
            limit: T::LIMIT,
            row_types: || RowTypes::of::<T>(T::RELATION),
            by_brand: Brand::of::<T::By>,
            validate: |v| {
                serde_json::from_value::<T>(v)
                    .and_then(|row| serde_json::to_value(row))
                    .map_err(|e| e.to_string())
            },
        }
    }
}

#[derive(Serialize)]
pub(super) struct CompiledScoped {
    pub relation: &'static str,
    pub column: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requires: Option<String>,
    pub limit: usize,
    pub sql: String,
    #[serde(skip)]
    pub cursor_exists_sql: String,
    #[serde(skip)]
    pub validate: fn(serde_json::Value) -> Result<serde_json::Value, String>,
}

#[derive(Serialize)]
pub(super) struct CompiledBlobPolicy {
    pub name: &'static str,
    pub policy: serde_json::Value,
    pub max_bytes: u64,
    pub allowed_mimes: &'static [&'static str],
}

#[derive(Serialize)]
pub(super) struct CompiledBlobRead {
    pub relation: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requires: Option<String>,
    pub sql: String,
}

#[derive(Serialize)]
pub struct Plan {
    #[serde(skip)]
    pub(super) updates: updates::Updates,
    pub(super) counts: &'static [TargetCount],
    sources: std::collections::BTreeMap<&'static str, String>,
    #[serde(skip)]
    pub(super) sees: String,
    calculations: Vec<ScalarSql>,
    resource: &'static str,
    atoms: Vec<String>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    atom_grants: std::collections::BTreeMap<String, String>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    atom_features: std::collections::BTreeMap<String, String>,
    business_timezone: &'static str,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    step_graphs: std::collections::BTreeMap<&'static str, StepGraph>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    enums: Vec<EnumBinding>,
    ports: Vec<PortSpec>,
    pub(super) workers: &'static [WorkerSpec],
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    pub(super) outboxes: &'static [&'static str],
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    pub(super) fences: &'static [Fence],
    #[serde(skip)]
    schema: &'static [Binding],
    #[serde(skip)]
    relation_sources: &'static [(&'static str, &'static str)],
    pub(super) identities: identity::Identities,
    pub(super) triggers: &'static [Trigger],
    views: Vec<String>,
    workspace: &'static str,
    collection: Vec<&'static str>,
    actions: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) command_schema: Option<serde_json::Value>,
    pub(super) contracts: Vec<Contract>,
    pub(super) relations: serde_json::Value,
    pub(super) frame: String,
    pub(super) details: Vec<String>,
    pub(super) lists: Vec<(&'static str, String)>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) scoped: BTreeMap<&'static str, CompiledScoped>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) blob_policies: BTreeMap<&'static str, CompiledBlobPolicy>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) blob_reads: BTreeMap<&'static str, CompiledBlobRead>,
    /// The list, its size probe, and the read of its first page.
    pub(super) preview: Option<(&'static str, String, String)>,
    pub(super) overview: Option<String>,
    pub(super) requires: Option<String>,
}
pub(super) fn identifier(key: &str) -> Result<&str, Error> {
    if key.is_empty()
        || key.len() > 58
        || !key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(format!("Invalid projection identifier {key:?}").into());
    }
    Ok(key)
}
fn timezone(tz: &'static str) -> Result<&'static str, Error> {
    if tz.is_empty()
        || tz.len() > 64
        || !tz
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+'))
    {
        return Err(format!("Invalid Store::BUSINESS_TIMEZONE {tz:?}").into());
    }
    Ok(tz)
}
pub(super) fn atom(atom: &impl Serialize) -> Result<String, Error> {
    let atom = serde_json::to_value(atom)?;
    Ok(identifier(atom.as_str().ok_or("Expected a unit permission atom")?)?.to_owned())
}
/// The view says whose row it is, so a person can be held to their own.
pub(super) fn owned<M: Store>(relation: &str) -> bool {
    returns::<M>(relation, "owner_id")
}
/// A row with `only_for` is shown to that person alone, whatever others may
/// read. Without it the row is shared as usual.
pub(super) fn addressed<M: Store>(relation: &str) -> bool {
    returns::<M>(relation, "only_for")
}
/// Walk same-workspace FK parents to see whether `relation` lives under a table
/// that carries `owner_id`. If so, its read view must expose `owner_id` so
/// actors restricted to `"own"` never receive other people's rows.
fn owned_ancestor(schema: &[Binding], relation: &str) -> Option<&'static str> {
    let base = |name: &str| schema.iter().find(|t| !t.view && t.name == name);
    let mut stack = vec![relation];
    let mut visited = BTreeSet::new();
    while let Some(name) = stack.pop() {
        if !visited.insert(name) {
            continue;
        }
        let Some(table) = base(name) else { continue };
        if table.fields.iter().any(|f| f.name == "owner_id") {
            return Some(table.name);
        }
        for field in table.fields {
            if let Some(parent) = field.parent {
                stack.push(parent);
            }
        }
    }
    None
}

fn returns<M: Store>(relation: &str, column: &str) -> bool {
    M::SCHEMA.iter().any(|t| {
        t.view
            && t.name.strip_prefix("read_") == Some(relation)
            && t.fields.iter().any(|f| f.name == column)
    })
}
// Portable formulas take a single already-authorized JSON row. The host only
// executes the count on ordinary reads. Oracle can check the scalar SQL offline.
#[derive(Serialize)]
struct ScalarSql {
    relation: &'static str,
    name: &'static str,
    inputs: [&'static str; 2],
    sql: String,
}
fn calculations<M: Screen>() -> Result<Vec<ScalarSql>, Error> {
    let mut plan = vec![];
    for &(relation, rules) in M::CALCULATIONS {
        for rule in rules {
            let (name, inputs, sql) = match *rule {
                Calculation::Remaining { name, units, used } => (
                    name,
                    [units, used],
                    format!("greatest((r->>'{units}')::bigint - (r->>'{used}')::bigint, 0)"),
                ),
                Calculation::Both { name, left, right } => (
                    name,
                    [left, right],
                    format!("(r->>'{left}')::boolean AND (r->>'{right}')::boolean"),
                ),
            };
            for input in inputs {
                identifier(input)?;
            }
            plan.push(ScalarSql {
                relation,
                name,
                inputs,
                sql,
            });
        }
    }
    Ok(plan)
}

impl TargetCount {
    // Only the aggregate crosses the ownership boundary. The physical source
    // table is distinct from its (possibly narrower) read_* history view.
    fn sql(&self) -> Result<String, Error> {
        let source = identifier(self.source)?;
        let key = identifier(self.key)?;
        let scope = identifier(self.scope)?;
        let filter = identifier(self.filter)?;
        let field = identifier(self.field)?;
        Ok(format!(
            "(SELECT count(*) FROM \"{source}\" c WHERE c.\"{scope}\" = p.target_id AND c.\"{key}\" = p.id AND c.\"{filter}\") AS \"{field}\""
        ))
    }
}

fn scope_expr<M: Store>(name: &str, sees: &str, requires: Option<&str>) -> (bool, String) {
    let owned = owned::<M>(name);
    let reaches = |key: &str| {
        let whole = format!("'{key}'=ANY(g.whole_atoms)");
        let any_group = format!(
            "EXISTS(SELECT 1 FROM unnest(g.group_owners) go WHERE split_part(go,':',1)='{key}')"
        );
        if owned {
            format!(
                "({whole} OR ('{key}'=ANY(g.own_atoms) AND {{r}}.owner_id=g.actor) OR (('{key}:'||{{r}}.owner_id::text)=ANY(g.group_owners)) OR ({{r}}.owner_id=g.actor AND {any_group}))"
            )
        } else {
            format!("({whole} OR '{key}'=ANY(g.own_atoms) OR {any_group})")
        }
    };
    let mut scope = vec![];
    scope.extend(requires.map(reaches));
    if owned {
        scope.push(reaches(sees));
    }
    if addressed::<M>(name) {
        scope.push("({r}.only_for IS NULL OR {r}.only_for=g.actor)".into());
    }
    if scope.is_empty() {
        scope.push("true".into());
    }
    (owned, scope.join(" AND "))
}

fn check_row<M: Store + Screen>(row: &RowTypes) -> Result<bool, Error> {
    // The read adds whose row it is, and a row type must ask for it.
    let owned = owned::<M>(row.relation());
    if !owned && let Some(ancestor) = owned_ancestor(M::SCHEMA, row.relation()) {
        return Err(format!(
            "read_{0} is under {ancestor} (which has owner_id), so read_{0} must expose owner_id and its Rust row must declare `mine: bool`",
            row.relation()
        )
        .into());
    }
    let mut extra: Vec<&'static str> = M::COUNTS
        .iter()
        .filter(|c| c.into == row.relation())
        .map(|c| c.field)
        .collect();
    if owned {
        extra.push("mine");
    }
    row.covered(M::SCHEMA, &extra)?;
    if owned != row.has("mine") {
        return Err(format!(
            "read_{0}: a view with owner_id and a row type with `mine` go together",
            row.relation()
        )
        .into());
    }
    Ok(owned)
}

impl Plan {
    pub(super) fn resource_name(&self) -> &'static str {
        self.resource
    }
    pub fn compile<M: Store + Screen>() -> Result<Self, Error> {
        let mut preview = None;
        let mut sources = std::collections::BTreeMap::new();
        let mut guard_reads = std::collections::BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut missing: BTreeSet<_> = M::ROWS.iter().copied().collect();
        let mut details = Vec::new();
        let mut lists = Vec::new();
        let mut updates = updates::Updates::default();
        let sees = atom(&M::SEES)?;
        let business_timezone = timezone(M::BUSINESS_TIMEZONE)?;
        let rows = M::row_types();
        let grant = "(VALUES ($1::uuid,$2::uuid,$3::text[],$4::text[],$5::text[])) AS g(target,actor,whole_atoms,own_atoms,group_owners)";
        for row in &rows {
            check_row::<M>(row)?;
        }
        for relation in M::READ {
            // Conditions name the row {r}, so one rule scopes a row and its neighbours.
            let (name, requires) = match relation {
                Relation::Detail(name) | Relation::List(name) | Relation::Preview(name, _) => {
                    (*name, None)
                }
                Relation::Granted(name, needs) => (*name, Some(atom(needs)?)),
            };
            let (owned, scope) = scope_expr::<M>(name, &sees, requires.as_deref());
            let extra = if owned {
                ",(r.owner_id=g.actor) AS mine"
            } else {
                ""
            };
            identifier(name)?;
            let view = format!("read_{name}");
            if !seen.insert(view.clone())
                || matches!(
                    name,
                    "title" | "access" | "actor" | "actor_id" | "workspaces"
                )
            {
                return Err(format!("Reserved or duplicate read {name}").into());
            }
            // A detail merges scalar fields into the root. Only collection reads
            // populate the named Rows fields used by the replica.
            if !matches!(relation, Relation::Detail(_)) {
                missing.remove(name);
            }
            let count_fields: Vec<&'static str> = M::COUNTS
                .iter()
                .filter(|c| c.into == name)
                .map(|c| c.field)
                .collect();
            let counts = M::COUNTS
                .iter()
                .filter(|c| c.into == name)
                .map(TargetCount::sql)
                .collect::<Result<Vec<_>, _>>()?;
            let from = if counts.is_empty() {
                view
            } else {
                let sql = format!("SELECT p.*, {} FROM {view} p", counts.join(", "));
                sources.insert(name, sql.clone());
                format!("({sql})")
            };
            let scoped = |r: &str| {
                format!(
                    "{from} {r} WHERE {r}.target_id=g.target AND {}",
                    scope.replace("{r}", r)
                )
            };
            let neighbour = scoped("b");
            let scoped = scoped("r");
            let cols = match rows.iter().find(|row| row.relation() == name) {
                Some(row) => row.columns(M::SCHEMA, &count_fields),
                None => "r.*".into(),
            };
            let select = format!("{cols}{extra}");
            if M::ROWS.contains(&name) {
                guard_reads.insert(
                    name,
                    format!("SELECT {select} FROM {grant}, {scoped} AND r.id=$6::uuid"),
                );
            }
            if let Relation::Preview(_, size) = relation {
                if preview.is_some()
                    || M::COLLECTION.is_some()
                    || !(1..=100).contains(size)
                    || !M::ROWS.contains(&name)
                {
                    return Err("Expected one read-only preview of 1–100 rows".into());
                }
                // Avoid duplicating small books. Share the exact scope, fields and order
                // with the resident read. The probe stops after ten pages.
                let check_sql = format!(
                    "SELECT EXISTS (SELECT 1 FROM {grant}, {scoped} OFFSET {})",
                    size * 10
                );
                let rows_sql = format!(
                    "SELECT {select} FROM {grant}, {scoped} ORDER BY r.sort_key,r.id LIMIT {size}"
                );
                preview = Some((name, check_sql, rows_sql));
            }
            match relation {
                Relation::Detail(_) => {
                    details.push(format!("SELECT {select} FROM {grant}, {scoped}"));
                }
                _ => {
                    let whole =
                        format!("SELECT {select} FROM {grant}, {scoped} ORDER BY r.sort_key,r.id");
                    if M::ROWS.contains(&name) {
                        // The key just before a row places it without reading the list.
                        let some = format!(
                            "SELECT r.id, (SELECT b.id FROM {neighbour} AND (b.sort_key,b.id)<(r.sort_key,r.id)
                              ORDER BY b.sort_key DESC,b.id DESC LIMIT 1), {select}
                            FROM {grant}, {scoped} AND r.id=ANY($6::uuid[]) ORDER BY r.sort_key,r.id"
                        );
                        updates.reads.insert(
                            name,
                            updates::Reads {
                                whole: whole.clone(),
                                some,
                                requires,
                            },
                        );
                    }
                    lists.push((name, whole));
                }
            }
        }
        if !missing.is_empty() {
            return Err(format!(
                "{}: missing collection read for replicated field(s) {} in Store::READ",
                M::NAME,
                missing.into_iter().collect::<Vec<_>>().join(", ")
            )
            .into());
        }
        let frame =
            "SELECT t.title,u.name FROM targets t JOIN actors u ON u.id=$2 WHERE t.id=$1".into();
        let requires = M::COLLECTION.map(|o| atom(&o.requires)).transpose()?;
        let collection = M::COLLECTION
            .map(|mount| {
                mount
                    .views
                    .iter()
                    .map(|view| view.title)
                    .chain(mount.together)
                    .collect()
            })
            .unwrap_or_default();
        // Even a currently excluded workspace can supply the next grant deadline.
        let overview = requires
            .as_ref()
            .map(|_| format!("{} ORDER BY t.title,t.id", workspace_grants()));
        let identities = identity::Identities::compile::<M>()?;
        let mut scoped = BTreeMap::new();
        for sp in M::SCOPED {
            identifier(sp.relation)?;
            identifier(sp.column)?;
            if !(1..=1000).contains(&sp.limit) {
                return Err(format!(
                    "read_{}: scoped limit must be 1..=1000, got {}",
                    sp.relation, sp.limit
                )
                .into());
            }
            let view = format!("read_{}", sp.relation);
            if !seen.insert(view.clone()) {
                return Err(format!("Duplicate or conflicting scoped read {}", sp.relation).into());
            }
            let row = (sp.row_types)();
            let owned = check_row::<M>(&row)?;
            let by_brand = (sp.by_brand)();
            if by_brand.id == std::any::TypeId::of::<Uuid>() {
                return Err(format!(
                    "{view}.{}: Scoped::By needs a domain key type, found bare Uuid",
                    sp.column
                )
                .into());
            }
            if !M::SCHEMA.is_empty() {
                let view_binding = M::SCHEMA
                    .iter()
                    .find(|t| t.view && t.name == view)
                    .ok_or_else(|| format!("Missing view {view} in Store::SCHEMA"))?;
                let col_phys = view_binding
                    .fields
                    .iter()
                    .find(|f| f.name == sp.column)
                    .ok_or_else(|| {
                        format!("{view} does not expose scoped column `{}`", sp.column)
                    })?;
                if col_phys.sql != "uuid" {
                    return Err(format!(
                        "{view}.{} must be uuid, found {}",
                        sp.column, col_phys.sql
                    )
                    .into());
                }
                let known = identities
                    .get((view_binding.name, sp.column))
                    .or_else(|| identities.get((sp.relation, sp.column)))
                    .ok_or_else(|| {
                        format!(
                            "No identity for {view}.{}: include it on the row type, link from base table, or declare in Store::keys()",
                            sp.column
                        )
                    })?;
                if known.id != by_brand.id {
                    return Err(format!(
                        "{view}.{} has identity {}, but Scoped::By is {}",
                        sp.column, known.rust, by_brand.rust
                    )
                    .into());
                }
            }
            let requires = sp.requires.as_ref().map(atom).transpose()?;
            let (_, scope) = scope_expr::<M>(sp.relation, &sees, requires.as_deref());
            let extra = if owned {
                ",(r.owner_id=g.actor) AS mine"
            } else {
                ""
            };
            let scoped_from = |r: &str| {
                format!(
                    "{view} {r} WHERE {r}.target_id=g.target AND {}",
                    scope.replace("{r}", r)
                )
            };
            let neighbour = scoped_from("b");
            let from_r = scoped_from("r");
            let cols = row.columns(M::SCHEMA, &[]);
            let select = format!("{cols}{extra}");
            let col = sp.column;
            let sql = format!(
                "SELECT {select} FROM {grant}, {from_r} AND r.{col}=$6::uuid \
                 AND ($7::uuid IS NULL OR (r.sort_key,r.id)>(SELECT b.sort_key,b.id FROM {neighbour} AND b.{col}=$6::uuid AND b.id=$7::uuid)) \
                 ORDER BY r.sort_key,r.id LIMIT {}",
                sp.limit + 1
            );
            let cursor_exists_sql = format!(
                "SELECT EXISTS(SELECT 1 FROM {grant}, {neighbour} AND b.{col}=$6::uuid AND b.id=$7::uuid)"
            );
            updates.scoped.insert(sp.relation, requires.clone());
            scoped.insert(
                sp.relation,
                CompiledScoped {
                    relation: sp.relation,
                    column: sp.column,
                    requires,
                    limit: sp.limit,
                    sql,
                    cursor_exists_sql,
                    validate: sp.validate,
                },
            );
        }
        let mut blob_policies = BTreeMap::new();
        for policy in M::BLOB_POLICIES {
            identifier(policy.name)?;
            if policy.max_bytes == 0 {
                return Err(format!("BlobPolicy `{}` max_bytes must be > 0", policy.name).into());
            }
            if policy.allowed_mimes.is_empty() {
                return Err(format!(
                    "BlobPolicy `{}` must allow at least one MIME type",
                    policy.name
                )
                .into());
            }
            let raw_atoms = match policy.policy {
                Policy::Covers(atoms) | Policy::Whole(atoms) => atoms,
            };
            if raw_atoms.is_empty() {
                return Err(format!(
                    "BlobPolicy `{}` policy must require at least one atom",
                    policy.name
                )
                .into());
            }
            for a in raw_atoms {
                atom(a)?;
            }
            let policy_json = serde_json::to_value(policy.policy)?;
            if blob_policies
                .insert(
                    policy.name,
                    CompiledBlobPolicy {
                        name: policy.name,
                        policy: policy_json,
                        max_bytes: policy.max_bytes,
                        allowed_mimes: policy.allowed_mimes,
                    },
                )
                .is_some()
            {
                return Err(format!("Duplicate BlobPolicy `{}`", policy.name).into());
            }
        }
        let mut blob_reads = BTreeMap::new();
        for br in M::BLOB_READS {
            identifier(br.relation)?;
            let view = format!("read_{}", br.relation);
            let requires = br.requires.as_ref().map(atom).transpose()?;
            let (owned, scope) = scope_expr::<M>(br.relation, &sees, requires.as_deref());
            if !owned && let Some(ancestor) = owned_ancestor(M::SCHEMA, br.relation) {
                return Err(format!(
                    "{view} is under {ancestor} (which has owner_id), so {view} must expose owner_id"
                )
                .into());
            }
            if !M::SCHEMA.is_empty() {
                let view_binding = M::SCHEMA
                    .iter()
                    .find(|t| t.view && t.name == view)
                    .ok_or_else(|| format!("Missing view {view} in Store::SCHEMA"))?;
                for (col, expected_sql) in [
                    ("target_id", "uuid"),
                    ("id", "uuid"),
                    ("storage_key", "text"),
                    ("filename", "text"),
                    ("mime", "text"),
                ] {
                    let field = view_binding
                        .fields
                        .iter()
                        .find(|f| f.name == col)
                        .ok_or_else(|| format!("{view} must expose `{col}` for BlobRead"))?;
                    if field.sql != expected_sql {
                        return Err(format!(
                            "{view}.{col} must be {expected_sql} for BlobRead, found {}",
                            field.sql
                        )
                        .into());
                    }
                }
            }
            let sql = format!(
                "SELECT r.storage_key,r.filename,r.mime FROM {grant}, {view} r WHERE r.target_id=g.target AND {} AND r.id=$6::uuid",
                scope.replace("{r}", "r")
            );
            if blob_reads
                .insert(
                    br.relation,
                    CompiledBlobRead {
                        relation: br.relation,
                        requires,
                        sql,
                    },
                )
                .is_some()
            {
                return Err(format!("Duplicate BlobRead `{}`", br.relation).into());
            }
            seen.insert(view.clone());
            updates.blob_views.insert(view);
        }
        let raw_contracts = M::Command::contracts();
        let mut seen_actions = BTreeSet::new();
        for contract in &raw_contracts {
            if !seen_actions.insert(contract.action) {
                return Err(format!(
                    "{}: duplicate action `{}` across command enums",
                    M::NAME,
                    contract.action
                )
                .into());
            }
        }
        let mut contracts = raw_contracts
            .into_iter()
            .map(|mut contract| {
                contract.statements = grant::compile::<M>(&contract, &identities, &guard_reads)?;
                if contract.stepped {
                    let read = guard_reads.get(contract.relation);
                    contract.landed = Some(read.ok_or("A row with a status needs a read")?.clone());
                }
                Ok(contract)
            })
            .collect::<Result<Vec<_>, Error>>()?;
        grant::ways_in(&contracts, M::TRIGGERS)?;
        holds::plan(&mut contracts)?;
        if let Some(shape) = M::command_schema() {
            for contract in &contracts {
                grant::stores(M::SCHEMA, &shape, contract)?;
            }
        }
        let mut step_graphs = std::collections::BTreeMap::new();
        for row in &rows {
            if let Some(graph) = row.step_graph() {
                let relation = row.relation();
                let commands: Vec<(&str, &[String])> = contracts
                    .iter()
                    .filter(|c| c.relation == relation)
                    .map(|c| (c.action, c.steps.as_slice()))
                    .collect();
                graph.verify(relation, &commands)?;
                step_graphs.insert(relation, graph.clone());
            }
        }
        let enums = M::enums();
        let mut seen_enums = BTreeSet::new();
        for binding in &enums {
            identifier(binding.sql)?;
            if !seen_enums.insert(binding.sql) {
                return Err(
                    format!("Duplicate Store::enums() binding for `{}`", binding.sql).into(),
                );
            }
        }
        if !(1..=300).contains(&M::SWEEP_SECS) {
            return Err(format!(
                "Store::SWEEP_SECS must be in 1..=300, got {}",
                M::SWEEP_SECS
            )
            .into());
        }
        let _ = migrate::outbox_triggers_sql(M::OUTBOXES)?;
        if !M::SCHEMA.is_empty() {
            for &table in M::OUTBOXES {
                if !M::SCHEMA.iter().any(|b| !b.view && b.name == table) {
                    return Err(
                        format!("Store::OUTBOXES declares unknown base table `{table}`").into(),
                    );
                }
            }
        }
        holds::validate_fences(M::FENCES, M::SCHEMA)?;
        let ports = M::ports();
        port::validate_ports(&ports)?;
        port::validate_workers(M::WORKERS, M::SCHEMA, &ports)?;
        holds::check_fences(&contracts, M::FENCES, M::TRIGGERS, M::WORKERS)?;
        let atoms = M::ATOMS
            .iter()
            .map(atom)
            .collect::<Result<Vec<_>, Error>>()?;
        let atom_grants = M::atom_grants();
        if !atom_grants.is_empty() {
            for atom in &atoms {
                if !atom_grants.contains_key(atom) {
                    return Err(
                        format!("Atom `{atom}` is missing from Store::atom_grants()").into(),
                    );
                }
            }
        }
        let atom_features = M::atom_features();
        for (k, feat) in &atom_features {
            if !atoms.contains(k) {
                return Err(format!("Unknown atom `{k}` in Store::atom_features()").into());
            }
            if !feat.is_empty() {
                identifier(feat)?;
            }
        }
        Ok(Self {
            updates,
            counts: M::COUNTS,
            sources,
            sees,
            atoms,
            atom_grants,
            atom_features,
            business_timezone,
            step_graphs,
            enums,
            ports,
            workers: M::WORKERS,
            outboxes: M::OUTBOXES,
            fences: M::FENCES,
            resource: M::NAME,
            schema: M::SCHEMA,
            relation_sources: M::RELATION_SOURCES,
            triggers: M::TRIGGERS,
            calculations: calculations::<M>()?,
            workspace: M::SECTION,
            collection,
            actions: M::Command::names(),
            command_schema: M::command_schema(),
            contracts,
            identities,
            views: seen.into_iter().collect(),
            relations: serde_json::to_value(M::READ)?,
            frame,
            details,
            lists,
            scoped,
            blob_policies,
            blob_reads,
            preview,
            overview,
            requires,
        })
    }

    /// Whose rows each view reads, from its definition as Postgres stores it.
    async fn whose(
        &self,
        tx: &Db<'_>,
    ) -> Result<std::collections::BTreeMap<String, whose::Whose>, Error> {
        let workspaces: whose::Workspaces = tx
            .query(
                "SELECT c.relname::text,string_to_array(split_part(encode(t.tgargs,'escape'),'\\000',1),',')
                 FROM pg_trigger t JOIN pg_class c ON c.oid=t.tgrelid
                 WHERE t.tgname='c1_insert' AND c.relnamespace=current_schema()::regnamespace
                 UNION ALL SELECT relname::text,ARRAY['target_id'] FROM pg_class
                 WHERE relkind='v' AND relnamespace=current_schema()::regnamespace",
                &[],
            )
            .await?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        let views = tx
            .query(
                "SELECT relname::text,pg_get_viewdef(oid) FROM pg_class
                 WHERE relkind='v' AND relnamespace=current_schema()::regnamespace AND relname=ANY($1)",
                &[&self.views],
            )
            .await?;
        let mut all = std::collections::BTreeMap::new();
        for row in views {
            let name: String = row.get(0);
            let found = whose::read(&name, row.get(1), &workspaces)?;
            if let Some(view) = found
                .crossings
                .iter()
                .flat_map(|c| &c.sources)
                .find(|s| s.starts_with("read_"))
            {
                return Err(format!(
                    "{name} reaches another workspace through {view}. Join its tables instead."
                )
                .into());
            }
            all.insert(name, found);
        }
        Ok(all)
    }

    pub async fn catalog(&self) -> Result<(serde_json::Value, bool), Error> {
        let mut db = connect().await?;
        let tx = db.build_transaction().read_only(true).start().await?;
        let mut shadows = vec![];
        for count in self.counts {
            let overlaps: bool = tx
                .query_one(
                    "SELECT EXISTS (SELECT FROM pg_attribute
                     WHERE attrelid=to_regclass($1) AND attname=$2 AND NOT attisdropped)",
                    &[&format!("read_{}", count.into), &count.field],
                )
                .await?
                .get(0);
            if overlaps {
                shadows.push(updates::CatalogRoute {
                    root: count.into.into(),
                    source: Some(count.field.into()),
                    wake: None,
                    columns: vec![],
                    follow: None,
                    gap: Some("count shadows an existing view column".into()),
                });
            }
        }
        if !shadows.is_empty() {
            return Ok((serde_json::json!({ "routes": shadows }), false));
        }
        let mut roots = self.views.clone();
        let mut documents = std::collections::BTreeMap::new();
        for step in self.contracts.iter().flat_map(|c| &c.statements) {
            for p in &step.parameters {
                if !documents.contains_key(p.rust)
                    && let Some(shape) = (p.document)()
                {
                    documents.insert(p.rust, shape);
                }
            }
        }
        let mut properties =
            properties::inspect(&tx, &self.contracts, self.relation_sources).await?;
        for trigger in self.triggers {
            trigger.check(&tx).await?;
        }
        if !migrate::check_outbox_triggers(&*tx, self.outboxes).await? {
            return Err(
                "Outbox wake triggers are missing or drifted from Store::OUTBOXES. Run ./kit migrate."
                    .into(),
            );
        }
        // A trigger can take a name of its own, after the rows.
        let taken = tx
            .query(
                "SELECT c.relname::text,f.proname::text,m[1],t.tgtype&4<>0,t.tgtype&16<>0,
                   ARRAY(SELECT a.attname::text FROM pg_attribute a WHERE a.attrelid=t.tgrelid AND a.attnum=ANY(t.tgattr))
                 FROM pg_trigger t JOIN pg_class c ON c.oid=t.tgrelid JOIN pg_proc f ON f.oid=t.tgfoid,
                 LATERAL regexp_matches(f.prosrc,'c1_hold\\([^,]+,''([^'']+)''\\)','g') m
                 WHERE c.relnamespace=current_schema()::regnamespace AND NOT t.tgisinternal
                 ORDER BY 1,2,3",
                &[],
            )
            .await?;
        for (action, report) in self.contracts.iter().zip(&mut properties) {
            let edges = self
                .triggers
                .iter()
                .filter(|t| action.statements.iter().any(|s| t.follows(s)))
                .collect::<Vec<_>>();
            report["holds"] = serde_json::to_value(&action.holds)?;
            let mut later = vec![];
            for row in &taken {
                let (table, function, name): (String, String, String) =
                    (row.get(0), row.get(1), row.get(2));
                let (on_insert, on_update, only): (bool, bool, Vec<String>) =
                    (row.get(3), row.get(4), row.get(5));
                let fires = action.statements.iter().any(|s| {
                    s.table == table
                        && match s.operation {
                            "insert" => on_insert,
                            "update" => {
                                on_update
                                    && (only.is_empty()
                                        || s.columns.iter().any(|c| only.iter().any(|o| o == c)))
                            }
                            _ => false,
                        }
                });
                if fires {
                    later.push([table, function, name]);
                }
            }
            report["holds"]["later"] = serde_json::to_value(later)?;
            if !edges.is_empty() {
                report["triggers"] = serde_json::to_value(edges)?;
            }
        }
        roots.extend(self.counts.iter().map(|c| c.source.to_owned()));
        roots.extend(
            [
                "targets",
                "signed_in",
                "access",
                "access_atoms",
                "timed_grants",
                "target_features",
                "groups",
                "group_members",
                "roles",
                "role_atoms",
                "user_roles",
                "access_group_atoms",
            ]
            .map(String::from),
        );
        let mut routes: Vec<updates::CatalogRoute> = vec![];
        let mut covered = true;
        for row in tx.query(include_str!("catalog.sql"), &[&roots]).await? {
            let gap: Option<String> = row.try_get(5)?;
            covered &= gap.is_none();
            routes.push(updates::CatalogRoute {
                root: row.try_get(0)?,
                source: row.try_get(1)?,
                wake: row.try_get(2)?,
                columns: row
                    .try_get::<_, Option<Vec<String>>>(3)?
                    .unwrap_or_default(),
                follow: row.try_get(4)?,
                gap,
            });
        }
        // Connect an aggregate to its physical wake path, even when it is
        // independent of the owned read view.
        for count in self.counts {
            let overlaps: bool = tx
                .query_one(
                    "SELECT EXISTS (SELECT FROM pg_attribute
                     WHERE attrelid=to_regclass($1) AND attname=$2 AND NOT attisdropped)",
                    &[&format!("read_{}", count.into), &count.field],
                )
                .await?
                .get(0);
            if overlaps {
                covered = false;
                routes.push(updates::CatalogRoute {
                    root: count.into.into(),
                    source: Some(count.field.into()),
                    wake: None,
                    columns: vec![],
                    follow: None,
                    gap: Some("count shadows an existing view column".into()),
                });
            }
            if !routes
                .iter()
                .any(|r| r.root == count.source && r.wake.as_deref() == Some(count.scope))
            {
                covered = false;
                routes.push(updates::CatalogRoute {
                    root: count.into.into(),
                    source: Some(count.source.into()),
                    wake: None,
                    columns: vec![],
                    follow: None,
                    gap: Some("count scope does not match the database wake path".into()),
                });
            } else {
                routes.push(updates::CatalogRoute {
                    root: format!("read_{}", count.into),
                    source: Some(count.source.into()),
                    wake: Some(count.scope.into()),
                    columns: vec![count.key.into(), count.filter.into(), count.scope.into()],
                    follow: Some("list".into()),
                    gap: None,
                });
            }
        }
        let receipt_key = ["actor", "target", "request"];
        let receipt_ok: bool = tx
            .query_one(include_str!("receipts.sql"), &[&receipt_key.as_slice()])
            .await?
            .get(0);
        if !receipt_ok {
            covered = false;
            routes.push(updates::CatalogRoute {
                root: "receipts".into(),
                source: None,
                wake: None,
                columns: vec![],
                follow: None,
                gap: Some("expected primary key (actor,target,request), actor and target foreign keys, and no projection wake".into()),
            });
        }
        let bindings = if covered {
            schema::verify(
                &tx,
                self.schema,
                &self.views,
                &self.contracts,
                &self.identities,
            )
            .await?
        } else {
            serde_json::Value::Null
        };
        // Prepare the real query without executing it or disclosing an actor's rows.
        if covered {
            schema::verify_enums(&tx, &self.enums).await?;
            let tz_ok: bool = tx
                .query_one(
                    "SELECT EXISTS(SELECT 1 FROM pg_timezone_names WHERE name=$1)",
                    &[&self.business_timezone],
                )
                .await?
                .get(0);
            if !tz_ok {
                return Err(format!(
                    "Unknown Postgres timezone {:?} in Store::BUSINESS_TIMEZONE",
                    self.business_timezone
                )
                .into());
            }
            if !self.atoms.is_empty() {
                let known: std::collections::BTreeMap<String, (String, String)> = tx
                    .query("SELECT atom, rule, feature FROM c1_known_atoms", &[])
                    .await?
                    .into_iter()
                    .map(|r| (r.get(0), (r.get(1), r.get(2))))
                    .collect();
                for atom in &self.atoms {
                    let Some((db_rule, db_feature)) = known.get(atom) else {
                        return Err(format!(
                            "Atom `{atom}` is missing from c1_known_atoms. Run ./kit migrate."
                        )
                        .into());
                    };
                    if let Some(expected) = self.atom_grants.get(atom)
                        && db_rule != expected
                    {
                        return Err(format!(
                            "Atom `{atom}` rule in c1_known_atoms ({db_rule:?}) differs from Store::atom_grants() ({expected:?}). Run ./kit migrate."
                        )
                        .into());
                    }
                    let expected_feature = self
                        .atom_features
                        .get(atom)
                        .map(String::as_str)
                        .unwrap_or("");
                    if db_feature != expected_feature {
                        return Err(format!(
                            "Atom `{atom}` feature in c1_known_atoms ({db_feature:?}) differs from Store::atom_features() ({expected_feature:?}). Run ./kit migrate."
                        )
                        .into());
                    }
                }
            }
            tx.prepare(&self.frame).await?;
            for sql in &self.details {
                tx.prepare(sql).await?;
            }
            for (_, sql) in &self.lists {
                tx.prepare(sql).await?;
            }
            for sc in self.scoped.values() {
                tx.prepare(&sc.sql).await?;
                tx.prepare(&sc.cursor_exists_sql).await?;
            }
            for br in self.blob_reads.values() {
                tx.prepare(&br.sql).await?;
            }
            for reads in self.updates.reads.values() {
                tx.prepare(&reads.some).await?;
            }
            for contract in &self.contracts {
                if let Some(sql) = &contract.landed {
                    tx.prepare(sql).await?;
                }
            }
            self.updates.register(&routes, &self.whose(&tx).await?)?;
            if let Some((_, check_sql, rows_sql)) = &self.preview {
                tx.prepare(check_sql).await?;
                tx.prepare(rows_sql).await?;
            }
            if let Some(sql) = &self.overview {
                tx.prepare(sql).await?;
            }
        }
        Ok((
            serde_json::json!({
                "resource": self.resource, "coverage":"catalog", "routes":routes,
                "overview_requires":self.requires,
                "bindings": bindings,"identities":self.identities,"documents":documents,
                "calculations": self.calculations,
                "counts": self.counts,
                "contracts":self.contracts,"properties":properties,
                "writes":{"triggers":self.triggers,"receipt_key":receipt_key,"actions":self.actions,"key":["target_id","id"]},
                "reads": {
                    "one": self.workspace,
                    "across": self.collection,
                    "relations": self.relations,
                    "dependencies":self.updates.report().iter().map(|(source,lists)|
                        (*source, lists.keys().map(|l| format!("read_{l}")).collect::<Vec<_>>())).collect::<std::collections::BTreeMap<_,_>>(),
                    // What an open page reads when each table changes.
                    "changes":self.updates.report(),
                }
            }),
            covered,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    crate::pg_table!(table accounts {
        target_id: ("uuid", true, None),
        id: ("uuid", true, None),
        owner_id: ("uuid", true, None),
    });
    crate::pg_table!(table child_items {
        target_id: ("uuid", true, None),
        id: ("uuid", true, None),
        account_id: ("uuid", true, Some("accounts")),
    });
    crate::pg_table!(table grand_items {
        target_id: ("uuid", true, None),
        id: ("uuid", true, None),
        child_id: ("uuid", true, Some("child_items")),
    });
    crate::pg_table!(table workspace_items {
        target_id: ("uuid", true, None),
        id: ("uuid", true, None),
    });
    #[test]
    fn owned_ancestor_finds_direct_and_transitive_owned_parents() {
        let schema = &[
            accounts::BINDING,
            child_items::BINDING,
            grand_items::BINDING,
            workspace_items::BINDING,
        ];
        assert_eq!(owned_ancestor(schema, "accounts"), Some("accounts"));
        assert_eq!(owned_ancestor(schema, "child_items"), Some("accounts"));
        assert_eq!(owned_ancestor(schema, "grand_items"), Some("accounts"));
        assert_eq!(owned_ancestor(schema, "workspace_items"), None);
    }

    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum TestAtom {
        Read,
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum TestRefusal {
        Denied,
    }
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
    #[serde(transparent)]
    struct DummyId(Uuid);
    impl From<Uuid> for DummyId {
        fn from(id: Uuid) -> Self {
            Self(id)
        }
    }
    impl From<DummyId> for Uuid {
        fn from(id: DummyId) -> Self {
            id.0
        }
    }
    #[derive(Clone, PartialEq, Serialize, Deserialize, crate::Keyed)]
    struct DummyRow {
        id: DummyId,
    }
    #[derive(Clone, PartialEq, Serialize, Deserialize, crate::Replicated)]
    #[reads]
    struct ReadOnlyBook {
        access: Permissions<TestAtom>,
        #[list]
        items: Rows<DummyRow>,
    }
    impl Resource for ReadOnlyBook {
        type Atom = TestAtom;
        type Command = crate::NoAction;
        type Change = ();
        type Refusal = TestRefusal;
        const NAME: &'static str = "readonly";
        const DENIED: TestRefusal = TestRefusal::Denied;
        const SEES: TestAtom = TestAtom::Read;
        fn permissions(&self) -> &Permissions<TestAtom> {
            &self.access
        }
    }
    impl Screen for ReadOnlyBook {
        const SECTION: &'static str = "Items";
        fn page(&self) -> Page<Form<Self::Command>> {
            Page::new(Self::SECTION)
        }
        fn refusal(_reason: &TestRefusal) -> &'static str {
            "Denied"
        }
    }
    crate::pg_table!(view read_items {
        target_id: ("uuid", true, None),
        id: ("uuid", true, None),
    });
    impl Store for ReadOnlyBook {
        const MIGRATIONS: &'static [Migration] = &[];
        const SCHEMA: &'static [Binding] = &[read_items::BINDING];
        const READ: &'static [Relation<TestAtom>] = Self::READS;
    }

    #[test]
    fn no_action_compiles_for_read_only_resources() {
        let plan = Plan::compile::<ReadOnlyBook>().unwrap();
        assert!(plan.actions.is_empty());
        assert!(plan.contracts.is_empty());
    }

    #[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
    struct DupA;
    #[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
    struct DupB;
    #[derive(Serialize)]
    struct EmptySteps;
    impl Statements for EmptySteps {
        type Inputs = ();
        fn declarations() -> Vec<Declaration> {
            vec![]
        }
        fn step(&self) -> &'static str {
            ""
        }
        fn pg_params(&self) -> Result<std::collections::BTreeMap<&'static str, PgValue>, Error> {
            Ok(Default::default())
        }
    }
    struct DupChange;
    impl Effect<DupBook> for DupChange {
        type Row = DummyRow;
        fn observe(&self, _model: &DupBook, _receipt: DummyId) -> Observation {
            Observation::Applied
        }
    }
    impl Persist<DupBook> for DupChange {
        type Steps = EmptySteps;
        async fn persist(
            self,
            _grant: Grant<'_, '_, DupBook, Self>,
        ) -> Result<Write<TestRefusal, DummyId>, Error> {
            Ok(Write::Applied(DummyId(Uuid::nil())))
        }
    }
    impl Operation<DupBook> for DupA {
        type Change = DupChange;
        fn bind(&self) -> Action<'_, DupBook, Self::Change> {
            Action::create("Dup", Policy::Whole(&[TestAtom::Read]), || Ok(DupChange))
        }
    }
    impl Operation<DupBook> for DupB {
        type Change = DupChange;
        fn bind(&self) -> Action<'_, DupBook, Self::Change> {
            Action::create("Dup", Policy::Whole(&[TestAtom::Read]), || Ok(DupChange))
        }
    }
    #[derive(Clone, PartialEq, Eq, Serialize, Deserialize, crate::Actions)]
    #[serde(rename_all = "snake_case")]
    #[actions(DupBook, into = DupCommand)]
    enum SubA {
        Save(DupA),
    }
    #[derive(Clone, PartialEq, Eq, Serialize, Deserialize, crate::Actions)]
    #[serde(rename_all = "snake_case")]
    #[actions(DupBook, into = DupCommand)]
    enum SubB {
        Save(DupB),
    }
    #[derive(Clone, PartialEq, Eq, Serialize, Deserialize, crate::Actions)]
    #[serde(rename_all = "snake_case")]
    #[actions(DupBook)]
    enum DupCommand {
        #[flatten]
        #[serde(untagged)]
        A(SubA),
        #[flatten]
        #[serde(untagged)]
        B(SubB),
    }
    #[derive(Clone, PartialEq, Serialize, Deserialize, crate::Replicated)]
    #[reads]
    struct DupBook {
        access: Permissions<TestAtom>,
        #[list]
        items: Rows<DummyRow>,
    }
    impl Resource for DupBook {
        type Atom = TestAtom;
        type Command = DupCommand;
        type Change = Change;
        type Refusal = TestRefusal;
        const NAME: &'static str = "dup_book";
        const DENIED: TestRefusal = TestRefusal::Denied;
        const SEES: TestAtom = TestAtom::Read;
        fn permissions(&self) -> &Permissions<TestAtom> {
            &self.access
        }
    }
    impl Screen for DupBook {
        const SECTION: &'static str = "Items";
        fn page(&self) -> Page<Form<Self::Command>> {
            Page::new(Self::SECTION)
        }
        fn refusal(_reason: &TestRefusal) -> &'static str {
            "Denied"
        }
    }
    impl Store for DupBook {
        const MIGRATIONS: &'static [Migration] = &[];
        const SCHEMA: &'static [Binding] = &[read_items::BINDING];
        const READ: &'static [Relation<TestAtom>] = Self::READS;
    }

    #[test]
    fn plan_compile_rejects_duplicate_flattened_action_names() {
        let err = Plan::compile::<DupBook>().err().unwrap().to_string();
        assert!(
            err.contains("duplicate action `Save`"),
            "unexpected error: {err}"
        );
    }
}
