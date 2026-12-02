use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use axum::{
    Json, Router,
    extract::{ConnectInfo, FromRequestParts, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header, request::Parts},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use tokio::sync::Semaphore;

use crate::{
    AppState,
    chat_live::Change,
    error::{ApiError, ApiJson},
};

const AUTH_REQUESTS_PER_MINUTE: u8 = 20;
const MAX_IPS_PER_MINUTE: usize = 4096;
const FORWARDED_CLIENT_IP: &str = "x-rust-chat-client-ip";
const BROWSER_ACCOUNT: &str = "x-rust-chat-account";
const SECURE_COOKIE: &str = "__Host-rust-chat";
const LOCAL_COOKIE: &str = "rust-chat-local";

#[derive(Clone)]
pub(crate) struct Auth {
    password_slots: Arc<Semaphore>,
    attempts: Arc<Mutex<RateWindow>>,
    dummy_hash: Arc<str>,
    session_hours: i32,
    trusted_proxy_ip: Option<IpAddr>,
}

struct RateWindow {
    started_at: Instant,
    counts: HashMap<IpAddr, u8>,
}

impl Auth {
    pub(crate) fn new(
        session_hours: i32,
        trusted_proxy_ip: Option<IpAddr>,
    ) -> Result<Self, ApiError> {
        Ok(Self {
            password_slots: Arc::new(Semaphore::new(4)),
            attempts: Arc::new(Mutex::new(RateWindow {
                started_at: Instant::now(),
                counts: HashMap::new(),
            })),
            dummy_hash: hash_password(b"no matching account")?.into(),
            session_hours,
            trusted_proxy_ip,
        })
    }

    fn admit(&self, peer: IpAddr, headers: &HeaderMap) -> Result<(), ApiError> {
        let ip = client_ip(peer, self.trusted_proxy_ip, headers);
        let mut window = self.attempts.lock().map_err(auth_internal)?;
        if window.started_at.elapsed() >= Duration::from_secs(60) {
            window.started_at = Instant::now();
            window.counts.clear();
        }
        let has_room = window.counts.len() < MAX_IPS_PER_MINUTE;
        if let Some(count) = window.counts.get_mut(&ip) {
            if *count < AUTH_REQUESTS_PER_MINUTE {
                *count += 1;
                return Ok(());
            }
        } else if has_room {
            window.counts.insert(ip, 1);
            return Ok(());
        }
        Err(ApiError::request(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many authentication requests",
        ))
    }

    async fn password_work<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
    ) -> Result<T, ApiError> {
        let slot = self
            .password_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| {
                ApiError::request(StatusCode::SERVICE_UNAVAILABLE, "Authentication is busy")
            })?;
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            job()
        })
        .await
        .map_err(auth_internal)?
    }
}

fn client_ip(peer: IpAddr, trusted_proxy_ip: Option<IpAddr>, headers: &HeaderMap) -> IpAddr {
    if Some(peer) != trusted_proxy_ip {
        return peer;
    }
    let mut forwarded = headers.get_all(FORWARDED_CLIENT_IP).iter();
    let value = forwarded.next().and_then(|value| value.to_str().ok());
    if forwarded.next().is_some() {
        return peer;
    }
    value.and_then(|value| value.parse().ok()).unwrap_or(peer)
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/register", post(register))
        .route("/login", post(login))
        .route("/browser/login", post(browser_login))
        .route("/me", get(me))
        .route("/logout", post(logout))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    username: String,
    password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration {
    username: String,
    password: String,
    display_name: Option<String>,
}

#[derive(Serialize, sqlx::FromRow)]
pub(crate) struct User {
    id: u64,
    username: String,
    display_name: String,
}

#[derive(sqlx::FromRow)]
struct Account {
    id: u64,
    password_hash: String,
}

#[derive(Serialize)]
struct SessionToken {
    access_token: String,
    token_type: &'static str,
    expires_in: i32,
}

pub(crate) struct Session {
    pub(crate) user_id: u64,
    username: String,
    display_name: String,
    pub(crate) token_hash: [u8; 32],
    pub(crate) expires_at: OffsetDateTime,
}

impl FromRequestParts<AppState> for Session {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let token_hash = session_hash(parts)?;
        let (user_id, username, display_name, expires_at) = sqlx::query_as::<_, (u64, Vec<u8>, Option<String>, OffsetDateTime)>(
            "SELECT users.id, users.username, users.display_name, sessions.expires_at FROM sessions JOIN users ON users.id = sessions.user_id \
             WHERE sessions.token_hash = ? AND sessions.expires_at > UTC_TIMESTAMP(6)",
        )
        .bind(token_hash.as_slice())
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(unauthorized)?;
        if !parts.headers.contains_key(header::AUTHORIZATION)
            && let Some(expected) = parts.headers.get(BROWSER_ACCOUNT)
            && expected
                .to_str()
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                != Some(user_id)
        {
            return Err(unauthorized());
        }
        let username = String::from_utf8(username).map_err(auth_internal)?;
        Ok(Self {
            user_id,
            display_name: display_name.unwrap_or_else(|| username.clone()),
            username,
            token_hash,
            expires_at,
        })
    }
}

async fn register(
    State(state): State<AppState>,
    ConnectInfo(client): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ApiJson(input): ApiJson<Registration>,
) -> Result<(StatusCode, Json<User>), ApiError> {
    state.auth.admit(client.ip(), &headers)?;
    let username = normalize_username(&input.username)?;
    if !(8..=25).contains(&input.password.chars().count()) {
        return Err(ApiError::bad_request(
            "Password must contain 8 to 25 characters",
        ));
    }
    let display_name = input
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(&username);
    if display_name.chars().count() > 40 || display_name.chars().any(char::is_control) {
        return Err(ApiError::bad_request(
            "Display name must contain at most 40 characters and no control characters",
        ));
    }
    let hash = state
        .auth
        .password_work(move || hash_password(input.password.as_bytes()))
        .await?;
    let inserted =
        sqlx::query("INSERT INTO users (username, password_hash, display_name) VALUES (?, ?, ?)")
            .bind(&username)
            .bind(hash)
            .bind(display_name)
            .execute(&state.pool)
            .await
            .map_err(|error| match error.as_database_error() {
                Some(database) if database.is_unique_violation() => {
                    ApiError::request(StatusCode::CONFLICT, "Username is already in use")
                }
                _ => error.into(),
            })?;
    Ok((
        StatusCode::CREATED,
        Json(User {
            id: inserted.last_insert_id(),
            display_name: display_name.to_owned(),
            username,
        }),
    ))
}

async fn login(
    State(state): State<AppState>,
    ConnectInfo(client): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ApiJson(input): ApiJson<Credentials>,
) -> Result<Json<SessionToken>, ApiError> {
    Ok(Json(
        create_session(&state, client.ip(), &headers, input).await?,
    ))
}

async fn browser_login(
    State(state): State<AppState>,
    ConnectInfo(client): ConnectInfo<SocketAddr>,
    uri: Uri,
    headers: HeaderMap,
    ApiJson(input): ApiJson<Credentials>,
) -> Result<(StatusCode, HeaderMap), ApiError> {
    let secure = browser_origin(&headers, &uri)?;
    let token = create_session(&state, client.ip(), &headers, input).await?;
    let mut cookies = HeaderMap::new();
    cookies.insert(
        header::SET_COOKIE,
        session_cookie(secure, &token.access_token)?,
    );
    Ok((StatusCode::NO_CONTENT, cookies))
}

async fn create_session(
    state: &AppState,
    client: IpAddr,
    headers: &HeaderMap,
    input: Credentials,
) -> Result<SessionToken, ApiError> {
    state.auth.admit(client, headers)?;
    let username = normalize_username(&input.username).map_err(|_| unauthorized())?;
    if input.password.is_empty() || input.password.len() > 512 {
        return Err(unauthorized());
    }
    let account =
        sqlx::query_as::<_, Account>("SELECT id, password_hash FROM users WHERE username = ?")
            .bind(username)
            .fetch_optional(&state.pool)
            .await?;
    let dummy = state.auth.dummy_hash.clone();
    let user_id = state
        .auth
        .password_work(move || {
            let hash = account
                .as_ref()
                .map_or(dummy.as_ref(), |account| account.password_hash.as_str());
            let parsed = PasswordHash::new(hash).map_err(auth_internal)?;
            let valid = match Argon2::default().verify_password(input.password.as_bytes(), &parsed)
            {
                Ok(()) => true,
                Err(argon2::password_hash::Error::Password) => false,
                Err(error) => return Err(auth_internal(error)),
            };
            match account {
                Some(account) if valid => Ok(account.id),
                _ => Err(unauthorized()),
            }
        })
        .await?;

    let access_token = hex::encode(random_bytes::<32>()?);
    let token_hash = hash_token(&access_token);
    let session_hours = state.auth.session_hours;
    sqlx::query("INSERT INTO sessions (token_hash, user_id, expires_at) VALUES (?, ?, TIMESTAMPADD(HOUR, ?, UTC_TIMESTAMP(6)))")
        .bind(token_hash.as_slice())
        .bind(user_id)
        .bind(session_hours)
        .execute(&state.pool)
        .await?;
    Ok(SessionToken {
        access_token,
        token_type: "Bearer",
        expires_in: session_hours * 3600,
    })
}

async fn me(session: Session) -> Json<User> {
    Json(User {
        id: session.user_id,
        username: session.username,
        display_name: session.display_name,
    })
}

async fn logout(
    State(state): State<AppState>,
    session: Session,
) -> Result<(StatusCode, HeaderMap), ApiError> {
    sqlx::query("DELETE FROM sessions WHERE token_hash = ?")
        .bind(session.token_hash.as_slice())
        .execute(&state.pool)
        .await?;
    let _ = state
        .chat_events
        .send(Change::SessionEnded(session.token_hash));
    let mut cookies = HeaderMap::new();
    for secure in [true, false] {
        cookies.append(header::SET_COOKIE, session_cookie(secure, "")?);
    }
    Ok((StatusCode::NO_CONTENT, cookies))
}

pub(crate) fn normalize_username(username: &str) -> Result<String, ApiError> {
    let username = username.trim();
    if (3..=32).contains(&username.len())
        && username
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        Ok(username.to_ascii_lowercase())
    } else {
        Err(ApiError::bad_request(
            "Username must be 3 to 32 ASCII letters, digits, underscores or hyphens",
        ))
    }
}

fn session_cookie(secure: bool, token: &str) -> Result<HeaderValue, ApiError> {
    let name = if secure { SECURE_COOKIE } else { LOCAL_COOKIE };
    let secure_attribute = if secure { "; Secure" } else { "" };
    let expires = if token.is_empty() { "; Max-Age=0" } else { "" };
    let mut value = HeaderValue::from_str(&format!(
        "{name}={token}; Path=/; HttpOnly; SameSite=Strict{secure_attribute}{expires}"
    ))
    .map_err(auth_internal)?;
    value.set_sensitive(true);
    Ok(value)
}

fn browser_origin(headers: &HeaderMap, request_uri: &Uri) -> Result<bool, ApiError> {
    let forbidden = || {
        ApiError::request(
            StatusCode::FORBIDDEN,
            "Browser authentication requires a same-origin request",
        )
    };
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<Uri>().ok())
        .ok_or_else(forbidden)?;
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .or_else(|| request_uri.authority().map(|authority| authority.as_str()))
        .ok_or_else(forbidden)?;
    let authority = origin.authority().ok_or_else(forbidden)?;
    if !authority.as_str().eq_ignore_ascii_case(host)
        || origin.path() != "/"
        || origin.query().is_some()
    {
        return Err(forbidden());
    }
    match origin.scheme_str() {
        Some("https") => Ok(true),
        Some("http") if is_local_host(authority.host()) => Ok(false),
        _ => Err(ApiError::request(
            StatusCode::FORBIDDEN,
            "Use HTTPS to sign in to a public host",
        )),
    }
}

fn is_local_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") || host.to_ascii_lowercase().ends_with(".local") {
        return true;
    }
    match host.trim_matches(['[', ']']).parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Ok(IpAddr::V6(ip)) => {
            ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local()
        }
        Err(_) => false,
    }
}

fn session_hash(parts: &Parts) -> Result<[u8; 32], ApiError> {
    if parts.headers.contains_key(header::AUTHORIZATION) {
        return bearer_hash(parts);
    }
    let cookie = |name| {
        parts
            .headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(';'))
            .filter_map(|pair| pair.trim().split_once('='))
            .find_map(|(key, value)| (key == name).then_some(value))
    };
    let (token, secure) = cookie(SECURE_COOKIE)
        .map(|token| (token, true))
        .or_else(|| cookie(LOCAL_COOKIE).map(|token| (token, false)))
        .ok_or_else(unauthorized)?;
    if !matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS)
        && browser_origin(&parts.headers, &parts.uri)? != secure
    {
        return Err(ApiError::request(
            StatusCode::FORBIDDEN,
            "Browser session scheme does not match",
        ));
    }
    checked_token_hash(token)
}

fn bearer_hash(parts: &Parts) -> Result<[u8; 32], ApiError> {
    let mut values = parts.headers.get_all(header::AUTHORIZATION).iter();
    let value = values
        .next()
        .and_then(|value| value.to_str().ok())
        .ok_or_else(unauthorized)?;
    let (scheme, token) = value.split_once(' ').ok_or_else(unauthorized)?;
    let token = token.trim_start_matches(' ');
    if values.next().is_some() || !scheme.eq_ignore_ascii_case("Bearer") {
        return Err(unauthorized());
    }
    checked_token_hash(token)
}

fn checked_token_hash(token: &str) -> Result<[u8; 32], ApiError> {
    if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(unauthorized());
    }
    Ok(hash_token(token))
}

fn hash_token(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

fn hash_password(password: &[u8]) -> Result<String, ApiError> {
    let salt = SaltString::encode_b64(&random_bytes::<16>()?).map_err(auth_internal)?;
    Argon2::default()
        .hash_password(password, &salt)
        .map(|hash| hash.to_string())
        .map_err(auth_internal)
}

fn random_bytes<const N: usize>() -> Result<[u8; N], ApiError> {
    let mut bytes = [0; N];
    getrandom::getrandom(&mut bytes).map_err(auth_internal)?;
    Ok(bytes)
}

fn unauthorized() -> ApiError {
    ApiError::request(StatusCode::UNAUTHORIZED, "Invalid credentials or session")
}

fn auth_internal(error: impl std::fmt::Display) -> ApiError {
    tracing::error!(%error, "authentication operation failed");
    ApiError::internal()
}

#[cfg(test)]
mod tests {
    use super::{FORWARDED_CLIENT_IP, client_ip};
    use axum::http::{HeaderMap, HeaderValue};
    use std::net::IpAddr;

    #[test]
    fn only_the_configured_proxy_can_forward_a_single_client_address() {
        let peer = IpAddr::from([192, 0, 2, 1]);
        let other = IpAddr::from([192, 0, 2, 2]);
        let client = IpAddr::from([198, 51, 100, 10]);
        let mut headers = HeaderMap::new();
        assert_eq!(client_ip(peer, Some(peer), &headers), peer);
        headers.insert(
            FORWARDED_CLIENT_IP,
            HeaderValue::from_static("198.51.100.10"),
        );
        assert_eq!(client_ip(peer, None, &headers), peer);
        assert_eq!(client_ip(peer, Some(other), &headers), peer);
        assert_eq!(client_ip(peer, Some(peer), &headers), client);
        headers.append(
            FORWARDED_CLIENT_IP,
            HeaderValue::from_static("198.51.100.11"),
        );
        assert_eq!(client_ip(peer, Some(peer), &headers), peer);
    }
}
