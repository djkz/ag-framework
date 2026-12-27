//! A command has one admission function. The browser gets an offer, only
//! the controller can turn that offer into permission to touch the store.
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;

pub trait Wire: Clone + Serialize + DeserializeOwned + Send + Sync + 'static {}
impl<T: Clone + Serialize + DeserializeOwned + Send + Sync + 'static> Wire for T {}

/// Canonical 4-outcome wire protocol for external side-effect ports.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event")]
pub enum PortOutcome<O> {
    Accepted {
        output: O,
    },
    Declined {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    PreflightFailed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Lost {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Reply arrived from the port worker but failed `Port::validate_reply`.
    /// Quarantines the outbox row (`uncertain`) without posting money or retrying.
    Mismatch {
        reason: String,
    },
}

/// Typed boundary between the Rust outbox and an external stateless port worker.
#[cfg(not(target_arch = "wasm32"))]
pub trait Port: 'static {
    const NAME: &'static str;
    type Input: Wire + schemars::JsonSchema;
    type Output: Wire + schemars::JsonSchema;

    /// Validate a provider reply against the exact request before returning
    /// `PortOutcome::Accepted`. Returning `Err(reason)` quarantines the reply
    /// as `PortOutcome::Mismatch { reason }`.
    fn validate_reply(_input: &Self::Input, _output: &Self::Output) -> Result<(), String> {
        Ok(())
    }
}

extern crate self as c1;
mod design;
pub mod form;
pub mod fsm;
pub use c1_derive::{Editors, FormFields};
pub mod input;
/// Generate paired RAM (`Inputs`) and native PG (`statements!` + `Load`) fact selectors
/// from one ordered declaration while keeping admission policies and writes explicit.
///
/// Swapping an incompatible key type into a `many(...)` selector fails to compile with `E0277`:
///
/// ```compile_fail,E0277
/// use serde::{Deserialize, Serialize};
/// use uuid::Uuid;
/// #[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
/// struct WarehouseId(Uuid);
/// #[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
/// struct ParcelId(Uuid);
/// #[derive(Clone, PartialEq, Serialize, Deserialize, c1::Keyed)]
/// struct Warehouse { id: WarehouseId }
/// struct Book { warehouses: c1::Rows<Warehouse> }
/// struct Cmd { parcel_id: ParcelId }
/// c1::facts! {
///     pub BadFacts for Cmd in Book => bad_steps(BadSteps) {
///         warehouses: Warehouse = many(warehouses, |c| [c.parcel_id]);
///     }
/// }
/// fn main() {}
/// ```
pub use c1_derive::facts;
pub use c1_derive::{Actions, Edits, Inserted, Versioned};
#[doc(hidden)]
pub use design::Flatten;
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
mod time;
pub use time::{CivilDay, Instant};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoAction {}
impl Actions for NoAction {
    const NAMES: &'static [&'static str] = &[];
}
impl<M: Resource> Dispatch<M> for NoAction {
    type Change = ();
    fn action(&self) -> Action<'_, M, Self::Change> {
        match *self {}
    }
    fn observe(_change: &Self::Change, _model: &M, _receipt: Uuid) -> Observation {
        Observation::Waiting
    }
    fn predict(_change: &Self::Change, _model: &M) -> Option<M> {
        None
    }
    fn name(&self) -> &'static str {
        match *self {}
    }
    fn part(&self) -> &'static str {
        match *self {}
    }
    fn record(&self) -> Option<Uuid> {
        match *self {}
    }
    fn inverse(&self) -> Option<Self> {
        match *self {}
    }
    fn rebase(&self, _model: &M) -> Option<(Self, Self)> {
        match *self {}
    }
    fn writes(_change: &Self::Change) -> Option<i32> {
        None
    }
    fn wrote(_change: &mut Self::Change, _version: i32) {}
    fn reached(_change: &Self::Change, _model: &M, _version: i32) -> bool {
        true
    }
    fn submission(&self) -> form::Submit {
        match *self {}
    }
    fn compares(&self) -> bool {
        match *self {}
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn contracts() -> Vec<Contract> {
        Vec::new()
    }
    #[cfg(not(target_arch = "wasm32"))]
    async fn persist(
        _change: Self::Change,
        _grant: pg::Admission<'_, '_>,
    ) -> Result<pg::Write<M::Refusal>, pg::Error> {
        Ok(pg::Write::Refused(M::DENIED))
    }
}

/// Derived from the mounted Rows field, so the command lookup and delta use one index.
pub trait HasRows<T: Keyed> {
    const RELATION: &'static str;
    fn locate(&self, key: T::Key) -> Option<(usize, &T)>;
    /// Replace a resident row in place. Only a prediction does this.
    fn put(&mut self, row: T) -> Option<()>;
}

/// Key-scoped on-demand read projection. Rows never live in `Watch<M>` RAM;
/// clients page on demand via `GET /p/{alias}/{target}/read/{relation}?key={uuid}[&after={uuid}]`.
pub trait Scoped<M: Resource>: Keyed + Wire {
    type By: Into<Uuid> + Copy + 'static;
    const RELATION: &'static str;
    const COLUMN: &'static str;
    const REQUIRES: Option<M::Atom> = None;
    const LIMIT: usize = 100;
}

/// Page returned by `GET /p/{alias}/{target}/read/{relation}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedPage<T> {
    pub rows: Vec<T>,
    pub has_more: bool,
}

/// Identity of an uploaded blob staged in `c1_staged_blobs` before attachment.
#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StagedBlobId(pub Uuid);
impl From<Uuid> for StagedBlobId {
    fn from(id: Uuid) -> Self {
        Self(id)
    }
}
impl From<StagedBlobId> for Uuid {
    fn from(id: StagedBlobId) -> Self {
        id.0
    }
}
#[cfg(not(target_arch = "wasm32"))]
impl pg::Storage for StagedBlobId {
    type Stored = Uuid;
    fn to_stored(&self) -> Result<Uuid, pg::Error> {
        Ok(self.0)
    }
}

/// Distinct identity of an admitted workspace target. Never interchangeable
/// with bare `Uuid` or actor identities.
#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TargetId(Uuid);
impl TargetId {
    pub const fn new(id: Uuid) -> Self {
        Self(id)
    }
    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
    /// Derive the domain key for a target-scoped singleton table from this workspace target.
    pub fn singleton_key<K: From<Uuid>>(self) -> K {
        K::from(self.0)
    }
}
impl From<TargetId> for Uuid {
    fn from(id: TargetId) -> Self {
        id.0
    }
}
#[cfg(not(target_arch = "wasm32"))]
impl pg::Storage for TargetId {
    type Stored = Uuid;
    fn to_stored(&self) -> Result<Uuid, pg::Error> {
        Ok(self.0)
    }
}

/// Receipt returned by `POST /p/{alias}/{target}/blobs?policy={name}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedBlob {
    pub id: StagedBlobId,
    pub bytes: u64,
    pub sha256: String,
    pub mime: String,
}

/// What a command stands on: nothing yet, or the first of its rows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Subject {
    New,
    Row(&'static str, Uuid),
}

pub trait Resource: Wire {
    type Command: Wire + Eq + Actions + Dispatch<Self, Change = Self::Change>;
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
    /// Content-addressed build/release fence so open tabs detect rolling deploys
    /// without interrupting active typing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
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
        /// Scoped on-demand relations whose source tables changed.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        touched: Vec<String>,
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
