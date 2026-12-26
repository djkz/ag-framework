//! Exercise the browser's patch path natively. Compare after every batch,
//! including derived indexes that are never serialized on the wire.
use crate::{Answer, Dispatch, Outcome, Projection, Refresh, RequestId, Resident, Screen, Uuid};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
#[allow(clippy::large_enum_variant)]
enum Replay<M> {
    Crash { crash: super::crash::Crash },
    Return { navigation: Return },
    Changes(Trace<M>),
}

// A stable list should return to the same row on the first visible frame.
// A native transition already owns the animation for that traversal.
#[derive(Deserialize)]
struct Return {
    index: String,
    returned: String,
    key: String,
    y: f64,
    frames: Vec<Frame>,
    routes: usize,
    native: bool,
    animations: usize,
}
#[derive(Deserialize)]
struct Frame {
    y: f64,
    focus: Option<String>,
}

impl Return {
    fn verify(self) -> Result<Value, String> {
        if self.index != self.returned || self.routes != 1 {
            return Err("Back must restore the original index in one route change".into());
        }
        if self.animations > usize::from(!self.native) {
            return Err("Back ran competing visual transitions".into());
        }
        if self.key.is_empty() || self.frames.len() < 2 {
            return Err("Back needs a row and consecutive list frames".into());
        }
        for (i, frame) in self.frames.iter().enumerate() {
            if (frame.y - self.y).abs() > 1. || frame.focus.as_ref() != Some(&self.key) {
                return Err(format!(
                    "Back frame {}: expected row focus at y={}, observed y={} (focused={})",
                    i + 1,
                    self.y,
                    frame.y,
                    frame.focus.as_ref() == Some(&self.key)
                ));
            }
        }
        Ok(json!({"coverage":"return","frames":self.frames.len(),"native":self.native}))
    }
}

#[derive(Deserialize)]
struct Trace<M> {
    initial: Refresh<Projection<M>>,
    steps: Vec<Step<M>>,
    delivery: Option<Delivery>,
}

// Evidence for a single replayed submission, independent of stream ordering.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Delivery {
    command: Value,
    request: RequestId,
    first: Answer<Value, Value>,
    retry: Answer<Value, Value>,
}
impl Delivery {
    fn verify(self) -> Result<(Value, Uuid, Option<i32>), String> {
        if self.first.id != self.request || self.retry.id != self.request {
            return Err("Receipt answered a different request".into());
        }
        match (self.first.outcome, self.retry.outcome) {
            (
                Outcome::Committed {
                    receipt: a,
                    version: va,
                    ..
                },
                Outcome::Committed {
                    receipt: b,
                    version: vb,
                    ..
                },
            ) if a == b && va == vb => Ok((self.command, a, va)),
            (Outcome::Committed { .. }, _) => {
                Err("Retry did not return the original committed receipt".into())
            }
            _ => Err("Expected a committed request before retry".into()),
        }
    }
}
#[derive(Deserialize)]
struct Step<M> {
    event: Refresh<Projection<M>>,
    expected: Projection<M>,
}

pub(crate) fn replay<M: Screen>() -> Result<Value, String> {
    let replay: Replay<M> = serde_json::from_reader(std::io::stdin()).map_err(|e| e.to_string())?;
    let Trace {
        initial,
        steps,
        delivery,
    } = match replay {
        Replay::Crash { crash } => return crash.diagnose::<M>(),
        Replay::Return { navigation } => return navigation.verify(),
        Replay::Changes(trace) => trace,
    };
    let retried = delivery.is_some();
    let Refresh::Snapshot { data, mut revision } = initial else {
        return Err("Expected initial snapshot".into());
    };
    if steps.is_empty() {
        return Err("No changes supplied".into());
    }
    let expected = if let Some(delivery) = delivery {
        let (raw, receipt, version) = delivery.verify()?;
        let Projection::One(model) = &data.model else {
            return Err("Delivery replay needs a single source workspace".into());
        };
        let command: M::Command = serde_json::from_value(raw).map_err(|e| e.to_string())?;
        if !model.page().forms().any(|(_, form)| form.matches(&command)) {
            return Err("Command was not bound to the original page".into());
        }
        let mut change = command
            .action()
            .propose(model)
            .map_err(|_| "Command was not allowed in the original snapshot")?;
        if let Some(version) = version {
            M::Command::wrote(&mut change, version);
        }
        if M::Command::observe(&change, model, receipt) != crate::Observation::Waiting {
            return Err("Receipt did not start from an uncommitted change".into());
        }
        Some((change, receipt))
    } else {
        None
    };
    let target = matches!(&data.model, Projection::One(_)).then_some(Uuid::nil());
    let mut current = Resident::load(data.model, target)?;
    let mut report = vec![];
    for (i, step) in steps.into_iter().enumerate() {
        let n = i + 1;
        let Refresh::Delta {
            base,
            revision: next,
            edits,
            ..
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
    if let Some((change, receipt)) = expected
        && !matches!(&current, Resident::One(source) if M::Command::observe(&change,&source.model,receipt) == crate::Observation::Applied)
    {
        return Err("Final read does not demonstrate the requested change".into());
    }
    Ok(
        json!({"resource":M::NAME,"coverage":"replay","steps":report,"same_receipt":retried.then_some(true),"effect":retried.then_some("applied")}),
    )
}
