//! Exercise the browser's patch path natively. Compare after every batch,
//! including derived indexes that are never serialized on the wire.
use crate::{Projection, Refresh, Resident, Screen, Uuid};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Trace<M> {
    initial: Refresh<Projection<M>>,
    steps: Vec<Step<M>>,
}
#[derive(Deserialize)]
struct Step<M> {
    event: Refresh<Projection<M>>,
    expected: Projection<M>,
}

pub(crate) fn replay<M: Screen>() -> Result<Value, String> {
    let Trace { initial, steps }: Trace<M> =
        serde_json::from_reader(std::io::stdin()).map_err(|e| e.to_string())?;
    let Refresh::Snapshot { data, mut revision } = initial else {
        return Err("Expected initial snapshot".into());
    };
    if steps.is_empty() {
        return Err("No changes supplied".into());
    }
    let target = matches!(&data.model, Projection::One(_)).then_some(Uuid::nil());
    let mut current = Resident::load(data.model, target)?;
    let mut report = vec![];
    for (i, step) in steps.into_iter().enumerate() {
        let n = i + 1;
        let Refresh::Delta {
            base,
            revision: next,
            edits,
        } = step.event
        else {
            return Err(format!("Step {n}: begin a new trace after a scope reset"));
        };
        if base != revision || base == next {
            return Err(format!("Step {n}: revision gap"));
        }
        let changed = edits
            .iter()
            .map(|e| json!({"relation":e.relation,"put":e.put.len(),"remove":e.remove.len()}))
            .collect::<Vec<_>>();
        if !edits.is_empty() {
            current = current
                .updated(edits)
                .ok_or_else(|| format!("Step {n}: inadmissible edits"))?;
        }
        let fresh = Resident::load(step.expected, target).map_err(|e| format!("Step {n}: {e}"))?;
        if current != fresh {
            return Err(format!(
                "Step {n}: incremental state or index differs from fresh read"
            ));
        }
        report.push(json!({"step":n,"changed":changed}));
        revision = next;
    }
    Ok(json!({"resource":M::NAME,"coverage":"replay","steps":report}))
}
