use super::*;
use c1::pg::{Error, Grant, Migration, Persist, Relation, Store, ValueOf, Writable, Write};
mod db;
use db::*;

impl Store for Board {
    const MIGRATIONS: &'static [Migration] = &[Migration {
        name: "0001_board",
        sql: include_str!("../migrations/0001_board.sql"),
    }];
    const VIEWS: &'static str = include_str!("../views.sql");
    const SCHEMA: &'static [c1::pg::Binding] = db::SCHEMA;
    const READ: &'static [Relation<Atom>] = Self::READS;
    const PROJECT_ACTOR: bool = true;
    fn keys() -> Vec<c1::pg::Key> {
        vec![c1::pg::Key::of::<EntryId>(card_entries::id)]
    }
    fn command_schema() -> Option<serde_json::Value> {
        Some(serde_json::to_value(schemars::schema_for!(Action)).unwrap())
    }
}

c1::statements! {
    pub enum CreateStep {
        Card { title: String, stage: String } => cards::insert(),
        Entry { card_id: CardId, position: i32, text: String } =>
            card_entries::insert()
                .child_of(card_entries::card_id)
                .set(card_entries::author_id, ValueOf::Actor),
    }
}

impl Persist<Board> for NewCard {
    type Steps = CreateStep;
    async fn persist(
        self,
        mut grant: Grant<'_, '_, Board, Self>,
    ) -> Result<Write<Refusal, CardId>, Error> {
        let card_id = grant
            .save::<CardId>(CreateStep::Card {
                title: self.title,
                stage: Stage::Queue.as_str().to_owned(),
            })
            .await?;
        grant
            .save::<EntryId>(CreateStep::Entry {
                card_id,
                position: 1,
                text: "Created".to_owned(),
            })
            .await?;
        Ok(Write::Applied(card_id))
    }
}

c1::statements! {
    pub enum MoveStep {
        @guards Board { Card: Card }
        Claim { id: CardId, version: i32, stage: String } =>
            cards::update()
                .versioned()
                .from_the_row()
                .set(cards::assignee_id, ValueOf::Actor),
        Handoff { id: CardId, version: i32, stage: String } =>
            cards::update()
                .versioned()
                .from_the_row()
                .set(cards::assignee_id, ValueOf::Clear),
        Advance { id: CardId, version: i32, stage: String } =>
            cards::update().versioned().from_the_row(),
        Log { card_id: CardId, position: i32, text: String } =>
            card_entries::insert()
                .on(card_entries::card_id)
                .set(card_entries::author_id, ValueOf::Actor),
    }
}

impl Persist<Board> for CardMove {
    type Steps = MoveStep;
    const ON_MISS: Option<Refusal> = Some(Refusal::Changed);
    async fn persist(
        self,
        mut grant: Grant<'_, '_, Board, Self>,
    ) -> Result<Write<Refusal, CardId>, Error> {
        grant
            .save::<EntryId>(MoveStep::Log {
                card_id: self.id,
                position: self.position,
                text: self.note,
            })
            .await?;
        let step = if self.set_actor_owner {
            MoveStep::Claim {
                id: self.id,
                version: self.version,
                stage: self.stage.as_str().to_owned(),
            }
        } else if self.clear_owner {
            MoveStep::Handoff {
                id: self.id,
                version: self.version,
                stage: self.stage.as_str().to_owned(),
            }
        } else {
            MoveStep::Advance {
                id: self.id,
                version: self.version,
                stage: self.stage.as_str().to_owned(),
            }
        };
        grant.finish(step).await
    }
}
