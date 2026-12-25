//! What does this value reach? rustc answers, resolved by type.
//!
//! In a private copy every column, state and function is marked deprecated with its own
//! name. One check per target then reports each use of each of them. The real
//! sources are never touched. SQL, scripts and stored data are not in here.
use proc_macro2::Span;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::Path,
    process::{Command, Stdio},
};
use syn::{Attribute, ImplItem, Item, TraitItem, spanned::Spanned};

type Any<T> = Result<T, Box<dyn std::error::Error>>;
const COPY: &str = ".lab/uses/src";
const GRAPH: &str = ".lab/uses/graph.json";
const NOTE: &str = "c1-uses ";

#[derive(Clone, Serialize, Deserialize)]
struct Node {
    name: String,
    /// The type, or the impl header of a method.
    owner: String,
    file: String,
    line: usize,
    /// Why rustc cannot report its uses. It can still be where a trace ends.
    end: Option<String>,
    /// A column of a struct, or a state of an enum.
    column: bool,
    test: bool,
    #[serde(skip)]
    mark: Option<(usize, usize)>,
    #[serde(skip)]
    span: Option<((usize, usize), (usize, usize))>,
}
impl Node {
    fn id(&self) -> String {
        format!("{}|{}|{}", self.file, self.owner, self.name)
    }
    fn mark_reason(&self) -> Option<&str> {
        self.end.as_deref().map(|why| match why {
            "component" => "a component is used through its tag",
            why => why,
        })
    }
    fn title(&self) -> String {
        match self.owner.as_str() {
            "" => self.name.clone(),
            owner => format!("{owner} · {}", self.name),
        }
    }
}
#[derive(Default, Serialize, Deserialize)]
struct Graph {
    nodes: BTreeMap<String, Node>,
    /// Definition, user, line of the use.
    uses: BTreeSet<(String, String, usize)>,
    /// Uses outside any function, such as a macro body.
    loose: BTreeSet<(String, String)>,
    /// `..rest` copies columns without naming them: type, function, line, named.
    copies: BTreeSet<(String, String, usize, BTreeSet<String>)>,
    /// Types with a derived comparison, which reads every column at once.
    compared: BTreeSet<String>,
    skipped: BTreeSet<String>,
}

fn has(attrs: &[Attribute], name: &str) -> bool {
    attrs.iter().any(|a| a.path().is_ident(name))
}
fn tested(attrs: &[Attribute]) -> bool {
    use quote::ToTokens;
    has(attrs, "test")
        || attrs.iter().any(|a| {
            let text = a.meta.to_token_stream().to_string().replace(' ', "");
            text == "cfg(test)"
        })
}
fn at(span: Span) -> ((usize, usize), (usize, usize)) {
    let (a, b) = (span.start(), span.end());
    ((a.line, a.column), (b.line, b.column))
}

/// Struct literals that end in `..rest`, written directly or inside a macro.
struct Copies<'a> {
    user: String,
    own: &'a str,
    out: &'a mut BTreeSet<(String, String, usize, BTreeSet<String>)>,
}
impl<'ast> syn::visit::Visit<'ast> for Copies<'_> {
    fn visit_expr_struct(&mut self, e: &'ast syn::ExprStruct) {
        if e.rest.is_some()
            && let Some(ty) = e.path.segments.last()
        {
            let ty = match ty.ident.to_string() {
                own if own == "Self" => self.own.split('<').next().unwrap_or_default().to_owned(),
                ty => ty,
            };
            let named = e.fields.iter().filter_map(|f| match &f.member {
                syn::Member::Named(name) => Some(name.to_string()),
                syn::Member::Unnamed(_) => None,
            });
            let line = e.path.span().start().line;
            self.out
                .insert((ty, self.user.clone(), line, named.collect()));
        }
        syn::visit::visit_expr_struct(self, e);
    }
    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        if let Ok(all) = m.parse_body_with(
            syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated,
        ) {
            for e in &all {
                self.visit_expr(e);
            }
        }
    }
}

struct Scan<'a> {
    file: &'a str,
    copies: &'a mut BTreeSet<(String, String, usize, BTreeSet<String>)>,
    compared: &'a mut BTreeSet<String>,
    out: &'a mut Vec<Node>,
    skipped: &'a mut BTreeSet<String>,
}
impl Scan<'_> {
    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        name: &syn::Ident,
        owner: &str,
        whole: Span,
        mark: Span,
        end: Option<&str>,
        test: bool,
        function: bool,
    ) {
        let start = mark.start();
        self.out.push(Node {
            name: name.to_string(),
            owner: owner.to_owned(),
            file: self.file.to_owned(),
            line: name.span().start().line,
            mark: (end.is_none() && !test).then_some((start.line, start.column)),
            end: end.map(str::to_owned),
            test,
            column: !function,
            span: function.then(|| at(whole)),
        });
    }
    /// The function pushed last holds this body.
    fn copied(&mut self, owner: &str, body: &syn::Block) {
        use syn::visit::Visit;
        let Some(node) = self.out.last().filter(|n| !n.test) else {
            return;
        };
        let own = owner.rsplit(" for ").next().unwrap_or_default();
        Copies {
            user: node.id(),
            own,
            out: self.copies,
        }
        .visit_block(body);
    }
    fn items(&mut self, items: &[Item], test: bool) {
        for item in items {
            match item {
                Item::Fn(f) => {
                    let end = has(&f.attrs, "component").then_some("component");
                    let first = match &f.vis {
                        syn::Visibility::Inherited => f.sig.span(),
                        vis => vis.span(),
                    };
                    let test = test || tested(&f.attrs);
                    self.push(&f.sig.ident, "", f.span(), first, end, test, true);
                    self.copied("", &f.block);
                }
                Item::Const(syn::ItemConst {
                    ident,
                    vis,
                    const_token: syn::token::Const { span },
                    ..
                })
                | Item::Static(syn::ItemStatic {
                    ident,
                    vis,
                    static_token: syn::token::Static { span },
                    ..
                }) if ident != "_" => {
                    let first = match vis {
                        syn::Visibility::Inherited => *span,
                        vis => vis.span(),
                    };
                    self.push(ident, "", item.span(), first, None, test, true);
                }
                Item::Struct(s) => {
                    use quote::ToTokens;
                    let derives = s.attrs.iter().filter(|a| a.path().is_ident("derive"));
                    if derives
                        .into_iter()
                        .any(|a| a.meta.to_token_stream().to_string().contains("PartialEq"))
                    {
                        self.compared.insert(s.ident.to_string());
                    }
                    for field in &s.fields {
                        let Some(name) = &field.ident else { continue };
                        let first = match &field.vis {
                            syn::Visibility::Inherited => name.span(),
                            vis => vis.span(),
                        };
                        let owner = s.ident.to_string();
                        self.push(name, &owner, field.span(), first, None, test, false);
                    }
                }
                Item::Enum(e) => {
                    let owner = e.ident.to_string();
                    for state in &e.variants {
                        let name = &state.ident;
                        self.push(name, &owner, state.span(), name.span(), None, test, false);
                    }
                }
                Item::Impl(i) => {
                    use quote::ToTokens;
                    let ty = i.self_ty.to_token_stream().to_string().replace(' ', "");
                    let (owner, end) = match &i.trait_ {
                        Some((_, path, _)) => {
                            let path = path.to_token_stream().to_string().replace(' ', "");
                            (format!("{path} for {ty}"), Some("called through its trait"))
                        }
                        None => (ty, None),
                    };
                    for member in &i.items {
                        let ImplItem::Fn(f) = member else { continue };
                        let first = match &f.vis {
                            syn::Visibility::Inherited => f.sig.span(),
                            vis => vis.span(),
                        };
                        let test = test || tested(&f.attrs) || tested(&i.attrs);
                        self.push(&f.sig.ident, &owner, f.span(), first, end, test, true);
                        self.copied(&owner, &f.block);
                    }
                }
                Item::Trait(t) => {
                    for member in &t.items {
                        let TraitItem::Fn(f) = member else { continue };
                        let end = Some("called through its trait");
                        let owner = t.ident.to_string();
                        self.push(
                            &f.sig.ident,
                            &owner,
                            f.span(),
                            f.sig.span(),
                            end,
                            test,
                            true,
                        );
                    }
                }
                Item::Mod(m) => {
                    if let Some((_, inner)) = &m.content {
                        self.items(inner, test || tested(&m.attrs));
                    }
                }
                Item::Macro(m) if !test => {
                    let name = m.mac.path.segments.last().map(|s| s.ident.to_string());
                    let line = m.span().start().line;
                    self.skipped.insert(format!(
                        "{}! {}:{line}",
                        name.unwrap_or_default(),
                        self.file
                    ));
                }
                _ => {}
            }
        }
    }
}

/// Copy what git would see, rewriting only files that changed, so the second
/// run checks only what the edit touched.
fn build(app: &str) -> Any<Graph> {
    let list = Command::new("git")
        .args(["ls-files", "-co", "--exclude-standard"])
        .output()?;
    let mut graph = Graph::default();
    let mut owners: BTreeMap<String, Vec<Node>> = BTreeMap::new();
    let mut wanted = BTreeSet::new();
    let prefix = format!("{app}/src/");
    for file in String::from_utf8(list.stdout)?.lines() {
        let Ok(mut text) = fs::read(file) else {
            continue;
        };
        if file.starts_with(&prefix) && file.ends_with(".rs") {
            let source = String::from_utf8(text)?;
            let mut nodes = vec![];
            Scan {
                file,
                copies: &mut graph.copies,
                compared: &mut graph.compared,
                out: &mut nodes,
                skipped: &mut graph.skipped,
            }
            .items(&syn::parse_file(&source)?.items, false);
            text = marked(&source, &nodes).into_bytes();
            graph
                .nodes
                .extend(nodes.iter().map(|n| (n.id(), n.clone())));
            owners.insert(file.to_owned(), nodes);
        }
        let to = Path::new(COPY).join(file);
        wanted.insert(to.clone());
        if fs::read(&to).ok().as_deref() != Some(&text) {
            fs::create_dir_all(to.parent().ok_or("no parent")?)?;
            fs::write(&to, text)?;
        }
    }
    clean(Path::new(COPY), &wanted)?;
    let manifest = fs::read_to_string(format!("{app}/Cargo.toml")).unwrap_or_default();
    let pkg = manifest
        .lines()
        .find_map(|line| {
            let rest = line.trim().strip_prefix("name")?.trim().strip_prefix('=')?;
            Some(rest.trim().trim_matches('"').to_owned())
        })
        .unwrap_or_else(|| app.rsplit('/').next().unwrap_or(app).to_owned());
    let has_inspect = manifest
        .lines()
        .any(|line| line.trim_start().starts_with("inspect") && line.contains('='));
    let checks = ["wasm32-unknown-unknown", ""].map(|target| {
        let mut run = Command::new("cargo");
        run.args([
            "check",
            "--locked",
            "-q",
            "--lib",
            "--message-format=json",
            "-p",
            &pkg,
        ])
        .args([
            "--target-dir",
            if target.is_empty() {
                "../host"
            } else {
                "../web"
            },
        ])
        .args(if target.is_empty() {
            if has_inspect {
                vec!["--features", "inspect"]
            } else {
                vec![]
            }
        } else {
            vec!["--target", target]
        })
        .current_dir(COPY)
        // Nothing outside may silence the warnings this reads.
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        run.spawn()
    });
    let mut errors = vec![];
    for check in checks {
        let out = check?.wait_with_output()?;
        let before = graph.uses.len();
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let line: serde_json::Value = serde_json::from_str(line)?;
            let message = &line["message"];
            let text = message["message"].as_str().unwrap_or_default();
            if message["level"] == "error" {
                errors.push(message["rendered"].as_str().unwrap_or(text).to_owned());
            }
            let Some((_, id)) = text.split_once(NOTE) else {
                continue;
            };
            let Some((file, line, column)) = place(message, &prefix) else {
                continue;
            };
            // Undo the shift of the marks on this line.
            let mut column = column;
            let mut on_line: Vec<_> = owners[&file]
                .iter()
                .filter(|n| n.mark.is_some_and(|m| m.0 == line))
                .collect();
            on_line.sort_by_key(|n| n.mark);
            for node in on_line {
                let mark = node.mark.map_or(0, |m| m.1);
                if column > mark {
                    column = column
                        .saturating_sub(attribute(&node.id()).chars().count())
                        .max(mark);
                }
            }
            // Code derived from a column points back at the column.
            let def = &graph.nodes[id];
            if def.span.is_none() && def.file == file && def.line == line {
                continue;
            }
            let user = owners[&file]
                .iter()
                .filter(|n| {
                    n.span
                        .is_some_and(|(a, b)| a <= (line, column) && (line, column) <= b)
                })
                .min_by_key(|n| n.span.map(|(a, b)| b.0 - a.0));
            match user {
                Some(user) if user.id() != id => {
                    graph.uses.insert((id.to_owned(), user.id(), line));
                }
                Some(_) => {}
                None => {
                    graph
                        .loose
                        .insert((id.to_owned(), format!("{file}:{line}")));
                }
            }
        }
        if errors.is_empty() && !out.status.success() {
            errors.push(String::from_utf8_lossy(&out.stderr).into_owned());
        }
        // The host half can add nothing new. The browser half never can.
        if errors.is_empty() && graph.uses.len() == before && before == 0 {
            return Err("rustc reported no uses at all, so this is not an answer.".into());
        }
    }
    if !errors.is_empty() {
        errors.truncate(3);
        return Err(format!(
            "The app does not compile, so nothing was traced.\n{}",
            errors.join("\n")
        )
        .into());
    }
    fs::write(GRAPH, serde_json::to_vec(&graph)?)?;
    Ok(graph)
}
/// The use in the app's own source, looking out of any macro it sits in.
fn place(message: &serde_json::Value, prefix: &str) -> Option<(String, usize, usize)> {
    let mut span = message["spans"]
        .as_array()?
        .iter()
        .find(|s| s["is_primary"] == true)?;
    loop {
        let file = span["file_name"].as_str()?;
        if file.starts_with(prefix) {
            let number = |k: &str| span[k].as_u64().map(|n| n as usize);
            return Some((
                file.to_owned(),
                number("line_start")?,
                number("column_start")? - 1,
            ));
        }
        span = span["expansion"].get("span")?;
    }
}
fn marked(source: &str, nodes: &[Node]) -> String {
    let mut lines: Vec<String> = source.split('\n').map(str::to_owned).collect();
    let mut marks: Vec<_> = nodes
        .iter()
        .filter_map(|n| Some((n.mark?, n.id())))
        .collect();
    // From the end of a line back, so earlier positions stay true.
    marks.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    for ((line, column), id) in marks {
        let text = &mut lines[line - 1];
        let byte = text
            .char_indices()
            .nth(column)
            .map_or(text.len(), |(b, _)| b);
        text.insert_str(byte, &attribute(&id));
    }
    lines.join("\n")
}
fn attribute(id: &str) -> String {
    format!("#[deprecated(note = {:?})] ", format!("{NOTE}{id}"))
}
fn clean(dir: &Path, wanted: &BTreeSet<std::path::PathBuf>) -> Any<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            clean(&path, wanted)?;
        } else if !wanted.contains(&path) {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

fn trace(graph: &Graph, query: &str) -> Any<()> {
    let (owner, name) = query.rsplit_once(['.', ':']).unwrap_or(("", query));
    let owner = owner.trim_end_matches(':');
    let starts: Vec<_> = graph
        .nodes
        .values()
        .filter(|n| !n.test && n.name == name && (owner.is_empty() || n.owner == owner))
        .collect();
    let owners: BTreeSet<_> = starts.iter().map(|n| (&n.owner, &n.file)).collect();
    if starts.is_empty() {
        return Err(format!(
            "Nothing named {query}. Use Type.column, Enum.State, Type.method or a function."
        )
        .into());
    }
    if owners.len() > 1 {
        let names: Vec<_> = starts
            .iter()
            .map(|n| format!("  {} {}:{}", n.title(), n.file, n.line))
            .collect();
        return Err(format!("Choose one:\n{}", names.join("\n")).into());
    }
    if starts.iter().all(|n| n.mark_reason().is_some()) {
        let why = starts[0].mark_reason().unwrap_or_default();
        return Err(format!(
            "{} cannot be traced: {why}. Search for its name.",
            starts[0].title()
        )
        .into());
    }
    let mut copied: Vec<(String, &str, usize)> = vec![];
    let mut by: BTreeMap<&str, Vec<(&str, usize)>> = BTreeMap::new();
    for (def, user, line) in &graph.uses {
        by.entry(def).or_default().push((user, *line));
    }
    for (ty, user, line, named) in &graph.copies {
        for node in graph
            .nodes
            .values()
            .filter(|n| n.span.is_none() && n.column && n.owner == *ty)
        {
            if !named.contains(&node.name) {
                copied.push((node.id(), user.as_str(), *line));
            }
        }
    }
    for (def, user, line) in &copied {
        by.entry(def).or_default().push((user, *line));
    }
    let mut front: Vec<String> = starts.iter().map(|n| n.id()).collect();
    let mut seen: BTreeSet<String> = front.iter().cloned().collect();
    println!(
        "{} · {}:{}",
        starts[0].title(),
        starts[0].file,
        starts[0].line
    );
    let (mut hop, mut loose) = (0, vec![]);
    while !front.is_empty() {
        hop += 1;
        let mut next = vec![];
        for def in &front {
            loose.extend(
                graph
                    .loose
                    .iter()
                    .filter(|(d, _)| d == def)
                    .map(|(_, at)| at),
            );
            for (user, line) in by.get(def.as_str()).into_iter().flatten() {
                let node = &graph.nodes[*user];
                if node.test || !seen.insert((*user).to_owned()) {
                    continue;
                }
                let end = node
                    .end
                    .as_ref()
                    .map_or(String::new(), |why| format!("  ({why})"));
                println!("{:>3}  {}  {}:{line}{end}", hop, node.title(), node.file);
                if node.end.is_none() {
                    next.push((*user).to_owned());
                }
            }
        }
        front = next;
    }
    if hop == 1 && loose.is_empty() {
        println!("  No Rust code reads it.");
    }
    for at in loose {
        println!("     outside a function  {at}");
    }
    if starts[0].column && graph.compared.contains(&starts[0].owner) {
        println!(
            "     {} is also compared whole, wherever two of them meet with ==",
            starts[0].owner
        );
    }
    println!(
        "\nRust only. SQL, scripts, imports and stored data are not traced. {} macro calls were not read inside.",
        graph.skipped.len()
    );
    Ok(())
}

fn main() -> Any<()> {
    let mut args = env::args().skip(1);
    let app = args.next().ok_or("missing app")?;
    let query = args
        .next()
        .ok_or("Use ./kit uses <app> <Type.column|Enum.State|Type.method|function>")?;
    fs::create_dir_all(COPY)?;
    let graph = build(&app)?;
    if query == "--unread" {
        let used: BTreeSet<_> = graph
            .uses
            .iter()
            .map(|u| &u.0)
            .chain(graph.loose.iter().map(|u| &u.0))
            .collect();
        for node in graph
            .nodes
            .values()
            .filter(|n| !n.test && n.end.is_none() && !used.contains(&n.id()))
        {
            println!("{}  {}:{}", node.title(), node.file, node.line);
        }
        return Ok(());
    }
    trace(&graph, &query)
}
