//! The catalog can check a binding. A WHEN condition and procedure body
//! still need a positive and a negative walk.
use super::*;

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum After {
    Insert,
    UpdateOf(&'static str),
}
#[derive(Serialize)]
pub struct Trigger {
    pub table: &'static str,
    pub after: After,
    pub name: &'static str,
    pub function: &'static str,
    pub guarded: bool,
    pub destination: &'static str,
}
impl Trigger {
    pub(super) fn follows(&self, step: &Compiled) -> bool {
        self.table == step.table
            && match self.after {
                After::Insert => step.operation == "insert",
                After::UpdateOf(c) => step.operation == "update" && step.columns.contains(&c),
            }
    }

    pub(super) async fn check(&self, tx: &Db<'_>) -> Result<(), Error> {
        let column = match self.after {
            After::Insert => None,
            After::UpdateOf(c) => Some(c),
        };
        // tgtype = FOR EACH ROW (1) + AFTER (0) + INSERT (4) or UPDATE (16).
        let installed = tx.query_opt(
            "SELECT 1 FROM pg_trigger t
             JOIN pg_class src ON src.oid=t.tgrelid
             JOIN pg_proc f ON f.oid=t.tgfoid AND f.pronamespace=src.relnamespace
             JOIN pg_class dst ON dst.relnamespace=src.relnamespace AND dst.relname=$4 AND dst.relkind='r'
             LEFT JOIN pg_attribute col ON col.attrelid=src.oid AND col.attname=$5 AND NOT col.attisdropped
             WHERE src.relnamespace=current_schema()::regnamespace AND src.relname=$1
               AND t.tgname=$2 AND f.proname=$3 AND t.tgenabled IN ('O','A')
               AND NOT t.tgisinternal AND t.tgnargs=0 AND t.tgconstraint=0
               AND (t.tgqual IS NOT NULL)=$6
               AND CASE WHEN $5::name IS NULL THEN t.tgtype=5 AND t.tgattr=''::int2vector
                   ELSE t.tgtype=17 AND t.tgattr::text=col.attnum::text END",
            &[&self.table,&self.name,&self.function,&self.destination,&column,&self.guarded]).await?;
        if installed.is_none() {
            return Err(format!(
                "Missing, disabled or mismatched trigger {}.{} → {} → {}",
                self.table, self.name, self.function, self.destination
            )
            .into());
        }
        Ok(())
    }
}
