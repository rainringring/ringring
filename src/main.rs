use std::{
    env,
    io::{self, IsTerminal},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
};

use anyhow::{Context, Result};
use tokio::{net::TcpListener, signal};
use tracing_subscriber::EnvFilter;

use ringring::{app_with_trusted_proxy, clean_expired_sessions, connect_database};

#[tokio::main]
async fn main() -> Result<()> {
    if let Err(error) = dotenvy::dotenv()
        && !error.not_found()
    {
        return Err(error).context("failed to load .env");
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let address: SocketAddr = env::var("APP_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:3000".to_owned())
        .parse()
        .context("APP_ADDR must be an IP address and port")?;
    let database_url = env::var("DATABASE_URL").context("DATABASE_URL is required")?;
    let session_hours = env::var("SESSION_TTL_HOURS")
        .unwrap_or_else(|_| "24".to_owned())
        .parse()
        .context("SESSION_TTL_HOURS must be an integer")?;
    anyhow::ensure!(
        (1..=720).contains(&session_hours),
        "SESSION_TTL_HOURS must be between 1 and 720"
    );
    let trusted_proxy_ip = env::var("APP_TRUSTED_PROXY_IP")
        .ok()
        .filter(|value| !value.is_empty())
        .map(|value| value.parse::<IpAddr>())
        .transpose()
        .context("APP_TRUSTED_PROXY_IP must be an IP address")?;

    let pool = connect_database(&database_url).await?;
    let app = app_with_trusted_proxy(pool.clone(), session_hours, trusted_proxy_ip).await?;
    let listener = TcpListener::bind(address)
        .await
        .with_context(|| format!("failed to listen on {address}"))?;
    let address = listener.local_addr()?;
    let url = browser_url(address);
    tracing::info!(%address, %url, "HTTP server listening");
    if should_open_browser() {
        tokio::task::spawn_blocking(move || {
            if let Err(error) = open::that_detached(&url) {
                tracing::warn!(%error, %url, "could not open the default browser");
            }
        });
    }

    let cleanup = tokio::spawn(clean_expired_sessions(pool.clone()));
    let result = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await;
    cleanup.abort();
    let _ = cleanup.await;
    pool.close().await;
    result.context("HTTP server failed")
}

fn should_open_browser() -> bool {
    match env::var("APP_OPEN_BROWSER").as_deref() {
        Ok("true") => true,
        Ok("false") => false,
        Ok("auto") | Err(env::VarError::NotPresent) => io::stdout().is_terminal(),
        _ => {
            tracing::warn!("APP_OPEN_BROWSER must be auto, true or false");
            false
        }
    }
}

fn browser_url(address: SocketAddr) -> String {
    let address = match address {
        SocketAddr::V4(address) if address.ip().is_unspecified() => {
            SocketAddr::from((Ipv4Addr::LOCALHOST, address.port()))
        }
        SocketAddr::V6(address) if address.ip().is_unspecified() => {
            SocketAddr::from((Ipv6Addr::LOCALHOST, address.port()))
        }
        address => address,
    };
    format!("http://{address}/chat")
}

async fn shutdown_signal() {
    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};

        match signal(SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(error) => {
                tracing::error!(%error, "failed to listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        result = signal::ctrl_c() => {
            if let Err(error) = result {
                tracing::error!(%error, "failed to listen for Ctrl+C");
            }
        }
        _ = terminate => {}
    }
}
