use super::*;
use account::{Login, valid};
use axum::Extension;
use axum::{Form, response::Response};
use std::sync::Arc;

const PRIVATE: [(&str, &str); 1] = [("cache-control", "private, no-store")];
const IMMUTABLE: [(&str, &str); 1] = [("cache-control", "public, max-age=31536000, immutable")];

fn fingerprint(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

struct Assets {
    app_css: String,
    app_js: String,
    app_wasm: String,
    files: std::collections::HashMap<String, (&'static str, axum::body::Bytes)>,
}

impl Assets {
    fn load(dir: &str, css: &'static str, console: bool) -> Self {
        let mut files = std::collections::HashMap::new();
        if !console && let Ok(entries) = std::fs::read_dir(format!("{dir}/assets")) {
            // Retain any prior release's hashed assets on disk for rolling deploys.
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let mime = if name.ends_with(".js") {
                    "text/javascript"
                } else if name.ends_with(".wasm") {
                    "application/wasm"
                } else if name.ends_with(".css") {
                    "text/css"
                } else {
                    continue;
                };
                if let Ok(bytes) = std::fs::read(entry.path()) {
                    files.insert(name, (mime, axum::body::Bytes::from(bytes)));
                }
            }
        }
        let mut insert = |stem: &str, ext: &str, mime: &'static str, bytes: axum::body::Bytes| {
            let name = format!("{stem}.{}.{ext}", fingerprint(&bytes));
            let url = format!("/assets/{name}");
            files.insert(name, (mime, bytes));
            url
        };
        let _ = insert(
            "kit",
            "css",
            "text/css",
            axum::body::Bytes::from_static(include_str!("../../ui/kit.css").as_bytes()),
        );
        let app_css = insert(
            "app",
            "css",
            "text/css",
            axum::body::Bytes::from_static(css.as_bytes()),
        );
        let (app_js, app_wasm) = if console {
            ("/app.js".into(), "/app_bg.wasm".into())
        } else {
            let js = axum::body::Bytes::from(
                std::fs::read(format!("{dir}/app.js")).expect("build browser first"),
            );
            let wasm = axum::body::Bytes::from(
                std::fs::read(format!("{dir}/app_bg.wasm")).expect("build browser first"),
            );
            (
                insert("app", "js", "text/javascript", js),
                insert("app_bg", "wasm", "application/wasm", wasm),
            )
        };
        Self {
            app_css,
            app_js,
            app_wasm,
            files,
        }
    }
}

async fn asset(
    Extension(assets): Extension<Arc<Assets>>,
    Path(file): Path<String>,
) -> Result<Response, StatusCode> {
    let Some((mime, bytes)) = assets.files.get(&file) else {
        return Err(StatusCode::NOT_FOUND);
    };
    Ok((IMMUTABLE, [("content-type", *mime)], bytes.clone()).into_response())
}
/// Postgres prints only "db error". Name what it refused, never the values.
fn fail(error: Error) -> StatusCode {
    let refused = error
        .downcast_ref::<tokio_postgres::Error>()
        .and_then(|e| e.as_db_error());
    if let Some(db) = refused {
        let at = [db.table(), db.column(), db.constraint()];
        let at: Vec<_> = at.into_iter().flatten().collect();
        eprintln!("db error {} {}", db.code().code(), at.join("."));
    } else {
        eprintln!("{error}");
    }
    StatusCode::SERVICE_UNAVAILABLE
}
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
fn shell<M: Screen>(alias: Option<&str>, body: String) -> Html<String> {
    document::<M>(alias, body, "/kit.css")
}
fn document<M: Screen>(alias: Option<&str>, body: String, css: &str) -> Html<String> {
    let title = escape(M::SECTION);
    let nav = if let Some(name) = alias {
        format!(
            r#"<a href="/p/{name}/">{title}</a><form id="kit-logout" method="post" action="/p/{name}/logout"><button class="secondary">Sign out</button></form>"#
        )
    } else {
        format!(r#"<a href="/">{title}</a><span>Local demo</span>"#)
    };
    Html(format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>{title}</title><link rel="stylesheet" href="{css}"><body><nav>{nav}</nav><main id="app">{body}</main><script>addEventListener("pageshow", e => {{if(e.persisted) location.reload()}})</script></body></html>"#
    ))
}
fn login_page<M: Screen>(invalid: bool) -> Html<String> {
    let email_link = std::env::var("C1_EMAIL_LOGIN")
        .ok()
        .and_then(|address| address.parse::<std::net::SocketAddrV4>().ok())
        .map(|address| format!(r#"<p><a href="http://{address}/">Sign in with email</a></p>"#))
        .unwrap_or_default();
    let error = if invalid {
        r#"<p role="alert">Incorrect demo username or password.</p>"#
    } else {
        ""
    };
    shell::<M>(
        None,
        format!(
            r#"<h1>Demo sign in</h1>
    <p>This form only accepts demo usernames.</p>
    {email_link}
    <form class="login" method="post" action="/login">
    {error}
    <label>Username<input name="username" autocomplete="username" autocapitalize="none" spellcheck="false" required></label>
    <label>Password<input type="password" name="password" autocomplete="current-password" required></label>
    <button>Log in</button></form>"#
        ),
    )
}
fn same_origin(headers: &HeaderMap) -> Result<(), StatusCode> {
    if headers
        .get("sec-fetch-site")
        .is_some_and(|v| v != "same-origin")
    {
        return Err(StatusCode::FORBIDDEN);
    }
    if let Some(origin) = headers.get("origin") {
        let host = headers
            .get("host")
            .and_then(|v| v.to_str().ok())
            .ok_or(StatusCode::FORBIDDEN)?;
        if origin != format!("http://{host}").as_str() {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    Ok(())
}
async fn login<M: Screen>(
    headers: HeaderMap,
    Form(credentials): Form<Login>,
) -> Result<Response, StatusCode> {
    same_origin(&headers)?;
    let Some((name, token)) = account::sign_in(credentials).await.map_err(fail)? else {
        return Ok((StatusCode::UNAUTHORIZED, PRIVATE, login_page::<M>(true)).into_response());
    };
    Ok((
        PRIVATE,
        [(
            "set-cookie",
            format!(
                "kit_session={token}; HttpOnly; SameSite=Strict; Path=/p/{name}/; Max-Age=28800"
            ),
        )],
        Redirect::to(&format!("/p/{name}/")),
    )
        .into_response())
}
async fn logout(
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, StatusCode> {
    same_origin(&headers)?;
    if !valid(&name) {
        return Err(StatusCode::BAD_REQUEST);
    }
    account::sign_out(&headers, &name).await.map_err(fail)?;
    Ok((
        PRIVATE,
        [(
            "set-cookie",
            format!("kit_session=; HttpOnly; SameSite=Strict; Path=/p/{name}/; Max-Age=0"),
        )],
        Redirect::to("/"),
    ))
}
async fn home<M: Screen>(
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    if !valid(&name) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let Some(menu) = account::workspaces::<M>(&headers, &name)
        .await
        .map_err(fail)?
    else {
        return Ok(Redirect::to("/").into_response());
    };
    let mut body = format!("<p>Signed in as {name}</p>");
    if let Some(title) = menu.overview {
        body.push_str(&format!(r#"<h1>{}</h1><a class="workspace" href="/p/{name}/overview">{}</a><h2>Workspaces</h2>"#,escape(M::SECTION),escape(title)));
    } else {
        body.push_str("<h1>Choose a workspace</h1>");
    }
    if menu.targets.is_empty() {
        body.push_str(r#"<p role="status">No workspaces available.</p>"#)
    }
    for (target, title) in menu.targets {
        body.push_str(&format!(
            r#"<a class="workspace" href="/p/{name}/{target}">{}</a>"#,
            escape(&title)
        ));
    }
    Ok((PRIVATE, shell::<M>(Some(&name), body)).into_response())
}
async fn page<M: Screen>(
    Extension(plan): Extension<Arc<Plan>>,
    Extension(assets): Extension<Arc<Assets>>,
    Path((name, target)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    if !valid(&name) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let mut loader = String::from("<p>Opening…</p>");
    let allowed = if target == "overview" && M::COLLECTION.is_some() {
        account::workspaces::<M>(&headers, &name)
            .await
            .map_err(fail)?
            .is_some_and(|menu| menu.overview.is_some())
    } else {
        let target = target.parse().map_err(|_| StatusCode::NOT_FOUND)?;
        let mut db = connect().await.map_err(fail)?;
        let tx = db
            .build_transaction()
            .isolation_level(tokio_postgres::IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()
            .await
            .map_err(|e| fail(e.into()))?;
        if let Some(session) = authorize(&tx, &headers, &name, target, false)
            .await
            .map_err(fail)?
        {
            if let Some((list, check_sql, rows_sql)) = &plan.preview {
                let args: [&(dyn tokio_postgres::types::ToSql + Sync); 4] = [
                    &session.scope.target,
                    &session.scope.actor,
                    &session.whole_atoms,
                    &session.own_atoms,
                ];
                let large: bool = tx
                    .query_one(check_sql, &args)
                    .await
                    .map_err(|e| fail(e.into()))?
                    .get(0);
                if large {
                    let mut rows = Vec::new();
                    for row in tx
                        .query(rows_sql, &args)
                        .await
                        .map_err(|e| fail(e.into()))?
                    {
                        let obj = codec::row_to_json(&row, 0).map_err(fail)?;
                        // The book that follows says what was left out.
                        if let Ok(typed) = M::typed(list, obj) {
                            rows.push(typed);
                        }
                    }
                    let json = serde_json::Value::from(rows)
                        .to_string()
                        .replace('<', r"\u003c");
                    loader.push_str(&format!(
                        r#"<script id="preview" type="application/json">{json}</script>"#
                    ));
                }
            }
            true
        } else {
            false
        }
    };
    if !allowed {
        return Ok((
            StatusCode::FORBIDDEN,
            PRIVATE,
            shell::<M>(
                None,
                r#"<p role="status">No access</p><a href="/">Log in</a>"#.into(),
            ),
        )
            .into_response());
    }
    loader.push_str("<script type=module>");
    loader.push_str(include_str!("../../ui/recorder.js"));
    loader.push_str("</script>");
    loader.push_str(&format!(
        r#"<script type="module">import init from '{}';await init({{module_or_path:'{}'}});</script>"#,
        assets.app_js, assets.app_wasm
    ));
    loader.push_str("<script type=module>");
    loader.push_str(include_str!("../../ui/navigation.js"));
    loader.push_str("</script>");
    Ok((PRIVATE, document::<M>(Some(&name), loader, &assets.app_css)).into_response())
}
async fn snapshot<M: Store + Screen>(
    Extension(plan): Extension<Arc<Plan>>,
    Extension(feed): Extension<live::Feed>,
    Path((alias, target)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let target = match target.as_str() {
        "overview" if plan.overview.is_some() => None,
        _ => Some(target.parse().map_err(|_| StatusCode::NOT_FOUND)?),
    };
    if headers
        .get("accept")
        .is_some_and(|h| h == "text/event-stream")
    {
        return Ok((
            PRIVATE,
            live::updates::<M>(plan, feed, alias, target, headers),
        )
            .into_response());
    }
    let snapshot = live::snapshot::<M>(&plan, &headers, &alias, target)
        .await
        .map_err(fail)?
        .ok_or(StatusCode::FORBIDDEN)?;
    Ok((PRIVATE, Json(snapshot.data)).into_response())
}

// This local mode accepts the same wire commands as /state. Never evaluate scripts here.
async fn console_menu<M: Store + Screen>(
    Extension(plan): Extension<Arc<Plan>>,
    Path(alias): Path<String>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let menu = account::workspaces::<M>(&headers, &alias)
        .await
        .map_err(fail)?
        .ok_or(StatusCode::UNAUTHORIZED)?;
    Ok((
        PRIVATE,
        Json(serde_json::json!({"targets":menu.targets,"schema":plan.command_schema})),
    )
        .into_response())
}

async fn console_model<M: Store + Screen>(
    plan: &Plan,
    headers: &HeaderMap,
    alias: &str,
    target: Uuid,
) -> Result<M, StatusCode> {
    same_origin(headers)?;
    let watch = live::snapshot::<M>(plan, headers, alias, Some(target))
        .await
        .map_err(fail)?
        .ok_or(StatusCode::FORBIDDEN)?;
    let Projection::One(model) = watch.data.model else {
        return Err(StatusCode::BAD_REQUEST);
    };
    Ok(model)
}

async fn form<M: Store + Screen>(
    Extension(plan): Extension<Arc<Plan>>,
    Path((alias, target)): Path<(String, Uuid)>,
    headers: HeaderMap,
    Json(request): Json<forms::Request>,
) -> Result<Response, StatusCode> {
    let model = console_model::<M>(&plan, &headers, &alias, target).await?;
    Ok((PRIVATE, Json(forms::inspect(&plan, &model, request)?)).into_response())
}

async fn preview<M: Store + Screen>(
    Extension(plan): Extension<Arc<Plan>>,
    Path((alias, target)): Path<(String, Uuid)>,
    headers: HeaderMap,
    Json(command): Json<M::Command>,
) -> Result<Response, StatusCode> {
    let model = console_model::<M>(&plan, &headers, &alias, target).await?;
    let result = if headers.get("prefer").is_some_and(|v| v == "explain") {
        crate::oracle::explain(model, command, true)
    } else {
        let offer = offer(&model, &command);
        let hint = offer.refusal.as_ref().map(M::refusal);
        serde_json::json!({"offer":offer,"hint":hint})
    };
    Ok((PRIVATE, Json(result)).into_response())
}

async fn submit<M: Store + Screen>(
    Extension(plan): Extension<Arc<Plan>>,
    Path((alias, target)): Path<(String, Uuid)>,
    headers: HeaderMap,
    Json(body): Json<Submission<M::Command>>,
) -> Result<impl IntoResponse, StatusCode>
where
    M::Change: Send,
{
    same_origin(&headers)?;
    let id = body.intent.id;
    let minimal = headers.get("prefer").is_some_and(|h| h == "return=minimal");
    let action = body.intent.command.name();
    let run = commit::<M>(&plan, headers, alias, target, body, minimal);
    #[cfg(debug_assertions)]
    let run = super::trace::capture(action, id, run);
    let outcome = run.await.map_err(|error| {
        eprint!("{action} {} · ", id.0);
        fail(error)
    })?;
    Ok((PRIVATE, Json(Answer { id, outcome })))
}

pub fn serve<M: Store + Screen>(css: &'static str)
where
    M::Change: Send,
{
    // Bindings are generated from a migrated schema, so migrating cannot need them.
    match std::env::args().nth(1).as_deref() {
        Some("--migrations") => {
            for m in M::MIGRATIONS {
                println!("{}", m.name);
            }
            return;
        }
        Some("--migrate") => {
            let done = tokio::runtime::Runtime::new().unwrap().block_on(async {
                let grants = M::atom_grants();
                let atoms: Vec<(String, String)> = M::ATOMS
                    .iter()
                    .map(|a| {
                        let name = reader::atom(a)?;
                        let rule = grants.get(&name).cloned().unwrap_or_default();
                        Ok::<_, Error>((name, rule))
                    })
                    .collect::<Result<_, _>>()?;
                let done = migrate::run(M::MIGRATIONS, M::VIEWS, &atoms).await?;
                for unread in super::aside::stored::<M>().await? {
                    eprintln!("Warning: {unread}");
                }
                Ok::<_, Error>(done)
            });
            match done {
                Ok(done) if done.is_empty() => println!("Up to date"),
                Ok(done) => done.iter().for_each(|name| println!("{name}")),
                Err(error) => {
                    eprintln!("Cannot migrate: {error}");
                    std::process::exit(1)
                }
            }
            return;
        }
        _ => (),
    }
    let plan = Plan::compile::<M>().unwrap_or_else(|error| {
        eprintln!("Invalid read plan: {error}");
        std::process::exit(1);
    });
    #[cfg(feature = "mcp")]
    let tools = mcp::Catalog::<M>::compile();
    match std::env::args().nth(1).as_deref() {
        Some("--plan") => {
            let output = serde_json::to_value(&plan).unwrap();
            #[cfg(feature = "mcp")]
            let output = tools.describe(output);
            println!("{output}");
            return;
        }
        Some("--oracle-db") => {
            match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(plan.catalog())
            {
                Ok((report, covered)) => {
                    println!("{report}");
                    if !covered {
                        std::process::exit(1)
                    }
                }
                Err(err) => {
                    eprintln!("Cannot inspect database: {err}");
                    std::process::exit(2)
                }
            }
            return;
        }
        Some(mode @ ("--observe" | "--oracle")) => {
            let witness = std::env::args().nth(2).as_deref() == Some("--witness");
            let result = if mode == "--oracle"
                && std::env::args().nth(2).as_deref() == Some("--machines")
            {
                crate::oracle::machines::<M>().map(|mut report| {
                    // Possible effects come from the compiled persistence capabilities.
                    // A conditional operation can choose a subset on a given request.
                    report["identities"] = serde_json::json!(plan.identities);
                    report["writes"] = serde_json::Value::Object(
                        plan.contracts
                            .iter()
                            .map(|contract| {
                                let steps = contract
                                    .statements
                                    .iter()
                                    .filter(|s| matches!(s.operation, "update" | "insert"))
                                    .map(|s| {
                                        serde_json::json!({
                                            "step":s.step, "table":s.table,
                                            "operation":s.operation, "columns":s.columns, "output":s.output
                                        })
                                    })
                                    .collect::<Vec<_>>();
                                (contract.action.to_owned(), serde_json::Value::Array(steps))
                            })
                            .collect(),
                    );
                    report
                })
            } else if mode == "--oracle" && std::env::args().nth(2).as_deref() == Some("--replay") {
                crate::oracle::replay::<M>()
            } else if mode == "--oracle" && std::env::args().nth(2).as_deref() == Some("--tool") {
                #[cfg(feature = "mcp")]
                {
                    tools.inspect()
                }
                #[cfg(not(feature = "mcp"))]
                {
                    Err("Unsupported inspection mode for this build".into())
                }
            } else {
                crate::oracle::inspect::<M>(mode == "--oracle", &plan.relations, witness)
            };
            match result {
                Ok(report) => println!("{report}"),
                Err(message) => {
                    eprintln!("{message}");
                    std::process::exit(2)
                }
            }
            return;
        }
        _ => {}
    }
    let console = std::env::args().nth(1).as_deref() == Some("--console");
    let dir = if cfg!(debug_assertions) && std::env::var_os("C1_TEST_PATHS").is_some() {
        format!("dist/check/{}", M::NAME)
    } else {
        format!("dist/{}", M::NAME)
    };
    let assets = Arc::new(Assets::load(&dir, css, console));
    let mut app = Router::new()
        .route(
            "/kit.css",
            get(|| async {
                (
                    [("content-type", "text/css")],
                    include_str!("../../ui/kit.css"),
                )
            }),
        )
        .route(
            "/app.css",
            get(move || async move { (PRIVATE, [("content-type", "text/css")], css) }),
        )
        .route("/assets/{file}", get(asset))
        .route("/p/{alias}/{target}", get(page::<M>))
        .route(
            "/p/{alias}/{target}/state",
            get(snapshot::<M>).post(submit::<M>),
        );
    if console {
        app = app
            .route("/p/{alias}/console", get(console_menu::<M>))
            .route("/p/{alias}/{target}/form", post(form::<M>))
            .route("/p/{alias}/{target}/preview", post(preview::<M>));
    }
    if std::env::var("C1_DEMO").as_deref() == Ok("1") {
        #[cfg(feature = "mcp")]
        {
            app = tools.mount(app);
        }
        app = app
            .route("/", get(|| async { (PRIVATE, login_page::<M>(false)) }))
            .route(
                "/login",
                get(|| async { Redirect::to("/") }).post(login::<M>),
            )
            .route("/p/{alias}/", get(home::<M>))
            .route("/p/{alias}/logout", post(logout));
    }
    let app = app.layer(Extension(assets));
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async move {
            if let Err(error) = migrate::current(M::MIGRATIONS, M::VIEWS).await {
                eprintln!("{error}");
                std::process::exit(1);
            }
            match plan.catalog().await {
                Ok((_, true)) => {}
                Ok((report, false)) => {
                    eprintln!("Cannot start with an uncovered projection: {report}");
                    std::process::exit(1);
                }
                Err(error) => {
                    eprintln!("Cannot prepare projection: {error}");
                    std::process::exit(1);
                }
            }
            let app = app.layer(Extension(Arc::new(plan)));
            let port = std::env::var("PORT")
                .unwrap_or_else(|_| "5203".into())
                .parse::<u16>()
                .unwrap();
            let address = if !console && std::env::var("C1_LAN").as_deref() == Ok("1") {
                std::net::Ipv4Addr::UNSPECIFIED
            } else {
                std::net::Ipv4Addr::LOCALHOST
            };
            let listener = tokio::net::TcpListener::bind((address, port))
                .await
                .unwrap();
            println!("http://{}/", listener.local_addr().unwrap());
            axum::serve(listener, app.layer(Extension(live::start())))
                .await
                .unwrap()
        })
}
