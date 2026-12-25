//! Whose rows a view reads. A view may show another workspace's rows only
//! through a column that references a workspace, such as `shops.seller`. That
//! column then says which workspaces an open page listens to, so nobody has to
//! announce a change across by hand.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// The columns of each table that name a workspace. A view counts by its own.
pub(super) type Workspaces = BTreeMap<String, Vec<String>>;
const OWN: &str = "target_id";

/// One way out of the reader's workspace, and the tables read at the other end.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub(super) struct Crossing {
    pub table: String,
    pub column: String,
    pub sources: BTreeSet<String>,
}
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Whose {
    pub crossings: Vec<Crossing>,
    /// Tables of which only another workspace's rows are read.
    pub elsewhere: BTreeSet<String>,
}

type Node = (String, String);
#[derive(Default)]
struct Joins {
    /// Alias and table, for every table the view reads.
    tables: Vec<(String, String)>,
    equal: Vec<(Node, Node)>,
    selected: BTreeSet<Node>,
    /// What the view itself returns as its workspace.
    own: Option<Node>,
}

/// Postgres prints a stored view in one regular form, so words are enough.
fn words(sql: &str) -> Vec<&str> {
    let mut words = vec![];
    let mut rest = sql;
    while let Some(c) = rest.chars().next() {
        let len = match c {
            '\'' => {
                let mut end = 1;
                while let Some(quote) = rest[end..].find('\'') {
                    end += quote + 1;
                    if !rest[end..].starts_with('\'') {
                        break;
                    }
                    end += 1;
                }
                end
            }
            c if c.is_alphanumeric() || c == '_' => rest
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(rest.len()),
            c => c.len_utf8(),
        };
        if !c.is_whitespace() {
            words.push(&rest[..len]);
        }
        rest = &rest[len..];
    }
    words
}

fn joins(sql: &str, workspaces: &Workspaces) -> Joins {
    let words = words(sql);
    let word = |i: usize| words.get(i).copied().unwrap_or("");
    let name = |w: &str| w.starts_with(|c: char| c.is_ascii_lowercase() || c == '_');
    let column = |i: usize| {
        (name(word(i)) && word(i + 1) == "." && name(word(i + 2)))
            .then(|| (word(i).to_owned(), word(i + 2).to_owned()))
    };
    let mut found = Joins::default();
    // The workspace each open SELECT returns, to carry it to the subquery's alias.
    let mut open: Vec<Option<Node>> = vec![None];
    let mut listing = false;
    for i in 0..words.len() {
        match word(i) {
            "(" => open.push(None),
            ")" => {
                let returned = open.pop().flatten();
                let alias = word(i + 1);
                if let Some(inner) = returned
                    && name(alias)
                {
                    found.equal.push(((alias.into(), OWN.into()), inner));
                }
            }
            "FROM" | "JOIN" => listing = true,
            _ => (),
        }
        if listing && !matches!(word(i), "FROM" | "JOIN" | "(" | "LATERAL" | "ONLY") {
            listing = false;
            if workspaces.contains_key(word(i)) && word(i + 1) != "." {
                let alias = if name(word(i + 1)) {
                    word(i + 1)
                } else {
                    word(i)
                };
                found.tables.push((alias.into(), word(i).into()));
                listing = word(i + if alias == word(i) { 1 } else { 2 }) == ",";
            }
        }
        // A comma after a table continues the list.
        if word(i) == "," && i > 0 {
            let before = word(i - 1);
            listing |= found
                .tables
                .last()
                .is_some_and(|(alias, _)| alias == before)
                && word(i - 2) != ".";
        }
        let Some(left) = column(i) else { continue };
        if i > 0 && word(i - 1) == "." {
            continue;
        }
        if word(i + 3) == "="
            && let Some(right) = column(i + 4)
        {
            found.equal.push((left, right));
        } else if left.1 == OWN && matches!(word(i + 3), "," | "FROM")
            || word(i + 3) == "AS" && word(i + 4) == OWN
        {
            found.selected.insert(left.clone());
            let returned = open.last_mut().expect("one level is always open");
            returned.get_or_insert_with(|| left.clone());
            if open.len() == 1 {
                found.own.get_or_insert(left);
            }
        }
    }
    found
}

pub(super) fn read(view: &str, sql: &str, workspaces: &Workspaces) -> Result<Whose, Error> {
    let found = joins(sql, workspaces);
    // With one table there is nobody else's row to join.
    if found.tables.len() < 2 {
        return Ok(Whose::default());
    }
    let table = |alias: &str| {
        found
            .tables
            .iter()
            .find(|(a, _)| a == alias)
            .map(|(_, table)| table.as_str())
    };
    let names = |(alias, column): &Node| match table(alias) {
        Some(table) => workspaces[table].contains(column) && (column != "actor"),
        None => column == OWN,
    };
    // Which columns hold the same workspace.
    let mut same: Vec<BTreeSet<Node>> = vec![];
    for (left, right) in &found.equal {
        match (names(left), names(right)) {
            (true, true) => {
                let mut joined = BTreeSet::from([left.clone(), right.clone()]);
                same.retain(|set| {
                    let touches = !set.is_disjoint(&joined);
                    if touches {
                        joined.extend(set.iter().cloned());
                    }
                    !touches
                });
                same.push(joined);
            }
            (true, false) | (false, true) => {
                let (own, other) = if names(left) {
                    (left, right)
                } else {
                    (right, left)
                };
                if own.1 == OWN && table(&other.0).is_some() {
                    return Err(format!(
                        "{view} matches {}.{OWN} with {}.{}, which names no workspace. Make that column reference targets.",
                        table(&own.0).unwrap_or(&own.0), table(&other.0).unwrap_or_default(), other.1
                    )
                    .into());
                }
            }
            _ => (),
        }
    }
    let group = |node: &Node| {
        same.iter()
            .find(|set| set.contains(node))
            .cloned()
            .unwrap_or_else(|| BTreeSet::from([node.clone()]))
    };
    let own = found.own.as_ref().map(group).unwrap_or_default();
    let mut crossings = BTreeMap::<Node, BTreeSet<String>>::new();
    let (mut here, mut elsewhere) = (BTreeSet::new(), BTreeSet::new());
    for (alias, name) in &found.tables {
        let column = if name == "targets" { "id" } else { OWN };
        if !workspaces[name].iter().any(|c| c == column) {
            here.insert(name.clone());
            continue;
        }
        let node = (alias.clone(), column.to_owned());
        let set = group(&node);
        if set.len() == 1 && !found.selected.contains(&node) {
            return Err(format!(
                "{view} reads {name} without saying whose. Match its {column} with the row it belongs to."
            )
            .into());
        }
        let ways: Vec<_> = set
            .iter()
            .filter(|(a, c)| c != OWN && table(a).is_some_and(|t| t != "targets"))
            .collect();
        if ways.is_empty() || !set.is_disjoint(&own) {
            here.insert(name.clone());
            continue;
        }
        let through = ways
            .iter()
            .find(|(a, _)| own.contains(&(a.clone(), OWN.to_owned())))
            .ok_or_else(|| {
                format!("{view} reaches {name} through a workspace it does not connect to itself.")
            })?;
        let connection = table(&through.0).unwrap_or_default().to_owned();
        crossings
            .entry((connection, through.1.clone()))
            .or_default()
            .insert(name.clone());
        elsewhere.insert(name.clone());
    }
    Ok(Whose {
        elsewhere: elsewhere.difference(&here).cloned().collect(),
        crossings: crossings
            .into_iter()
            .map(|((table, column), sources)| Crossing {
                table,
                column,
                sources,
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspaces() -> Workspaces {
        [
            ("targets", "id"),
            ("shops", "target_id,seller"),
            ("orders", "target_id,seller"),
            ("notes", "target_id"),
            ("accounts", "target_id"),
            ("deals", "target_id"),
            ("access", "actor,target"),
        ]
        .map(|(table, columns)| (table.into(), columns.split(',').map(Into::into).collect()))
        .into()
    }
    fn check(sql: &str) -> Result<Whose, String> {
        read("read_x", sql, &workspaces()).map_err(|e| e.to_string())
    }
    fn through(table: &str, sources: &[&str]) -> Vec<Crossing> {
        vec![Crossing {
            table: table.into(),
            column: "seller".into(),
            sources: sources.iter().map(|s| s.to_string()).collect(),
        }]
    }

    #[test]
    fn a_join_inside_one_workspace_crosses_nothing() {
        let own = "SELECT n.target_id, n.id, (- EXTRACT(epoch FROM n.at)) AS sort_key, 'it''s a.id = b.c' AS text
          FROM (notes n JOIN accounts a ON (((a.target_id = n.target_id) AND (a.id = n.account_id))));";
        assert_eq!(check(own).unwrap(), Whose::default());
        assert_eq!(
            check("SELECT target_id, id FROM notes;").unwrap(),
            Whose::default()
        );
        // A subquery returns its own workspace, and the outer join matches that.
        let total = "SELECT a.target_id, t.n FROM (accounts a LEFT JOIN ( SELECT d.target_id, count(*) AS n
          FROM (deals d JOIN notes m ON ((m.target_id = d.target_id))) GROUP BY d.target_id) t ON ((t.target_id = a.target_id)));";
        assert_eq!(check(total).unwrap(), Whose::default());
        let team = "SELECT g.target AS target_id, g.actor AS id FROM (access g JOIN notes n ON ((n.target_id = g.target)));";
        assert_eq!(check(team).unwrap(), Whose::default());
    }

    #[test]
    fn a_connection_names_every_table_at_its_other_end() {
        let shop = "SELECT s.target_id, s.id FROM ((shops s JOIN targets t ON ((t.id = s.seller)))
          JOIN accounts a ON (((a.target_id = s.seller) AND (a.id = s.account_id)))
          JOIN deals d ON ((d.target_id = a.target_id)));";
        let found = check(shop).unwrap();
        assert_eq!(
            found.crossings,
            through("shops", &["accounts", "deals", "targets"])
        );
        assert_eq!(found.elsewhere.len(), 3);
        // The same table read on both sides still follows the reader's own rows.
        let both = "SELECT o.target_id, ( SELECT d.state FROM deals d WHERE ((d.target_id = o.seller) AND (d.id = o.id))) AS state
          FROM (orders o JOIN deals mine ON ((mine.target_id = o.target_id)));";
        let found = check(both).unwrap();
        assert_eq!(found.crossings, through("orders", &["deals"]));
        assert!(found.elsewhere.is_empty());
    }

    #[test]
    fn a_view_must_say_whose_row_it_joins() {
        let anyone = "SELECT o.target_id, d.state FROM (orders o JOIN deals d ON ((d.id = o.id)));";
        assert_eq!(
            check(anyone).unwrap_err(),
            "read_x reads deals without saying whose. Match its target_id with the row it belongs to."
        );
        let plain = "SELECT o.target_id, d.state FROM (orders o JOIN deals d ON (((d.target_id = o.supplier) AND (d.id = o.id))));";
        assert_eq!(
            check(plain).unwrap_err(),
            "read_x matches deals.target_id with orders.supplier, which names no workspace. Make that column reference targets."
        );
        let twice =
            "SELECT n.target_id FROM ((notes n JOIN accounts a ON ((a.target_id = n.target_id)))
          JOIN shops s ON ((s.id = n.shop))) JOIN deals d ON ((d.target_id = s.seller));";
        assert!(
            check(twice)
                .unwrap_err()
                .contains("reads shops without saying whose")
        );
    }
}
