//! A snapshot can explain an offer. Only the native adapter can mint a write.
use crate::{Resource, Wire};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Permissions<A: Ord>(BTreeMap<A, bool>);
impl<A: Ord> Permissions<A> {
    pub fn holds(&self, atom: A) -> bool {
        self.0.get(&atom).copied().unwrap_or(false)
    }
}

/// All atoms are scoped to this target. Ownership is a fact from the scoped read.
#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Policy<A> {
    Target(A),
    Both(A, A),
    Own { atom: A, owner_matches: bool },
}
impl<A: Wire + Copy + Ord> Policy<A> {
    fn allows(&self, grants: &Permissions<A>) -> bool {
        match *self {
            Self::Target(a) => grants.holds(a),
            Self::Both(a, b) => grants.holds(a) && grants.holds(b),
            Self::Own {
                atom,
                owner_matches,
            } => grants.holds(atom) && owner_matches,
        }
    }
}

// A free function keeps the common gate outside the app's overridable trait.
pub(crate) fn decide<M: Resource>(
    model: &M,
    command: &M::Command,
) -> Result<M::Change, M::Refusal> {
    if !model.policy(command).allows(model.permissions()) {
        return Err(M::DENIED);
    }
    model.transition(command)
}
