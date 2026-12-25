//! Read-only console mounts. Resolve the row again on every interaction.
//! A baseline can detect drift, but never supplies an identity or a permission.
use super::*;
use crate::form::{Decision, Property};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    subject: Uuid,
    edit: Option<Edit>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    action: String,
    initial: Value,
    values: BTreeMap<String, String>,
}

pub(super) fn inspect<M: Screen>(
    plan: &Plan,
    model: &M,
    request: Request,
) -> Result<Value, StatusCode> {
    let mut forms = Vec::new();
    let page = model.page();
    let mounted = page
        .sections
        .into_iter()
        .flat_map(|s| s.rows)
        .map(|row| row.form);
    for mut cmd in mounted.flat_map(|form| form.commands) {
        if !matches!(cmd.action().subject(), Subject::Row(_, id) if id == request.subject) {
            continue;
        }
        let initial_offer = offer(model, &cmd);
        if initial_offer.presentation == Presentation::Hidden {
            continue;
        }
        let contract = plan
            .contracts
            .iter()
            .find(|c| c.action == cmd.name())
            .ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
        let single;
        let fields = if let Some(field) = &contract.field {
            single = [Property {
                name: field.name,
                label: field.label,
                value: field.codec,
            }];
            &single[..]
        } else if let Some(draft) = &contract.draft
            && !draft.fields.is_empty()
        {
            draft.fields
        } else {
            continue;
        };
        let original = cmd.clone();
        let initial = serde_json::to_value(&cmd).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let Some(object) = initial.as_object().filter(|o| o.len() == 1) else {
            continue;
        };
        let Some(action) = object.keys().next() else {
            continue;
        };
        if let Some(edit) = &request.edit {
            if &edit.action != action {
                continue;
            }
            if edit.initial != initial {
                return Err(StatusCode::CONFLICT);
            }
            for (name, text) in &edit.values {
                *cmd.form_field(name).ok_or(StatusCode::BAD_REQUEST)? = text.clone();
            }
        }
        let mut values = BTreeMap::new();
        for field in fields {
            values.insert(
                field.name,
                cmd.form_field(field.name)
                    .ok_or(StatusCode::INTERNAL_SERVER_ERROR)?
                    .clone(),
            );
        }
        let proposal = cmd.action().propose(model);
        if proposal.as_ref().is_err_and(M::hide) {
            continue;
        }
        let (Decision { phase, hint }, change) = Decision::assess(
            contract.submit,
            !initial_offer.blocked,
            cmd != original,
            proposal,
            M::refusal,
        );
        let html = model.render_form(&cmd, phase, hint);
        forms.push(
            json!({"subject":request.subject,"action":action,"initial":initial,
            "fields":fields,"values":values,"command":cmd,"phase":phase,
            "html":html,"blocked":initial_offer.blocked,"can_submit":change.is_some(),"hint":hint}),
        );
    }
    if request.edit.is_some() {
        return match forms.len() {
            0 => Err(StatusCode::FORBIDDEN),
            1 => Ok(forms.remove(0)),
            _ => Err(StatusCode::CONFLICT),
        };
    }
    Ok(Value::Array(forms))
}
