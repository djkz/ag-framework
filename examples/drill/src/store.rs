use crate::model::*;
use c1::pg::{
    Column, Error, Grant, Load, Migration, Persist, Probe, Relation, Store, ValueOf, Writable,
    Write,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
mod db;
use db::*;

impl Store for Desk {
    const MIGRATIONS: &'static [Migration] = &[Migration {
        name: "0001_drill",
        sql: include_str!("../migrations/0001_drill.sql"),
    }];
    const VIEWS: &'static str = include_str!("../views.sql");
    const SCHEMA: &'static [c1::pg::Binding] = db::SCHEMA;
    const READ: &'static [Relation<Atom>] = Self::READS;
    const PROJECT_ACTOR: bool = true;
    fn command_schema() -> Option<serde_json::Value> {
        Some(serde_json::to_value(schemars::schema_for!(Command)).unwrap())
    }
}

#[derive(Serialize, Deserialize, c1::Keyed)]
struct ReservationLock {
    id: ReservationId,
    owner_id: Uuid,
    active: bool,
}

c1::statements! {
    pub enum ReserveStep {
        @inputs HoldCheck
        @guards Desk { Stock: Stock }
        Holds { inventory: InventoryId } =>
            reservations::lock_under_as::<ReservationLock>(reservations::inventory),
        Create { inventory: InventoryId } =>
            reservations::insert().set(reservations::owner_id, ValueOf::Actor),
    }
}

impl Load<Desk> for InventoryId {
    async fn load(
        &self,
        probe: &mut Probe<'_, '_, Desk, AvailableUnit>,
    ) -> Result<HoldCheck, Error> {
        let rows: Vec<ReservationLock> = probe
            .lock_under(ReserveStep::Holds { inventory: *self })
            .await?;
        let actor = probe.actor();
        let active_count =
            u32::try_from(rows.iter().filter(|r| r.active).count()).unwrap_or(u32::MAX);
        let already_held = rows.iter().any(|r| r.active && r.owner_id == actor);
        Ok(HoldCheck {
            active_count,
            already_held,
        })
    }
}

impl Persist<Desk> for AvailableUnit {
    type Steps = ReserveStep;
    async fn persist(
        self,
        grant: Grant<'_, '_, Desk, Self>,
    ) -> Result<Write<Refusal, ReservationId>, Error> {
        grant
            .finish(ReserveStep::Create { inventory: self.0 })
            .await
    }
}

c1::statements! {
    pub enum ReleaseStep {
        @guards Desk { Reservation: Reservation }
        Close { id: ReservationId, active: bool } =>
            reservations::update().from_the_row(),
    }
}

impl Persist<Desk> for ReleaseReservation {
    type Steps = ReleaseStep;
    const ON_MISS: Option<Refusal> = Some(Refusal::NoLongerActive);
    async fn persist(
        self,
        grant: Grant<'_, '_, Desk, Self>,
    ) -> Result<Write<Refusal, ReservationId>, Error> {
        grant
            .finish(ReleaseStep::Close {
                id: self.0,
                active: false,
            })
            .await
    }
}

c1::statements! {
    pub enum CancelStep {
        @guards Desk { Reservation: Reservation }
        Cancel { id: ReservationId, active: bool, cancelled: bool } =>
            reservations::update().from_the_row(),
    }
}

impl Persist<Desk> for CancelReservation {
    type Steps = CancelStep;
    const ON_MISS: Option<Refusal> = Some(Refusal::NoLongerActive);
    async fn persist(
        self,
        grant: Grant<'_, '_, Desk, Self>,
    ) -> Result<Write<Refusal, ReservationId>, Error> {
        grant
            .finish(CancelStep::Cancel {
                id: self.0,
                active: false,
                cancelled: true,
            })
            .await
    }
}
