use super::*;
use c1::pg::{Error, Grant, Relation, Store};

impl Store for Board {
    const READ: &'static [Relation<Atom>] = &[Relation::List("cards")];
    async fn persist(grant: Grant<'_, '_, Change>) -> Result<Uuid, Error> {
        let (tx, scope, change) = grant.into_parts();
        let row = match change {
            Change::New(title) => {
                tx.query_one(
                    "INSERT INTO cards(target_id,title,stage,history)
                     SELECT $1,$2,'queue',jsonb_build_array(jsonb_build_object('author',name,'text','Created'))
                     FROM actors WHERE id=$3 RETURNING id",
                    &[&scope.target, &title, &scope.actor],
                ).await?
            }
            Change::Replace(card) => {
                let previous = card.version - 1;
                let next = serde_json::to_value(&card)?;
                tx.query_one(
                    "UPDATE cards SET stage=$3::jsonb->>'stage', owner=$3::jsonb->>'owner',
                         history=$3::jsonb->'history', version=version+1, updated=clock_timestamp()
                     WHERE target_id=$1 AND id=$2 AND version=$4 RETURNING id",
                    &[&scope.target, &card.id.0, &next, &previous],
                ).await?
            }
        };
        Ok(row.get(0))
    }
}
