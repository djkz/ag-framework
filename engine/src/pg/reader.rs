//! Compile declared projections once. No subject, session or grant lives in the plan.
use super::*;
use std::collections::BTreeSet;

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation<A> {
    Detail(&'static str),
    List(&'static str),
    /// The first page is read-only even if the complete model accepts commands.
    Preview(&'static str, usize),
    Granted(&'static str, A),
}

#[derive(Serialize)]
pub(super) struct Plan {
    #[serde(skip)]
    pub(super) updates: updates::Updates,
    pub(super) counts: &'static [TargetCount],
    sources: std::collections::BTreeMap<&'static str, String>,
    calculations: Vec<ScalarSql>,
    resource: &'static str,
    atoms: Vec<String>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    atom_grants: std::collections::BTreeMap<String, String>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    step_graphs: std::collections::BTreeMap<&'static str, StepGraph>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    enums: Vec<EnumBinding>,
    #[serde(skip)]
    schema: &'static [Binding],
    pub(super) identities: identity::Identities,
    triggers: &'static [Trigger],
    views: Vec<String>,
    workspace: &'static str,
    collection: Vec<&'static str>,
    actions: &'static [&'static str],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) command_schema: Option<serde_json::Value>,
    pub(super) contracts: Vec<Contract>,
    pub(super) relations: serde_json::Value,
    pub(super) frame: String,
    pub(super) details: Vec<String>,
    pub(super) lists: Vec<(&'static str, String)>,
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

impl Plan {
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
        let rows = M::row_types();
        let grant = "(SELECT $1::uuid AS target,$2::uuid AS actor,$3::text[] AS whole_atoms,$4::text[] AS own_atoms) g";
        for row in &rows {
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
        }
        for relation in M::READ {
            // Conditions name the row {r}, so one rule scopes a row and its neighbours.
            let (name, requires) = match relation {
                Relation::Detail(name) | Relation::List(name) | Relation::Preview(name, _) => {
                    (*name, None)
                }
                Relation::Granted(name, needs) => (*name, Some(atom(needs)?)),
            };
            let owned = owned::<M>(name);
            let reaches = |key: &str| {
                let whole = format!("'{key}'=ANY(g.whole_atoms)");
                if owned {
                    format!("({whole} OR ('{key}'=ANY(g.own_atoms) AND {{r}}.owner_id=g.actor))")
                } else {
                    format!("({whole} OR '{key}'=ANY(g.own_atoms))")
                }
            };
            let mut scope = vec![];
            scope.extend(requires.as_deref().map(reaches));
            if owned {
                scope.push(reaches(&sees));
            }
            if addressed::<M>(name) {
                scope.push("({r}.only_for IS NULL OR {r}.only_for=g.actor)".into());
            }
            if scope.is_empty() {
                scope.push("true".into());
            }
            let scope = scope.join(" AND ");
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
                    format!("SELECT {select} FROM {grant}, {scoped} AND r.id=$5::uuid"),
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
                            FROM {grant}, {scoped} AND r.id=ANY($5::uuid[]) ORDER BY r.sort_key,r.id"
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
        let mut contracts = M::Command::contracts()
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
        Ok(Self {
            updates,
            counts: M::COUNTS,
            sources,
            atoms,
            atom_grants,
            step_graphs,
            enums,
            resource: M::NAME,
            schema: M::SCHEMA,
            triggers: M::TRIGGERS,
            calculations: calculations::<M>()?,
            workspace: M::SECTION,
            collection,
            actions: M::Command::NAMES,
            command_schema: M::command_schema(),
            contracts,
            identities,
            views: seen.into_iter().collect(),
            relations: serde_json::to_value(M::READ)?,
            frame,
            details,
            lists,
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

    pub(super) async fn catalog(&self) -> Result<(serde_json::Value, bool), Error> {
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
        let mut properties = properties::inspect(&tx, &self.contracts).await?;
        for trigger in self.triggers {
            trigger.check(&tx).await?;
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
            if !self.atoms.is_empty() {
                let known: std::collections::BTreeMap<String, String> = tx
                    .query("SELECT atom, rule FROM c1_known_atoms", &[])
                    .await?
                    .into_iter()
                    .map(|r| (r.get(0), r.get(1)))
                    .collect();
                for atom in &self.atoms {
                    let Some(db_rule) = known.get(atom) else {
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
                }
            }
            tx.prepare(&self.frame).await?;
            for sql in &self.details {
                tx.prepare(sql).await?;
            }
            for (_, sql) in &self.lists {
                tx.prepare(sql).await?;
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
}
