use super::*;
use account::{Login, valid};
use axum::Extension;
use axum::{Form, response::Response};
use std::sync::Arc;

const PRIVATE: [(&str, &str); 1] = [("cache-control", "private, no-store")];
fn fail(error: Error) -> StatusCode {
    eprintln!("{error}");
    StatusCode::SERVICE_UNAVAILABLE
}
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
fn shell<M: Screen>(alias: Option<&str>, body: String) -> Html<String> {
    let title = escape(M::SECTION);
    let nav = if let Some(name) = alias {
        format!(
            r#"<a href="/p/{name}/">{title}</a><form method="post" action="/p/{name}/logout"><button class="secondary">Sign out</button></form>"#
        )
    } else {
        format!(r#"<a href="/">{title}</a><span>Local demo</span>"#)
    };
    Html(format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>{title}</title><link rel="stylesheet" href="/kit.css"><body><nav>{nav}</nav><main id="app">{body}</main><script>addEventListener("pageshow", e => {{if(e.persisted) location.reload()}})</script></body></html>"#
    ))
}
fn login_page<M: Screen>(invalid: bool) -> Html<String> {
    let error = if invalid {
        r#"<p role="alert">Incorrect username or password.</p>"#
    } else {
        ""
    };
    shell::<M>(
        None,
        format!(
            r#"<h1>Log in</h1>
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
    let Some(menu) = account::workspaces::<M>(cookie(&headers), &name)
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
    Path((name, target)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    if !valid(&name) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let loader =
        r#"<p>Opening…</p><script type="module">import init from '/app.js';await init();</script>"#;
    let allowed = if target == "overview" && M::COLLECTION.is_some() {
        account::workspaces::<M>(cookie(&headers), &name)
            .await
            .map_err(fail)?
            .is_some_and(|menu| menu.overview.is_some())
    } else {
        let target = target.parse().map_err(|_| StatusCode::NOT_FOUND)?;
        let mut db = connect().await.map_err(fail)?;
        let tx = db.transaction().await.map_err(|e| fail(e.into()))?;
        authorize(&tx, cookie(&headers), &name, target, false)
            .await
            .map_err(fail)?
            .is_some()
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
    Ok((PRIVATE, shell::<M>(Some(&name), loader.into())).into_response())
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
    let snapshot = live::snapshot::<M>(&plan, &headers, &alias, target, None)
        .await
        .map_err(fail)?
        .ok_or(StatusCode::FORBIDDEN)?;
    Ok((PRIVATE, Json(snapshot.data)).into_response())
}

async fn submit<M: Store>(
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
    let outcome = commit::<M>(&plan, cookie(&headers), &alias, target, body, minimal)
        .await
        .map_err(fail)?;
    Ok((PRIVATE, Json(Answer { id, outcome })))
}

pub fn serve<M: Store + Screen>()
where
    M::Change: Send,
{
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
            let result = match (mode, std::env::args().nth(2).as_deref()) {
                ("--oracle", Some("--replay")) => crate::oracle::replay::<M>(),
                #[cfg(feature = "mcp")]
                ("--oracle", Some("--tool")) => tools.inspect(),
                ("--oracle", Some("--witness")) => {
                    crate::oracle::inspect::<M>(true, &plan.relations, true)
                }
                (_, None) => {
                    crate::oracle::inspect::<M>(mode == "--oracle", &plan.relations, false)
                }
                _ => Err("Unsupported inspection mode for this build".into()),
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
    let dir = format!("dist/{}", M::NAME);
    let mut app = Router::new()
        .route(
            "/kit.css",
            get(|| async {
                (
                    [("content-type", "text/css")],
                    [include_str!("../../ui/kit.css"), M::CSS].join("\n"),
                )
            }),
        )
        .route("/p/{alias}/{target}", get(page::<M>))
        .route(
            "/p/{alias}/{target}/state",
            get(snapshot::<M>).post(submit::<M>),
        );
    for (file, mime) in [
        ("app.js", "text/javascript"),
        ("app_bg.wasm", "application/wasm"),
    ] {
        let bytes = axum::body::Bytes::from(
            std::fs::read(format!("{dir}/{file}")).expect("build browser first"),
        );
        app = app.route(
            &format!("/{file}"),
            get(move || async move { (PRIVATE, [("content-type", mime)], bytes) }),
        );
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
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async move {
            if !plan.counts.is_empty() {
                match plan.catalog().await {
                    Ok((_, true)) => {}
                    Ok((report, false)) => {
                        eprintln!("Cannot start with an uncovered count source: {report}");
                        std::process::exit(1);
                    }
                    Err(error) => {
                        eprintln!("Cannot prepare projection: {error}");
                        std::process::exit(1);
                    }
                }
            }
            let app = app.layer(Extension(Arc::new(plan)));
            let port = std::env::var("PORT")
                .unwrap_or_else(|_| "5203".into())
                .parse::<u16>()
                .unwrap();
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
                .await
                .unwrap();
            println!("http://{}/", listener.local_addr().unwrap());
            axum::serve(listener, app.layer(Extension(live::start())))
                .await
                .unwrap()
        })
}
