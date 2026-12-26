//! A stored row this version cannot read is set aside. The rest of the book
//! stays open, the page says a record is missing, and the reason is logged.
use super::{Error, Store};
use crate::{Aside, delta::Replicated};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// A view/schema bug (missing field or wrong JSON type) must fail loudly rather
/// than silently emptying a whole list. Only domain-value errors are set aside.
fn structural(why: &str) -> bool {
    why.starts_with("missing field ") || why.starts_with("invalid type: ")
}

impl Aside {
    pub(super) fn join(&mut self, other: Self) {
        for (list, ids) in other.0 {
            self.0.entry(list).or_default().extend(ids);
        }
    }
    /// Take the unreadable rows out of one list.
    pub(super) fn sift<M: Store + Replicated>(
        &mut self,
        list: &str,
        rows: &mut Value,
    ) -> Result<(), Error> {
        self.0.remove(list);
        if let Some(rows) = rows.as_array_mut() {
            let mut kept = Vec::with_capacity(rows.len());
            for row in rows.drain(..) {
                if let Some(sent) = self.fits::<M>(list, row)? {
                    kept.push(sent);
                }
            }
            *rows = kept;
        }
        Ok(())
    }
    /// The row as its Rust type sends it.
    pub(super) fn fits<M: Store + Replicated>(
        &mut self,
        list: &str,
        row: Value,
    ) -> Result<Option<Value>, Error> {
        let id = row["id"].as_str().and_then(|id| id.parse().ok());
        match M::typed(list, row) {
            Ok(row) => {
                self.seen(list, id);
                Ok(Some(row))
            }
            Err(why) => {
                if structural(&why) {
                    return Err(format!("read_{list} structural mismatch: {why}").into());
                }
                let id = id.unwrap_or_default();
                report(list, id, &why);
                self.0.entry(list.into()).or_default().insert(id);
                Ok(None)
            }
        }
    }
    /// It reads again, or is gone.
    pub(super) fn seen(&mut self, list: &str, id: Option<Uuid>) {
        if let (Some(ids), Some(id)) = (self.0.get_mut(list), id) {
            ids.remove(&id);
            if ids.is_empty() {
                self.0.remove(list);
            }
        }
    }
}

/// Once per row, not once per page.
fn report(list: &str, id: Uuid, why: &str) {
    static TOLD: std::sync::Mutex<BTreeSet<(String, Uuid)>> =
        std::sync::Mutex::new(BTreeSet::new());
    let new = TOLD
        .lock()
        .is_ok_and(|mut told| told.insert((list.into(), id)));
    if new {
        eprintln!("read_{list} {id} was set aside: {why}");
    }
}

pub(super) fn decode<M: Store + Replicated>(mut book: Value) -> Result<(M, Aside), Error> {
    let mut aside = Aside::default();
    if let Ok(model) = M::deserialize(&book) {
        return Ok((model, aside));
    }
    for list in M::ROWS {
        if let Some(rows) = book.get_mut(*list) {
            aside.sift::<M>(list, rows)?;
        }
    }
    Ok((serde_json::from_value(book)?, aside))
}

/// Every stored row that this version cannot read, for whoever upgrades the book.
pub(super) async fn stored<M: Store + crate::Screen>() -> Result<Vec<String>, Error> {
    let db = super::connect().await?;
    let rows_meta = M::row_types();
    let mut found = BTreeMap::<&str, Vec<String>>::new();
    for list in M::ROWS {
        // Whose row it is depends on who asks.
        let owned = super::reader::owned::<M>(list);
        let count_fields: Vec<&'static str> = M::COUNTS
            .iter()
            .filter(|c| c.into == *list)
            .map(|c| c.field)
            .collect();
        let row_meta = rows_meta.iter().find(|r| r.relation() == *list);
        let cols = match row_meta {
            Some(row) => row.columns(M::SCHEMA, &[]),
            None => "r.*".into(),
        };
        let mut extra = String::new();
        if owned {
            extra.push_str(", false AS mine");
        }
        for field in count_fields {
            extra.push_str(&format!(", 0::bigint AS \"{field}\""));
        }
        let sql = format!("SELECT r.id, {cols}{extra} FROM read_{list} r");
        let skip: &[&str] = if row_meta.is_some_and(|r| r.has("owner_id")) {
            &["target_id", "sort_key"]
        } else {
            &["target_id", "owner_id", "sort_key"]
        };
        for row in db.query(&sql, &[]).await? {
            let obj = super::codec::row_to_json_skip(&row, 1, skip)?;
            if let Err(why) = M::typed(list, obj) {
                let id: Uuid = row.try_get(0)?;
                found.entry(list).or_default().push(format!("{id}: {why}"));
            }
        }
    }
    Ok(found
        .into_iter()
        .map(|(list, rows)| {
            let some = rows.iter().take(3).cloned().collect::<Vec<_>>().join("\n  ");
            format!("{} of read_{list} cannot be read by this version. The page leaves them out.\n  {some}", rows.len())
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn structural_errors_are_not_silently_set_aside() {
        assert!(structural("missing field `price_version`"));
        assert!(structural("invalid type: integer `1`, expected a string"));
        assert!(!structural(
            "unknown variant `actve`, expected one of `active`"
        ));
        assert!(!structural("Unknown crop"));
    }
}
