//! Read-only source navigation. Only the native Oracle supplies checked facts.
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use quote::ToTokens;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs, io,
    path::Path,
};
use syn::{Attribute, Expr, Item, Lit, Meta, spanned::Spanned};

#[derive(Deserialize)]
struct Report {
    protocols: Vec<Protocol>,
    contracts: Vec<Contract>,
}
#[derive(Deserialize)]
struct Contract {
    action: String,
    input: String,
    change: String,
    result: String,
    draft: Option<Draft>,
    #[serde(default)]
    traces: Vec<Trace>,
}
#[derive(Deserialize)]
struct Trace {
    input: String,
    codec: String,
    consumer: String,
    output: String,
    observed: Vec<String>,
}
#[derive(Deserialize)]
struct Draft {
    property: String,
    #[serde(default)]
    fields: Vec<Property>,
}
#[derive(Deserialize)]
struct Property {
    name: String,
    label: String,
    value: String,
}
#[derive(Deserialize)]
struct Protocol {
    source: String,
    name: String,
    pairs: usize,
    blocks: Vec<Block>,
    #[serde(default)]
    paths: Vec<CheckedPath>,
}
#[derive(Deserialize)]
struct CheckedPath {
    input: String,
    output: String,
    branch: String,
    steps: Vec<String>,
}
#[derive(Deserialize)]
struct Block {
    model: Model,
}
#[derive(Deserialize)]
struct Model {
    laws: Vec<Law>,
}
#[derive(Deserialize)]
struct Law {
    event: String,
    name: String,
}

#[derive(Default, serde::Serialize)]
struct Entry {
    name: String,
    file: String,
    line: usize,
    signature: String,
    doc: String,
    component: bool,
    function: bool,
    mentions: BTreeSet<String>,
    methods: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    operation: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    actions: BTreeMap<String, (String, usize, bool)>,
}

// Includes tokens inside view! but ignores strings and comments. These are
// leads for the reader, never evidence that a component ran or types match.
fn names(tokens: TokenStream, out: &mut BTreeSet<String>, calls: bool, bindings: &[String]) {
    let mut tokens = tokens.into_iter().peekable();
    let mut qualified = false;
    let mut member = false;
    while let Some(t) = tokens.next() {
        let dot = matches!(&t, TokenTree::Punct(p) if p.as_char() == '.');
        let colon = matches!(&t, TokenTree::Punct(p) if p.as_char() == ':');
        match t {
            TokenTree::Ident(id) if calls || !member => {
                let name = id.to_string();
                if name.starts_with(char::is_uppercase)
                    || (matches!(tokens.peek(),Some(TokenTree::Group(g)) if g.delimiter()==Delimiter::Parenthesis)
                        && (member || qualified || !bindings.contains(&name)))
                {
                    out.insert(if member { format!(".{name}") } else { name });
                }
            }
            TokenTree::Group(g) => names(g.stream(), out, calls, bindings),
            _ => {}
        }
        member = dot;
        qualified = colon;
    }
}

fn docs(attrs: &[Attribute]) -> String {
    attrs
        .iter()
        .filter_map(|a| {
            if a.path().is_ident("doc")
                && let Meta::NameValue(v) = &a.meta
                && let Expr::Lit(l) = &v.value
                && let Lit::Str(s) = &l.lit
            {
                Some(s.value().trim().to_owned())
            } else {
                None
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// Only show inherent behavior defined alongside this type.
fn public_members(file: &syn::File, id: &syn::Ident) -> Vec<String> {
    let mut methods = vec![];
    for item in &file.items {
        let Item::Impl(i) = item else { continue };
        let syn::Type::Path(t) = i.self_ty.as_ref() else {
            continue;
        };
        if i.trait_.is_some() || t.path.segments.len() != 1 || t.path.segments[0].ident != *id {
            continue;
        }
        for member in &i.items {
            let (vis, name, suffix) = match member {
                syn::ImplItem::Fn(f) => (&f.vis, &f.sig.ident, "()"),
                syn::ImplItem::Const(c) => (&c.vis, &c.ident, ""),
                _ => continue,
            };
            if matches!(vis, syn::Visibility::Public(_)) {
                methods.push(format!("{name}{suffix}:{}", name.span().start().line));
            }
        }
    }
    methods
}

fn index(
    path: &Path,
    entries: &mut Vec<Entry>,
    modules: &mut BTreeMap<String, String>,
    calls: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    if path.is_dir() {
        for child in fs::read_dir(path)? {
            let child = child?;
            if !child.file_type()?.is_symlink() {
                index(&child.path(), entries, modules, calls)?;
            }
        }
    } else if path.extension().is_some_and(|ext| ext == "rs") {
        let text = fs::read_to_string(path)?;
        let file = path.display().to_string();
        let ast = syn::parse_file(&text).map_err(|e| format!("{file}: {e}"))?;
        modules.insert(file.clone(), docs(&ast.attrs));
        for item in &ast.items {
            if calls
                && let Item::Impl(i) = item
                && let syn::Type::Path(t) = i.self_ty.as_ref()
                && let Some(ty) = t.path.segments.last()
            {
                let owner = &ty.ident;
                let operation = match &i.trait_ {
                    Some((_, path, _))
                        if path.segments.last().is_some_and(|s| s.ident == "Operation") =>
                    {
                        Some(owner.to_string())
                    }
                    None if t.path.get_ident().is_some() => None,
                    _ => continue,
                };
                for member in &i.items {
                    let syn::ImplItem::Fn(method) = member else {
                        continue;
                    };
                    let mut mentions = BTreeSet::new();
                    names(method.to_token_stream(), &mut mentions, true, &[]);
                    entries.push(Entry {
                        name: format!("{owner}::{}", method.sig.ident),
                        file: file.clone(),
                        line: method.sig.ident.span().start().line,
                        mentions,
                        function: true,
                        operation: operation.clone(),
                        ..Entry::default()
                    });
                }
            }
            let (id, attrs, signature) = match item {
                Item::Fn(i) => (
                    &i.sig.ident,
                    &i.attrs,
                    i.sig.span().source_text().unwrap_or_default(),
                ),
                Item::Enum(i) => (
                    &i.ident,
                    &i.attrs,
                    format!(
                        "enum {} {{ {} }}",
                        i.ident,
                        i.variants
                            .iter()
                            .map(|v| v.ident.to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                ),
                Item::Type(i) => (
                    &i.ident,
                    &i.attrs,
                    format!(
                        "type {} = {}",
                        i.ident,
                        i.ty.span().source_text().unwrap_or_default()
                    ),
                ),
                Item::Struct(i) => (&i.ident, &i.attrs, format!("struct {}", i.ident)),
                _ => continue,
            };
            let mut mentions = BTreeSet::new();
            let mut actions = BTreeMap::new();
            if let Item::Fn(f) = item {
                names(f.sig.to_token_stream(), &mut mentions, calls, &[]);
                // A bare callback argument can share a name with a view.
                // Keep qualified paths and receiver calls visible.
                let bindings = f
                    .sig
                    .inputs
                    .iter()
                    .filter_map(|arg| {
                        let syn::FnArg::Typed(arg) = arg else {
                            return None;
                        };
                        let syn::Pat::Ident(binding) = &*arg.pat else {
                            return None;
                        };
                        Some(binding.ident.to_string())
                    })
                    .collect::<Vec<_>>();
                names(f.block.to_token_stream(), &mut mentions, calls, &bindings);
            } else if let Item::Type(alias) = item {
                names(alias.ty.to_token_stream(), &mut mentions, calls, &[]);
            } else if calls
                && let Item::Enum(e) = item
                && attrs.iter().any(|a| a.path().is_ident("actions"))
            {
                for variant in &e.variants {
                    if variant.attrs.iter().any(|a| a.path().is_ident("flatten")) {
                        continue;
                    }
                    if let Some(field) = variant.fields.iter().next()
                        && let syn::Type::Path(ty) = &field.ty
                        && let Some(owner) = ty.path.segments.last()
                    {
                        actions.insert(
                            variant.ident.to_string(),
                            (
                                owner.ident.to_string(),
                                variant.ident.span().start().line,
                                !owner.arguments.is_none(),
                            ),
                        );
                    }
                }
            }
            mentions.remove(&id.to_string());
            entries.push(Entry {
                methods: public_members(&ast, id),
                name: id.to_string(),
                file: file.clone(),
                line: id.span().start().line,
                signature: signature.split_whitespace().collect::<Vec<_>>().join(" "),
                doc: docs(attrs),
                function: matches!(item, Item::Fn(_)),
                component: attrs.iter().any(|a| a.path().is_ident("component")),
                mentions,
                actions,
                ..Entry::default()
            });
        }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let report = serde_json::from_reader::<_, Report>(io::stdin());
    let mut args = env::args().skip(1);
    let root = args.next().ok_or("missing source root")?;
    let query = args.next().unwrap_or_default().to_lowercase();
    let mut entries = vec![];
    let mut modules = BTreeMap::new();
    index(
        Path::new(&root),
        &mut entries,
        &mut modules,
        query == "--index",
    )?;
    entries.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
    if query == "--index" {
        serde_json::to_writer(io::stdout(), &entries)?;
        return Ok(());
    }
    let all = query.is_empty();
    let matches = |s: &str| s.to_lowercase().contains(&query);
    let exact = entries.iter().any(|e| e.name.eq_ignore_ascii_case(&query));
    let unique = |name: &str| entries.iter().filter(|e| e.name == name).count() == 1;
    // A method or unrelated helper in a different module often shares a
    // short name (edit, open, next). Keep helper hints local to the file.
    let mentions = |from: &Entry, to: &Entry| {
        from.mentions.contains(&to.name)
            && (from.file == to.file || ((to.component || !to.function) && unique(&to.name)))
    };
    let mut found = false;
    // A feature can share its name with a type. Include sibling modules
    // and macro-only store files even when there is an exact symbol match.
    let feature = modules.iter().any(|(file, doc)| {
        !doc.is_empty()
            && Path::new(file)
                .file_stem()
                .is_some_and(|s| s.eq_ignore_ascii_case(&query))
    });
    for (file, description) in modules {
        let path = Path::new(&file);
        let overview = all && path.parent() == Some(Path::new(&root));
        if (overview && !description.is_empty()) || (!all && matches(&file)) {
            if description.is_empty() {
                println!("Module {file}");
            } else {
                println!("Module {file} · {description}");
            }
            found = true;
        }
    }
    for e in &entries {
        let selected = if all {
            e.component
        } else if exact {
            e.name.eq_ignore_ascii_case(&query)
        } else {
            matches(&e.name) || (!feature && matches(&e.file))
        };
        if !selected {
            continue;
        }
        found = true;
        println!(
            "{}:{}  {}",
            e.file,
            e.line,
            if all { &e.name } else { &e.signature }
        );
        if all {
            continue;
        }
        if !e.doc.is_empty() {
            println!("  {}", e.doc);
        }
        if !exact {
            continue;
        }
        if !e.methods.is_empty() {
            println!("  In this file · {}", e.methods.join(", "));
        }
        let links: Vec<_> = entries
            .iter()
            .filter(|c| mentions(e, c))
            .map(|c| c.name.as_str())
            .collect();
        if !links.is_empty() {
            println!("  Source names · {}", links.join(", "));
        }
        if unique(&e.name) {
            let refs: Vec<_> = entries
                .iter()
                .filter(|c| mentions(c, e))
                .map(|c| format!("{} ({}:{})", c.name, c.file, c.line))
                .collect();
            if !refs.is_empty() {
                println!("  Mentions by name · {}", refs.join(", "));
            }
        }
    }
    let report =
        report.map_err(|e| format!("Source only. No checked Oracle report available ({e})"))?;
    for c in report.contracts {
        for trace in &c.traces {
            let property = format!("{}{}", c.action, trace.input.replace('/', "."));
            if [
                &property,
                &c.action,
                &trace.input,
                &trace.codec,
                &trace.consumer,
                &trace.output,
            ]
            .iter()
            .any(|s| matches(s))
                || trace.observed.iter().any(|s| matches(s))
            {
                found = true;
                println!(
                    "Sampled {} · {} → {} · changed {}",
                    property, trace.codec, trace.consumer, trace.output
                );
                println!("  Observed {}", trace.observed.join(", "));
            }
        }
        if let Some(draft) = &c.draft {
            for field in &draft.fields {
                let path = format!("{}.{}", draft.property, field.name);
                if [&field.label, &field.name, &field.value, &path, &c.action]
                    .iter()
                    .any(|s| matches(s))
                {
                    found = true;
                    println!(
                        "Form {} · {} → {} · decision {}",
                        path, field.label, field.value, c.change
                    );
                }
            }
        }
        if [&c.action, &c.input, &c.change, &c.result]
            .iter()
            .any(|key| matches(key))
        {
            found = true;
            println!(
                "Action {} · {} → {} → {}",
                c.action, c.input, c.change, c.result
            );
        }
    }
    for p in report.protocols {
        if matches(&p.name)
            || matches(&p.source)
            || p.paths.iter().any(|path| {
                matches(&path.input)
                    || matches(&path.output)
                    || matches(&path.branch)
                    || path.steps.iter().any(|step| matches(step))
            })
        {
            found = true;
            println!(
                "{}  Checked · {} ({} state/event pairs)",
                p.source, p.name, p.pairs
            );
            for path in p.paths {
                println!("  {} · {}", path.branch, path.steps.join(" → "));
            }
            if !all {
                for law in p.blocks.into_iter().flat_map(|b| b.model.laws) {
                    println!("  {} · {}", law.event, law.name);
                }
            }
        }
    }
    if !found {
        return Err(format!("No source name, path, contract or machine matches {query}").into());
    }
    Ok(())
}
