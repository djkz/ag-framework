//! A crash is a bounded observation. Check the actual sender edges against
//! the native machine. The first observed state may be mid-flight.
use crate::{
    Actions, Screen,
    delivery::{self, Delivery, Sender},
    fsm::{Finite, Parallel},
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Crash {
    version: u8,
    kind: Fault,
    site: Option<String>,
    page: Option<String>,
    events: Vec<Event>,
}

#[derive(Deserialize, serde::Serialize)]
enum Fault {
    Panic,
    Exception,
    Rejection,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
enum Event {
    Button,
    Link,
    Edit,
    Submit,
    Snapshot,
    Delta,
    Page(String),
    Delivery {
        action: String,
        from: Sender,
        signal: Delivery,
        to: Sender,
    },
}

impl Crash {
    pub(super) fn diagnose<M: Screen>(self) -> Result<Value, String> {
        if self.version != 1 || self.events.len() > 10 {
            return Err("Unsupported crash trace".into());
        }
        let site = self.site.as_deref().unwrap_or("browser");
        if site.len() > 160
            || !site
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-:".contains(&b))
        {
            return Err("Invalid crash location".into());
        }
        let proof = delivery::proof()?;
        let mut last = None;
        let mut checked = 0;
        let mut page = self.page.as_ref();
        for (index, event) in self.events.iter().enumerate() {
            let Event::Delivery {
                action,
                from,
                signal,
                to,
            } = event
            else {
                match event {
                    Event::Page(view) => page = Some(view),
                    // A snapshot may restore a persisted intent or start a different session.
                    Event::Snapshot => last = None,
                    _ => (),
                }
                continue;
            };
            if !M::Command::names().contains(&action.as_str()) {
                return Err("Trace action is absent from this build".into());
            }
            let at = format!(
                "{site} · event {} · {action} · Delivery ({})",
                index + 1,
                proof.source
            );
            if let Some((prev, prior_action)) = last
                && (*from != prev || (prev != Sender::Idle && action != prior_action))
            {
                return Err(format!("{at}: discontinuity since {prior_action}"));
            }
            let expected = (*from,)
                .step(*signal)
                .map(|(s,)| s.name())
                .unwrap_or("refusal");
            if expected != to.name() {
                return Err(format!(
                    "{at}: {} + {} expected {expected}, observed {}",
                    from.name(),
                    signal.name(),
                    to.name()
                ));
            }
            last = Some((*to, action));
            checked += 1;
        }
        Ok(
            json!({"resource":M::NAME,"coverage":"delivery-only","diagnosis":"unexplained",
            "kind":self.kind,"site":site,"last_page":page,"checked":checked}),
        )
    }
}
