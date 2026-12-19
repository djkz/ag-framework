use super::model::*;
use c1::{BoundPage, Form, Page, Records, Row, Screen, Section, View, form_for};
impl Desk {
    fn history_title(&self) -> &'static str {
        match self.history() {
            History::Queue => "Desk queue",
            History::Personal => "Your reservations",
        }
    }
    fn customer_name(&self, r: &Reservation) -> &str {
        self.customers
            .get(r.customer_id)
            .map(|c| c.name.as_str())
            .unwrap_or("Unavailable customer")
    }
    fn name(&self, id: InventoryId) -> &str {
        self.inventory(id)
            .map(|s| s.name.as_str())
            .unwrap_or("Unavailable equipment")
    }
}

impl Reservation {
    fn row(&self, title: String) -> Row<Form<Command>> {
        let status = match self.state() {
            ReservationState::Reserved => "Reserved",
            ReservationState::Released => "Released",
            ReservationState::Cancelled => "Cancelled",
        };
        let row = Row::record(title, form_for(self.id)).detail(status);
        if self.pickup_reminded() {
            row.detail("Pickup reminder sent")
        } else {
            row
        }
    }
}

fn history_page(
    page: BoundPage<Command>,
    groups: Histories<'_>,
    caption: impl Fn(&Booking<'_>) -> String,
) -> BoundPage<Command> {
    let mut page = page.intro("Current reservations and history");
    if groups.is_empty() {
        return page.section(Section::new("Reservations", []).empty("No reservations yet."));
    }
    for (name, history) in groups {
        let summary = format!(
            "{} current · {} past",
            history.current.len(),
            history.past.len()
        );
        let rows = history.current.into_iter().chain(history.past).map(|b| {
            let title = format!("{} · {} #{}", caption(&b), b.location, b.reservation.number);
            b.reservation.row(title).at(b.source)
        });
        page = page.section(Section::new(name, rows).summary(summary));
    }
    page
}

fn inventory_page(data: &Records<Desk>, page: BoundPage<Command>) -> BoundPage<Command> {
    let mut page = page.intro("Availability and bookings by location");
    let mut locations: Vec<_> = data.iter().collect();
    locations.sort_by_key(|desk| &desk.model.title);
    for desk in locations {
        for mut section in desk.page().sections {
            section.title = format!("{} · {}", desk.model.title, section.title);
            page = page.section(section);
        }
    }
    page
}

impl Screen for Desk {
    fn page(&self) -> Page<Form<Command>> {
        let stock = self.stock.iter().map(|s| {
            Row::new(&s.name, form_for(s.id)).detail(format!("{} available", s.available()))
        });
        let bookings = self.reservations.iter().map(|r| {
            r.row(format!(
                "{} · {} #{}",
                self.name(r.inventory),
                self.customer_name(r),
                r.number
            ))
        });
        Page::new(&self.title)
            .intro(format!("{} · Pickup location", self.actor))
            .section(Section::new("Equipment", stock))
            .section(Section::new(self.history_title(), bookings).empty("No reservations yet."))
    }

    const COLLECTION: Option<c1::Collection<Self>> = Some(c1::Collection {
        requires: Atom::ReadQueue,
        validate: validate_queues,
        together: Some("All views"),
        views: &[
            View {
                title: "Customers",
                render: |data, page| history_page(page, customers(data), |b| b.stock.name.clone()),
            },
            View {
                title: "Inventory",
                render: inventory_page,
            },
            View {
                title: "Equipment history",
                render: |data, page| {
                    history_page(page, equipment_history(data), |b| b.customer.name.clone())
                },
            },
        ],
    });

    const SECTION: &'static str = "Tool desk";
    fn context(&self, _command: &Command) -> String {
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
                        self.customer_name(r),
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
