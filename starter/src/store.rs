use super::*;
use c1::pg::{Error, Grant, Relation, Store};
use uuid::Uuid;
impl Store for Task {
    const READ: &'static [Relation<Atom>] = &[Relation::Detail("task")];
    async fn persist(grant: Grant<'_, '_, bool>) -> Result<Uuid, Error> {
        let (tx, s, change) = grant.into_parts();
        let row = tx
            .query_one(
                "UPDATE tasks SET done=$2 WHERE id=$1 RETURNING gen_random_uuid()",
                &[&s.target, &change],
            )
            .await?;
        Ok(row.get(0))
    }
}
