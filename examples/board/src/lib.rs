//! Each target is one project. The same transition runs for browser and MCP.
use c1::{ActionsFor, Permissions, Policy, Resource, Rows, Screen};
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

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct CardId(Uuid);

#[derive(Clone, PartialEq, Serialize, Deserialize, c1::Keyed)]
pub struct Card {
    id: CardId,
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
    id: CardId,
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

// Self::bind below selects the derived commands for each payload type.
// A Review, for example, supplies both Approve and Return.
// Report is separate because the caller supplies the update and its text.
impl ActionsFor<&Card> for Action {
    fn bind(card: &Card) -> Vec<Self> {
        let ticket = Ticket {
            id: card.id,
            version: card.version,
        };
        match card.stage {
            Stage::Queue => Self::bind(ticket),
            Stage::Question => Self::bind(Question(ticket)),
            Stage::Review => Self::bind(Review(ticket)),
            Stage::Working | Stage::Done => vec![],
        }
    }
}

impl Board {
    fn current(&self, action: &Action) -> Result<&Card, Refusal> {
        use Action::*;
        let ticket = match action {
            Create(_) => return Err(Refusal::Changed),
            Claim(t) => *t,
            Report(r) => r.ticket,
            Yes(q) | No(q) => q.0,
            Approve(r) | Return(r) => r.0,
        };
        let card = self
            .cards
            .get(ticket.id)
            .filter(|card| card.version == ticket.version)
            .ok_or(Refusal::Changed)?;
        let applicable = match action {
            Report(_) => card.stage == Stage::Working,
            _ => Action::bind(card).contains(action),
        };
        applicable.then_some(card).ok_or(Refusal::Changed)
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
        let current = || self.current(action).cloned();
        let (mut card, next, note) = match action {
            Create(title) => return Ok(Change::New(text(title, 120)?)),
            Claim(_) => {
                let mut card = current()?;
                card.owner = Some(self.actor.clone());
                (card, Working, "Claimed".to_owned())
            }
            Report(update) => {
                let mut card = current()?;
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
            Yes(_) => (current()?, Working, "Yes".into()),
            No(_) => (current()?, Working, "No".into()),
            Approve(_) => (current()?, Done, "Approved".into()),
            Return(_) => (current()?, Working, "Changes requested".into()),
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

impl Card {
    fn row(&self) -> c1::Row<c1::Form<Action>> {
        let mut row = c1::Row::record(&self.title, c1::form_for(self));
        row.intro = self.owner.clone();
        for (index, entry) in self.history.iter().rev().enumerate() {
            let note = if index == 0 && self.owner.as_ref() == Some(&entry.author) {
                entry.text.clone()
            } else {
                format!("{} · {}", entry.author, entry.text)
            };
            row = row.detail(note);
        }
        row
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
            let rows = self
                .cards
                .iter()
                .filter(|c| c.stage == stage)
                .map(Card::row);
            page = page.section(c1::Section::new(name, rows));
        }
        page
    }
    fn context(&self, action: &Action) -> String {
        self.current(action)
            .ok()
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
