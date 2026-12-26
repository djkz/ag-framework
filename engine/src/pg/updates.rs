//! What a change means for an open book. The catalog says which columns of
//! which tables each list reads, so nobody declares it and nothing is guessed.
use super::*;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Typed row from `catalog.sql` (zero `serde_json::Value` parsing).
#[derive(Serialize)]
pub(super) struct CatalogRoute {
    pub root: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wake: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub follow: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap: Option<String>,
}

/// How a list follows one of the tables it reads.
#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Follow {
    /// The list shows this table. A change is one row of the list.
    Row,
    /// The list's own table belongs to this one. A new or deleted parent has no
    /// rows of its own here, so only a change to it matters.
    Parent,
    /// Anything else, such as a total: read the list again.
    List,
    /// A fact outside every list. Read the book again.
    Book,
    /// The same, but only for the signed-in person's own row.
    Viewer,
    /// Another workspace's row, shown through a connection. Read the list again.
    Connected,
    /// A scoped on-demand view. Holds zero rows in Watch<M> RAM; emits relation name in `touched`.
    Touched,
}
struct Route {
    list: &'static str,
    follow: Follow,
    columns: BTreeSet<String>,
}
/// What has to be read, by list.
#[derive(Default)]
pub(super) struct Needs {
    pub lists: BTreeSet<&'static str>,
    pub rows: BTreeMap<&'static str, BTreeSet<Uuid>>,
    pub touched: BTreeSet<&'static str>,
}

pub(super) struct Reads {
    pub whole: String,
    /// The same list restricted to some keys.
    pub some: String,
    /// Without this permission the list is empty.
    pub requires: Option<String>,
}
/// What a changed table means, by table.
type Routes = BTreeMap<String, Vec<Route>>;
#[derive(Default)]
struct Registered {
    own: Routes,
    /// By connection, such as `shops.seller`: what a change at its other end means.
    connected: BTreeMap<String, Routes>,
    notes: String,
    heard: Option<String>,
}
#[derive(Default)]
pub(super) struct Updates {
    pub reads: BTreeMap<&'static str, Reads>,
    /// Scoped on-demand views (relation -> optional required atom). Never materialized in RAM.
    pub scoped: BTreeMap<&'static str, Option<String>>,
    /// Blob-only read views (`read_{relation}`), excluded from Follow::Book.
    pub blob_views: BTreeSet<String>,
    registered: std::sync::OnceLock<Registered>,
}
const UNSEEN: &str = "xid>=pg_snapshot_xmin(($2::text)::pg_snapshot)
                   AND NOT pg_visible_in_snapshot(xid,($2::text)::pg_snapshot)";

impl Updates {
    pub fn register(
        &self,
        routes: &[CatalogRoute],
        whose: &BTreeMap<String, whose::Whose>,
    ) -> Result<(), Error> {
        let mut plan = Routes::new();
        let mut connected = BTreeMap::<String, Routes>::new();
        // The reader's own notes carry the row. A connection only needs the table.
        let mut notes = format!(
            "SELECT DISTINCT source,id,columns,NULL::text FROM c1_log WHERE scope=$1 AND {UNSEEN}"
        );
        let mut heard = vec![];
        for way in whose.values().flat_map(|w| &w.crossings) {
            let (table, column) = (
                reader::identifier(&way.table)?,
                reader::identifier(&way.column)?,
            );
            let name = format!("{table}.{column}");
            if connected.contains_key(&name) {
                continue;
            }
            let other = format!("SELECT {column} FROM {table} WHERE target_id=$1");
            notes.push_str(&format!(
                " UNION ALL SELECT DISTINCT source,NULL::uuid,columns,'{name}' FROM c1_log WHERE scope IN ({other}) AND {UNSEEN}"
            ));
            heard.push(other);
            connected.insert(name, Routes::new());
        }
        for route in routes {
            let root = route.root.as_str();
            let source = route.source.as_deref().unwrap_or_default();
            let columns: BTreeSet<String> = route.columns.iter().cloned().collect();
            let mounted = root
                .strip_prefix("read_")
                .and_then(|name| self.reads.get_key_value(name));
            let scoped = root
                .strip_prefix("read_")
                .and_then(|name| self.scoped.get_key_value(name));
            let blob_only = mounted.is_none() && scoped.is_none() && self.blob_views.contains(root);
            let empty = whose::Whose::default();
            let view = whose.get(root).unwrap_or(&empty);
            for way in view.crossings.iter().filter(|w| w.sources.contains(source)) {
                let name = format!("{}.{}", way.table, way.column);
                let routes = connected.get_mut(&name).ok_or("Unknown connection")?;
                if let Some((&rel, _)) = scoped {
                    routes.entry(source.to_owned()).or_default().push(Route {
                        list: rel,
                        follow: Follow::Touched,
                        columns: columns.clone(),
                    });
                } else if !blob_only {
                    routes.entry(source.to_owned()).or_default().push(Route {
                        list: mounted.map_or("", |(list, _)| list),
                        follow: if mounted.is_some() {
                            Follow::Connected
                        } else {
                            Follow::Book
                        },
                        columns: columns.clone(),
                    });
                }
            }
            if view.elsewhere.contains(source) || blob_only {
                continue;
            }
            let entry = plan.entry(source.to_owned()).or_default();
            if let Some((&list, _)) = mounted {
                let follow = match route.follow.as_deref().unwrap_or_default() {
                    "row" => Follow::Row,
                    "parent" => Follow::Parent,
                    _ => Follow::List,
                };
                entry.push(Route {
                    list,
                    follow,
                    columns,
                });
            } else if let Some((&rel, _)) = scoped {
                entry.push(Route {
                    list: rel,
                    follow: Follow::Touched,
                    columns,
                });
            } else if !matches!(
                source,
                "sessions"
                    | "access"
                    | "access_atoms"
                    | "timed_grants"
                    | "target_features"
                    | "groups"
                    | "group_members"
                    | "roles"
                    | "role_atoms"
                    | "user_roles"
                    | "access_group_atoms"
            ) {
                // Authority is read with every update. The rest is the page's frame.
                entry.push(Route {
                    list: "",
                    follow: if source == "actors" {
                        Follow::Viewer
                    } else {
                        Follow::Book
                    },
                    columns,
                });
            }
        }
        self.registered
            .set(Registered {
                own: plan,
                connected,
                notes,
                heard: (!heard.is_empty()).then(|| heard.join(" UNION ")),
            })
            .map_err(|_| "Catalog registered twice".into())
    }

    /// For Oracle: what a change to each table makes an open page read.
    pub fn report(&self) -> BTreeMap<&str, BTreeMap<&str, Follow>> {
        let mut all = BTreeMap::<_, BTreeMap<_, _>>::new();
        let known = self.registered.get();
        let across = known.into_iter().flat_map(|r| r.connected.values());
        for (source, routes) in across.chain(known.map(|r| &r.own)).flatten() {
            for route in routes.iter().filter(|r| !r.list.is_empty()) {
                all.entry(source.as_str())
                    .or_default()
                    .insert(route.list, route.follow);
            }
        }
        all
    }

    /// The workspaces this one shows something of. A page waits for them as well.
    pub async fn heard(&self, tx: &Db<'_>, target: Uuid) -> Result<BTreeSet<Uuid>, Error> {
        let known = self.registered.get().ok_or("Catalog not registered")?;
        let Some(sql) = &known.heard else {
            return Ok(BTreeSet::new());
        };
        let rows = tx.query(sql, &[&target]).await?;
        Ok(rows.iter().filter_map(|r| r.get(0)).collect())
    }

    /// None when the whole book is needed.
    pub async fn since(
        &self,
        tx: &Db<'_>,
        s: &Session,
        seen: &str,
    ) -> Result<Option<Needs>, Error> {
        let known = self.registered.get().ok_or("Catalog not registered")?;
        let mut needs = Needs::default();
        // Commit order does not matter: a note counts if the last read could not see it.
        for note in tx.query(&known.notes, &[&s.scope.target, &seen]).await? {
            let source: String = note.get(0);
            let id: Option<Uuid> = note.get(1);
            let columns: Option<Vec<String>> = note.get(2);
            let routes = match note.get::<_, Option<&str>>(3) {
                None => &known.own,
                Some(way) => known.connected.get(way).ok_or("Unknown connection")?,
            };
            // A table no list reads changes nothing here. Startup checked them all.
            for route in routes.get(&source).into_iter().flatten() {
                if let Some(changed) = &columns
                    && !changed.iter().any(|c| route.columns.contains(c))
                {
                    continue;
                }
                let requires = self
                    .reads
                    .get(route.list)
                    .and_then(|r| r.requires.as_ref())
                    .or_else(|| self.scoped.get(route.list).and_then(|r| r.as_ref()));
                if requires.is_some_and(|atom| !s.holds(atom)) {
                    continue;
                }
                match (route.follow, id) {
                    (Follow::Row, Some(id)) => {
                        needs.rows.entry(route.list).or_default().insert(id);
                    }
                    (Follow::Touched, _) => {
                        needs.touched.insert(route.list);
                    }
                    (Follow::Parent, Some(_)) if columns.is_none() => (),
                    (Follow::Viewer, Some(id)) if id != s.scope.actor => (),
                    (Follow::Book | Follow::Viewer, _) => return Ok(None),
                    _ => {
                        needs.lists.insert(route.list);
                    }
                }
            }
        }
        needs.rows.retain(|list, _| !needs.lists.contains(list));
        Ok(Some(needs))
    }

    pub async fn apply<M: Store + Screen>(
        &self,
        tx: &Db<'_>,
        s: &Session,
        model: &M,
        needs: &Needs,
        aside: &mut crate::Aside,
    ) -> Result<Option<(M, Vec<RowEdit>)>, Error> {
        let mut next = model.clone();
        let mut edits = vec![];
        let (target, actor) = (&s.scope.target, &s.scope.actor);
        for list in &needs.lists {
            let fetched = tx
                .query(
                    &self.reads[list].whole,
                    &[target, actor, &s.whole_atoms, &s.own_atoms, &s.group_owners],
                )
                .await?;
            let mut items = Vec::with_capacity(fetched.len());
            for row in &fetched {
                items.push(codec::row_to_json(row, 0)?);
            }
            let mut rows = Value::Array(items);
            aside.sift::<M>(list, &mut rows)?;
            next.replace_rows(list, rows)?;
        }
        if model.changes(&next, None, &mut edits).is_none() {
            return Ok(None);
        }
        for (list, ids) in &needs.rows {
            let keys: Vec<_> = ids.iter().copied().collect();
            for id in ids {
                aside.seen(list, Some(*id));
            }
            let mut rows = vec![];
            for row in tx
                .query(
                    &self.reads[list].some,
                    &[
                        target,
                        actor,
                        &s.whole_atoms,
                        &s.own_atoms,
                        &s.group_owners,
                        &keys,
                    ],
                )
                .await?
            {
                let obj = codec::row_to_json(&row, 2)?;
                if let Some(sent) = aside.fits::<M>(list, obj)? {
                    rows.push((row.try_get(0)?, row.try_get(1)?, sent));
                }
            }
            let Some(edit) = place(list, ids, rows, |key| model.position(list, key)) else {
                return Ok(None);
            };
            if edit.remove.is_empty() && edit.put.is_empty() {
                continue;
            }
            if next.apply_rows(edit.clone()).is_none() {
                return Ok(None);
            }
            edits.push(edit);
        }
        Ok(Some((next, edits)))
    }
}

/// Turn the rows as they are now, each with the key just before it, into an
/// edit of the held list. The other rows of the list are never read.
fn place(
    list: &str,
    asked: &BTreeSet<Uuid>,
    rows: Vec<(Uuid, Option<Uuid>, Value)>,
    held: impl Fn(Uuid) -> Option<usize>,
) -> Option<RowEdit> {
    let mut moved: Vec<_> = asked.iter().filter_map(|&id| held(id)).collect();
    moved.sort_unstable();
    let gone = |id: &&Uuid| held(**id).is_some() && !rows.iter().any(|(k, ..)| k == *id);
    let remove = asked.iter().filter(gone).map(Uuid::to_string).collect();
    let mut put = vec![];
    let mut last = None;
    for (n, (id, before, row)) in rows.into_iter().enumerate() {
        let at = match before {
            None if n == 0 => 0,
            None => return None,
            Some(key) if last.is_some_and(|(prior, _)| prior == key) => last?.1 + 1,
            Some(key) if asked.contains(&key) => return None,
            Some(key) => {
                let old = held(key)?;
                old - moved.partition_point(|&at| at < old) + 1 + n
            }
        };
        last = Some((id, at));
        put.push((at, row));
    }
    Some(RowEdit {
        target: None,
        relation: list.into(),
        remove,
        put,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Every small book, every change of up to three rows: the edit must turn
    /// the old list into the new one.
    #[test]
    fn a_row_lands_where_the_database_sorts_it() {
        #[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
        struct Row {
            id: Uuid,
            rank: u8,
        }
        impl Keyed for Row {
            type Step = ();
            type Key = Uuid;
            fn key(&self) -> Uuid {
                self.id
            }
        }
        let id = |n: usize| Uuid::from_u128(n as u128 + 1);
        // Four keys, each absent or at one of three ranks. Ties fall to the key.
        let book = |code: usize| {
            let mut rows: Vec<_> = (0..4)
                .filter_map(|n| match code / 4usize.pow(n as u32) % 4 {
                    0 => None,
                    rank => Some(Row {
                        id: id(n),
                        rank: rank as u8,
                    }),
                })
                .collect();
            rows.sort_by_key(|r| (r.rank, r.id));
            rows
        };
        let mut tried = 0;
        for old in 0..256 {
            for new in 0..256 {
                let (was, now) = (book(old), book(new));
                let asked: BTreeSet<_> = (0..4)
                    .map(id)
                    .filter(|k| was.iter().find(|r| r.id == *k) != now.iter().find(|r| r.id == *k))
                    .collect();
                if asked.len() > 3 {
                    continue;
                }
                let rows = now
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| asked.contains(&r.id))
                    .map(|(i, r)| (r.id, i.checked_sub(1).map(|i| now[i].id), json!(r)))
                    .collect();
                let edit = place("rows", &asked, rows, |k| was.iter().position(|r| r.id == k));
                let mut held: Rows<Row> = serde_json::from_value(json!(was)).unwrap();
                edit.unwrap().update(&mut held).unwrap();
                assert_eq!(held.iter().cloned().collect::<Vec<_>>(), now);
                tried += 1;
            }
        }
        assert!(tried > 10_000);
    }
}
