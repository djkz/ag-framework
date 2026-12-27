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
    release: Arc<str>,
    files: std::collections::HashMap<String, (&'static str, axum::body::Bytes)>,
}

#[derive(Clone)]
struct Release(Arc<str>);

fn env_release() -> Option<Arc<str>> {
    std::env::var("C1_RELEASE")
        .or_else(|_| std::env::var("SOURCE_VERSION"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic()))
        .map(Arc::<str>::from)
}

fn release_header(release: &str) -> axum::http::HeaderMap {
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("private, no-store"),
    );
    if let Ok(val) = axum::http::HeaderValue::from_str(release) {
        headers.insert(axum::http::HeaderName::from_static("x-c1-release"), val);
    }
    headers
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
        let release = env_release().unwrap_or_else(|| {
            Arc::<str>::from(fingerprint(
                format!("{app_js}:{app_wasm}:{app_css}").as_bytes(),
            ))
        });
        Self {
            app_css,
            app_js,
            app_wasm,
            release,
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
    document::<M>(alias, body, "/kit.css", None)
}
fn document<M: Screen>(
    alias: Option<&str>,
    body: String,
    css: &str,
    release: Option<&str>,
) -> Html<String> {
    let title = escape(M::SECTION);
    let meta_release = release
        .map(|r| format!(r#"<meta name="c1-release" content="{}">"#, escape(r)))
        .unwrap_or_default();
    let nav = if let Some(name) = alias {
        format!(
            r#"<a href="/p/{name}/">{title}</a><form id="kit-logout" method="post" action="/p/{name}/logout"><button class="secondary">Sign out</button></form>"#
        )
    } else {
        format!(r#"<a href="/">{title}</a><span>Local demo</span>"#)
    };
    Html(format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">{meta_release}<title>{title}</title><link rel="stylesheet" href="{css}"><body><nav>{nav}</nav><main id="app">{body}</main><script>addEventListener("pageshow", e => {{if(e.persisted) location.reload()}})</script></body></html>"#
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
                let args: [&(dyn tokio_postgres::types::ToSql + Sync); 5] = [
                    &session.scope.target,
                    &session.scope.actor,
                    &session.whole_atoms,
                    &session.own_atoms,
                    &session.group_owners,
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
    Ok((
        PRIVATE,
        document::<M>(Some(&name), loader, &assets.app_css, Some(&assets.release)),
    )
        .into_response())
}
async fn snapshot<M: Store + Screen>(
    Extension(plan): Extension<Arc<Plan>>,
    Extension(feed): Extension<live::Feed>,
    Extension(release): Extension<Release>,
    Path((alias, target)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let target = match target.as_str() {
        "overview" if plan.overview.is_some() => None,
        _ => Some(target.parse().map_err(|_| StatusCode::NOT_FOUND)?),
    };
    let res_headers = release_header(&release.0);
    if headers
        .get("accept")
        .is_some_and(|h| h == "text/event-stream")
    {
        return Ok((
            res_headers,
            live::updates::<M>(plan, feed, alias, target, headers, Some(release.0)),
        )
            .into_response());
    }
    let snapshot = live::snapshot::<M>(&plan, &headers, &alias, target, Some(&release.0))
        .await
        .map_err(fail)?
        .ok_or(StatusCode::FORBIDDEN)?;
    Ok((res_headers, Json(snapshot.data)).into_response())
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
    let watch = live::snapshot::<M>(plan, headers, alias, Some(target), None)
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
    Extension(release): Extension<Release>,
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
    Ok((release_header(&release.0), Json(Answer { id, outcome })))
}

#[derive(Deserialize)]
struct ScopedQuery {
    key: Uuid,
    #[serde(default)]
    after: Option<Uuid>,
}

async fn scoped_read(
    Extension(plan): Extension<Arc<Plan>>,
    Path((alias, target, relation)): Path<(String, Uuid, String)>,
    axum::extract::Query(query): axum::extract::Query<ScopedQuery>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    if !valid(&alias) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let Some(compiled) = plan.scoped.get(relation.as_str()) else {
        return Err(StatusCode::NOT_FOUND);
    };
    let mut db = connect().await.map_err(fail)?;
    let tx = db
        .build_transaction()
        .isolation_level(tokio_postgres::IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()
        .await
        .map_err(|e| fail(e.into()))?;
    let Some(s) = authorize(&tx, &headers, &alias, target, false)
        .await
        .map_err(fail)?
    else {
        return Err(StatusCode::FORBIDDEN);
    };
    if !s.holds(&plan.sees) || compiled.requires.as_ref().is_some_and(|a| !s.holds(a)) {
        return Err(StatusCode::FORBIDDEN);
    }
    let fetched = tx
        .query(
            &compiled.sql,
            &[
                &s.scope.target,
                &s.scope.actor,
                &s.whole_atoms,
                &s.own_atoms,
                &s.group_owners,
                &query.key,
                &query.after,
            ],
        )
        .await
        .map_err(|e| fail(e.into()))?;
    if query.after.is_some() && fetched.is_empty() {
        let exists: bool = tx
            .query_one(
                &compiled.cursor_exists_sql,
                &[
                    &s.scope.target,
                    &s.scope.actor,
                    &s.whole_atoms,
                    &s.own_atoms,
                    &s.group_owners,
                    &query.key,
                    &query.after,
                ],
            )
            .await
            .map_err(|e| fail(e.into()))?
            .get(0);
        if !exists {
            return Err(StatusCode::CONFLICT);
        }
    }
    let has_more = fetched.len() > compiled.limit;
    let mut rows = Vec::with_capacity(fetched.len().min(compiled.limit));
    for row in fetched.into_iter().take(compiled.limit) {
        let obj = codec::row_to_json(&row, 0).map_err(fail)?;
        let typed = (compiled.validate)(obj).map_err(|e| fail(e.into()))?;
        rows.push(typed);
    }
    Ok((
        PRIVATE,
        Json(serde_json::json!({ "rows": rows, "has_more": has_more })),
    )
        .into_response())
}

#[derive(Deserialize)]
struct BlobUploadQuery {
    policy: String,
}

async fn upload_blob<M: Store + Screen>(
    Extension(plan): Extension<Arc<Plan>>,
    Extension(blobs): Extension<Arc<dyn BlobStore>>,
    Path((alias, target)): Path<(String, Uuid)>,
    axum::extract::Query(query): axum::extract::Query<BlobUploadQuery>,
    headers: HeaderMap,
    body: axum::body::Body,
) -> Result<Response, StatusCode> {
    same_origin(&headers)?;
    if !valid(&alias) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let Some(policy) = plan.blob_policies.get(query.policy.as_str()) else {
        return Err(StatusCode::NOT_FOUND);
    };
    let Some(decl) = M::BLOB_POLICIES.iter().find(|p| p.name == policy.name) else {
        return Err(StatusCode::NOT_FOUND);
    };
    let actor = {
        let mut db = connect().await.map_err(fail)?;
        let tx = db.transaction().await.map_err(|e| fail(e.into()))?;
        let Some(s) = authorize(&tx, &headers, &alias, target, false)
            .await
            .map_err(fail)?
        else {
            return Err(StatusCode::FORBIDDEN);
        };
        let perms = s.permissions::<M::Atom>().map_err(fail)?;
        if !s.holds(&plan.sees) || !decl.policy.possible(&perms) {
            return Err(StatusCode::FORBIDDEN);
        }
        s.scope.actor
    };
    let mime = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty())
        .ok_or(StatusCode::UNSUPPORTED_MEDIA_TYPE)?;
    if !policy
        .allowed_mimes
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(&mime))
    {
        return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    if let Some(len) = headers
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        && len > policy.max_bytes
    {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let limit = usize::try_from(policy.max_bytes).unwrap_or(usize::MAX);
    let bytes = axum::body::to_bytes(body, limit)
        .await
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    let sha256 = blobs::sha256_hex(&bytes);
    let blob_id = Uuid::new_v4();
    let key = blobs::storage_key(target, blob_id);
    let len = bytes.len() as u64;
    let store = blobs.clone();
    let key_for_put = key.clone();
    tokio::task::spawn_blocking(move || store.put(&key_for_put, &bytes))
        .await
        .map_err(|e| fail(e.into()))?
        .map_err(fail)?;
    let insert = async {
        let db = connect().await?;
        db.execute(
            "INSERT INTO c1_staged_blobs(target_id,id,actor_id,policy,mime,bytes,sha256,storage_key)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
            &[
                &target,
                &blob_id,
                &actor,
                &policy.name,
                &mime,
                &(len as i64),
                &sha256,
                &key,
            ],
        )
        .await?;
        Ok::<_, Error>(())
    }
    .await;
    if let Err(err) = insert {
        let cleanup_store = blobs.clone();
        let cleanup_key = key.clone();
        let _ = tokio::task::spawn_blocking(move || cleanup_store.delete(&cleanup_key)).await;
        return Err(fail(err));
    }
    Ok((
        StatusCode::CREATED,
        PRIVATE,
        Json(StagedBlob {
            id: StagedBlobId(blob_id),
            bytes: len,
            sha256,
            mime,
        }),
    )
        .into_response())
}

async fn download_blob(
    Extension(plan): Extension<Arc<Plan>>,
    Extension(blobs): Extension<Arc<dyn BlobStore>>,
    Path((alias, target, relation, id)): Path<(String, Uuid, String, Uuid)>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    if !valid(&alias) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let Some(blob_read) = plan.blob_reads.get(relation.as_str()) else {
        return Err(StatusCode::NOT_FOUND);
    };
    let (storage_key, filename, mime): (String, String, String) = {
        let mut db = connect().await.map_err(fail)?;
        let tx = db
            .build_transaction()
            .isolation_level(tokio_postgres::IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()
            .await
            .map_err(|e| fail(e.into()))?;
        let Some(s) = authorize(&tx, &headers, &alias, target, false)
            .await
            .map_err(fail)?
        else {
            return Err(StatusCode::NOT_FOUND);
        };
        if !s.holds(&plan.sees) || blob_read.requires.as_ref().is_some_and(|a| !s.holds(a)) {
            return Err(StatusCode::NOT_FOUND);
        }
        let Some(row) = tx
            .query_opt(
                &blob_read.sql,
                &[
                    &s.scope.target,
                    &s.scope.actor,
                    &s.whole_atoms,
                    &s.own_atoms,
                    &s.group_owners,
                    &id,
                ],
            )
            .await
            .map_err(|e| fail(e.into()))?
        else {
            return Err(StatusCode::NOT_FOUND);
        };
        (
            row.try_get(0).map_err(|e| fail(e.into()))?,
            row.try_get(1).map_err(|e| fail(e.into()))?,
            row.try_get(2).map_err(|e| fail(e.into()))?,
        )
    };
    let store = blobs.clone();
    let download =
        tokio::task::spawn_blocking(move || store.download_url(&storage_key, &filename, &mime))
            .await
            .map_err(|e| fail(e.into()))?
            .map_err(fail)?;
    match download {
        BlobDownload::Redirect(url) => {
            if !blobs::safe_redirect_url(&url) {
                return Err(StatusCode::BAD_GATEWAY);
            }
            Ok((StatusCode::FOUND, PRIVATE, [("location", url)]).into_response())
        }
        BlobDownload::Bytes {
            mime,
            filename,
            data,
        } => {
            use axum::http::{HeaderValue, header};
            let content_type = HeaderValue::from_str(&mime)
                .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
            let disp = HeaderValue::from_str(&blobs::content_disposition(&filename))
                .unwrap_or_else(|_| HeaderValue::from_static("attachment; filename=\"download\""));
            let mut resp_headers = HeaderMap::new();
            resp_headers.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-store"),
            );
            resp_headers.insert(header::CONTENT_TYPE, content_type);
            resp_headers.insert(header::CONTENT_DISPOSITION, disp);
            resp_headers.insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            Ok((StatusCode::OK, resp_headers, data).into_response())
        }
    }
}

/// Execute one short transaction calling `M::consume(&tx)` and commit on `Ok`.
pub async fn consume_once<M: Store>() -> Result<Pass, Error> {
    if !M::CONSUMES {
        return Ok(Pass::Idle);
    }
    let mut db = connect().await?;
    let tx = db.transaction().await?;
    let pass = M::consume(&tx).await?;
    tx.commit().await?;
    Ok(pass)
}

/// Launch the trusted store's `Store::consume` wake/sweep loop in the background
/// (for `app_router` integration tests). Returns a handle that can be aborted on drop.
pub fn spawn_consumer<M: Store>() -> tokio::task::JoinHandle<()> {
    let sweep = std::time::Duration::from_secs(u64::from(M::SWEEP_SECS.clamp(1, 300)));
    tokio::spawn(async move {
        if !M::CONSUMES {
            return;
        }
        let _ = port::run_wake_loop(M::NAME, sweep, None::<fn()>, async || {
            consume_once::<M>().await
        })
        .await;
    })
}

/// Mount the core API routes (`/state`, `/read/{relation}`, `/blobs`) for embedding or testing.
pub fn app_router<M: Store + Screen>(plan: Arc<Plan>, blobs: Arc<dyn BlobStore>) -> Router
where
    M::Change: Send,
{
    let feed = live::start(Some(blobs.clone()));
    let release = Release(env_release().unwrap_or_else(|| Arc::<str>::from("dev")));
    Router::new()
        .route(
            "/p/{alias}/{target}/state",
            get(snapshot::<M>).post(submit::<M>),
        )
        .route("/p/{alias}/{target}/read/{relation}", get(scoped_read))
        .route("/p/{alias}/{target}/blobs", post(upload_blob::<M>))
        .route(
            "/p/{alias}/{target}/blobs/{relation}/{id}",
            get(download_blob),
        )
        .layer(Extension(plan))
        .layer(Extension(blobs))
        .layer(Extension(feed))
        .layer(Extension(release))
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
                let done = super::migrate::<M>().await?;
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
        Some("--lock-order") => {
            let order = super::lock_order(&[&plan]).unwrap_or_else(|error| {
                eprintln!("Invalid lock order: {error}");
                std::process::exit(1);
            });
            println!("{}", serde_json::to_string(&order).unwrap());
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
                                    .filter(|s| {
                                        matches!(
                                            s.operation,
                                            "update" | "insert" | "delete" | "delete_under"
                                        )
                                    })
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
    let kit_release = assets.release.clone();
    let consumer_alive = Arc::new(std::sync::atomic::AtomicBool::new(!M::CONSUMES));
    let kit_consumer_alive = consumer_alive.clone();
    let mut app = Router::new()
        .route(
            "/kit.css",
            get(move || {
                let release = kit_release.clone();
                let alive = kit_consumer_alive.clone();
                async move {
                    if !alive.load(std::sync::atomic::Ordering::Acquire) {
                        return (StatusCode::SERVICE_UNAVAILABLE, PRIVATE, "").into_response();
                    }
                    let mut headers = release_header(&release);
                    headers.insert(
                        axum::http::header::CONTENT_TYPE,
                        axum::http::HeaderValue::from_static("text/css"),
                    );
                    (headers, include_str!("../../ui/kit.css")).into_response()
                }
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
        )
        .route("/p/{alias}/{target}/read/{relation}", get(scoped_read))
        .route("/p/{alias}/{target}/blobs", post(upload_blob::<M>))
        .route(
            "/p/{alias}/{target}/blobs/{relation}/{id}",
            get(download_blob),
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
    let release = Release(assets.release.clone());
    let app = app.layer(Extension(assets)).layer(Extension(release));
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async move {
            if let Err(error) = migrate::current::<M>().await {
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
            let mut _consumer_handle = None;
            if M::CONSUMES {
                let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<()>();
                let alive = consumer_alive.clone();
                let sweep = std::time::Duration::from_secs(u64::from(M::SWEEP_SECS.clamp(1, 300)));
                let handle = tokio::spawn(async move {
                    struct ClearOnExit(Arc<std::sync::atomic::AtomicBool>);
                    impl Drop for ClearOnExit {
                        fn drop(&mut self) {
                            self.0.store(false, std::sync::atomic::Ordering::Release);
                        }
                    }
                    let _clear = ClearOnExit(alive.clone());
                    let ready_alive = alive.clone();
                    let res = port::run_wake_loop(
                        M::NAME,
                        sweep,
                        Some(move || {
                            ready_alive.store(true, std::sync::atomic::Ordering::Release);
                            let _ = ready_tx.send(());
                        }),
                        async || consume_once::<M>().await,
                    )
                    .await;
                    if let Err(err) = res {
                        eprintln!("Store consumer `{}` exited: {err}", M::NAME);
                    }
                });
                if tokio::time::timeout(std::time::Duration::from_secs(15), ready_rx)
                    .await
                    .is_err()
                {
                    eprintln!("Store consumer `{}` did not become ready in time", M::NAME);
                    handle.abort();
                    std::process::exit(1);
                }
                _consumer_handle = Some(handle);
            }
            let blobs: Arc<dyn BlobStore> = Arc::new(LocalBlobStore::default_dir());
            let feed = live::start(Some(blobs.clone()));
            let app = app.layer(Extension(Arc::new(plan))).layer(Extension(blobs));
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
            axum::serve(listener, app.layer(Extension(feed)))
                .await
                .unwrap()
        })
}
