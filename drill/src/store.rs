use crate::model::*;
use c1::pg::{Error, Grant, Relation, Store};
use uuid::Uuid;

impl Store for Desk {
    const READ: &'static [Relation<Atom>] = &[
        Relation::List("stock"),
        Relation::Owned("customers", Atom::ReadQueue),
        Relation::Owned("reservations", Atom::ReadQueue),
    ];
    async fn persist(grant: Grant<'_, '_, Change>) -> Result<Uuid, Error> {
        let (tx, scope, change) = grant.into_parts();
        let row = match change {
            Change::Reserve(unit) => {
                tx.query_one(
                    "INSERT INTO reservations(desk, inventory, customer)
                 VALUES ($1, $2, $3) RETURNING id",
                    &[&scope.target, &unit.inventory().0, &scope.actor],
                )
                .await?
            }
            Change::Cancel(id) => {
                tx.query_one(
                    "UPDATE reservations SET released_at=now(),cancelled=true
                     WHERE desk=$1 AND id=$2 AND customer=$3 AND released_at IS NULL RETURNING id",
                    &[&scope.target, &id.0, &scope.actor],
                )
                .await?
            }
            Change::Release(id) => {
                tx.query_one(
                    "UPDATE reservations SET released_at = now()
                 WHERE desk = $1 AND id = $2 AND released_at IS NULL RETURNING id",
                    &[&scope.target, &id.0],
                )
                .await?
            }
        };
        Ok(row.get(0))
    }
}
