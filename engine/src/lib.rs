//! A command has one admission function. The browser gets an offer, only
//! the controller can turn that offer into permission to touch the store.
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;

pub trait Wire: Clone + Serialize + DeserializeOwned + Send + Sync + 'static {}
impl<T: Clone + Serialize + DeserializeOwned + Send + Sync + 'static> Wire for T {}

mod design;
pub use c1_derive::Actions;
pub use design::{Actions, ActionsFor, Form, Page, Row, Section, form_for};
mod policy;
use policy::decide;
pub use policy::{Permissions, Policy};

pub trait Resource: Wire {
    type Command: Wire + Eq + Actions;
    type Change;
    type Refusal: Wire;
    const NAME: &'static str;
    type Atom: Wire + Copy + Ord;
    const DENIED: Self::Refusal;
    fn permissions(&self) -> &Permissions<Self::Atom>;
    fn policy(&self, command: &Self::Command) -> Policy<Self::Atom>;
    fn transition(&self, command: &Self::Command) -> Result<Self::Change, Self::Refusal>;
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
}
fn offer<M: Screen>(model: &M, command: &M::Command) -> Offer<M::Refusal> {
    let refusal = decide(model, command).err();
    let presentation = match &refusal {
        None => Presentation::Enabled,
        Some(reason) if M::hide(reason) => Presentation::Hidden,
        Some(_) => Presentation::Disabled,
    };
    Offer {
        label: model.label(command),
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

pub type OverviewPage<C> = Page<Form<At<C>>>;
type OverviewBuilder<M> = fn(&[Workspace<M>]) -> OverviewPage<<M as Resource>::Command>;
pub struct Overview<M: Resource> {
    pub title: &'static str,
    pub requires: M::Atom,
    pub page: OverviewBuilder<M>,
}

pub trait Screen: Resource + PartialEq {
    fn page(&self) -> Page<Form<Self::Command>>;
    const OVERVIEW: Option<Overview<Self>> = None;
    const SECTION: &'static str;
    fn context(&self) -> String {
        Self::SECTION.to_owned()
    }
    fn label(&self, command: &Self::Command) -> String;
    fn hide(_reason: &Self::Refusal) -> bool {
        false
    }
    fn refusal(reason: &Self::Refusal) -> &'static str;
}
pub mod delivery;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum Projection<M> {
    Across { workspaces: Vec<Workspace<M>> },
    One(M),
}
impl<M: Screen> Projection<M> {
    fn resolve(&self, at: &At<M::Command>) -> Option<&M> {
        match self {
            Self::One(model) => Some(model),
            Self::Across { workspaces } => workspaces
                .iter()
                .find(|w| w.target == at.target)
                .map(|w| &w.model),
        }
    }
    fn page(&self, target: Option<Uuid>) -> Option<Page<Form<At<M::Command>>>> {
        match (self, target) {
            (Self::One(model), Some(id)) => Some(model.page().map_forms(|form| form.at(id))),
            (Self::Across { workspaces }, None) => {
                let overview = M::OVERVIEW?;
                if workspaces.is_empty()
                    || workspaces
                        .iter()
                        .any(|w| !w.model.permissions().holds(overview.requires))
                {
                    return None;
                }
                Some((overview.page)(workspaces))
            }
            _ => None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Intent<C> {
    pub id: Uuid,
    pub command: C,
}

#[derive(Serialize, Deserialize)]
pub struct Snapshot<M> {
    pub session: Uuid,
    pub model: M,
}

// The host must refresh by this deadline. The client allows extra time for delivery.
pub(crate) const MAX_SILENCE_SECS: u32 = 30;

#[derive(Serialize, Deserialize)]
pub(crate) enum Refresh<M> {
    Snapshot(Snapshot<M>),
    Revoked,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome<M, E> {
    Committed { receipt: Uuid, model: M },
    Rejected { reason: E, model: M },
    Conflict { model: M },
    Forbidden,
}
#[derive(Serialize, Deserialize)]
pub struct Answer<M, E> {
    pub id: Uuid,
    #[serde(flatten)]
    pub outcome: Outcome<M, E>,
}
#[cfg(target_arch = "wasm32")]
pub mod browser;
#[cfg(not(target_arch = "wasm32"))]
pub mod pg;
