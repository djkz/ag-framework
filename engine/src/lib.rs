//! A command has one admission function. The browser gets an offer, only
//! the controller can turn that offer into permission to touch the store.
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;

pub trait Wire: Clone + Serialize + DeserializeOwned + Send + Sync + 'static {}
impl<T: Clone + Serialize + DeserializeOwned + Send + Sync + 'static> Wire for T {}

extern crate self as c1;
mod design;
pub mod form;
pub mod fsm;
pub use c1_derive::{Editors, FormFields};
pub mod input;
pub use c1_derive::{Actions, Edits, Inserted, Versioned};
pub use design::Value;
pub use design::{Actions, ActionsFor, Fields, Form, Page, Row, Section, TextEdit, form_for};
pub use input::Text;
mod operation;
pub use design::Editable;
pub use operation::{
    Checked, Contract, Dispatch, DraftBinding, Effect, Field, Inputs, Operation, RowVersion, Was,
};
mod policy;
pub use policy::{Action, Asks, Permissions, Policy, Reach, Steps, Transitions};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoAction {}
impl Actions for NoAction {
    const NAMES: &'static [&'static str] = &[];
}

/// Derived from the mounted Rows field, so the command lookup and delta use one index.
pub trait HasRows<T: Keyed> {
    const RELATION: &'static str;
    fn locate(&self, key: T::Key) -> Option<(usize, &T)>;
    /// Replace a resident row in place. Only a prediction does this.
    fn put(&mut self, row: T) -> Option<()>;
}

/// What a command stands on: nothing yet, or the first of its rows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Subject {
    New,
    Row(&'static str, Uuid),
}

pub trait Resource: Wire {
    type Command: Wire + Eq + Actions + Dispatch<Self>;
    type Change: Send + Sync + 'static;
    type Refusal: Wire + PartialEq;
    const NAME: &'static str;
    type Atom: Wire + Copy + Ord;
    const DENIED: Self::Refusal;
    /// Its reach decides which owned rows a person sees.
    /// Read permission atom that scopes this resource.
    const SEES: Self::Atom;
    /// All known permission atoms for startup DB constraint verification.
    const ATOMS: &'static [Self::Atom] = &[];
    fn permissions(&self) -> &Permissions<Self::Atom>;
    /// Identity for local offers. The server always supplies the authenticated actor.
    fn actor_id(&self) -> Option<Uuid> {
        None
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod oracle;

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Presentation {
    Enabled,
    Disabled,
    Hidden,
}

#[derive(Serialize)]
pub(crate) struct Offer<R> {
    label: String,
    refusal: Option<R>,
    presentation: Presentation,
    // A disabled command may still be the starting point of an editable form.
    blocked: bool,
    // Its row moved on. Only an edit already open is still shown.
    closed: bool,
}
fn offer<M: Screen>(model: &M, command: &M::Command) -> Offer<M::Refusal> {
    let action = command.action();
    let label = model.label(command).unwrap_or_else(|| action.label.into());
    let (decision, closed) = action.offered(model);
    let refusal = decision.err();
    let presentation = match &refusal {
        None => Presentation::Enabled,
        Some(_) if closed => Presentation::Hidden,
        Some(reason) if M::hide(reason) => Presentation::Hidden,
        Some(_) => Presentation::Disabled,
    };
    Offer {
        blocked: closed || refusal.as_ref().is_some_and(M::blocked),
        closed,
        label,
        refusal,
        presentation,
    }
}

/// A cross-workspace read never combines permissions. Each form retains its source.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Workspace<M> {
    target: Uuid,
    pub model: M,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct At<C> {
    target: Uuid,
    command: C,
}

mod calculation;
mod delta;
mod records;
mod rows;
pub use c1_derive::{Keyed, Replicated};
#[doc(hidden)]
pub use calculation::{Calculation, TargetCount};
#[doc(hidden)]
pub use delta::Edit as RowEdit;
pub use delta::Replicated;
use records::Resident;
pub use records::{BoundPage, Collection, Origin, Records, View};
pub use rows::{Keyed, Membership, Rows};

/// Evidence in the read model for a committed change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Observation {
    Waiting,
    Applied,
    Superseded,
    Mismatch,
}

/// Compare a versioned edit with the streamed row after checking its identity.
/// The stream may already include a subsequent edit when the receipt arrives.
pub fn revision(prior: i32, live: i32, matches: bool) -> Observation {
    match i64::from(live) - i64::from(prior) {
        ..=0 => Observation::Waiting,
        1 if matches => Observation::Applied,
        1 => Observation::Mismatch,
        _ => Observation::Superseded,
    }
}

pub trait Screen: Resource + PartialEq + Replicated {
    fn page(&self) -> Page<Form<Self::Command>>;
    /// Optional native rendering of a permitted editor for the local console.
    #[cfg(not(target_arch = "wasm32"))]
    fn render_form(
        &self,
        _command: &Self::Command,
        _phase: form::Phase,
        _hint: Option<&'static str>,
    ) -> Option<String> {
        None
    }
    /// Optional interaction proofs for flows outside a persisted command.
    #[cfg(not(target_arch = "wasm32"))]
    fn interactions() -> Result<Vec<fsm::Report>, String> {
        Ok(Vec::new())
    }
    const COLLECTION: Option<Collection<Self>> = None;
    const SECTION: &'static str;
    fn context(&self, _command: &Self::Command) -> String {
        Self::SECTION.to_owned()
    }
    /// Optional dynamic label overriding the action's static label.
    fn label(&self, _command: &Self::Command) -> Option<String> {
        None
    }

    fn hide(_reason: &Self::Refusal) -> bool {
        false
    }
    /// A visible action that cannot be started in the current state.
    /// Ordinary field errors allow opening the editor to correct them.
    fn blocked(_reason: &Self::Refusal) -> bool {
        false
    }
    fn refusal(reason: &Self::Refusal) -> &'static str;
    /// Somebody else saved this first.
    fn overtaken(_reason: &Self::Refusal) -> bool {
        false
    }
}
pub mod delivery;
#[doc(hidden)]
pub mod outbox;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum Projection<M> {
    Across { workspaces: Vec<Workspace<M>> },
    One(M),
}
/// A delivery identity survives retries. It never identifies a domain row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestId(Uuid);
impl RequestId {
    fn fresh() -> Self {
        Self(Uuid::new_v4())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Intent<C> {
    pub id: RequestId,
    pub command: C,
}

/// Stored rows this version cannot read, by list. The page leaves them out.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Aside(std::collections::BTreeMap<String, std::collections::BTreeSet<Uuid>>);
impl Aside {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn count(&self) -> usize {
        self.0.values().map(|ids| ids.len()).sum()
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Snapshot<M> {
    pub session: Uuid,
    pub model: M,
    #[serde(default, skip_serializing_if = "Aside::is_empty")]
    pub(crate) aside: Aside,
}

// The host must refresh by this deadline. The client allows extra time for delivery.
pub(crate) const MAX_SILENCE_SECS: u32 = 30;

#[derive(Serialize, Deserialize)]
pub(crate) enum Refresh<M> {
    Snapshot {
        revision: Uuid,
        #[serde(flatten)]
        data: Snapshot<M>,
    },
    Delta {
        base: Uuid,
        revision: Uuid,
        edits: Vec<delta::Edit>,
        /// Only when it changed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        aside: Option<Aside>,
    },
    Revoked,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome<M, E> {
    Committed {
        receipt: Uuid,
        model: M,
        /// The row version this wrote, on the first answer and every repeat.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<i32>,
    },
    Rejected {
        reason: E,
        model: M,
    },
    Conflict {
        model: M,
    },
    Forbidden,
}
#[derive(Serialize, Deserialize)]
pub struct Answer<M, E> {
    pub id: RequestId,
    #[serde(flatten)]
    pub outcome: Outcome<M, E>,
}
#[cfg(target_arch = "wasm32")]
pub mod browser;
#[cfg(not(target_arch = "wasm32"))]
pub mod pg;
