//! Bounded counterexamples for a single offer. No absent edge implies independence.
use crate::{Dispatch, Screen, Uuid, offer};
use serde_json::{Value, json};

fn probe(value: &Value, path: &str, siblings: &[u64], visit: &mut impl FnMut(&str, Value)) {
    match value {
        Value::Object(fields) => {
            // Sibling values exercise thresholds such as active == units without knowing either name.
            let bounds: Vec<_> = fields.values().filter_map(Value::as_u64).take(8).collect();
            for (key, field) in fields {
                let key = key.replace('~', "~0").replace('/', "~1");
                probe(field, &format!("{path}/{key}"), &bounds, visit);
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                probe(item, &format!("{path}/{i}"), &[], visit);
            }
        }
        Value::Bool(b) => visit(path, json!(!b)),
        Value::String(s) => {
            // Probe identity separately from display text. An enum may reject the edit.
            let next = match Uuid::parse_str(s) {
                Ok(id) => json!(Uuid::from_u128(id.as_u128() ^ 1)),
                Err(_) => json!(format!("{s} (edited)")),
            };
            visit(path, next);
        }
        Value::Number(n) if n.is_u64() => {
            let mut candidates = vec![0, 1];
            candidates.extend_from_slice(siblings);
            candidates.sort_unstable();
            candidates.dedup();
            for candidate in candidates {
                if n.as_u64() != Some(candidate) {
                    visit(path, json!(candidate))
                }
            }
        }
        _ => {}
    }
}

fn rows<M: Screen>(model: &M, command: &M::Command) -> Vec<String> {
    model
        .page()
        .forms()
        .filter(|(_, form)| form.matches(command))
        .map(|(title, _)| title.to_owned())
        .collect()
}

mod crash;
mod replay;
mod witness;
pub(crate) use replay::replay;
pub(crate) fn inspect<M: Screen>(
    trace: bool,
    relations: &Value,
    witness: bool,
) -> Result<Value, String> {
    let mut input: Value = serde_json::from_reader(std::io::stdin()).map_err(|e| e.to_string())?;
    let expected = if witness {
        let expected = input["expected"].take();
        input = input["observed"].take();
        if !input.is_object() {
            return Err("Witness needs an observed collection".into());
        }
        Some(expected)
    } else {
        None
    };
    if trace && input.is_object() {
        // Deserialize the selected shape directly so a row error survives serde's untagged fallback.
        let data = if input.get("workspaces").is_some() {
            let workspaces = input["workspaces"]
                .as_array()
                .ok_or("Expected workspaces")?
                .iter()
                .enumerate()
                .map(|(i, w)| {
                    serde_json::from_value::<crate::Workspace<M>>(w.clone())
                        .map_err(|e| format!("workspaces/{i}: {e}"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            crate::Projection::Across { workspaces }
        } else {
            crate::Projection::One(serde_json::from_value::<M>(input).map_err(|e| e.to_string())?)
        };
        let one = matches!(data, crate::Projection::One(_));
        let resident = crate::Resident::load(data, one.then_some(Uuid::nil()))?;
        let checked = expected
            .map(|facts| witness::compare(&resident, &facts))
            .transpose()?;
        let contracts = M::Command::contracts();
        for c in &contracts {
            c.verify_input()?;
        }
        let mut views = Vec::new();
        for page in resident.pages() {
            let mut controls = Vec::new();
            for (row, form) in page.forms() {
                for at in &form.commands {
                    let model = resident
                        .resolve(at)
                        .ok_or("Control has no source workspace")?;
                    let command = &at.command;
                    let action = command.action();
                    let contract = contracts
                        .iter()
                        .find(|c| c.action == command.name())
                        .ok_or("Unregistered action")?;
                    let policy = action.policy;
                    let offer = offer(model, command);
                    let mut item = json!({"row":row,"action":command.name(),"command":command,"policy":policy,"offer":offer});
                    if !one {
                        item["target"] = json!(at.target);
                    }
                    if let Some(input) = form.input {
                        item["property"] = json!(input.property);
                        item["value_type"] = json!(input.value);
                        item["input"] = json!(input.label);
                    }
                    if let Some(draft) = &contract.draft
                        && !form.input.is_some_and(|i| {
                            i.property == Some(draft.property)
                                && i.value == draft.value
                                && i.label == action.label
                        })
                    {
                        return Err(format!(
                            "{} requires the {} editor",
                            draft.property, draft.value
                        ));
                    }
                    if let Some(field) = &contract.field {
                        let property = format!("{}.{}", contract.action, field.name);
                        if !form.input.is_some_and(|i| {
                            i.label == field.label
                                && i.value == field.codec
                                && i.property == Some(property.as_str())
                        }) {
                            return Err(format!(
                                "{} requires the {} editor",
                                property, field.codec
                            ));
                        }
                        if field.examples > 0 {
                            let evidence = command
                                .probe_input(model)
                                .map_err(|e| format!("{property} · {e}"))?
                                .ok_or_else(|| format!("{property} has no input probe"))?;
                            item["input_evidence"] = json!(evidence);
                        }
                    }
                    controls.push(item);
                }
            }
            views.push(json!({"title":page.title,"controls":controls}));
        }
        let scope = match &resident {
            crate::Resident::One(_) => json!({"one":M::SECTION}),
            crate::Resident::Collection(records) => json!({
                "across":records.iter().map(|w|w.target).collect::<Vec<_>>(),
                "requires":M::COLLECTION.map(|c|c.requires),
            }),
        };
        return Ok(json!({
            "resource":M::NAME, "scope":scope, "relations":relations, "coverage":"snapshot",
            "witness":checked, "controls":views[0]["controls"], "views":views,
            "navigation":resident.titles().collect::<Vec<_>>(),
            "contracts":contracts,
            "actions":<M::Command as crate::Actions>::names(),
        }));
    }
    let (model, command): (M, M::Command) = serde_json::from_value(input)
        .map_err(|e| format!("{} expects [model, command] · {e}", M::NAME))?;
    Ok(explain(model, command, trace))
}

pub(crate) fn explain<M: Screen>(model: M, command: M::Command, trace: bool) -> Value {
    let before = offer(&model, &command);
    if !trace {
        return json!(before);
    }
    let mut input = json!(model);
    let mounted = rows(&model, &command);
    let mut effects = std::collections::BTreeMap::<String, Vec<&str>>::new();
    let mut tested = 0;
    let mut skipped = 0;
    probe(&input.clone(), "", &[], &mut |path, value| {
        if tested >= 256 {
            skipped += 1;
            return;
        }
        let old = input.pointer_mut(path).unwrap().take();
        *input.pointer_mut(path).unwrap() = value;
        if let Ok(candidate) = serde_json::from_value::<M>(input.clone()) {
            tested += 1;
            let after = offer(&candidate, &command);
            let mut changed = vec![];
            if before.label != after.label {
                changed.push("label")
            }
            if json!(before.refusal) != json!(after.refusal) {
                changed.push("refusal")
            }
            if before.presentation != after.presentation {
                changed.push("presentation")
            }
            if before.blocked != after.blocked {
                changed.push("blocked")
            }
            if rows(&candidate, &command) != mounted {
                changed.push("rows")
            }
            if !changed.is_empty() {
                let observed = effects.entry(path.to_owned()).or_default();
                for effect in changed {
                    if !observed.contains(&effect) {
                        observed.push(effect)
                    }
                }
            }
        } else {
            skipped += 1
        }
        *input.pointer_mut(path).unwrap() = old;
    });
    let observed: Vec<_> = effects
        .into_iter()
        .map(|(path, changes)| json!({ "path":path, "changes":changes }))
        .collect();
    json!({"resource":M::NAME,"command":command,"rows":mounted,"policy":command.action().policy,"offer":before,"observed":observed,
              "tested":tested,"skipped":skipped,"coverage":"sampled"})
}

pub(crate) fn machines<M: Screen>() -> Result<Value, String> {
    let mut contracts = M::Command::contracts();
    let mut protocols = vec![];
    let mut linked = std::collections::BTreeMap::new();
    let mut input = None;
    let mut form = None;
    for c in &mut contracts {
        let first = protocols.len();
        protocols.extend((c.protocols)()?);
        let mut indices = (first..protocols.len()).collect::<Vec<_>>();
        c.traces = (c.trace_inputs)().map_err(|e| format!("{} · {e}", c.action))?;
        if c.verify_input()? || !c.traces.is_empty() {
            if input.is_none() {
                input = Some(protocols.len());
                protocols.push(crate::input::proof()?);
            }
            indices.extend(input);
        }
        if c.field.is_some() || c.draft.as_ref().is_some_and(|d| !d.fields.is_empty()) {
            if form.is_none() {
                form = Some(protocols.len());
                protocols.push(crate::form::proof()?);
            }
            indices.extend(form);
        }
        linked.insert(c.action, indices);
    }
    protocols.extend(M::interactions()?);
    let delivery = protocols.len();
    protocols.push(crate::delivery::proof()?);
    Ok(
        json!({"resource":M::NAME,"coverage":"finite","protocols":protocols,"delivery":delivery,"input":input,"contracts":contracts,"linked":linked}),
    )
}
