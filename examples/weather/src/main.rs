mod provider;
use axum::{
    Json, Router, body::Bytes, extract::Query, http::StatusCode, response::Html, routing::get,
};

// Public, read-only example. No database, account, or arbitrary URL input.
async fn read(Query(key): Query<weather::Query>) -> Result<Json<weather::Weather>, StatusCode> {
    provider::read(key)
        .await
        .map(Json)
        .ok_or(StatusCode::BAD_GATEWAY)
}

#[tokio::main]
async fn main() {
    let proof = c1_connect::oracle().expect("read lifecycle");
    match std::env::args().nth(1).as_deref() {
        Some("--oracle" | "--plan") => {
            println!("{}", serde_json::to_string(&proof).unwrap());
            return;
        }
        None => {}
        _ => panic!("weather supports --oracle or --plan"),
    }
    let mut app = Router::new()
        .route("/", get(|| async { Html(include_str!("index.html")) }))
        .route("/conditions", get(read))
        .route(
            "/weather.css",
            get(|| async { ([("content-type", "text/css")], include_str!("weather.css")) }),
        );
    for (file, mime) in [
        ("app.js", "text/javascript"),
        ("app_bg.wasm", "application/wasm"),
    ] {
        let bytes = Bytes::from(
            std::fs::read(format!("dist/weather/{file}")).expect("./kit build weather"),
        );
        app = app.route(
            &format!("/{file}"),
            get(move || async move { ([("content-type", mime)], bytes) }),
        );
    }
    let port = std::env::var("PORT")
        .unwrap_or_else(|_| "5212".into())
        .parse::<u16>()
        .unwrap();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .unwrap();
    println!("http://{}/", listener.local_addr().unwrap());
    axum::serve(listener, app).await.unwrap();
}
