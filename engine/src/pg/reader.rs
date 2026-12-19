//! Compile declared projections once. No subject, session or grant lives in the plan.
use super::*;
use std::collections::BTreeSet;

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation<A> {
    Detail(&'static str),
    List(&'static str),
    Owned(&'static str, A),
}

#[derive(Serialize)]
pub(super) struct Plan {
    calculations: Vec<ScalarSql>,
    pub(super) counts: &'static [TargetCount],
    resource: &'static str,
    views: Vec<String>,
    sources: std::collections::BTreeMap<&'static str, String>,
    workspace: &'static str,
    collection: Vec<&'static str>,
    actions: &'static [&'static str],
    pub(super) relations: serde_json::Value,
    pub(super) projection: String,
    pub(super) overview: Option<String>,
    pub(super) requires: Option<String>,
}
fn identifier(key: &str) -> Result<&str, Error> {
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
        let mut seen = BTreeSet::new();
        let mut missing: BTreeSet<_> = M::ROWS.iter().copied().collect();
        let mut parts = Vec::new();
        let mut sources = std::collections::BTreeMap::new();
        let mut outputs = BTreeSet::new();
        for c in M::COUNTS {
            if !outputs.insert((c.into, c.field))
                || !M::READ
                    .iter()
                    .any(|r| matches!(r,Relation::List(n) if *n==c.into))
                || !M::READ.iter().any(|r| match r {
                    Relation::Owned(n, atom) => {
                        *n == c.source && M::COLLECTION.is_none_or(|set| set.requires == *atom)
                    }
                    Relation::List(n) => *n == c.source,
                    _ => false,
                })
            {
                return Err(format!(
                    "Invalid count {}.{}: check mounts, duplicates and collection coverage",
                    c.into, c.field
                )
                .into());
            }
        }
        for relation in M::READ {
            let (name, scope, extra) = match relation {
                Relation::Detail(name) | Relation::List(name) => {
                    (*name, "r.owner_id IS NULL".to_string(), "")
                }
                Relation::Owned(name, atom) => {
                    let atom = serde_json::to_value(atom)?;
                    let key = identifier(atom.as_str().ok_or("Expected a unit permission atom")?)?;
                    let scope = format!(
                        "r.owner_id IS NOT NULL AND (r.owner_id=g.actor OR (g.permissions -> '{key}')='true'::jsonb)"
                    );
                    (
                        *name,
                        scope,
                        " || jsonb_build_object('mine',r.owner_id=g.actor)",
                    )
                }
            };
            identifier(name)?;
            let view = format!("read_{name}");
            if !seen.insert(view.clone())
                || matches!(name, "title" | "access" | "actor" | "workspaces")
            {
                return Err(format!("Reserved or duplicate read {name}").into());
            }
            // A detail merges scalar fields into the root. Only collection reads
            // populate the named Rows fields used by the replica.
            if !matches!(relation, Relation::Detail(_)) {
                missing.remove(name);
            }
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
            let source = format!("FROM {from} r WHERE r.target_id=g.target AND {scope}");
            let data = format!("(to_jsonb(r) - 'target_id' - 'owner_id' - 'sort_key'){extra}");
            parts.push(match relation {
                Relation::Detail(_) => format!("(SELECT {data} {source})"),
                _ => format!("jsonb_build_object('{name}',(SELECT coalesce(jsonb_agg({data} ORDER BY r.sort_key,r.id),'[]') {source}))"),
            });
        }
        if !missing.is_empty() {
            return Err(format!(
                "{}: missing collection read for replicated field(s) {} in Store::READ",
                M::NAME,
                missing.into_iter().collect::<Vec<_>>().join(", ")
            )
            .into());
        }
        parts.push(
            "jsonb_build_object('title',t.title,'actor',u.name,'access',g.permissions)".into(),
        );
        let body = format!(
            "SELECT {} FROM targets t JOIN actors u ON u.id=g.actor WHERE t.id=g.target",
            parts.join("\n || ")
        );
        let projection = format!(
            "SELECT ({body}) FROM (SELECT $1::uuid AS target, $2::uuid AS actor, $3::jsonb AS permissions) g"
        );
        let requires = M::COLLECTION
            .map(|o| -> Result<String, Error> {
                let atom = serde_json::to_value(o.requires)?;
                Ok(identifier(atom.as_str().ok_or("Expected a unit permission atom")?)?.to_owned())
            })
            .transpose()?;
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
        // One statement snapshots both authority and all relevant stamps.
        // The third argument is private subscription state, never a client input.
        let overview = requires.as_ref().map(|atom| format!(
            "WITH scopes AS MATERIALIZED (
               SELECT grants.*,
                 (permissions->'{atom}'='true'::jsonb) IS TRUE AS admitted,
                 jsonb_build_array(id,actor,permissions,local.stamp::text,shared.stamp::text) AS version
               FROM ({}) grants
               LEFT JOIN c1_stamps local ON local.scope=grants.target::text
               LEFT JOIN c1_stamps shared ON shared.scope='*'
             )
             SELECT g.*, CASE WHEN g.admitted AND g.version IS DISTINCT FROM ($3::jsonb -> g.target::text)
                 THEN ({body}) END AS model
             FROM scopes g ORDER BY g.title,g.target", workspace_grants()
        ));
        Ok(Self {
            resource: M::NAME,
            sources,
            counts: M::COUNTS,
            calculations: calculations::<M>()?,
            workspace: M::SECTION,
            collection,
            actions: M::Command::NAMES,
            views: seen.into_iter().collect(),
            relations: serde_json::to_value(M::READ)?,
            projection,
            overview,
            requires,
        })
    }

    pub(super) async fn catalog(&self) -> Result<(serde_json::Value, bool), Error> {
        let mut db = connect().await?;
        let tx = db.build_transaction().read_only(true).start().await?;
        let mut roots = self.views.clone();
        roots.extend(self.counts.iter().map(|c| c.source.to_owned()));
        roots.extend(["targets", "signed_in", "access", "timed_grants"].map(String::from));
        let mut routes = vec![];
        let mut covered = true;
        for row in tx.query(include_str!("catalog.sql"), &[&roots]).await? {
            covered &= row.try_get::<_, bool>(1)?;
            routes.push(row.try_get::<_, serde_json::Value>(0)?);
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
                routes.push(serde_json::json!({"root":count.into,"field": count.field,"gap":"count shadows an existing view column"}));
            }
            if !routes
                .iter()
                .any(|r| r["root"] == count.source && r["wake"] == count.scope)
            {
                covered = false;
                routes.push(serde_json::json!({"root":count.into,"source":count.source,"gap":"count scope does not match the database wake path"}));
            }
        }
        // Prepare the real query without executing it or disclosing an actor's rows.
        if covered {
            tx.prepare(&self.projection).await?;
            if let Some(sql) = &self.overview {
                tx.prepare(sql).await?;
            }
        }
        Ok((
            serde_json::json!({
                "resource": self.resource, "coverage":"catalog", "routes":routes,
                "overview_requires":self.requires,
                "calculations": self.calculations,
                "counts":self.counts,
                "reads": {
                    "one": self.workspace,
                    "across": self.collection,
                    "relations": self.relations,
                }
            }),
            covered,
        ))
    }
}
