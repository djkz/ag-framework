//! Only diff already-authorized rows. A metadata, permission or scope change
//! always starts a new snapshot. No positional edits across a changed base.
use crate::*;
use serde_json::Value;
use std::collections::BTreeMap;
// Implemented by the derive. The feature never matches relation names.
pub trait Replicated {
    #[doc(hidden)]
    fn apply_rows(&mut self, edit: Edit) -> Option<()>;
    #[doc(hidden)]
    const ROWS: &'static [&'static str];
    #[doc(hidden)]
    const CALCULATIONS: &'static [(&'static str, &'static [crate::Calculation])] = &[];
    #[doc(hidden)]
    const COUNTS: &'static [crate::TargetCount] = &[];
    #[doc(hidden)]
    fn check_counts(&self) -> Result<(), &'static str>;
}

#[derive(Serialize, Deserialize)]
#[doc(hidden)]
pub struct Edit {
    target: Option<Uuid>,
    pub relation: String,
    pub(crate) remove: Vec<String>,
    pub(crate) put: Vec<(usize, Value)>,
}

#[cfg(not(target_arch = "wasm32"))]
fn id(row: &Value) -> Option<&str> {
    row.get("id")?.as_str()
}

#[cfg(not(target_arch = "wasm32"))]
fn index(rows: &[Value]) -> Option<BTreeMap<&str, &Value>> {
    let items = rows
        .iter()
        .map(|r| Some((id(r)?, r)))
        .collect::<Option<BTreeMap<_, _>>>()?;
    (items.len() == rows.len()).then_some(items)
}

#[cfg(not(target_arch = "wasm32"))]
fn changes(target: Option<Uuid>, old: &Value, next: &Value, edits: &mut Vec<Edit>) -> Option<()> {
    let old = old.as_object()?;
    let next = next.as_object()?;
    if old.len() != next.len() {
        return None;
    }
    for (relation, value) in next {
        let previous = old.get(relation)?;
        if previous == value {
            continue;
        }
        // A scalar change requires a new projection, including new grants.
        let before = previous.as_array()?;
        let after = value.as_array()?;
        let rows = index(before)?;
        let now = index(after)?;
        let remove = rows
            .keys()
            .filter(|k| !now.contains_key(*k))
            .map(|k| k.to_string())
            .collect();
        let mut put = vec![];
        let mut retained = vec![];
        for (position, row) in after.iter().enumerate() {
            let key = id(row)?;
            if rows.get(key) == Some(&row) {
                retained.push(key)
            } else {
                put.push((position, row.clone()))
            }
        }
        // Preserve query order without shipping the keys of unchanged rows.
        if !before
            .iter()
            .filter(|r| now.get(id(r).unwrap()) == Some(r))
            .filter_map(id)
            .eq(retained)
        {
            return None;
        }
        edits.push(Edit {
            target,
            relation: relation.clone(),
            remove,
            put,
        });
    }
    Some(())
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn between<M: Screen>(
    old: &Snapshot<Projection<M>>,
    next: &Snapshot<Projection<M>>,
) -> Option<Vec<Edit>> {
    if old.session != next.session {
        return None;
    }
    let mut edits = vec![];
    match (&old.model, &next.model) {
        (Projection::One(a), Projection::One(b)) => {
            if a != b {
                changes(
                    None,
                    &serde_json::to_value(a).ok()?,
                    &serde_json::to_value(b).ok()?,
                    &mut edits,
                )?
            }
        }
        (Projection::Across { workspaces: a }, Projection::Across { workspaces: b })
            if a.len() == b.len() =>
        {
            for (left, right) in a.iter().zip(b) {
                if left.target != right.target {
                    return None;
                }
                if left.model != right.model {
                    changes(
                        Some(left.target),
                        &serde_json::to_value(&left.model).ok()?,
                        &serde_json::to_value(&right.model).ok()?,
                        &mut edits,
                    )?
                }
            }
        }
        _ => return None,
    }
    edits
        .iter()
        .all(|e| M::ROWS.contains(&e.relation.as_str()))
        .then_some(edits)
}

pub(crate) fn apply<M: Wire + Replicated>(model: &M, edits: Vec<Edit>) -> Option<M> {
    let mut next = model.clone();
    let mut seen = std::collections::BTreeSet::new();
    for edit in edits {
        if !seen.insert(edit.relation.clone()) {
            return None;
        }
        next.apply_rows(edit)?;
    }
    Some(next)
}
pub(crate) fn by_target(edits: Vec<Edit>) -> BTreeMap<Option<Uuid>, Vec<Edit>> {
    let mut by = BTreeMap::<_, Vec<_>>::new();
    for edit in edits {
        by.entry(edit.target).or_default().push(edit)
    }
    by
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn keeps_query_order_and_rejects_changes_outside_the_relation() {
        let start = json!({"items":[{"id":"a"},{"id":"b"},{"id":"c"}],"permission":true});
        let end = json!({"items":[{"id":"d"},{"id":"b"},{"id":"a","done":true}],"permission":true});
        let mut edits = vec![];
        changes(None, &start, &end, &mut edits).unwrap();
        assert_eq!(edits[0].put.len(), 2);
        assert_eq!(edits[0].remove, ["c"]);
        for invalid in [
            json!({"items":[],"permission":false}),
            json!({"items":[{"id":"c"},{"id":"a"}],"permission":true}),
            json!({"items":[{"id":"c"},{"id":"c"}],"permission":true}),
        ] {
            assert!(changes(None, &start, &invalid, &mut vec![]).is_none());
        }
    }
    #[derive(PartialEq, Serialize, Deserialize)]
    struct Item {
        id: Uuid,
        #[serde(default)]
        owner: u32,
    }
    use std::sync::atomic::{AtomicUsize, Ordering};
    static EVALUATIONS: AtomicUsize = AtomicUsize::new(0);
    static COPIES: AtomicUsize = AtomicUsize::new(0);
    impl Clone for Item {
        fn clone(&self) -> Self {
            COPIES.fetch_add(1, Ordering::Relaxed);
            Self {
                id: self.id,
                owner: self.owner,
            }
        }
    }
    impl Keyed for Item {
        type Key = Uuid;
        fn key(&self) -> Uuid {
            self.id
        }
    }
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    struct Holder(u32);
    impl Membership<Item> for Holder {
        fn group(row: &Item) -> Option<Self> {
            EVALUATIONS.fetch_add(1, Ordering::Relaxed);
            (row.owner != 0).then_some(Holder(row.owner))
        }
    }

    #[test]
    fn only_modified_members_change_groups() {
        let mut values: Vec<_> = (0..2003)
            .map(|n| json!({"id":Uuid::from_u128(n),"owner":1}))
            .collect();
        let mut rows: Rows<Item, Holder> = serde_json::from_value(json!(&values)).unwrap();
        let original = rows.clone();
        assert_eq!(EVALUATIONS.swap(0, Ordering::Relaxed), 2003);
        for _ in 0..100 {
            assert_eq!(rows.count(Holder(1)), 2003);
        }
        assert_eq!(EVALUATIONS.load(Ordering::Relaxed), 0);
        COPIES.store(0, Ordering::Relaxed);
        values[1000]["owner"] = json!(2);
        let edit = |v| serde_json::from_value::<Edit>(v).unwrap();
        edit(json!({"target":null,"relation":"items","remove":[],"put":[[1000,&values[1000]]]}))
            .update(&mut rows)
            .unwrap();
        let calls = EVALUATIONS.swap(0, Ordering::Relaxed);
        let copied = COPIES.load(Ordering::Relaxed);
        println!(
            "2003 records, reassigned one: {calls} contributions evaluated, {copied} records cloned"
        );
        assert_eq!(calls, 2);
        assert!(copied <= 64);
        assert_eq!(original.count(Holder(2)), 0);
        assert_eq!(rows.count(Holder(1)), 2002);
        assert_eq!(rows.count(Holder(2)), 1);
        let fresh = |values: &Vec<Value>| {
            serde_json::from_value::<Rows<Item, Holder>>(json!(values)).unwrap()
        };
        assert!(rows == fresh(&values));
        // Remove the last match, swap positions and add a new match in a batch.
        values.remove(1000);
        values.insert(0, json!({"id":Uuid::from_u128(3000),"owner":3}));
        values.swap(1, 2);
        edit(json!({"target":null,"relation":"items","remove":[Uuid::from_u128(1000)],"put":[[0,&values[0]],[1,&values[1]],[2,&values[2]]]})).update(&mut rows).unwrap();
        assert!(rows == fresh(&values));
        assert_eq!(rows.count(Holder(2)), 0);
        assert_eq!(rows.count(Holder(3)), 1);
        assert!(edit(json!({"target":null,"relation":"items","remove":[Uuid::from_u128(3000)],"put":[[0,&values[0]]]})).update(&mut rows).is_none());
        assert!(rows == fresh(&values));
    }
}
