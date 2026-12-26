use c1::{
    Action, Actions, ActionsFor, Dispatch, Editable, Effect, Observation, Operation, Permissions,
    Policy, Resource, Rows, form_for,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
struct ItemId(Uuid);
impl From<Uuid> for ItemId {
    fn from(id: Uuid) -> Self {
        Self(id)
    }
}
impl From<ItemId> for Uuid {
    fn from(id: ItemId) -> Self {
        id.0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Atom {
    Read,
    Write,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Refusal {
    Denied,
    Empty,
}

#[derive(Clone, PartialEq, Serialize, Deserialize, c1::Keyed)]
struct Item {
    id: ItemId,
    body: String,
    title: String,
    #[serde(default)]
    mine: bool,
}

#[derive(Clone, PartialEq, Serialize, Deserialize, c1::Replicated)]
#[reads]
struct Book {
    access: Permissions<Atom>,
    #[list]
    items: Rows<Item>,
}

impl Resource for Book {
    type Atom = Atom;
    type Command = Command;
    type Change = Change;
    type Refusal = Refusal;
    const NAME: &'static str = "flatten_test";
    const DENIED: Refusal = Refusal::Denied;
    const SEES: Atom = Atom::Read;
    fn permissions(&self) -> &Permissions<Atom> {
        &self.access
    }
}

#[derive(Serialize)]
struct EmptySteps;
impl c1::pg::Statements for EmptySteps {
    type Inputs = ();
    fn declarations() -> Vec<c1::pg::Declaration> {
        vec![]
    }
    fn step(&self) -> &'static str {
        ""
    }
    fn pg_params(
        &self,
    ) -> Result<std::collections::BTreeMap<&'static str, c1::pg::PgValue>, c1::pg::Error> {
        Ok(Default::default())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct AddNote {
    body: String,
}
struct NoteChange {
    body: String,
}
impl Effect<Book> for NoteChange {
    type Row = Item;
    fn observe(&self, model: &Book, receipt: ItemId) -> Observation {
        match model.items.get(receipt) {
            Some(row) if row.body == self.body => Observation::Applied,
            Some(_) => Observation::Mismatch,
            None => Observation::Waiting,
        }
    }
}
impl c1::pg::Persist<Book> for NoteChange {
    type Steps = EmptySteps;
    async fn persist(
        self,
        _grant: c1::pg::Grant<'_, '_, Book, Self>,
    ) -> Result<c1::pg::Write<Refusal, ItemId>, c1::pg::Error> {
        Ok(c1::pg::Write::Applied(ItemId(Uuid::nil())))
    }
}
impl Operation<Book> for AddNote {
    type Change = NoteChange;
    fn bind(&self) -> Action<'_, Book, Self::Change> {
        Action::create(
            "Add Note",
            Policy::Covers(&[Atom::Read, Atom::Write]),
            || {
                if self.body.trim().is_empty() {
                    return Err(Refusal::Empty);
                }
                Ok(NoteChange {
                    body: self.body.clone(),
                })
            },
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, c1::FormFields)]
struct Draft {
    #[field("Title")]
    title: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ReviseDraft {
    id: ItemId,
    input: Draft,
}
struct DraftChange {
    title: String,
}
impl Effect<Book> for DraftChange {
    type Row = Item;
    fn observe(&self, model: &Book, receipt: ItemId) -> Observation {
        match model.items.get(receipt) {
            Some(row) if row.title == self.title => Observation::Applied,
            Some(_) => Observation::Mismatch,
            None => Observation::Waiting,
        }
    }
}
impl c1::pg::Persist<Book> for DraftChange {
    type Steps = EmptySteps;
    async fn persist(
        self,
        _grant: c1::pg::Grant<'_, '_, Book, Self>,
    ) -> Result<c1::pg::Write<Refusal, ItemId>, c1::pg::Error> {
        Ok(c1::pg::Write::Applied(ItemId(Uuid::nil())))
    }
}
impl Operation<Book> for ReviseDraft {
    type Change = DraftChange;
    fn bind(&self) -> Action<'_, Book, Self::Change> {
        Action::create(
            "Revise Draft",
            Policy::Covers(&[Atom::Read, Atom::Write]),
            || {
                if self.input.title.trim().is_empty() {
                    return Err(Refusal::Empty);
                }
                Ok(DraftChange {
                    title: self.input.title.clone(),
                })
            },
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Ping {
    note: String,
}
struct PingChange;
impl Effect<Book> for PingChange {
    type Row = Item;
    fn observe(&self, _model: &Book, _receipt: ItemId) -> Observation {
        Observation::Applied
    }
}
impl c1::pg::Persist<Book> for PingChange {
    type Steps = EmptySteps;
    async fn persist(
        self,
        _grant: c1::pg::Grant<'_, '_, Book, Self>,
    ) -> Result<c1::pg::Write<Refusal, ItemId>, c1::pg::Error> {
        Ok(c1::pg::Write::Applied(ItemId(Uuid::nil())))
    }
}
impl Operation<Book> for Ping {
    type Change = PingChange;
    fn bind(&self) -> Action<'_, Book, Self::Change> {
        Action::create("Ping", Policy::Whole(&[Atom::Read]), || Ok(PingChange))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, c1::Actions)]
#[serde(rename_all = "snake_case")]
#[actions(Book, into = Command)]
enum NoteCmd {
    #[edit(body: String, "Note")]
    AddNote(AddNote),
    #[form(input: Draft, fields)]
    ReviseDraft(ReviseDraft),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, c1::Actions)]
#[serde(rename_all = "snake_case")]
#[actions(Book)]
enum Command {
    Ping(Ping),
    #[flatten]
    #[serde(untagged)]
    Notes(NoteCmd),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Key(u32);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, c1::Actions)]
#[serde(rename_all = "snake_case")]
#[actions(into = KeyRoot)]
enum KeySub {
    Approve(Key),
    Reject(Key),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, c1::Actions)]
#[serde(rename_all = "snake_case")]
enum KeyRoot {
    Reset,
    #[flatten]
    #[serde(untagged)]
    Sub(KeySub),
}

#[test]
fn flatten_preserves_wire_json_names_contracts_edits_forms_and_dispatch() {
    let id = ItemId(Uuid::from_u128(42));
    let book: Book = serde_json::from_value(json!({
        "access": {"read": true, "write": true},
        "items": [{"id": id, "body": "Hello", "title": "Initial", "mine": true}]
    }))
    .unwrap();

    // Actions::names() and Dispatch::contracts() preserve declaration order.
    assert_eq!(Command::names(), vec!["Ping", "AddNote", "ReviseDraft"]);
    let contracts = Command::contracts();
    let contract_names: Vec<_> = contracts.iter().map(|c| c.action).collect();
    assert_eq!(contract_names, vec!["Ping", "AddNote", "ReviseDraft"]);
    assert!(contracts[1].field.is_some());
    assert!(contracts[2].draft.is_some());

    // Flat wire JSON matches a non-flattened enum 1-for-1.
    let add = Command::from(NoteCmd::AddNote(AddNote {
        body: "Hello".into(),
    }));
    let wire = serde_json::to_value(&add).unwrap();
    assert_eq!(wire, json!({"add_note": {"body": "Hello"}}));
    assert_eq!(serde_json::from_value::<Command>(wire).unwrap(), add);
    assert_eq!(add.name(), "AddNote");

    let revise = Command::from(NoteCmd::ReviseDraft(ReviseDraft {
        id,
        input: Draft {
            title: "Updated".into(),
        },
    }));
    let wire = serde_json::to_value(&revise).unwrap();
    assert_eq!(
        wire,
        json!({"revise_draft": {"id": id, "input": {"title": "Updated"}}})
    );
    assert_eq!(serde_json::from_value::<Command>(wire).unwrap(), revise);
    assert_eq!(revise.name(), "ReviseDraft");

    // #[edit] generates TextEdit<Command, String> directly.
    let edit: c1::TextEdit<Command, String> = AddNote {
        body: String::new(),
    }
    .edit();
    assert_eq!(edit.property(), "AddNote.body");
    let _edit_form: c1::Form<Command> = edit.form();

    // #[form] generates Fields<Command, Draft> directly.
    let fields: c1::Fields<Command, Draft> = ReviseDraft {
        id,
        input: Draft {
            title: "Initial".into(),
        },
    }
    .fields();
    let _draft_form: c1::Form<Command> = fields.form();

    // form_field and probe_input delegate cleanly through #[flatten].
    let mut cmd = add.clone();
    *cmd.form_field("body").unwrap() = "Edited".into();
    assert_eq!(
        serde_json::to_value(&cmd).unwrap(),
        json!({"add_note": {"body": "Edited"}})
    );
    assert!(add.probe_input(&book).unwrap().is_none());

    let mut form_cmd = revise.clone();
    *form_cmd.form_field("title").unwrap() = "Renamed".into();
    assert_eq!(
        serde_json::to_value(&form_cmd).unwrap(),
        json!({"revise_draft": {"id": id, "input": {"title": "Renamed"}}})
    );

    // Dispatch observe works through the flattened Change wrapper.
    let change = Change::Notes(NoteCmdChange::AddNote(NoteChange {
        body: "Hello".into(),
    }));
    assert_eq!(Command::observe(&change, &book, id.0), Observation::Applied);

    // ActionsFor<Key> forwards through #[actions(into = KeyRoot)] and #[flatten].
    assert_eq!(KeyRoot::names(), vec!["Reset", "Approve", "Reject"]);
    assert_ne!(KeyRoot::Reset, KeyRoot::Sub(KeySub::Approve(Key(7))));
    assert_eq!(
        <KeyRoot as ActionsFor<Key>>::bind(Key(7)),
        vec![
            KeyRoot::Sub(KeySub::Approve(Key(7))),
            KeyRoot::Sub(KeySub::Reject(Key(7))),
        ]
    );
    let _key_form: c1::Form<KeyRoot> = form_for(Key(7));
    let _note_form: c1::Form<Command> = form_for(AddNote {
        body: "Direct".into(),
    });
}
