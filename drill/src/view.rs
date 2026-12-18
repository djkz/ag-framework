use super::model::*;
use c1::{Form, Page, Row, Screen, Section, form_for};
impl Desk {
    fn history_title(&self) -> &'static str {
        match self.history() {
            History::Queue => "Desk queue",
            History::Personal => "Your reservations",
        }
    }
    fn name(&self, id: InventoryId) -> &str {
        self.inventory(id)
            .map(|s| s.name.as_str())
            .unwrap_or("Unavailable equipment")
    }

    fn booking(&self, r: &Reservation, title: String) -> Row<Form<Command>> {
        let status = match r.state() {
            ReservationState::Reserved => "Reserved",
            ReservationState::Released => "Released",
            ReservationState::Cancelled => "Cancelled",
        };
        let row = Row::record(title, form_for(r.id)).detail(status);
        if r.pickup_reminded() {
            row.detail("Pickup reminder sent")
        } else {
            row
        }
    }
}

const CUSTOMERS: &str = "Customers";

fn customers_page(desks: &[c1::Workspace<Desk>]) -> c1::OverviewPage<Command> {
    let customers = Desk::customers(desks);
    let mut page = Page::new(CUSTOMERS).intro("Current reservations and history");
    if customers.is_empty() {
        return page.section(Section::new("Reservations", []).empty("No customers yet."));
    }
    for (name, history) in customers {
        let summary = format!(
            "{} current · {} past",
            history.current.len(),
            history.past.len()
        );
        let rows = history.current.into_iter().chain(history.past).map(|b| {
            let desk = &b.desk.model;
            let r = b.reservation;
            let title = format!("{} · {} #{}", desk.name(r.inventory), desk.title, r.number);
            desk.booking(r, title).at(b.desk)
        });
        page = page.section(Section::new(name, rows).summary(summary));
    }
    page
}

impl Screen for Desk {
    fn page(&self) -> Page<Form<Command>> {
        let stock = self.stock.iter().map(|s| {
            Row::new(&s.name, form_for(s.id)).detail(format!("{} available", s.available()))
        });
        let bookings = self.reservations.iter().map(|r| {
            self.booking(
                r,
                format!("{} · {} #{}", self.name(r.inventory), r.customer, r.number),
            )
        });
        Page::new(&self.title)
            .intro(format!("{} · Pickup location", self.actor))
            .section(Section::new("Equipment", stock))
            .section(Section::new(self.history_title(), bookings).empty("No reservations yet."))
    }

    const OVERVIEW: Option<c1::Overview<Self>> = Some(c1::Overview {
        title: CUSTOMERS,
        requires: Atom::ReadQueue,
        page: customers_page,
    });

    const SECTION: &'static str = "Tool desk";
    fn context(&self) -> String {
        format!("{} · {}", self.actor, self.title)
    }
    fn label(&self, c: &Command) -> String {
        match *c {
            Command::Reserve(id) => format!("Reserve {}", self.name(id)),
            Command::Cancel(id) => self
                .reservation(id)
                .map(|r| format!("Cancel {} #{}", self.name(r.inventory), r.number))
                .unwrap_or("Cancel reservation".into()),
            Command::Release(id) => self
                .reservation(id)
                .map(|r| {
                    format!(
                        "Release {} · {} #{}",
                        self.name(r.inventory),
                        r.customer,
                        r.number
                    )
                })
                .unwrap_or("Release reservation".into()),
        }
    }
    fn hide(reason: &Refusal) -> bool {
        matches!(reason, Refusal::Forbidden | Refusal::NoLongerActive)
    }
    fn refusal(r: &Refusal) -> &'static str {
        match r {
            Refusal::Forbidden => "You no longer have permission.",
            Refusal::Unavailable => "Unavailable",
            Refusal::AlreadyReserved => "You already reserved this item.",
            Refusal::NoLongerActive => "This reservation is no longer active.",
        }
    }
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    c1::browser::screen::<Desk>()
}
