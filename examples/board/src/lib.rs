//! Each target is one project. The same transition runs for browser and MCP.
use c1::{ActionsFor, Effect, Observation, Operation, Permissions, Policy, Resource, Rows, Screen};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[cfg(not(target_arch = "wasm32"))]
mod store;
#[cfg(target_arch = "wasm32")]
mod view;

#[derive(Clone, Serialize, Deserialize, PartialEq, c1::Replicated)]
#[reads]
pub struct Board {
    title: String,
    actor: String,
    actor_id: Uuid,
    access: Permissions<Atom>,
    #[list]
    cards: Rows<Card>,
}

#[derive(Clone, Copy, PartialEq, Eq, Ord, PartialOrd, Serialize, Deserialize, c1::fsm::Finite)]
#[serde(rename_all = "snake_case")]
pub enum Atom {
    Read,
    Work,
    Decide,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Queue,
    Working,
    Question,
    Review,
    Done,
}
impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queue => "queue",
            Self::Working => "working",
            Self::Question => "question",
            Self::Review => "review",
            Self::Done => "done",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub author: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct CardId(pub Uuid);
impl From<Uuid> for CardId {
    fn from(id: Uuid) -> Self {
        Self(id)
    }
}
impl From<CardId> for Uuid {
    fn from(id: CardId) -> Self {
        id.0
    }
}
#[cfg(not(target_arch = "wasm32"))]
impl c1::pg::Storage for CardId {
    type Stored = Uuid;
    fn to_stored(&self) -> Result<Uuid, c1::pg::Error> {
        Ok(self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EntryId(pub Uuid);
impl From<Uuid> for EntryId {
    fn from(id: Uuid) -> Self {
        Self(id)
    }
}
impl From<EntryId> for Uuid {
    fn from(id: EntryId) -> Self {
        id.0
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize, c1::Keyed)]
pub struct Card {
    pub id: CardId,
    pub version: i32,
    pub title: String,
    pub stage: Stage,
    pub assignee_id: Option<Uuid>,
    pub owner: Option<String>,
    pub history: Vec<Entry>,
}

// Agents carry the card revision they actually saw. A delayed answer cannot
// resolve a different question, even if both put the card in the same lane.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
pub struct Ticket {
    pub id: CardId,
    pub version: i32,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct CreateTask(pub String);

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct AnswerYes(pub Ticket);

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct AnswerNo(pub Ticket);

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct ApproveCard(pub Ticket);

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct ReturnCard(pub Ticket);

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
pub enum Update {
    Progress,
    Ask,
    Handoff,
    Submit,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
pub struct Report {
    pub ticket: Ticket,
    pub kind: Update,
    pub text: String,
}

#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, c1::Actions)]
#[serde(rename_all = "snake_case")]
#[actions(Board)]
pub enum Action {
    #[tool("Add a task to the queue. Supply a title.")]
    Create(CreateTask),
    #[tool("Claim a queued task at its current version.")]
    Claim(Ticket),
    #[tool("Post progress, ask a yes/no question, hand off or submit work for review.")]
    Report(Report),
    Yes(AnswerYes),
    No(AnswerNo),
    Approve(ApproveCard),
    Return(ReturnCard),
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    Denied,
    Changed,
    NotOwner,
    InvalidText,
}

pub struct NewCard {
    pub title: String,
}

pub struct CardMove {
    pub id: CardId,
    pub version: i32,
    pub stage: Stage,
    pub set_actor_owner: bool,
    pub clear_owner: bool,
    pub note: String,
    pub position: i32,
}

fn text(input: &str, limit: usize) -> Result<String, Refusal> {
    let value = input.trim();
    if value.is_empty() || value.chars().count() > limit || value.contains('\0') {
        return Err(Refusal::InvalidText);
    }
    Ok(value.to_owned())
}

fn check_card(card: &Card, ticket: Ticket, expected: Stage) -> Result<i32, Refusal> {
    if card.version != ticket.version || card.stage != expected {
        return Err(Refusal::Changed);
    }
    let _ = card.version.checked_add(1).ok_or(Refusal::Changed)?;
    i32::try_from(card.history.len() + 1).map_err(|_| Refusal::Changed)
}

impl Operation<Board> for CreateTask {
    type Change = NewCard;
    fn bind(&self) -> c1::Action<'_, Board, NewCard> {
        let raw = self.0.as_str();
        c1::Action::create("Add task", Policy::Covers(&[Atom::Work]), move || {
            Ok(NewCard {
                title: text(raw, 120)?,
            })
        })
    }
}

impl Effect<Board> for NewCard {
    type Row = Card;
    fn observe(&self, model: &Board, receipt: CardId) -> Observation {
        match model.cards.get(receipt) {
            Some(c) if c.title == self.title => Observation::Applied,
            Some(_) => Observation::Mismatch,
            None => Observation::Waiting,
        }
    }
}

impl Operation<Board> for Ticket {
    type Change = CardMove;
    fn bind(&self) -> c1::Action<'_, Board, CardMove> {
        let ticket = *self;
        c1::Action::on_row(
            ticket.id,
            "Claim",
            Policy::Covers(&[Atom::Work]),
            move |card: &Card| {
                let position = check_card(card, ticket, Stage::Queue)?;
                Ok(CardMove {
                    id: card.id,
                    version: card.version,
                    stage: Stage::Working,
                    set_actor_owner: true,
                    clear_owner: false,
                    note: "Claimed".to_owned(),
                    position,
                })
            },
        )
    }
}

impl Operation<Board> for Report {
    type Change = CardMove;
    fn bind(&self) -> c1::Action<'_, Board, CardMove> {
        let ticket = self.ticket;
        let kind = self.kind;
        let raw = self.text.as_str();
        c1::Action::on_row_as(
            ticket.id,
            "Report",
            Policy::Covers(&[Atom::Work]),
            move |card: &Card, actor: Uuid| {
                let position = check_card(card, ticket, Stage::Working)?;
                if card.assignee_id != Some(actor) {
                    return Err(Refusal::NotOwner);
                }
                let note = text(raw, 800)?;
                let (stage, clear_owner, note) = match kind {
                    Update::Progress => (Stage::Working, false, note),
                    Update::Ask => (Stage::Question, false, note),
                    Update::Handoff => (Stage::Queue, true, format!("Handoff · {note}")),
                    Update::Submit => (Stage::Review, false, note),
                };
                Ok(CardMove {
                    id: card.id,
                    version: card.version,
                    stage,
                    set_actor_owner: false,
                    clear_owner,
                    note,
                    position,
                })
            },
        )
    }
}

fn decide_move<'a>(
    ticket: Ticket,
    label: &'static str,
    from: Stage,
    to: Stage,
    note: &'static str,
) -> c1::Action<'a, Board, CardMove> {
    c1::Action::on_row(
        ticket.id,
        label,
        Policy::Covers(&[Atom::Decide]),
        move |card: &Card| {
            let position = check_card(card, ticket, from)?;
            Ok(CardMove {
                id: card.id,
                version: card.version,
                stage: to,
                set_actor_owner: false,
                clear_owner: false,
                note: note.to_owned(),
                position,
            })
        },
    )
}

impl Operation<Board> for AnswerYes {
    type Change = CardMove;
    fn bind(&self) -> c1::Action<'_, Board, CardMove> {
        decide_move(self.0, "Yes", Stage::Question, Stage::Working, "Yes")
    }
}

impl Operation<Board> for AnswerNo {
    type Change = CardMove;
    fn bind(&self) -> c1::Action<'_, Board, CardMove> {
        decide_move(self.0, "No", Stage::Question, Stage::Working, "No")
    }
}

impl Operation<Board> for ApproveCard {
    type Change = CardMove;
    fn bind(&self) -> c1::Action<'_, Board, CardMove> {
        decide_move(self.0, "Approve", Stage::Review, Stage::Done, "Approved")
    }
}

impl Operation<Board> for ReturnCard {
    type Change = CardMove;
    fn bind(&self) -> c1::Action<'_, Board, CardMove> {
        decide_move(
            self.0,
            "Send back",
            Stage::Review,
            Stage::Working,
            "Changes requested",
        )
    }
}

impl Effect<Board> for CardMove {
    type Row = Card;
    fn observe(&self, model: &Board, receipt: CardId) -> Observation {
        let Some(card) = model.cards.get(receipt) else {
            return Observation::Waiting;
        };
        c1::revision(self.version, card.version, card.stage == self.stage)
    }
}

impl ActionsFor<&Card> for Action {
    fn bind(card: &Card) -> Vec<Self> {
        let ticket = Ticket {
            id: card.id,
            version: card.version,
        };
        match card.stage {
            Stage::Queue => vec![Self::Claim(ticket)],
            Stage::Question => vec![Self::Yes(AnswerYes(ticket)), Self::No(AnswerNo(ticket))],
            Stage::Review => vec![
                Self::Approve(ApproveCard(ticket)),
                Self::Return(ReturnCard(ticket)),
            ],
            Stage::Working | Stage::Done => vec![],
        }
    }
}

impl Board {
    fn card_for(&self, action: &Action) -> Option<&Card> {
        use Action::*;
        let ticket = match action {
            Create(_) => return None,
            Claim(t) => *t,
            Report(r) => r.ticket,
            Yes(q) => q.0,
            No(q) => q.0,
            Approve(r) => r.0,
            Return(r) => r.0,
        };
        self.cards
            .get(ticket.id)
            .filter(|card| card.version == ticket.version)
    }
}

impl Resource for Board {
    const NAME: &'static str = "board";
    type Atom = Atom;
    type Refusal = Refusal;
    type Command = Action;
    type Change = Change;
    const DENIED: Refusal = Refusal::Denied;
    const SEES: Atom = Atom::Read;
    const ATOMS: &'static [Atom] = <Atom as c1::fsm::Finite>::ALL;
    fn permissions(&self) -> &Permissions<Atom> {
        &self.access
    }
    fn actor_id(&self) -> Option<Uuid> {
        Some(self.actor_id)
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
        self.card_for(action)
            .map(|c| {
                let last = c.history.last().map_or("", |e| e.text.as_str());
                format!("{} · {} · {}", self.title, c.title, last)
            })
            .unwrap_or_else(|| self.title.clone())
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
