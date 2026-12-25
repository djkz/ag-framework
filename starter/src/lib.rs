use c1::{Action, Effect, Observation, Operation, Permissions, Policy, Resource, Rows, Screen};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
#[cfg(not(target_arch = "wasm32"))]
mod store;

#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TaskId(pub Uuid);
impl From<Uuid> for TaskId {
    fn from(id: Uuid) -> Self {
        Self(id)
    }
}
impl From<TaskId> for Uuid {
    fn from(id: TaskId) -> Self {
        id.0
    }
}
#[cfg(not(target_arch = "wasm32"))]
impl c1::pg::Storage for TaskId {
    type Stored = Uuid;
    fn to_stored(&self) -> Result<Uuid, c1::pg::Error> {
        Ok(self.0)
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize, c1::Keyed)]
pub struct TaskRow {
    pub id: TaskId,
    pub done: bool,
    pub version: i32,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, c1::Replicated)]
#[reads]
pub struct Task {
    title: String,
    access: Permissions<Atom>,
    #[list]
    tasks: Rows<TaskRow>,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, c1::fsm::Finite)]
#[serde(rename_all = "snake_case")]
pub enum Atom {
    Read,
    Edit,
}

#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct Complete(pub TaskId);

#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct Reopen(pub TaskId);

#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, c1::Actions)]
#[actions(Task)]
pub enum Command {
    Complete(Complete),
    Reopen(Reopen),
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
    ViewOnly,
    Changed,
}

pub struct SetDone {
    pub id: TaskId,
    pub version: i32,
    pub done: bool,
}

impl Operation<Task> for Complete {
    type Change = SetDone;
    fn bind(&self) -> Action<'_, Task, SetDone> {
        let id = self.0;
        Action::on_row(
            id,
            "Complete task",
            Policy::Covers(&[Atom::Edit]),
            move |row: &TaskRow| {
                if row.done {
                    return Err(Refusal::Changed);
                }
                Ok(SetDone {
                    id: row.id,
                    version: row.version,
                    done: true,
                })
            },
        )
    }
}

impl Operation<Task> for Reopen {
    type Change = SetDone;
    fn bind(&self) -> Action<'_, Task, SetDone> {
        let id = self.0;
        Action::on_row(
            id,
            "Reopen task",
            Policy::Covers(&[Atom::Edit]),
            move |row: &TaskRow| {
                if !row.done {
                    return Err(Refusal::Changed);
                }
                Ok(SetDone {
                    id: row.id,
                    version: row.version,
                    done: false,
                })
            },
        )
    }
}

impl Effect<Task> for SetDone {
    type Row = TaskRow;
    fn observe(&self, model: &Task, receipt: TaskId) -> Observation {
        let Some(row) = model.tasks.get(receipt) else {
            return Observation::Waiting;
        };
        c1::revision(self.version, row.version, row.done == self.done)
    }
}

impl Task {
    fn current(&self) -> Option<&TaskRow> {
        self.tasks.iter().next()
    }
    pub fn next(&self) -> Option<Command> {
        let row = self.current()?;
        Some(if row.done {
            Command::Reopen(Reopen(row.id))
        } else {
            Command::Complete(Complete(row.id))
        })
    }
}

impl Resource for Task {
    const NAME: &'static str = "starter";
    type Command = Command;
    type Change = Change;
    type Refusal = Refusal;
    type Atom = Atom;
    const DENIED: Refusal = Refusal::ViewOnly;
    const SEES: Atom = Atom::Read;
    const ATOMS: &'static [Atom] = <Atom as c1::fsm::Finite>::ALL;
    fn permissions(&self) -> &Permissions<Atom> {
        &self.access
    }
}

impl Screen for Task {
    fn page(&self) -> c1::Page<c1::Form<Command>> {
        let intro = if self.current().is_some_and(|t| t.done) {
            "Complete"
        } else {
            "Open"
        };
        let page = c1::Page::new(&self.title).intro(intro);
        match self.next() {
            Some(cmd) => page.form(c1::Form::single(cmd)),
            None => page,
        }
    }
    const SECTION: &'static str = "Tasks";
    fn refusal(r: &Refusal) -> &'static str {
        match r {
            Refusal::ViewOnly => "View only",
            Refusal::Changed => "Task changed",
        }
    }
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    use leptos::prelude::*;
    c1::browser::screen_with::<Task, _>(|page| {
        view! {
            <article aria-labelledby="task-title">
                <h1 id="task-title">{page.title}</h1>
                <p>{page.intro}</p>
                {page.form}
            </article>
        }
    })
}
