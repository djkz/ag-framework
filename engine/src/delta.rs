//! Only diff already-authorized rows. A metadata, permission or scope change
//! always starts a new snapshot. No positional edits across a changed base.
use crate::*;
use serde_json::Value;
use std::collections::BTreeMap;
#[cfg(any(test, target_arch = "wasm32"))]
use std::collections::BTreeSet;

#[derive(Serialize, Deserialize)]
pub(crate) struct Edit {
    target: Option<Uuid>,
    relation: String,
    remove: Vec<String>,
    put: Vec<(usize, Value)>,
}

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
    Some(edits)
}

#[cfg(any(test, target_arch = "wasm32"))]
fn patch(model: &mut Value, edit: Edit) -> Option<()> {
    let rows = model.get_mut(&edit.relation)?.as_array_mut()?;
    let mut touched: BTreeSet<_> = edit.remove.iter().map(String::as_str).collect();
    for (_, row) in &edit.put {
        if !touched.insert(id(row)?) {
            return None;
        }
    }
    let mut removed: BTreeSet<_> = edit.remove.iter().map(String::as_str).collect();
    rows.retain(|r| {
        let Some(key) = id(r) else { return true };
        removed.remove(key);
        !touched.contains(key)
    });
    if !removed.is_empty() {
        return None;
    }
    let mut retained = std::mem::take(rows).into_iter();
    let mut put = edit.put.into_iter().peekable();
    for index in 0..retained.len() + put.len() {
        if put.peek().is_some_and(|(at, _)| *at == index) {
            rows.push(put.next()?.1)
        } else {
            rows.push(retained.next()?)
        }
    }
    if put.next().is_some() {
        return None;
    }
    Some(())
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn apply<M: Wire>(model: &M, edits: Vec<Edit>) -> Option<M> {
    let mut next = serde_json::to_value(model).ok()?;
    for edit in edits {
        patch(&mut next, edit)?
    }
    serde_json::from_value(next).ok()
}
#[cfg(target_arch = "wasm32")]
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
        assert_eq!(apply(&start, edits), Some(end.clone()));
        for invalid in [
            json!({"items":[],"permission":false}),
            json!({"items":[{"id":"c"},{"id":"a"}],"permission":true}),
            json!({"items":[{"id":"c"},{"id":"c"}],"permission":true}),
        ] {
            assert!(changes(None, &start, &invalid, &mut vec![]).is_none());
        }
    }
}
