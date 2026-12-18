//! Compare typed, admitted rows to independent fixture facts. Only the named
//! relations and properties are claimed. Each named relation is a complete set.
use crate::{Resident, Screen};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

fn index<'a>(rows: &'a Value, at: &str) -> Result<BTreeMap<&'a str, &'a Value>, String> {
    let mut result = BTreeMap::new();
    for row in rows
        .as_array()
        .ok_or_else(|| format!("{at}: expected rows"))?
    {
        let id = row["id"]
            .as_str()
            .ok_or_else(|| format!("{at}: expected a row id"))?;
        if result.insert(id, row).is_some() {
            return Err(format!("{at}/{id}: duplicate"));
        }
    }
    Ok(result)
}

pub(super) fn compare<M: Screen>(
    resident: &Resident<M>,
    expected: &Value,
) -> Result<Value, String> {
    let Resident::Collection(records) = resident else {
        return Err("Witness requires a collection".into());
    };
    let expected = expected.as_object().ok_or("Missing expected workspaces")?;
    let actual: BTreeMap<_, _> = records
        .iter()
        .map(|w| (w.target.to_string(), &w.model))
        .collect();
    for target in expected.keys() {
        if !actual.contains_key(target) {
            return Err(format!("Missing workspace {target}"));
        }
    }
    let mut checked = Vec::new();
    for (target, model) in actual {
        let facts = expected
            .get(&target)
            .ok_or_else(|| format!("Unexpected workspace {target}"))?
            .as_object()
            .filter(|f| !f.is_empty())
            .ok_or("Expected named relations")?;
        let data = json!(model);
        for (name, rows) in facts {
            let at = format!("{target}/{name}");
            let want = index(rows, &at)?;
            let got = index(&data[name], &at)?;
            let mut fields = BTreeSet::new();
            for (id, row) in &want {
                let record = got.get(id).ok_or_else(|| format!("{at}/{id}: missing"))?;
                for (key, value) in row.as_object().ok_or("Expected object")? {
                    if record.get(key) != Some(value) {
                        return Err(format!("{at}/{id}/{key}: mismatch"));
                    }
                    fields.insert(key);
                }
            }
            if let Some(id) = got.keys().find(|id| !want.contains_key(*id)) {
                return Err(format!("{at}/{id}: unexpected"));
            }
            checked.push(
                json!({"target":target,"relation":name,"rows":got.len(),"comparisons":fields}),
            );
        }
    }
    Ok(Value::Array(checked))
}
