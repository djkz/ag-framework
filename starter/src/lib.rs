use c1::{Permissions, Policy, Resource, Screen};
use serde::{Deserialize, Serialize};
#[cfg(not(target_arch = "wasm32"))]
mod store;

#[derive(Clone, Serialize, Deserialize, PartialEq, c1::Replicated)]
pub struct Task {
    title: String,
    done: bool,
    access: Permissions<Atom>,
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Atom {
    Edit,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, c1::Actions)]
pub enum Action {
    Complete,
    Reopen,
}
#[derive(Clone, Serialize, Deserialize)]
pub enum Refusal {
    ViewOnly,
    Changed,
}
impl Task {
    pub fn next(&self) -> Action {
        if self.done {
            Action::Reopen
        } else {
            Action::Complete
        }
    }
}
impl Resource for Task {
    const NAME: &'static str = "starter";
    type Command = Action;
    type Change = bool;
    type Refusal = Refusal;
    type Atom = Atom;
    const DENIED: Refusal = Refusal::ViewOnly;
    fn permissions(&self) -> &Permissions<Atom> {
        &self.access
    }
    fn policy(&self, action: &Action) -> Policy<Atom> {
        match action {
            Action::Complete | Action::Reopen => Policy::Target(Atom::Edit),
        }
    }
    fn transition(&self, action: &Action) -> Result<bool, Refusal> {
        if self.next() != *action {
            return Err(Refusal::Changed);
        }
        Ok(!self.done)
    }
}
impl Screen for Task {
    fn page(&self) -> c1::Page<c1::Form<Action>> {
        c1::Page::new(&self.title)
            .intro(if self.done { "Complete" } else { "Open" })
            .form(c1::Form::single(self.next()))
    }
    const SECTION: &'static str = "Tasks";
    fn label(&self, cmd: &Action) -> String {
        match cmd {
            Action::Complete => "Complete task",
            Action::Reopen => "Reopen task",
        }
        .into()
    }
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
