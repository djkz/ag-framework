use c1::{Action, Effect, Observation, Operation, Permissions, Policy, Records, Resource, Rows};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

macro_rules! id {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        #[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
        #[serde(transparent)]
        pub struct $name(pub Uuid);
        impl From<Uuid> for $name {
            fn from(id: Uuid) -> Self {
                Self(id)
            }
        }
        impl From<$name> for Uuid {
            fn from(id: $name) -> Self {
                id.0
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        impl c1::pg::Storage for $name {
            type Stored = Uuid;
            fn to_stored(&self) -> Result<Uuid, c1::pg::Error> {
                Ok(self.0)
            }
        }
    };
}

id!(InventoryId);
id!(ReservationId);
id!(CustomerId);
id!(EquipmentId);

#[derive(Clone, PartialEq, Serialize, Deserialize, c1::Keyed)]
pub struct Customer {
    pub id: CustomerId,
    pub name: String,
    #[serde(default)]
    pub mine: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, c1::fsm::Finite)]
#[serde(rename_all = "snake_case")]
pub enum Atom {
    Read,
    Reserve,
    Release,
    ReadQueue,
    Cancel,
}

#[derive(Clone, PartialEq, Serialize, Deserialize, c1::Keyed)]
#[calculation(available = units.saturating_sub(active))]
pub struct Stock {
    pub id: InventoryId,
    pub equipment_id: EquipmentId,
    pub name: String,
    pub units: u32,
    pub active: u32,
}
impl Stock {
    fn available_unit(&self) -> Result<AvailableUnit, Refusal> {
        if self.available() == 0 {
            return Err(Refusal::Unavailable);
        }
        Ok(AvailableUnit(self.id))
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize, c1::Keyed)]
#[calculation(held_by_me = mine && active)]
#[calculation(pickup_reminded = active && reminded)]
pub struct Reservation {
    pub id: ReservationId,
    pub number: i64,
    pub inventory: InventoryId,
    pub customer_id: CustomerId,
    pub mine: bool,
    pub cancelled: bool,
    pub active: bool,
    pub reminded: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct MyHold(InventoryId);
impl c1::Membership<Reservation> for MyHold {
    fn group(row: &Reservation) -> Option<Self> {
        row.held_by_me().then_some(MyHold(row.inventory))
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize, c1::Replicated)]
#[reads]
// Publish the count to everyone at this desk. Holder identities stay scoped.
#[target_count(stock.active = reservations.inventory if active, scope = target_id)]
pub struct Desk {
    pub title: String,
    pub actor: String,
    pub actor_id: Uuid,
    access: Permissions<Atom>,
    #[list]
    pub stock: Rows<Stock>,
    #[list]
    pub customers: Rows<Customer>,
    #[list]
    pub reservations: Rows<Reservation, MyHold>,
}

#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Release(pub ReservationId);

#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Cancel(pub ReservationId);

#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, c1::Actions)]
#[actions(Desk)]
pub enum Command {
    #[tool("Reserve one unit by inventory ID.")]
    Reserve(InventoryId),
    #[tool("Release a reservation as staff.")]
    Release(Release),
    #[tool("Cancel your own reservation.")]
    Cancel(Cancel),
}

impl c1::ActionsFor<ReservationId> for Command {
    fn bind(id: ReservationId) -> Vec<Self> {
        vec![Self::Release(Release(id)), Self::Cancel(Cancel(id))]
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
    Forbidden,
    Unavailable,
    AlreadyReserved,
    NoLongerActive,
}

pub struct AvailableUnit(pub InventoryId);
impl AvailableUnit {
    pub fn inventory(self) -> InventoryId {
        self.0
    }
}

pub struct ReleaseReservation(pub ReservationId);
pub struct CancelReservation(pub ReservationId);

/// Facts checked alongside the locked stock row before creating a reservation.
pub struct HoldCheck {
    pub active_count: u32,
    pub already_held: bool,
}

impl c1::Inputs<Desk> for InventoryId {
    type Facts = HoldCheck;
    fn resident(&self, book: &Desk) -> HoldCheck {
        let active_count = book.inventory(*self).map_or(0, |s| s.active);
        HoldCheck {
            active_count,
            already_held: book.already_reserved(*self),
        }
    }
}

impl Operation<Desk> for InventoryId {
    type Change = AvailableUnit;
    fn bind(&self) -> Action<'_, Desk, AvailableUnit> {
        let id = *self;
        Action::on_row_with::<Stock, _>(
            id,
            "Reserve",
            Policy::Covers(&[Atom::Reserve]),
            self,
            move |stock: &Stock, facts: HoldCheck| {
                let live = Stock {
                    active: facts.active_count,
                    ..stock.clone()
                };
                let unit = live.available_unit()?;
                if facts.already_held {
                    return Err(Refusal::AlreadyReserved);
                }
                Ok(unit)
            },
        )
    }
}

impl Effect<Desk> for AvailableUnit {
    type Row = Reservation;
    fn observe(&self, model: &Desk, receipt: ReservationId) -> Observation {
        match model.reservations.get(receipt) {
            Some(r) if r.inventory == self.0 => Observation::Applied,
            Some(_) => Observation::Mismatch,
            None => Observation::Waiting,
        }
    }
}

impl Operation<Desk> for Release {
    type Change = ReleaseReservation;
    fn bind(&self) -> Action<'_, Desk, ReleaseReservation> {
        let id = self.0;
        Action::on_row(
            id,
            "Release",
            Policy::Whole(&[Atom::Release, Atom::ReadQueue]),
            move |r: &Reservation| {
                if !r.active {
                    return Err(Refusal::NoLongerActive);
                }
                Ok(ReleaseReservation(r.id))
            },
        )
    }
}

impl Effect<Desk> for ReleaseReservation {
    type Row = Reservation;
    fn observe(&self, model: &Desk, receipt: ReservationId) -> Observation {
        match model.reservations.get(receipt) {
            Some(r) if !r.active && !r.cancelled => Observation::Applied,
            Some(r) if r.cancelled => Observation::Superseded,
            _ => Observation::Waiting,
        }
    }
}

impl Operation<Desk> for Cancel {
    type Change = CancelReservation;
    fn bind(&self) -> Action<'_, Desk, CancelReservation> {
        let id = self.0;
        Action::on_row(
            id,
            "Cancel",
            Policy::Covers(&[Atom::Cancel]),
            move |r: &Reservation| {
                if !r.active {
                    return Err(Refusal::NoLongerActive);
                }
                Ok(CancelReservation(r.id))
            },
        )
    }
}

impl Effect<Desk> for CancelReservation {
    type Row = Reservation;
    fn observe(&self, model: &Desk, receipt: ReservationId) -> Observation {
        match model.reservations.get(receipt) {
            Some(r) if !r.active && r.cancelled => Observation::Applied,
            Some(r) if !r.active => Observation::Superseded,
            _ => Observation::Waiting,
        }
    }
}

pub struct Booking<'a> {
    pub source: c1::Origin<'a, Desk>,
    pub stock: &'a Stock,
    pub customer: &'a Customer,
    pub location: &'a str,
    pub reservation: &'a Reservation,
}

#[derive(Default)]
pub struct BookingHistory<'a> {
    pub current: Vec<Booking<'a>>,
    pub past: Vec<Booking<'a>>,
}

pub enum ReservationState {
    Reserved,
    Released,
    Cancelled,
}

impl Reservation {
    pub fn state(&self) -> ReservationState {
        if self.cancelled {
            ReservationState::Cancelled
        } else if self.active {
            ReservationState::Reserved
        } else {
            ReservationState::Released
        }
    }
}

pub enum History {
    Personal,
    Queue,
}
impl Desk {
    pub fn history(&self) -> History {
        if self.access.holds(Atom::ReadQueue) {
            History::Queue
        } else {
            History::Personal
        }
    }

    pub fn inventory(&self, id: InventoryId) -> Option<&Stock> {
        self.stock.get(id)
    }
    pub fn reservation(&self, id: ReservationId) -> Option<&Reservation> {
        self.reservations.get(id)
    }
    pub(crate) fn already_reserved(&self, id: InventoryId) -> bool {
        self.reservations.count(MyHold(id)) > 0
    }
}

impl Resource for Desk {
    const NAME: &'static str = "drill";
    type Command = Command;
    type Change = Change;
    type Refusal = Refusal;
    type Atom = Atom;
    const DENIED: Refusal = Refusal::Forbidden;
    const SEES: Atom = Atom::Read;
    const ATOMS: &'static [Atom] = <Atom as c1::fsm::Finite>::ALL;

    fn permissions(&self) -> &Permissions<Atom> {
        &self.access
    }
    fn actor_id(&self) -> Option<Uuid> {
        Some(self.actor_id)
    }
}

// Only the authorized, cross-desk read can provide these facts.
pub trait ReadsBookings {
    fn bookings(&self) -> impl Iterator<Item = Booking<'_>>;
}

impl ReadsBookings for Records<Desk> {
    fn bookings(&self) -> impl Iterator<Item = Booking<'_>> {
        self.iter().flat_map(|desk| {
            desk.model
                .reservations
                .iter()
                .map(move |reservation| Booking {
                    source: desk.origin(),
                    location: &desk.model.title,
                    stock: desk
                        .model
                        .inventory(reservation.inventory)
                        .expect("checked inventory reference"),
                    customer: desk
                        .model
                        .customers
                        .get(reservation.customer_id)
                        .expect("checked customer reference"),
                    reservation,
                })
        })
    }
}

// Names are presentation. Two distinct keys must never collapse into one history.
pub type Histories<'a> = Vec<(&'a str, BookingHistory<'a>)>;
pub fn customers(data: &impl ReadsBookings) -> Histories<'_> {
    grouped(data, |b| (b.customer.id, &b.customer.name))
}
pub fn equipment_history(data: &impl ReadsBookings) -> Histories<'_> {
    grouped(data, |b| (b.stock.equipment_id, &b.stock.name))
}
fn grouped<'a, K: Ord>(
    data: &'a impl ReadsBookings,
    key: impl Fn(&Booking<'a>) -> (K, &'a str),
) -> Histories<'a> {
    let mut groups = BTreeMap::new();
    for b in data.bookings() {
        let (id, label) = key(&b);
        let (_, history) = groups
            .entry(id)
            .or_insert_with(|| (label, BookingHistory::default()));
        match b.reservation.state() {
            ReservationState::Reserved => history.current.push(b),
            ReservationState::Released | ReservationState::Cancelled => history.past.push(b),
        }
    }
    for (_, history) in groups.values_mut() {
        for list in [&mut history.current, &mut history.past] {
            list.sort_by_key(|b| std::cmp::Reverse(b.reservation.number));
        }
    }
    let mut result: Histories = groups.into_values().collect();
    result.sort_by_key(|(name, _)| *name);
    result
}

pub fn validate_queues(data: &Records<Desk>) -> Result<(), &'static str> {
    let mut ids = BTreeSet::new();
    let mut items = BTreeSet::new();
    let mut actor = None;
    let mut customers = BTreeMap::new();
    let mut equipment = BTreeMap::new();
    for desk in data.iter() {
        if actor
            .replace(&desk.model.actor)
            .is_some_and(|a| a != &desk.model.actor)
        {
            return Err("Mixed actors");
        }
        for holder in &desk.model.customers {
            if customers
                .insert(holder.id, &holder.name)
                .is_some_and(|old| old != &holder.name)
            {
                return Err("Inconsistent customer identity");
            }
        }
        for item in &desk.model.stock {
            if !items.insert(item.id) {
                return Err("Duplicate inventory");
            }
            if equipment
                .insert(item.equipment_id, &item.name)
                .is_some_and(|old| old != &item.name)
            {
                return Err("Inconsistent equipment identity");
            }
            if item.active > item.units {
                return Err("Overbooked inventory");
            }
        }
        for r in &desk.model.reservations {
            if !ids.insert(r.id) || (r.active && r.cancelled) {
                return Err("Invalid reservation");
            }
            if desk.model.customers.get(r.customer_id).is_none() {
                return Err("Incomplete customer reference");
            }
        }
    }
    Ok(())
}
