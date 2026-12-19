//! Each target is one project. The same transition runs for browser and MCP.
use c1::{Permissions, Policy, Resource, Rows, Screen};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[cfg(not(target_arch = "wasm32"))]
mod store;
#[cfg(target_arch = "wasm32")]
mod view;

#[derive(Clone, Serialize, Deserialize, PartialEq, c1::Replicated)]
pub struct Board {
    title: String,
    actor: String,
    access: Permissions<Atom>,
    cards: Rows<Card>,
}
#[derive(Clone, Copy, PartialEq, Eq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Atom {
    Work,
    Decide,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Queue,
    Working,
    Question,
    Review,
    Done,
}
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Entry {
    author: String,
    text: String,
}

#[derive(Clone, PartialEq, Serialize, Deserialize, c1::Keyed)]
pub struct Card {
    id: Uuid,
    version: i32,
    title: String,
    stage: Stage,
    owner: Option<String>,
    history: Vec<Entry>,
}

// Agents carry the card revision they actually saw. A delayed answer cannot
// resolve a different question, even if both put the card in the same lane.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
pub struct Ticket {
    id: Uuid,
    version: i32,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question(Ticket);
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review(Ticket);
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
enum Update {
    Progress,
    Ask,
    Handoff,
    Submit,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
pub struct Report {
    ticket: Ticket,
    kind: Update,
    text: String,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, c1::Actions)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    #[tool("Add a task to the queue. Supply a title.")]
    Create(String),
    #[tool("Claim a queued task at its current version.")]
    Claim(Ticket),
    #[tool("Post progress, ask a yes/no question, hand off or submit work for review.")]
    Report(Report),
    Yes(Question),
    No(Question),
    Approve(Review),
    Return(Review),
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    Denied,
    Changed,
    NotOwner,
    InvalidText,
}
pub enum Change {
    New(String),
    Replace(Card),
}

fn text(input: &str, limit: usize) -> Result<String, Refusal> {
    let value = input.trim();
    if value.is_empty() || value.chars().count() > limit || value.contains('\0') {
        return Err(Refusal::InvalidText);
    }
    Ok(value.to_owned())
}
impl Board {
    fn current(&self, ticket: Ticket, stage: Stage) -> Result<Card, Refusal> {
        self.cards
            .get(ticket.id)
            .filter(|c| c.stage == stage && c.version == ticket.version)
            .cloned()
            .ok_or(Refusal::Changed)
    }
}
impl Resource for Board {
    const NAME: &'static str = "board";
    type Atom = Atom;
    type Refusal = Refusal;
    type Command = Action;
    type Change = Change;
    const DENIED: Refusal = Refusal::Denied;
    fn permissions(&self) -> &Permissions<Atom> {
        &self.access
    }
    fn policy(&self, a: &Action) -> Policy<Atom> {
        use Action::*;
        Policy::Target(match a {
            Create(_) | Claim(_) | Report(_) => Atom::Work,
            Yes(_) | No(_) | Approve(_) | Return(_) => Atom::Decide,
        })
    }
    fn transition(&self, action: &Action) -> Result<Change, Refusal> {
        use Action::*;
        use Stage::*;
        let (mut card, next, note) = match action {
            Create(title) => return Ok(Change::New(text(title, 120)?)),
            Claim(t) => {
                let mut card = self.current(*t, Queue)?;
                card.owner = Some(self.actor.clone());
                (card, Working, "Claimed".to_owned())
            }
            Report(update) => {
                let mut card = self.current(update.ticket, Working)?;
                if card.owner.as_ref() != Some(&self.actor) {
                    return Err(Refusal::NotOwner);
                }
                let note = text(&update.text, 800)?;
                match update.kind {
                    Update::Progress => (card, Working, note),
                    Update::Ask => (card, Question, note),
                    Update::Handoff => {
                        card.owner = None;
                        (card, Queue, format!("Handoff · {note}"))
                    }
                    Update::Submit => (card, Review, note),
                }
            }
            Yes(q) => (self.current(q.0, Question)?, Working, "Yes".into()),
            No(q) => (self.current(q.0, Question)?, Working, "No".into()),
            Approve(r) => (self.current(r.0, Review)?, Done, "Approved".into()),
            Return(r) => (
                self.current(r.0, Review)?,
                Working,
                "Changes requested".into(),
            ),
        };
        card.stage = next;
        card.version = card.version.checked_add(1).ok_or(Refusal::Changed)?;
        card.history.push(Entry {
            author: self.actor.clone(),
            text: note,
        });
        Ok(Change::Replace(card))
    }
}

impl Screen for Board {
    const SECTION: &'static str = "Kanban for agents";
    const CSS: &'static str = include_str!("style.css");
    fn page(&self) -> c1::Page<c1::Form<Action>> {
        let mut page = c1::Page::new(&self.title).intro(&self.actor);
        for (stage, name) in [
            (Stage::Queue, "Queue"),
            (Stage::Working, "In progress"),
            (Stage::Question, "Questions"),
            (Stage::Review, "Review"),
            (Stage::Done, "Done"),
        ] {
            let rows = self.cards.iter().filter(|c| c.stage == stage).map(|card| {
                let t = Ticket {
                    id: card.id,
                    version: card.version,
                };
                let controls = match stage {
                    Stage::Queue => c1::Form::single(Action::Claim(t)),
                    Stage::Question => c1::form_for(Question(t)),
                    Stage::Review => c1::form_for(Review(t)),
                    Stage::Working | Stage::Done => c1::Form::empty(),
                };
                let mut row = c1::Row::record(&card.title, controls);
                row.intro = card.owner.clone();
                for (index, entry) in card.history.iter().rev().enumerate() {
                    let note = if index == 0 && card.owner.as_ref() == Some(&entry.author) {
                        entry.text.clone()
                    } else {
                        format!("{} · {}", entry.author, entry.text)
                    };
                    row = row.detail(note);
                }
                row
            });
            page = page.section(c1::Section::new(name, rows));
        }
        page
    }
    fn context(&self, action: &Action) -> String {
        use Action::*;
        let ticket = match action {
            Yes(q) | No(q) => q.0,
            Approve(r) | Return(r) => r.0,
            Claim(t) => *t,
            _ => return self.title.clone(),
        };
        self.cards
            .get(ticket.id)
            .map(|c| {
                let last = c.history.last().map_or("", |e| e.text.as_str());
                format!("{} · {} · {}", self.title, c.title, last)
            })
            .unwrap_or_else(|| self.title.clone())
    }
    fn label(&self, action: &Action) -> String {
        use Action::*;
        match action {
            Create(_) => "Add task",
            Claim(_) => "Claim",
            Report(_) => "Report",
            Yes(_) => "Yes",
            No(_) => "No",
            Approve(_) => "Approve",
            Return(_) => "Send back",
        }
        .into()
    }
    fn hide(r: &Refusal) -> bool {
        matches!(r, Refusal::Denied)
    }
    fn refusal(r: &Refusal) -> &'static str {
        match r {
            Refusal::Denied => "Not allowed",
            Refusal::Changed => "Refresh this card",
            Refusal::NotOwner => "Only the owner can report",
            Refusal::InvalidText => "Check the text length",
        }
    }
}
