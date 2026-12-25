//! One validated, read-only revision. Navigation never mutates or fetches records.
use crate::{At, Form, Page, Projection, Screen, Uuid, Workspace};
use std::collections::BTreeMap;
use std::sync::Arc;

pub type BoundPage<C> = Page<Form<At<C>>>;

type Render<M, P> = fn(&Records<M>, P) -> P;

pub struct View<M: Screen> {
    pub title: &'static str,
    pub render: Render<M, BoundPage<M::Command>>,
}

pub struct Collection<M: Screen> {
    pub requires: M::Atom,
    pub views: &'static [View<M>],
    pub together: Option<&'static str>,
    pub validate: fn(&Records<M>) -> Result<(), &'static str>,
}

/// Preserves the source of an action without exposing the parent model.
pub struct Origin<'a, M>(pub(crate) &'a Workspace<M>);

// Compare the source workspace independently of its label or current contents.
impl<M> PartialEq for Origin<'_, M> {
    fn eq(&self, other: &Self) -> bool {
        self.0.target == other.0.target
    }
}
impl<M> Eq for Origin<'_, M> {}

impl<M: Screen> Workspace<M> {
    pub fn origin(&self) -> Origin<'_, M> {
        Origin(self)
    }

    pub fn page(&self) -> BoundPage<M::Command> {
        self.model.page().map_forms(|f| f.at(self.target))
    }
}

// The server declares a full snapshot. Validate what can be checked locally.
// A single workspace has a different coverage contract even when the actor
// currently has permission to read just one workspace.
#[derive(Clone, PartialEq)]
pub struct Records<M>(BTreeMap<Uuid, Arc<Workspace<M>>>);
impl<M> Records<M> {
    pub fn iter(&self) -> impl Iterator<Item = &Workspace<M>> {
        self.0.values().map(Arc::as_ref)
    }
}
#[derive(Clone, PartialEq)]
pub(crate) enum Resident<M> {
    One(Workspace<M>),
    Collection(Records<M>),
}

impl<M: Screen> Resident<M> {
    pub fn load(data: Projection<M>, target: Option<Uuid>) -> Result<Self, &'static str> {
        match (data, target) {
            (Projection::One(model), Some(target)) => Ok(Self::One(Workspace { target, model })),
            (Projection::Across { workspaces }, None) => {
                let scope = M::COLLECTION.ok_or("No collection defined")?;
                if scope.views.is_empty() || workspaces.is_empty() {
                    return Err("Empty collection scope");
                }
                let mut names = std::collections::BTreeSet::new();
                for title in scope.views.iter().map(|v| v.title).chain(scope.together) {
                    if title.trim().is_empty() || !names.insert(title) {
                        return Err("Empty or duplicate view title");
                    }
                }
                let mut by_id = BTreeMap::new();
                for source in workspaces {
                    if !source.model.permissions().holds(scope.requires) {
                        return Err("Workspace outside read scope");
                    }
                    source.model.check_counts()?;
                    if by_id.insert(source.target, Arc::new(source)).is_some() {
                        return Err("Duplicate workspace");
                    }
                }
                let records = Records(by_id);
                (scope.validate)(&records)?;
                Ok(Self::Collection(records))
            }
            _ => Err("Wrong scope for snapshot"),
        }
    }

    // Stage each touched model, then admit the whole transaction or none.
    pub(crate) fn updated(&self, edits: Vec<crate::delta::Edit>) -> Option<Self> {
        let mut changes = crate::delta::by_target(edits);
        let next = match self {
            Self::One(current) => {
                let model = crate::delta::apply(&current.model, changes.remove(&None)?)?;
                Self::One(Workspace {
                    target: current.target,
                    model,
                })
            }
            Self::Collection(records) => {
                let mut next = Records(records.0.clone());
                for (id, entry) in &mut next.0 {
                    if let Some(edits) = changes.remove(&Some(*id)) {
                        let model = crate::delta::apply(&entry.model, edits)?;
                        if !model.permissions().holds(M::COLLECTION?.requires) {
                            return None;
                        }
                        model.check_counts().ok()?;
                        *entry = Arc::new(Workspace { target: *id, model });
                    }
                }
                (M::COLLECTION?.validate)(&next).ok()?;
                Self::Collection(next)
            }
        };
        changes.is_empty().then_some(next)
    }

    pub fn resolve(&self, at: &At<M::Command>) -> Option<&M> {
        match self {
            Self::One(w) => (w.target == at.target).then_some(&w.model),
            Self::Collection(records) => records.0.get(&at.target).map(|w| &w.model),
        }
    }

    pub fn views(&self) -> &'static [View<M>] {
        match self {
            Self::One(_) => &[],
            Self::Collection(_) => M::COLLECTION.expect("validated collection").views,
        }
    }

    pub fn page(&self, index: usize) -> BoundPage<M::Command> {
        match self {
            Self::One(w) => w.page(),
            Self::Collection(records) => {
                let view = &self.views()[index];
                (view.render)(records, Page::new(view.title))
            }
        }
    }

    pub fn titles(&self) -> impl Iterator<Item = &'static str> {
        let views = self.views();
        let combined = match self {
            Self::Collection(_) => M::COLLECTION.and_then(|c| c.together),
            Self::One(_) => None,
        };
        views.iter().map(|v| v.title).chain(combined)
    }

    pub fn pages(&self) -> impl Iterator<Item = BoundPage<M::Command>> + '_ {
        (0..self.views().len().max(1)).map(|i| self.page(i))
    }
}
