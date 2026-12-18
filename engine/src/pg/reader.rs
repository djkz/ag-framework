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
    resource: &'static str,
    views: Vec<String>,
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
impl Plan {
    pub fn compile<M: Store + Screen>() -> Result<Self, Error> {
        let mut seen = BTreeSet::new();
        let mut parts = Vec::new();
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
            let source = format!("FROM {view} r WHERE r.target_id=g.target AND {scope}");
            let data = format!("(to_jsonb(r) - 'target_id' - 'owner_id' - 'sort_key'){extra}");
            parts.push(match relation {
                Relation::Detail(_) => format!("(SELECT {data} {source})"),
                _ => format!("jsonb_build_object('{name}',(SELECT coalesce(jsonb_agg({data} ORDER BY r.sort_key,r.id),'[]') {source}))"),
            });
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
        roots.extend(["targets", "signed_in", "access", "timed_grants"].map(String::from));
        let mut routes = vec![];
        let mut covered = true;
        for row in tx.query(include_str!("catalog.sql"), &[&roots]).await? {
            covered &= row.try_get::<_, bool>(1)?;
            routes.push(row.try_get::<_, serde_json::Value>(0)?);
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
