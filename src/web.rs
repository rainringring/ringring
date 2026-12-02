use axum::{
    Router,
    http::header,
    response::{Html, IntoResponse},
    routing::{MethodRouter, get},
};

use crate::AppState;

const JAVASCRIPT: &str = "text/javascript; charset=utf-8";

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(index))
        .route("/chat", get(index))
        .route(
            "/assets/chat.css",
            asset("text/css; charset=utf-8", include_str!("../web/chat.css")),
        )
        .route(
            "/assets/app.js",
            asset(JAVASCRIPT, include_str!("../web/app.js")),
        )
        .route(
            "/assets/server-links.js",
            asset(JAVASCRIPT, include_str!("../web/server-links.js")),
        )
        .route(
            "/assets/chat.js",
            asset(JAVASCRIPT, include_str!("../web/chat.js")),
        )
        .route(
            "/assets/chat-social.js",
            asset(JAVASCRIPT, include_str!("../web/chat-social.js")),
        )
        .route(
            "/assets/chat-live.js",
            asset(JAVASCRIPT, include_str!("../web/chat-live.js")),
        )
        .route(
            "/assets/chat-outbox.js",
            asset(JAVASCRIPT, include_str!("../web/chat-outbox.js")),
        )
}

async fn index() -> impl IntoResponse {
    (
        [
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'",
            ),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        Html(include_str!("../web/index.html")),
    )
}

fn asset(content_type: &'static str, body: &'static str) -> MethodRouter<AppState> {
    get(move || async move { ([(header::CONTENT_TYPE, content_type)], body) })
}
