use super::*;
use c1::pg::{Error, Grant, Migration, Persist, Relation, Store, Writable, Write};
mod db;
use db::*;

impl Store for Task {
    const MIGRATIONS: &'static [Migration] = &[Migration {
        name: "0001_starter",
        sql: include_str!("../migrations/0001_starter.sql"),
    }];
    const VIEWS: &'static str = include_str!("../views.sql");
    const SCHEMA: &'static [c1::pg::Binding] = db::SCHEMA;
    const READ: &'static [Relation<Atom>] = Self::READS;
    fn command_schema() -> Option<serde_json::Value> {
        Some(serde_json::to_value(schemars::schema_for!(Command)).unwrap())
    }
}

c1::statements! {
    pub enum TaskStep {
        @guards Task { Task: TaskRow }
        Save { id: TaskId, version: i32, done: bool } => tasks::update().versioned().from_the_row(),
    }
}

impl Persist<Task> for SetDone {
    type Steps = TaskStep;
    const ON_MISS: Option<Refusal> = Some(Refusal::Changed);
    async fn persist(
        self,
        grant: Grant<'_, '_, Task, Self>,
    ) -> Result<Write<Refusal, TaskId>, Error> {
        grant
            .finish(TaskStep::Save {
                id: self.id,
                version: self.version,
                done: self.done,
            })
            .await
    }
}
