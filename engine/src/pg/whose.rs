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

/// Scoped column reference: (scope_id, alias, column).
type Node = (usize, String, String);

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

#[derive(Default)]
struct Scope {
    parent: Option<usize>,
    /// Real table aliases declared in this scope: (alias, table_name).
    tables: Vec<(String, String)>,
    /// Derived (CTE or FROM-subquery) references declared in this scope: (alias, query_id).
    refs: Vec<(String, usize)>,
}
impl Scope {
    fn has_alias(&self, alias: &str) -> bool {
        self.tables.iter().any(|(a, _)| a == alias) || self.refs.iter().any(|(a, _)| a == alias)
    }
    fn table(&self, alias: &str) -> Option<&str> {
        self.tables
            .iter()
            .find(|(a, _)| a == alias)
            .map(|(_, t)| t.as_str())
    }
    fn has_ref(&self, alias: &str) -> bool {
        self.refs.iter().any(|(a, _)| a == alias)
    }
    fn single_alias(&self) -> Option<&str> {
        if self.tables.len() + self.refs.len() != 1 {
            return None;
        }
        self.tables
            .first()
            .map(|(a, _)| a.as_str())
            .or_else(|| self.refs.first().map(|(a, _)| a.as_str()))
    }
}

enum Projection {
    Qualified {
        pos: usize,
        scope: usize,
        alias: String,
        col: String,
    },
    Unqualified {
        pos: usize,
        col: String,
    },
}
impl Projection {
    fn pos(&self) -> usize {
        match self {
            Self::Qualified { pos, .. } | Self::Unqualified { pos, .. } => *pos,
        }
    }
}

type RawEquality = (usize, (String, String), (String, String));

#[derive(Default)]
struct Branch {
    root_scope: usize,
    /// Root scope plus any correlated subqueries inside this branch.
    scopes: Vec<usize>,
    /// Raw equalities recorded with the scope where they appeared.
    raw_equal: Vec<RawEquality>,
    projections: Vec<Projection>,
    /// Position of the first explicitly projected `target_id` column in this branch.
    named_target_pos: Option<usize>,
}

#[derive(Default)]
struct Query {
    cte_name: Option<String>,
    branches: Vec<Branch>,
}

#[derive(Default)]
struct Parsed {
    scopes: Vec<Scope>,
    queries: Vec<Query>,
    /// Bottom-up evaluation order (CTEs & derived subqueries before their callers; root query 0 last).
    eval_order: Vec<usize>,
}

enum Frame {
    Query {
        query_id: usize,
        branch_idx: usize,
        scope_id: usize,
        selecting: bool,
        select_pos: usize,
        listing: bool,
        last_from: Option<String>,
        derived: bool,
        cte_env: BTreeMap<String, usize>,
        expect_cte: bool,
        pending_cte: Option<String>,
    },
    Correlated {
        scope_id: usize,
        selecting: bool,
        listing: bool,
        last_from: Option<String>,
    },
    Group,
}

fn cur_scope(open: &[Frame]) -> usize {
    open.iter()
        .rev()
        .find_map(|f| match *f {
            Frame::Query { scope_id, .. } | Frame::Correlated { scope_id, .. } => Some(scope_id),
            Frame::Group => None,
        })
        .expect("a query scope is always open")
}

fn cur_query(open: &[Frame]) -> (usize, usize) {
    open.iter()
        .rev()
        .find_map(|f| match *f {
            Frame::Query {
                query_id,
                branch_idx,
                ..
            } => Some((query_id, branch_idx)),
            _ => None,
        })
        .expect("a query frame is always open")
}

fn cur_cte_env(open: &[Frame]) -> &BTreeMap<String, usize> {
    open.iter()
        .rev()
        .find_map(|f| match f {
            Frame::Query { cte_env, .. } => Some(cte_env),
            _ => None,
        })
        .expect("a query frame is always open")
}

fn cur_listing_mut(open: &mut [Frame]) -> (&mut bool, &mut Option<String>) {
    open.iter_mut()
        .rev()
        .find_map(|f| match f {
            Frame::Query {
                listing, last_from, ..
            }
            | Frame::Correlated {
                listing, last_from, ..
            } => Some((listing, last_from)),
            Frame::Group => None,
        })
        .expect("a query scope is always open")
}

fn parse(sql: &str, workspaces: &Workspaces) -> Parsed {
    let words = words(sql);
    let word = |i: usize| words.get(i).copied().unwrap_or("");
    let name = |w: &str| w.starts_with(|c: char| c.is_ascii_lowercase() || c == '_');
    let column = |i: usize| {
        (name(word(i)) && word(i + 1) == "." && name(word(i + 2)))
            .then(|| (word(i).to_owned(), word(i + 2).to_owned()))
    };
    let ends_item = |w: &str| {
        matches!(
            w,
            "" | "," | "FROM" | ")" | ";" | "UNION" | "INTERSECT" | "EXCEPT"
        )
    };

    let mut parsed = Parsed {
        scopes: vec![Scope::default()],
        queries: vec![Query {
            cte_name: None,
            branches: vec![Branch {
                root_scope: 0,
                scopes: vec![0],
                ..Branch::default()
            }],
        }],
        eval_order: vec![],
    };
    let mut open = vec![Frame::Query {
        query_id: 0,
        branch_idx: 0,
        scope_id: 0,
        selecting: false,
        select_pos: 0,
        listing: false,
        last_from: None,
        derived: false,
        cte_env: BTreeMap::new(),
        expect_cte: false,
        pending_cte: None,
    }];

    for i in 0..words.len() {
        let w = word(i);
        if let Some(Frame::Query {
            expect_cte,
            pending_cte,
            ..
        }) = open.last_mut()
            && *expect_cte
            && !matches!(w, "RECURSIVE" | ",")
        {
            *expect_cte = false;
            if name(w) {
                *pending_cte = Some(w.to_owned());
                continue;
            }
        }
        match w {
            "WITH" => {
                if let Some(Frame::Query { expect_cte, .. }) = open.last_mut() {
                    *expect_cte = true;
                }
            }
            "(" => {
                let cte_name = match open.last_mut() {
                    Some(Frame::Query { pending_cte, .. })
                        if pending_cte.is_some()
                            && i > 0
                            && matches!(word(i - 1), "AS" | "MATERIALIZED") =>
                    {
                        pending_cte.take()
                    }
                    _ => None,
                };
                if let Some(cte) = cte_name {
                    let mut child_env = cur_cte_env(&open).clone();
                    let sid = parsed.scopes.len();
                    parsed.scopes.push(Scope::default());
                    let qid = parsed.queries.len();
                    child_env.insert(cte.clone(), qid);
                    parsed.queries.push(Query {
                        cte_name: Some(cte),
                        branches: vec![Branch {
                            root_scope: sid,
                            scopes: vec![sid],
                            ..Branch::default()
                        }],
                    });
                    open.push(Frame::Query {
                        query_id: qid,
                        branch_idx: 0,
                        scope_id: sid,
                        selecting: false,
                        select_pos: 0,
                        listing: false,
                        last_from: None,
                        derived: false,
                        cte_env: child_env,
                        expect_cte: false,
                        pending_cte: None,
                    });
                } else if matches!(word(i + 1), "SELECT" | "WITH") {
                    let is_derived = *cur_listing_mut(&mut open).0;
                    if is_derived {
                        *cur_listing_mut(&mut open).0 = false;
                        let child_env = cur_cte_env(&open).clone();
                        let sid = parsed.scopes.len();
                        parsed.scopes.push(Scope::default());
                        let qid = parsed.queries.len();
                        parsed.queries.push(Query {
                            cte_name: None,
                            branches: vec![Branch {
                                root_scope: sid,
                                scopes: vec![sid],
                                ..Branch::default()
                            }],
                        });
                        open.push(Frame::Query {
                            query_id: qid,
                            branch_idx: 0,
                            scope_id: sid,
                            selecting: false,
                            select_pos: 0,
                            listing: false,
                            last_from: None,
                            derived: true,
                            cte_env: child_env,
                            expect_cte: false,
                            pending_cte: None,
                        });
                    } else {
                        let parent_scope = cur_scope(&open);
                        let (qid, bidx) = cur_query(&open);
                        let sid = parsed.scopes.len();
                        parsed.scopes.push(Scope {
                            parent: Some(parent_scope),
                            ..Scope::default()
                        });
                        parsed.queries[qid].branches[bidx].scopes.push(sid);
                        open.push(Frame::Correlated {
                            scope_id: sid,
                            selecting: false,
                            listing: false,
                            last_from: None,
                        });
                    }
                } else {
                    open.push(Frame::Group);
                }
                continue;
            }
            ")" => {
                if open.len() > 1 {
                    match open.pop() {
                        Some(Frame::Query {
                            query_id, derived, ..
                        }) => {
                            parsed.eval_order.push(query_id);
                            if derived {
                                let alias = word(i + 1);
                                let alias_name = if name(alias) {
                                    alias.to_owned()
                                } else {
                                    format!("__sub_{query_id}")
                                };
                                let parent_scope = cur_scope(&open);
                                parsed.scopes[parent_scope]
                                    .refs
                                    .push((alias_name.clone(), query_id));
                                let (listing, last_from) = cur_listing_mut(&mut open);
                                *last_from = Some(alias_name);
                                *listing = word(i + if name(alias) { 2 } else { 1 }) == ",";
                            } else if let Some(cte_name) = parsed.queries[query_id].cte_name.clone()
                                && let Some(Frame::Query {
                                    cte_env,
                                    expect_cte,
                                    ..
                                }) = open.last_mut()
                            {
                                cte_env.insert(cte_name, query_id);
                                if word(i + 1) == "," {
                                    *expect_cte = true;
                                }
                            }
                        }
                        Some(Frame::Correlated { .. } | Frame::Group) | None => (),
                    }
                }
                continue;
            }
            "UNION" | "INTERSECT" | "EXCEPT" => {
                if let Some(Frame::Query {
                    query_id,
                    branch_idx,
                    scope_id,
                    selecting,
                    select_pos,
                    listing,
                    last_from,
                    ..
                }) = open.last_mut()
                {
                    let sid = parsed.scopes.len();
                    parsed.scopes.push(Scope::default());
                    parsed.queries[*query_id].branches.push(Branch {
                        root_scope: sid,
                        scopes: vec![sid],
                        ..Branch::default()
                    });
                    *branch_idx += 1;
                    *scope_id = sid;
                    *selecting = false;
                    *select_pos = 0;
                    *listing = false;
                    *last_from = None;
                }
                continue;
            }
            "SELECT" => {
                match open.last_mut() {
                    Some(Frame::Query {
                        selecting,
                        select_pos,
                        ..
                    }) => {
                        *selecting = true;
                        *select_pos = 0;
                    }
                    Some(Frame::Correlated { selecting, .. }) => *selecting = true,
                    _ => (),
                }
                continue;
            }
            "FROM" => {
                match open.last_mut() {
                    Some(Frame::Query {
                        selecting, listing, ..
                    })
                    | Some(Frame::Correlated {
                        selecting, listing, ..
                    }) => {
                        *selecting = false;
                        *listing = true;
                    }
                    _ => (),
                }
                continue;
            }
            "JOIN" => {
                *cur_listing_mut(&mut open).0 = true;
                continue;
            }
            "," => {
                if let Some(Frame::Query {
                    selecting: true,
                    select_pos,
                    ..
                }) = open.last_mut()
                {
                    *select_pos += 1;
                } else if i > 0 {
                    let before = word(i - 1);
                    let (listing, last_from) = cur_listing_mut(&mut open);
                    if last_from.as_deref() == Some(before) && word(i - 2) != "." {
                        *listing = true;
                    }
                }
                continue;
            }
            _ => (),
        }

        let is_listing = *cur_listing_mut(&mut open).0;
        if is_listing && !matches!(w, "LATERAL" | "ONLY") {
            *cur_listing_mut(&mut open).0 = false;
            if word(i + 1) != "." {
                if let Some(&cte_qid) = cur_cte_env(&open).get(w) {
                    let alias = if name(word(i + 1)) { word(i + 1) } else { w };
                    let sid = cur_scope(&open);
                    parsed.scopes[sid].refs.push((alias.into(), cte_qid));
                    let (listing, last_from) = cur_listing_mut(&mut open);
                    *last_from = Some(alias.into());
                    *listing = word(i + if alias == w { 1 } else { 2 }) == ",";
                    continue;
                } else if workspaces.contains_key(w) {
                    let alias = if name(word(i + 1)) { word(i + 1) } else { w };
                    let sid = cur_scope(&open);
                    parsed.scopes[sid].tables.push((alias.into(), w.into()));
                    let (listing, last_from) = cur_listing_mut(&mut open);
                    *last_from = Some(alias.into());
                    *listing = word(i + if alias == w { 1 } else { 2 }) == ",";
                    continue;
                }
            }
        }

        if let Some(left) = column(i) {
            if i > 0 && word(i - 1) == "." {
                continue;
            }
            if word(i + 3) == "="
                && let Some(right) = column(i + 4)
            {
                let sid = cur_scope(&open);
                let (qid, bidx) = cur_query(&open);
                parsed.queries[qid].branches[bidx]
                    .raw_equal
                    .push((sid, left, right));
            } else if let Some(&Frame::Query {
                query_id,
                branch_idx,
                scope_id,
                selecting: true,
                select_pos,
                ..
            }) = open.last()
            {
                let as_own = if ends_item(word(i + 3)) {
                    Some(left.1 == OWN)
                } else if word(i + 3) == "AS" && name(word(i + 4)) {
                    Some(word(i + 4) == OWN)
                } else {
                    None
                };
                if let Some(is_own) = as_own {
                    let branch = &mut parsed.queries[query_id].branches[branch_idx];
                    if is_own {
                        branch.named_target_pos.get_or_insert(select_pos);
                    }
                    branch.projections.push(Projection::Qualified {
                        pos: select_pos,
                        scope: scope_id,
                        alias: left.0,
                        col: left.1,
                    });
                }
            }
        } else if let Some(&Frame::Query {
            query_id,
            branch_idx,
            selecting: true,
            select_pos,
            ..
        }) = open.last()
            && name(w)
            && (i == 0 || word(i - 1) != ".")
            && !matches!(word(i + 1), "." | "(")
        {
            let as_own = if ends_item(word(i + 1)) {
                Some(w == OWN)
            } else if word(i + 1) == "AS" && name(word(i + 2)) {
                Some(word(i + 2) == OWN)
            } else {
                None
            };
            if let Some(is_own) = as_own {
                let branch = &mut parsed.queries[query_id].branches[branch_idx];
                if is_own {
                    branch.named_target_pos.get_or_insert(select_pos);
                }
                branch.projections.push(Projection::Unqualified {
                    pos: select_pos,
                    col: w.to_owned(),
                });
            }
        }
    }
    parsed.eval_order.push(0);
    parsed
}

fn resolve_alias(scopes: &[Scope], mut scope: usize, alias: &str) -> usize {
    let mut cur = scope;
    loop {
        if scopes[cur].has_alias(alias) {
            return cur;
        }
        let Some(parent) = scopes[cur].parent else {
            return scope;
        };
        cur = parent;
        let _ = &mut scope;
    }
}

#[derive(Clone, Default)]
struct QuerySummary {
    returns_own: bool,
    here: BTreeSet<String>,
    crossings: BTreeMap<(String, String), BTreeSet<String>>,
    elsewhere: BTreeSet<String>,
}

fn check_branch(
    view: &str,
    branch: &Branch,
    target_pos: Option<usize>,
    scopes: &[Scope],
    summaries: &BTreeMap<usize, QuerySummary>,
    workspaces: &Workspaces,
) -> Result<(bool, QuerySummary), Error> {
    let table = |scope: usize, alias: &str| scopes[scope].table(alias);
    let names = |(scope, alias, column): &Node| match table(*scope, alias) {
        Some(t) => workspaces[t].contains(column) && (column != "actor"),
        None => scopes[*scope].has_ref(alias) && column == OWN,
    };

    // Build workspace equivalence classes scoped by (scope_id, alias, column).
    let mut same: Vec<BTreeSet<Node>> = vec![];
    for (at_scope, left, right) in &branch.raw_equal {
        let l_scope = resolve_alias(scopes, *at_scope, &left.0);
        let r_scope = resolve_alias(scopes, *at_scope, &right.0);
        let l_node = (l_scope, left.0.clone(), left.1.clone());
        let r_node = (r_scope, right.0.clone(), right.1.clone());
        match (names(&l_node), names(&r_node)) {
            (true, true) => {
                let mut joined = BTreeSet::from([l_node, r_node]);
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
                let (own, other) = if names(&l_node) {
                    (&l_node, &r_node)
                } else {
                    (&r_node, &l_node)
                };
                if own.2 == OWN && table(other.0, &other.1).is_some() {
                    return Err(format!(
                        "{view} matches {}.{OWN} with {}.{}, which names no workspace. Make that column reference targets.",
                        table(own.0, &own.1).unwrap_or(&own.1),
                        table(other.0, &other.1).unwrap_or_default(),
                        other.2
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

    // Resolve this branch's returned workspace column strictly at target_pos.
    let branch_own = target_pos
        .and_then(|pos| branch.projections.iter().find(|p| p.pos() == pos))
        .and_then(|proj| match proj {
            Projection::Qualified {
                scope, alias, col, ..
            } => {
                let decl = resolve_alias(scopes, *scope, alias);
                Some((decl, alias.clone(), col.clone()))
            }
            Projection::Unqualified { col, .. } => scopes[branch.root_scope]
                .single_alias()
                .map(|alias| (branch.root_scope, alias.to_owned(), col.clone())),
        })
        .filter(names);

    let returns_own = branch_own.is_some();
    let own = branch_own.as_ref().map(group).unwrap_or_default();
    let mut out = QuerySummary {
        returns_own,
        ..QuerySummary::default()
    };

    // Check every real table read in this branch (root scope + correlated subqueries).
    for &sid in &branch.scopes {
        for (alias, name) in &scopes[sid].tables {
            let column = if name == "targets" { "id" } else { OWN };
            if !workspaces[name].iter().any(|c| c == column) {
                out.here.insert(name.clone());
                continue;
            }
            let node = (sid, alias.clone(), column.to_owned());
            let set = group(&node);
            if !set.is_disjoint(&own) {
                out.here.insert(name.clone());
                continue;
            }
            let ways: Vec<_> = set
                .iter()
                .filter(|(s, a, c)| c != OWN && table(*s, a).is_some_and(|t| t != "targets"))
                .collect();
            if ways.is_empty() {
                return Err(format!(
                    "{view} reads {name} without saying whose. Match its {column} with the row it belongs to."
                )
                .into());
            }
            let through = ways
                .iter()
                .find(|(s, a, _)| own.contains(&(*s, a.clone(), OWN.to_owned())))
                .ok_or_else(|| {
                    format!(
                        "{view} reaches {name} through a workspace it does not connect to itself."
                    )
                })?;
            let connection = table(through.0, &through.1).unwrap_or_default().to_owned();
            out.crossings
                .entry((connection, through.2.clone()))
                .or_default()
                .insert(name.clone());
            out.elsewhere.insert(name.clone());
        }

        // Check every CTE / derived-subquery reference independently in its own scope.
        for (alias, ref_qid) in &scopes[sid].refs {
            let Some(ref_sum) = summaries.get(ref_qid) else {
                continue;
            };
            if ref_sum.here.is_empty() && ref_sum.elsewhere.is_empty() {
                continue;
            }
            let first_table = ref_sum
                .here
                .iter()
                .chain(ref_sum.elsewhere.iter())
                .next()
                .unwrap();
            if !ref_sum.returns_own {
                return Err(format!(
                    "{view} reads {first_table} without saying whose. Match its {OWN} with the row it belongs to."
                )
                .into());
            }
            let node = (sid, alias.clone(), OWN.to_owned());
            let set = group(&node);
            if !set.is_disjoint(&own) {
                out.here.extend(ref_sum.here.iter().cloned());
                for ((ct, cc), srcs) in &ref_sum.crossings {
                    out.crossings
                        .entry((ct.clone(), cc.clone()))
                        .or_default()
                        .extend(srcs.iter().cloned());
                }
                out.elsewhere.extend(ref_sum.elsewhere.iter().cloned());
                continue;
            }
            let ways: Vec<_> = set
                .iter()
                .filter(|(s, a, c)| c != OWN && table(*s, a).is_some_and(|t| t != "targets"))
                .collect();
            if ways.is_empty() {
                return Err(format!(
                    "{view} reads {first_table} without saying whose. Match its {OWN} with the row it belongs to."
                )
                .into());
            }
            let through = ways
                .iter()
                .find(|(s, a, _)| own.contains(&(*s, a.clone(), OWN.to_owned())))
                .ok_or_else(|| {
                    format!(
                        "{view} reaches {first_table} through a workspace it does not connect to itself."
                    )
                })?;
            if !ref_sum.crossings.is_empty() {
                let deep = ref_sum.elsewhere.iter().next().unwrap_or(first_table);
                return Err(format!(
                    "{view} reaches {deep} through a workspace it does not connect to itself."
                )
                .into());
            }
            let connection = table(through.0, &through.1).unwrap_or_default().to_owned();
            out.crossings
                .entry((connection, through.2.clone()))
                .or_default()
                .extend(ref_sum.here.iter().cloned());
            out.elsewhere.extend(ref_sum.here.iter().cloned());
        }
    }

    Ok((returns_own, out))
}

pub(super) fn read(view: &str, sql: &str, workspaces: &Workspaces) -> Result<Whose, Error> {
    let parsed = parse(sql, workspaces);
    let total_tables: usize = parsed.scopes.iter().map(|s| s.tables.len()).sum();
    // With one query and at most one table, there is nobody else's row to join.
    if parsed.queries.len() == 1 && total_tables < 2 {
        return Ok(Whose::default());
    }
    let mut summaries = BTreeMap::<usize, QuerySummary>::new();
    for qid in &parsed.eval_order {
        let query = &parsed.queries[*qid];
        let target_pos = query.branches.first().and_then(|b| b.named_target_pos);
        let mut combined = QuerySummary {
            returns_own: !query.branches.is_empty(),
            ..QuerySummary::default()
        };
        for (b_idx, branch) in query.branches.iter().enumerate() {
            let (branch_returns, part) = check_branch(
                view,
                branch,
                target_pos,
                &parsed.scopes,
                &summaries,
                workspaces,
            )?;
            combined.returns_own &= branch_returns;
            combined.here.extend(part.here);
            for ((ct, cc), srcs) in part.crossings {
                combined.crossings.entry((ct, cc)).or_default().extend(srcs);
            }
            combined.elsewhere.extend(part.elsewhere);
            // Seed recursive CTE summary from its base branch before checking recursive branches.
            if b_idx == 0 && query.cte_name.is_some() {
                summaries.insert(*qid, combined.clone());
            }
        }
        summaries.insert(*qid, combined);
    }
    let root = summaries.remove(&0).unwrap_or_default();
    Ok(Whose {
        elsewhere: root.elsewhere.difference(&root.here).cloned().collect(),
        crossings: root
            .crossings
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

    #[test]
    fn ctes_carry_their_workspace_and_reject_unjoined_tables() {
        // Valid CTE joining own workspace (with alias and without alias).
        let own_aliased = "WITH totals AS (
          SELECT d.target_id, count(*) AS n
          FROM (deals d JOIN notes m ON ((m.target_id = d.target_id)))
          GROUP BY d.target_id
        )
        SELECT a.target_id, t.n
        FROM (accounts a LEFT JOIN totals t ON ((t.target_id = a.target_id)));";
        assert_eq!(check(own_aliased).unwrap(), Whose::default());

        let own_bare = "WITH totals AS (
          SELECT d.target_id, count(*) AS n
          FROM deals d
          GROUP BY d.target_id
        )
        SELECT a.target_id, totals.n
        FROM (accounts a LEFT JOIN totals ON ((totals.target_id = a.target_id)));";
        assert_eq!(check(own_bare).unwrap(), Whose::default());

        // Chained CTEs and WITH RECURSIVE / MATERIALIZED forms.
        let chained = "WITH first_cte AS MATERIALIZED (
          SELECT d.target_id, d.account_id FROM deals d
        ), second_cte AS NOT MATERIALIZED (
          SELECT f.target_id, count(*) AS n
          FROM (first_cte f JOIN notes m ON ((m.target_id = f.target_id)))
          GROUP BY f.target_id
        )
        SELECT a.target_id, s.n
        FROM (accounts a JOIN second_cte s ON ((s.target_id = a.target_id)));";
        assert_eq!(check(chained).unwrap(), Whose::default());

        let recursive = "WITH RECURSIVE tree AS (
          SELECT a.target_id, a.id FROM accounts a
          UNION ALL
          SELECT c.target_id, c.id FROM (accounts c JOIN tree t ON ((t.target_id = c.target_id)))
        )
        SELECT t.target_id, t.id FROM tree t;";
        assert_eq!(check(recursive).unwrap(), Whose::default());

        // Valid CTE crossing through shops.seller (both inside and outside the CTE).
        let cross_inside = "WITH seller_deals AS (
          SELECT s.target_id, d.id
          FROM (shops s JOIN deals d ON ((d.target_id = s.seller)))
        )
        SELECT sd.target_id, sd.id FROM seller_deals sd;";
        let found = check(cross_inside).unwrap();
        assert_eq!(found.crossings, through("shops", &["deals"]));
        assert_eq!(found.elsewhere, BTreeSet::from(["deals".to_owned()]));

        let cross_outside = "WITH open_deals AS (
          SELECT d.target_id, d.id FROM deals d
        )
        SELECT s.target_id, od.id
        FROM (shops s JOIN open_deals od ON ((od.target_id = s.seller)));";
        let found = check(cross_outside).unwrap();
        assert_eq!(found.crossings, through("shops", &["deals"]));
        assert_eq!(found.elsewhere, BTreeSet::from(["deals".to_owned()]));

        // Invalid: table inside CTE is not joined by target_id.
        let bad_inside = "WITH bad AS (
          SELECT a.target_id, d.id
          FROM (accounts a JOIN deals d ON ((d.id = a.id)))
        )
        SELECT b.target_id, b.id FROM bad b;";
        assert_eq!(
            check(bad_inside).unwrap_err(),
            "read_x reads deals without saying whose. Match its target_id with the row it belongs to."
        );

        // Invalid: CTE selects d.target_id, but outer query joins without matching target_id.
        let bad_outer = "WITH open_deals AS (
          SELECT d.target_id, d.id FROM deals d
        )
        SELECT a.target_id, od.id
        FROM (accounts a JOIN open_deals od ON ((od.id = a.id)));";
        assert_eq!(
            check(bad_outer).unwrap_err(),
            "read_x reads deals without saying whose. Match its target_id with the row it belongs to."
        );

        // Invalid: CTE omits target_id entirely and outer query joins it.
        let no_target = "WITH open_deals AS (
          SELECT d.id FROM deals d
        )
        SELECT a.target_id, od.id
        FROM (accounts a JOIN open_deals od ON ((od.id = a.id)));";
        assert_eq!(
            check(no_target).unwrap_err(),
            "read_x reads deals without saying whose. Match its target_id with the row it belongs to."
        );

        // Postgres pg_get_viewdef omits table qualifiers in single-table SELECTs (both outer & CTE).
        let pg_unqualified_cte = "WITH open_deals AS (
          SELECT target_id, id FROM deals
        )
        SELECT s.target_id, od.id
        FROM (shops s JOIN open_deals od ON ((od.target_id = s.seller)));";
        let found = check(pg_unqualified_cte).unwrap();
        assert_eq!(found.crossings, through("shops", &["deals"]));
        assert_eq!(found.elsewhere, BTreeSet::from(["deals".to_owned()]));

        let pg_unqualified_exists = "SELECT target_id, id
        FROM accounts a
        WHERE (EXISTS (SELECT FROM deals d WHERE (d.target_id = a.target_id)));";
        assert_eq!(check(pg_unqualified_exists).unwrap(), Whose::default());

        let pg_unqualified_bad = "WITH open_deals AS (
          SELECT target_id, id FROM deals
        )
        SELECT target_id, id
        FROM accounts a
        WHERE (EXISTS (SELECT FROM open_deals od WHERE (od.id = a.id)));";
        assert_eq!(
            check(pg_unqualified_bad).unwrap_err(),
            "read_x reads deals without saying whose. Match its target_id with the row it belongs to."
        );
    }

    #[test]
    fn rejects_alias_collision_multi_ref_cte_and_union_branch_exploits() {
        // Exploit A: alias "a" collides across CTE (accounts) and outer query (deals).
        let alias_collision = "WITH cte1 AS (SELECT a.target_id, a.id FROM accounts a)
        SELECT c.target_id, a.id FROM cte1 c CROSS JOIN deals a;";
        assert_eq!(
            check(alias_collision).unwrap_err(),
            "read_x reads deals without saying whose. Match its target_id with the row it belongs to."
        );

        // Exploit B: first CTE reference joins own workspace, second reference is CROSS JOINed.
        let multi_ref_cte = "WITH open_deals AS (SELECT d.target_id, d.id FROM deals d)
        SELECT a.target_id, d1.id, d2.id
        FROM accounts a
        JOIN open_deals d1 ON (d1.target_id = a.target_id)
        CROSS JOIN open_deals d2;";
        assert_eq!(
            check(multi_ref_cte).unwrap_err(),
            "read_x reads deals without saying whose. Match its target_id with the row it belongs to."
        );

        // Exploit C: UNION ALL branch 2 projects unjoined d.target_id in column 2.
        let union_col2 = "SELECT a.target_id, a.id FROM accounts a
        UNION ALL
        SELECT a.target_id, d.target_id FROM accounts a CROSS JOIN deals d;";
        assert_eq!(
            check(union_col2).unwrap_err(),
            "read_x reads deals without saying whose. Match its target_id with the row it belongs to."
        );

        // Exploit C2: same UNION ALL bypass inside a CTE.
        let union_in_cte = "WITH combined AS (
          SELECT a.target_id, a.id FROM accounts a
          UNION ALL
          SELECT a.target_id, d.target_id FROM accounts a CROSS JOIN deals d
        )
        SELECT c.target_id, c.id FROM combined c;";
        assert_eq!(
            check(union_in_cte).unwrap_err(),
            "read_x reads deals without saying whose. Match its target_id with the row it belongs to."
        );

        // Exploit C3: UNION ALL branch 2 swaps target_id out of branch 1's position.
        let union_swapped = "SELECT a.target_id, a.id FROM accounts a
        UNION ALL
        SELECT d.id, d.target_id FROM deals d;";
        assert_eq!(
            check(union_swapped).unwrap_err(),
            "read_x reads deals without saying whose. Match its target_id with the row it belongs to."
        );

        // Positive control: multi-ref CTE where BOTH references are properly scoped (one own, one crossing).
        let multi_ref_ok = "WITH open_deals AS (SELECT d.target_id, d.id FROM deals d)
        SELECT s.target_id, d1.id, d2.id
        FROM shops s
        JOIN open_deals d1 ON (d1.target_id = s.target_id)
        JOIN open_deals d2 ON (d2.target_id = s.seller);";
        let found = check(multi_ref_ok).unwrap();
        assert_eq!(found.crossings, through("shops", &["deals"]));
        assert!(found.elsewhere.is_empty());

        // Positive control: valid UNION ALL where every branch projects its own target_id at pos 0.
        let union_ok = "SELECT a.target_id, a.id FROM accounts a
        UNION ALL
        SELECT d.target_id, d.id FROM deals d;";
        assert_eq!(check(union_ok).unwrap(), Whose::default());
    }
}
