//! What an action holds while it decides, worked out from its declared steps.
//! It holds the rows it stands on, never the workspace. Two actions meet only
//! where they touch the same row, the same next number, or the same absence.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

type Name = &'static str;
#[derive(Default, Serialize)]
pub struct Holds {
    /// For what has no row to lock: the next number, a contact nobody has yet.
    /// Taken first, in alphabetical order.
    pub names: BTreeSet<String>,
    /// Tables of the rows held, in the order they are locked.
    pub rows: Vec<Name>,
    /// Those it changes. The others it only decides from, so they can be shared.
    pub updates: BTreeSet<Name>,
    pub writes: BTreeSet<Name>,
}

fn table(name: Name) -> Name {
    name.strip_prefix("read_").unwrap_or(name)
}

/// Columns whose absence some action relies on, by table.
fn absences<'a>(plans: impl Iterator<Item = &'a [Compiled]>) -> BTreeMap<Name, BTreeSet<Name>> {
    let mut all = BTreeMap::<_, BTreeSet<_>>::new();
    for step in plans.flatten().filter(|s| s.operation == "exists") {
        all.entry(table(step.table))
            .or_default()
            .extend(&step.columns);
    }
    all
}

/// Parent columns whose whole child set some action locks, by table.
fn child_sets<'a>(plans: impl Iterator<Item = &'a [Compiled]>) -> BTreeMap<Name, BTreeSet<Name>> {
    let mut all = BTreeMap::<_, BTreeSet<_>>::new();
    for step in plans.flatten().filter(|s| s.operation == "lock_under") {
        all.entry(table(step.table)).or_default().extend(step.owner);
    }
    all
}

fn holds(
    steps: &[Compiled],
    absent: &BTreeMap<Name, BTreeSet<Name>>,
    sets: &BTreeMap<Name, BTreeSet<Name>>,
) -> Holds {
    let mut held = Holds::default();
    let mut row = |name| {
        if !held.rows.contains(&name) {
            held.rows.push(name)
        }
    };
    for step in steps
        .iter()
        .filter(|s| matches!(s.operation, "lock" | "lock_many" | "lock_under"))
    {
        let own = table(step.table);
        let parent = step
            .locked_parent
            .as_ref()
            .map(|(parent, ..)| table(parent));
        // A guard holds the row that decides its permission before its own.
        let order = match step.scope {
            "guard" => [parent, Some(own)],
            _ => [Some(own), parent],
        };
        order.into_iter().flatten().for_each(&mut row);
    }
    for step in steps {
        if matches!(step.operation, "update" | "delete" | "delete_under") {
            row(step.table);
            held.updates.insert(step.table);
        } else if step.across.is_some() {
            row(table(step.table));
        }
    }
    for step in steps {
        let writes = matches!(
            step.operation,
            "insert" | "update" | "delete" | "delete_under"
        );
        if writes {
            held.writes.insert(step.table);
        }
        if let Some(column) = step.numbered {
            held.names.insert(format!("{}.{column}", step.table));
        }
        // Whoever looks for a value and whoever writes one take turns.
        if let Some(columns) = absent.get(table(step.table))
            && (step.operation == "exists"
                || writes && step.columns.iter().any(|c| columns.contains(c)))
        {
            held.names.insert(format!("a new {}", table(step.table)));
        }
        // Whoever locks a whole child set and whoever inserts, reparents, or deletes one take turns.
        if let Some(parents) = sets.get(table(step.table))
            && (step.operation == "lock_under"
                || step.operation == "insert"
                || step.operation == "delete"
                || step.operation == "delete_under"
                || step.operation == "update" && step.columns.iter().any(|c| parents.contains(c)))
        {
            held.names.insert(format!("a new {}", table(step.table)));
        }
    }
    held
}

/// Two actions that lock the same tables in opposite orders can wait for each
/// other forever, so the server refuses to start with such a pair.
pub(super) fn plan(contracts: &mut [Contract]) -> Result<(), Error> {
    let written: BTreeSet<_> = contracts
        .iter()
        .flat_map(|c| &c.statements)
        .filter(|s| matches!(s.operation, "insert" | "update" | "delete" | "delete_under"))
        .map(|s| s.table)
        .collect();
    let mut absent = absences(contracts.iter().map(|c| &c.statements[..]));
    let mut sets = child_sets(contracts.iter().map(|c| &c.statements[..]));
    // Nobody writes a calendar. Its absence cannot change under us.
    absent.retain(|table, _| written.contains(table));
    sets.retain(|table, _| written.contains(table));
    for contract in contracts.iter_mut() {
        contract.holds = holds(&contract.statements, &absent, &sets);
    }
    ordered(contracts.iter().map(|c| (c.action, &c.holds.rows[..]))).map(|_| ())
}

/// Validate `Store::FENCES` declarations against `Store::SCHEMA` (when present).
pub(super) fn validate_fences(fences: &[Fence], schema: &[Binding]) -> Result<(), Error> {
    let mut writers = BTreeSet::new();
    let base = |name: &str| schema.iter().find(|b| !b.view && b.name == name);
    for fence in fences {
        reader::identifier(fence.writing)?;
        if !writers.insert(fence.writing) {
            return Err(format!(
                "Duplicate Store::FENCES declaration for `{}`",
                fence.writing
            )
            .into());
        }
        if fence.must_hold.is_empty() {
            return Err(format!(
                "Fence on `{}` must require at least one table in must_hold",
                fence.writing
            )
            .into());
        }
        let mut reqs = BTreeSet::new();
        for &req in fence.must_hold {
            reader::identifier(req)?;
            if !reqs.insert(req) {
                return Err(format!(
                    "Fence on `{}` lists duplicate required table `{req}`",
                    fence.writing
                )
                .into());
            }
        }
        if let Some((parent_tbl, fk_col)) = fence.parent {
            reader::identifier(parent_tbl)?;
            reader::identifier(fk_col)?;
            if !reqs.contains(parent_tbl) {
                return Err(format!(
                    "Fence on `{}` names parent `{parent_tbl}` which is not in must_hold",
                    fence.writing
                )
                .into());
            }
        }
        if !schema.is_empty() {
            let Some(writing_binding) = base(fence.writing) else {
                return Err(
                    format!("Fence declares unknown base table `{}`", fence.writing).into(),
                );
            };
            for &req in fence.must_hold {
                if base(req).is_none() {
                    return Err(format!(
                        "Fence on `{}` requires unknown base table `{req}`",
                        fence.writing
                    )
                    .into());
                }
            }
            if let Some((parent_tbl, fk_col)) = fence.parent {
                if fence.writing != parent_tbl
                    && !writing_binding
                        .fields
                        .iter()
                        .any(|f| f.name == fk_col && f.parent == Some(parent_tbl))
                {
                    return Err(format!(
                        "Fence on `{}` requires FK `{}.{fk_col}` -> `{parent_tbl}`",
                        fence.writing, fence.writing
                    )
                    .into());
                }
                for &req in fence.must_hold {
                    if req == parent_tbl {
                        continue;
                    }
                    let req_binding = base(req).expect("validated base table");
                    if !req_binding
                        .fields
                        .iter()
                        .any(|f| f.name == fk_col && f.parent == Some(parent_tbl))
                    {
                        return Err(format!(
                            "Fence on `{}` requires FK `{req}.{fk_col}` -> `{parent_tbl}`",
                            fence.writing
                        )
                        .into());
                    }
                }
            }
        }
    }
    Ok(())
}

fn real_lock_base(step: &Compiled) -> Option<Name> {
    if !matches!(step.operation, "lock" | "lock_many" | "lock_under") {
        return None;
    }
    if let Some(base) = step.table.strip_prefix("read_") {
        (step.scope == "guard" || !step.hold.is_empty()).then_some(base)
    } else {
        Some(step.table)
    }
}

/// Statically verify every contract, trigger, and worker obeys `fences`.
pub(super) fn check_fences(
    contracts: &[Contract],
    fences: &[Fence],
    triggers: &[Trigger],
    workers: &[WorkerSpec],
) -> Result<(), Error> {
    if fences.is_empty() {
        return Ok(());
    }
    for trigger in triggers {
        if fences
            .iter()
            .any(|f| f.writing == trigger.table || f.writing == trigger.destination)
        {
            return Err(format!(
                "Trigger `{}` ({} -> {}) cannot target fenced table",
                trigger.name, trigger.table, trigger.destination
            )
            .into());
        }
    }
    for worker in workers {
        for &tbl in worker.writes {
            if let Some(f) = fences
                .iter()
                .find(|f| f.writing == tbl || f.parent.is_some_and(|(p, _)| p == tbl))
            {
                return Err(format!(
                    "Worker `{}` cannot declare write to fenced or parent table `{tbl}` (fenced by `{}`)",
                    worker.name, f.writing
                )
                .into());
            }
        }
    }
    for contract in contracts {
        for fence in fences {
            if !contract.holds.writes.contains(fence.writing) {
                continue;
            }
            for (write_idx, write_stmt) in contract.statements.iter().enumerate() {
                if !matches!(
                    write_stmt.operation,
                    "insert" | "update" | "delete" | "delete_under"
                ) || write_stmt.table != fence.writing
                {
                    continue;
                }
                let scope_label = match write_stmt.across {
                    Some((ct, cc)) => format!("across {ct}.{cc}"),
                    None => "local".to_owned(),
                };
                if let Some((parent_tbl, fk_col)) = fence.parent {
                    if !write_stmt.input.contains(&fk_col) {
                        return Err(format!(
                            "{}.{} writes {} without required parent FK column `{fk_col}` ({scope_label})",
                            contract.action, write_stmt.step, fence.writing
                        )
                        .into());
                    }
                    // Inserting a child into a newly-created parent row in the same uncommitted
                    // transaction (`.child_of(fk_col)` backed by an earlier `insert` into `parent_tbl`)
                    // is exclusive under MVCC — no concurrent writer can observe `parent_id` yet.
                    let inserts_into_new_parent = write_stmt.operation == "insert"
                        && write_stmt.child_of == Some((parent_tbl, fk_col))
                        && contract.statements[..write_idx].iter().any(|s| {
                            s.across == write_stmt.across
                                && s.operation == "insert"
                                && s.table == parent_tbl
                        });
                    if inserts_into_new_parent {
                        continue;
                    }
                    let parent_idx = contract.statements[..write_idx].iter().position(|s| {
                        s.across == write_stmt.across
                            && matches!(s.operation, "lock" | "lock_many")
                            && real_lock_base(s) == Some(parent_tbl)
                    });
                    for &req in fence.must_hold {
                        let ok = contract.holds.rows.contains(&req)
                            && if req == parent_tbl {
                                parent_idx.is_some()
                            } else {
                                parent_idx.is_some_and(|p_idx| {
                                    contract.statements[p_idx + 1..write_idx].iter().any(|s| {
                                        s.across == write_stmt.across
                                            && s.operation == "lock_under"
                                            && s.owner == Some(fk_col)
                                            && real_lock_base(s) == Some(req)
                                    })
                                })
                            };
                        if !ok {
                            return Err(format!(
                                "{}.{} writes {} without required lock on {req} ({scope_label})",
                                contract.action, write_stmt.step, fence.writing
                            )
                            .into());
                        }
                    }
                } else {
                    for &req in fence.must_hold {
                        let ok = contract.holds.rows.contains(&req)
                            && contract.statements[..write_idx].iter().any(|s| {
                                s.across == write_stmt.across && real_lock_base(s) == Some(req)
                            });
                        if !ok {
                            return Err(format!(
                                "{}.{} writes {} without required lock on {req} ({scope_label})",
                                contract.action, write_stmt.step, fence.writing
                            )
                            .into());
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

type NormalizedFences = BTreeMap<Name, (BTreeSet<Name>, Option<(Name, Name)>)>;

fn normalize_fences(fences: &[Fence]) -> NormalizedFences {
    fences
        .iter()
        .map(|f| (f.writing, (f.must_hold.iter().copied().collect(), f.parent)))
        .collect()
}

/// Compute one deterministic global topological table lock order across one or
/// more `Plan`s sharing a Postgres schema, verifying unified `Store::FENCES`
/// consistency and sorting all distinct `holds.rows` tables (including singletons)
/// by `(transitive predecessor count, table_name)`.
pub fn lock_order(plans: &[&Plan]) -> Result<Vec<Name>, Error> {
    if let Some((first, rest)) = plans.split_first() {
        let expected = normalize_fences(first.fences);
        for other in rest {
            if normalize_fences(other.fences) != expected {
                return Err(format!(
                    "Shared plans disagree on Store::FENCES (`{}` vs `{}`)",
                    first.resource_name(),
                    other.resource_name()
                )
                .into());
            }
        }
        for plan in plans {
            check_fences(&plan.contracts, first.fences, plan.triggers, plan.workers)?;
        }
    }
    ordered(
        plans
            .iter()
            .flat_map(|p| p.contracts.iter())
            .map(|c| (c.action, &c.holds.rows[..])),
    )
}

/// Verify that every action across multiple `Plan`s sharing one Postgres schema
/// obeys a single global table lock order (preventing cross-surface deadlocks).
pub fn check_plans(plans: &[&Plan]) -> Result<(), Error> {
    lock_order(plans).map(|_| ())
}

fn ordered<'a>(actions: impl Iterator<Item = (Name, &'a [Name])>) -> Result<Vec<Name>, Error> {
    let mut nodes = BTreeSet::<Name>::new();
    let mut before = BTreeMap::<(Name, Name), Name>::new();
    for (action, rows) in actions {
        for &table in rows {
            nodes.insert(table);
        }
        for (i, &first) in rows.iter().enumerate() {
            for &second in &rows[i + 1..] {
                before.entry((first, second)).or_insert(action);
            }
        }
    }
    // Follow "is locked before" until it closes, keeping one action as the reason.
    loop {
        let found: Vec<_> = before
            .iter()
            .flat_map(|(&(a, b), &why)| {
                before
                    .range((b, "")..)
                    .take_while(move |((c, _), _)| *c == b)
                    .map(move |(&(_, d), _)| ((a, d), why))
            })
            .filter(|(pair, _)| !before.contains_key(pair))
            .collect();
        if let Some(((a, _), why)) = before
            .iter()
            .map(|(k, v)| (*k, *v))
            .chain(found.iter().copied())
            .find(|((a, b), _)| a == b)
        {
            return Err(format!(
                "{why} locks {a} before a table that another action locks first. Keep one order."
            )
            .into());
        }
        if found.is_empty() {
            let mut ranked: Vec<(usize, Name)> = nodes
                .into_iter()
                .map(|table| {
                    let preds = before.keys().filter(|&&(_, dst)| dst == table).count();
                    (preds, table)
                })
                .collect();
            ranked.sort();
            return Ok(ranked.into_iter().map(|(_, table)| table).collect());
        }
        before.extend(found);
    }
}

/// Wait for the names this request needs. The request itself is one of them, so
/// a repeated send waits for the first and then finds its receipt.
pub(super) async fn names(
    tx: &Db<'_>,
    target: Uuid,
    request: Uuid,
    contract: &Contract,
) -> Result<(), Error> {
    let mut names = vec![format!("request {request}")];
    names.extend(contract.holds.names.iter().cloned());
    for name in names {
        tx.execute("SELECT c1_hold($1,$2)", &[&target, &name])
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pg::{Match, Statement};

    fn steps(all: Vec<(Statement, &[Name])>) -> Vec<Compiled> {
        all.into_iter()
            .map(|(s, fields)| s.compile(fields, None, None).unwrap())
            .collect()
    }

    #[test]
    fn an_action_holds_its_rows_and_only_the_names_it_depends_on() {
        let add = steps(vec![
            (
                Statement::exists("people", [Match::Equal("email")]),
                &["email"],
            ),
            (Statement::insert("people"), &["email"]),
            (
                Statement::insert("accounts").set("added", ValueOf::AfterMax),
                &["name"],
            ),
        ]);
        let rename = steps(vec![
            (Statement::lock("read_accounts", ["id"]), &["id"]),
            (
                Statement::update("accounts").versioned(),
                &["id", "version", "name"],
            ),
        ]);
        let correct = steps(vec![
            (Statement::lock("people", ["id"]), &["id"]),
            (Statement::update("people"), &["id", "email"]),
        ]);
        let absent = absences([&add[..], &rename[..], &correct[..]].into_iter());
        let sets = child_sets([&add[..], &rename[..], &correct[..]].into_iter());
        let names = |s| {
            holds(s, &absent, &sets)
                .names
                .into_iter()
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&add), ["a new people", "accounts.added"]);
        assert_eq!(names(&rename), Vec::<String>::new());
        // It could write the very address that somebody is about to find missing.
        assert_eq!(names(&correct), ["a new people"]);
        assert_eq!(holds(&rename, &absent, &sets).rows, ["accounts"]);
        assert_eq!(holds(&add, &absent, &sets).rows, Vec::<Name>::new());
    }

    #[test]
    fn lock_under_takes_turns_with_inserts_and_orders_tables() {
        let invoice = steps(vec![
            (
                Statement::lock_under("deal_lines", "deal_id", ["id"]),
                &["deal_id"],
            ),
            (Statement::insert("invoices"), &["deal_id"]),
        ]);
        let add_line = steps(vec![(Statement::insert("deal_lines"), &["deal_id"])]);
        let edit_price = steps(vec![(
            Statement::lock_many("sale_products", ["id", "price"]),
            &["ids"],
        )]);
        let all = [&invoice[..], &add_line[..], &edit_price[..]];
        let absent = absences(all.into_iter());
        let sets = child_sets(all.into_iter());
        let names = |s| {
            holds(s, &absent, &sets)
                .names
                .into_iter()
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&invoice), ["a new deal_lines"]);
        assert_eq!(names(&add_line), ["a new deal_lines"]);
        assert_eq!(names(&edit_price), Vec::<String>::new());
        assert_eq!(holds(&invoice, &absent, &sets).rows, ["deal_lines"]);
        assert_eq!(holds(&edit_price, &absent, &sets).rows, ["sale_products"]);
    }

    #[test]
    fn locks_keep_one_order_across_every_action() {
        let check = |all: &[(Name, &[Name])]| ordered(all.iter().copied());
        assert!(
            check(&[
                ("Sell", &["accounts", "terms", "deals"]),
                ("Revise", &["accounts", "deals"])
            ])
            .is_ok()
        );
        assert!(
            check(&[
                ("Sell", &["accounts", "deals"]),
                ("Odd", &["deals", "accounts"])
            ])
            .is_err()
        );
        // No two of these disagree. The three together still can wait in a ring.
        assert!(check(&[("A", &["x", "y"]), ("B", &["y", "z"]), ("C", &["z", "x"])]).is_err());

        // Topological sort includes singletons and guarantees every action's holds are a subsequence.
        let order = check(&[
            ("Solo", &["warehouses"]),
            ("Sell", &["accounts", "terms", "deals"]),
            ("Revise", &["accounts", "deals", "lines"]),
        ])
        .unwrap();
        assert_eq!(
            order,
            vec!["accounts", "warehouses", "terms", "deals", "lines"]
        );
        for seq in [
            &["warehouses"][..],
            &["accounts", "terms", "deals"][..],
            &["accounts", "deals", "lines"][..],
        ] {
            let mut pos = 0;
            for table in seq {
                let idx = order.iter().position(|t| t == table).unwrap();
                assert!(idx >= pos, "{table} out of order in {order:?}");
                pos = idx + 1;
            }
        }
    }
}
