mod auth;
mod chat;
mod chat_live;
mod chat_social;
mod chat_threads;
mod error;
mod web;

use std::{net::IpAddr, time::Duration};

use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, MatchedPath, Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Serialize;
use sqlx::{
    MySqlPool,
    mysql::{MySqlConnectOptions, MySqlPoolOptions},
};
use tokio::time::timeout;
use tower::ServiceBuilder;
use tower_http::{
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, RequestId, SetRequestIdLayer},
    trace::{DefaultOnResponse, TraceLayer},
};
use tracing::Level;

use error::ApiError;

#[derive(Clone)]
struct AppState {
    pool: MySqlPool,
    auth: auth::Auth,
    chat_events: tokio::sync::broadcast::Sender<chat_live::Change>,
}

pub async fn connect_database(database_url: &str) -> Result<MySqlPool> {
    let options: MySqlConnectOptions = database_url.parse().context("invalid DATABASE_URL")?;
    let pool = MySqlPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(Duration::from_secs(5))
        .connect_with(options.timezone(Some("+00:00".to_owned())))
        .await
        .context("failed to connect to MySQL")?;
    sqlx::migrate!()
        .run(&pool)
        .await
        .context("failed to run database migrations")?;
    Ok(pool)
}

pub async fn app(pool: MySqlPool, session_hours: i32) -> Result<Router> {
    app_with_trusted_proxy(pool, session_hours, None).await
}

pub async fn app_with_trusted_proxy(
    pool: MySqlPool,
    session_hours: i32,
    trusted_proxy_ip: Option<IpAddr>,
) -> Result<Router> {
    anyhow::ensure!(
        (1..=720).contains(&session_hours),
        "SESSION_TTL_HOURS must be between 1 and 720"
    );
    let auth =
        tokio::task::spawn_blocking(move || auth::Auth::new(session_hours, trusted_proxy_ip))
            .await
            .context("authentication initialization task failed")?
            .map_err(|_| anyhow::anyhow!("failed to initialize authentication"))?;

    let layers = ServiceBuilder::new()
        .layer(SetRequestIdLayer::x_request_id(MakeRequestUuid))
        .layer(TraceLayer::new_for_http()
            .make_span_with(|request: &Request| {
                let request_id = request.extensions().get::<RequestId>().and_then(|id| id.header_value().to_str().ok()).unwrap_or_default();
                let route = request.extensions().get::<MatchedPath>().map_or("<unmatched>", MatchedPath::as_str);
                tracing::info_span!("http.request", method = %request.method(), route, request_id = ?request_id)
            })
            .on_response(DefaultOnResponse::new().level(Level::INFO)))
        .layer(PropagateRequestIdLayer::x_request_id())
        .layer(middleware::from_fn(no_cache));

    Ok(Router::new()
        .merge(web::routes())
        .route("/live", get(live))
        .route("/health", get(health))
        .route("/openapi.yaml", get(openapi))
        .nest("/api/auth", auth::routes())
        .nest("/api/chat", chat::routes())
        .fallback(|| async { ApiError::not_found("Route not found") })
        .method_not_allowed_fallback(|| async {
            ApiError::request(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed")
        })
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(layers)
        .with_state(AppState {
            pool,
            auth,
            chat_events: tokio::sync::broadcast::channel(256).0,
        }))
}

#[derive(Serialize)]
struct Health {
    status: &'static str,
}

async fn live() -> Json<Health> {
    Json(Health { status: "ok" })
}

async fn health(State(state): State<AppState>) -> Result<Json<Health>, ApiError> {
    let check = timeout(
        Duration::from_secs(2),
        sqlx::query("SELECT 1").execute(&state.pool),
    );
    match check.await {
        Ok(Ok(_)) => Ok(live().await),
        Ok(Err(error)) => {
            tracing::warn!(%error, "database health check failed");
            Err(ApiError::unavailable())
        }
        Err(error) => {
            tracing::warn!(%error, "database health check timed out");
            Err(ApiError::unavailable())
        }
    }
}

async fn no_cache(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        header::HeaderValue::from_static("nosniff"),
    );
    response
}

async fn openapi() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/yaml")],
        include_str!("../openapi.yaml"),
    )
}

pub async fn clean_expired_sessions(pool: MySqlPool) {
    let mut interval = tokio::time::interval(Duration::from_secs(3600));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        if let Err(error) = sqlx::query("DELETE FROM sessions WHERE expires_at <= UTC_TIMESTAMP(6)")
            .execute(&pool)
            .await
        {
            tracing::warn!(%error, "expired session cleanup failed");
        }
    }
}
