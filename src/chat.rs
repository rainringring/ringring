use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::StatusCode,
    routing::get,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{MySql, MySqlConnection, QueryBuilder};
use time::OffsetDateTime;

use crate::{
    AppState,
    auth::{Session, User},
    chat_live::{self, Audience, Change},
    chat_social::{self, UserTarget, resolve_target},
    chat_threads,
    error::{ApiError, ApiJson},
};

const MESSAGE_PAGE_SIZE: usize = 50;
const SELECT_MESSAGE: &str = "SELECT m.id, m.sender_id, CONVERT(u.username USING utf8mb4) AS sender, \
    COALESCE(u.display_name, CONVERT(u.username USING utf8mb4) COLLATE utf8mb4_unicode_ci) AS sender_display_name, \
    m.body AS text, m.created_at, r.recalled_at, CASE WHEN r.id IS NULL THEN q.id END AS reply_to_id, \
    CASE WHEN r.id IS NULL AND qr.id IS NULL THEN LEFT(q.body, 160) END AS reply_text, \
    CASE WHEN r.id IS NULL THEN qr.recalled_at END AS reply_recalled_at, \
    CASE WHEN r.id IS NULL THEN COALESCE(qu.display_name, CONVERT(qu.username USING utf8mb4) COLLATE utf8mb4_unicode_ci) END AS reply_sender_display_name, \
    CASE WHEN m.sender_id = ";

fn select_messages(user_id: u64) -> QueryBuilder<MySql> {
    let mut query = QueryBuilder::new(SELECT_MESSAGE);
    query.push_bind(user_id).push(
        " THEN LOWER(HEX(m.client_message_id)) END AS client_message_id \
        FROM chat_messages m JOIN users u ON u.id = m.sender_id \
        LEFT JOIN chat_message_recalls r ON r.message_id = m.id \
        LEFT JOIN chat_messages q ON q.id = m.reply_to_id LEFT JOIN users qu ON qu.id = q.sender_id \
        LEFT JOIN chat_message_recalls qr ON qr.message_id = q.id",
    );
    query
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/events", get(chat_live::events))
        .route("/room", get(room_messages).post(send_to_room))
        .route("/direct", get(recent_conversations))
        .route("/direct/{username}", get(direct_messages).post(send_direct))
        .route(
            "/direct/id/{user_id}",
            get(direct_messages).post(send_direct),
        )
        .route(
            "/groups/{id}/messages",
            get(group_messages).post(send_to_group),
        )
        .merge(chat_social::routes())
        .merge(chat_threads::routes())
}

#[derive(Clone, Copy)]
pub(crate) enum Channel {
    Room,
    Direct(u64),
    Group(u64),
}

#[derive(Default, Deserialize)]
pub(crate) struct HistoryQuery {
    pub(crate) before: Option<u64>,
    pub(crate) after: Option<u64>,
    #[serde(skip)]
    pub(crate) through: Option<u64>,
    #[serde(skip)]
    pub(crate) pattern: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewMessage {
    text: String,
    reply_to_id: Option<u64>,
    client_message_id: Option<String>,
}

#[derive(Serialize, sqlx::FromRow)]
struct Message {
    id: u64,
    sender_id: u64,
    sender: String,
    sender_display_name: String,
    text: String,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    recalled_at: Option<OffsetDateTime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_to_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_text: Option<String>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    reply_recalled_at: Option<OffsetDateTime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_sender_display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    client_message_id: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct MessagePage {
    messages: Vec<Message>,
    has_more: bool,
}

#[derive(Serialize, sqlx::FromRow)]
struct Conversation {
    #[serde(flatten)]
    #[sqlx(flatten)]
    user: User,
    last_message_id: u64,
}

async fn room_messages(
    State(state): State<AppState>,
    session: Session,
    query: Result<Query<HistoryQuery>, QueryRejection>,
) -> Result<Json<MessagePage>, ApiError> {
    let before = history_cursor(query)?;
    Ok(Json(
        history(&state.pool, session.user_id, Channel::Room, before).await?,
    ))
}

async fn direct_messages(
    State(state): State<AppState>,
    session: Session,
    Path(target): Path<UserTarget>,
    query: Result<Query<HistoryQuery>, QueryRejection>,
) -> Result<Json<MessagePage>, ApiError> {
    let before = history_cursor(query)?;
    let peer = resolve_target(&state.pool, session.user_id, target).await?;
    Ok(Json(
        history(&state.pool, session.user_id, Channel::Direct(peer), before).await?,
    ))
}

async fn send_to_room(
    State(state): State<AppState>,
    session: Session,
    ApiJson(input): ApiJson<NewMessage>,
) -> Result<(StatusCode, Json<Message>), ApiError> {
    save_message(&state, session.user_id, Channel::Room, input).await
}

async fn send_direct(
    State(state): State<AppState>,
    session: Session,
    Path(target): Path<UserTarget>,
    ApiJson(input): ApiJson<NewMessage>,
) -> Result<(StatusCode, Json<Message>), ApiError> {
    let peer = resolve_target(&state.pool, session.user_id, target).await?;
    save_message(&state, session.user_id, Channel::Direct(peer), input).await
}

async fn group_messages(
    State(state): State<AppState>,
    session: Session,
    Path(group_id): Path<u64>,
    query: Result<Query<HistoryQuery>, QueryRejection>,
) -> Result<Json<MessagePage>, ApiError> {
    let before = history_cursor(query)?;
    let mut tx = state.pool.begin().await?;
    chat_social::lock_group_for_read(&mut tx, group_id, session.user_id).await?;
    let page = history(&mut *tx, session.user_id, Channel::Group(group_id), before).await?;
    tx.commit().await?;
    Ok(Json(page))
}

async fn send_to_group(
    State(state): State<AppState>,
    session: Session,
    Path(group_id): Path<u64>,
    ApiJson(input): ApiJson<NewMessage>,
) -> Result<(StatusCode, Json<Message>), ApiError> {
    save_message(&state, session.user_id, Channel::Group(group_id), input).await
}

async fn recent_conversations(
    State(state): State<AppState>,
    session: Session,
) -> Result<Json<Vec<Conversation>>, ApiError> {
    let conversations = sqlx::query_as::<_, Conversation>(
        "SELECT u.id, CONVERT(u.username USING utf8mb4) AS username, \
            COALESCE(u.display_name, CONVERT(u.username USING utf8mb4) COLLATE utf8mb4_unicode_ci) AS display_name, \
            recent.last_message_id FROM ( \
            SELECT peer_id, CAST(MAX(last_id) AS UNSIGNED) AS last_message_id FROM ( \
                SELECT recipient_id AS peer_id, MAX(id) AS last_id FROM chat_messages \
                WHERE sender_id = ? AND recipient_id IS NOT NULL GROUP BY recipient_id \
                UNION ALL \
                SELECT sender_id AS peer_id, MAX(id) AS last_id FROM chat_messages \
                WHERE recipient_id = ? GROUP BY sender_id \
            ) peers GROUP BY peer_id ORDER BY last_message_id DESC LIMIT 50 \
        ) recent JOIN users u ON u.id = recent.peer_id ORDER BY recent.last_message_id DESC",
    )
    .bind(session.user_id)
    .bind(session.user_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(conversations))
}

fn history_cursor(
    query: Result<Query<HistoryQuery>, QueryRejection>,
) -> Result<HistoryQuery, ApiError> {
    let Query(query) = query.map_err(|_| ApiError::bad_request("Invalid message cursor"))?;
    if query.before == Some(0)
        || query.after == Some(0)
        || query.before.is_some() && query.after.is_some()
    {
        return Err(ApiError::bad_request(
            "Provide a single positive message cursor",
        ));
    }
    Ok(query)
}

impl Channel {
    pub(crate) fn key(self) -> (&'static str, u64) {
        match self {
            Self::Room => ("room", 0),
            Self::Direct(peer) => ("direct", peer),
            Self::Group(id) => ("group", id),
        }
    }

    fn position_key(self, sender: u64) -> (&'static str, u64, u64) {
        match self {
            Self::Direct(peer) => ("direct", sender.min(peer), sender.max(peer)),
            _ => {
                let (kind, id) = self.key();
                (kind, id, 0)
            }
        }
    }
}

fn push_scope(query: &mut QueryBuilder<MySql>, user_id: u64, channel: Channel) {
    match channel {
        Channel::Room => {
            query.push(" WHERE m.recipient_id IS NULL AND m.group_id IS NULL");
        }
        Channel::Group(group_id) => {
            query.push(" WHERE m.group_id = ").push_bind(group_id);
        }
        Channel::Direct(peer) => {
            query
                .push(" WHERE ((m.sender_id = ")
                .push_bind(user_id)
                .push(" AND m.recipient_id = ")
                .push_bind(peer)
                .push(") OR (m.sender_id = ")
                .push_bind(peer)
                .push(" AND m.recipient_id = ")
                .push_bind(user_id)
                .push("))");
        }
    }
}

async fn lock_channel(
    db: &mut MySqlConnection,
    channel: Channel,
    user: u64,
) -> Result<(), ApiError> {
    if let Channel::Group(id) = channel {
        chat_social::lock_group(db, id, user).await?;
    } else {
        let (kind, first, second) = channel.position_key(user);
        sqlx::query("INSERT INTO chat_message_order (kind, first_id, second_id) VALUES (?, ?, ?) ON DUPLICATE KEY UPDATE second_id = chat_message_order.second_id")
            .bind(kind).bind(first).bind(second).execute(db).await?;
    }
    Ok(())
}

async fn audience(
    db: &mut MySqlConnection,
    channel: Channel,
    sender: u64,
) -> Result<Audience, ApiError> {
    Ok(match channel {
        Channel::Room => Audience::Room,
        Channel::Direct(recipient) => Audience::Direct { sender, recipient },
        Channel::Group(id) => Audience::Group {
            id,
            members: chat_social::group_member_ids(db, id).await?.into(),
        },
    })
}

pub(crate) async fn contains_message(
    db: impl sqlx::Executor<'_, Database = MySql>,
    user_id: u64,
    channel: Channel,
    id: u64,
) -> Result<bool, ApiError> {
    let mut query = QueryBuilder::<MySql>::new("SELECT m.id FROM chat_messages m");
    push_scope(&mut query, user_id, channel);
    let message = query
        .push(" AND m.id = ")
        .push_bind(id)
        .build_query_scalar::<u64>()
        .fetch_optional(db)
        .await?;
    Ok(message.is_some())
}

pub(crate) async fn history(
    db: impl sqlx::Executor<'_, Database = MySql>,
    user_id: u64,
    channel: Channel,
    options: HistoryQuery,
) -> Result<MessagePage, ApiError> {
    let mut query = select_messages(user_id);
    push_scope(&mut query, user_id, channel);
    if let Some(before) = options.before {
        query.push(" AND m.id < ").push_bind(before);
    }
    if let Some(after) = options.after {
        query.push(" AND m.id > ").push_bind(after);
    }
    if let Some(through) = options.through {
        query.push(" AND m.id <= ").push_bind(through);
    }
    if let Some(pattern) = options.pattern {
        query
            .push(" AND r.id IS NULL AND m.body LIKE ")
            .push_bind(pattern)
            .push(" ESCAPE '!'");
    }
    let asc = options.after.is_some();
    let mut messages = query
        .push(if asc {
            " ORDER BY m.id ASC LIMIT "
        } else {
            " ORDER BY m.id DESC LIMIT "
        })
        .push_bind((MESSAGE_PAGE_SIZE + 1) as u32)
        .build_query_as::<Message>()
        .fetch_all(db)
        .await?;
    let has_more = messages.len() > MESSAGE_PAGE_SIZE;
    messages.truncate(MESSAGE_PAGE_SIZE);
    if !asc {
        messages.reverse();
    }
    Ok(MessagePage { messages, has_more })
}

pub(crate) async fn recall_message(
    state: &AppState,
    user: u64,
    channel: Channel,
    id: u64,
) -> Result<(), ApiError> {
    let mut tx = state.pool.begin().await?;
    lock_channel(&mut tx, channel, user).await?;
    let mut query = QueryBuilder::<MySql>::new("SELECT m.sender_id FROM chat_messages m");
    push_scope(&mut query, user, channel);
    let author = query
        .push(" AND m.id = ")
        .push_bind(id)
        .build_query_scalar::<u64>()
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| ApiError::not_found("Message not found"))?;
    if author != user {
        return Err(ApiError::request(
            StatusCode::FORBIDDEN,
            "Only the sender can recall this message",
        ));
    }
    let existing: Option<u64> =
        sqlx::query_scalar("SELECT id FROM chat_message_recalls WHERE message_id = ?")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    if existing.is_some() {
        tx.commit().await?;
        return Ok(());
    }
    sqlx::query("INSERT INTO chat_message_recalls (message_id, body_hash) \
        SELECT id, IF(client_message_id IS NULL, NULL, UNHEX(SHA2(body, 256))) FROM chat_messages WHERE id = ?")
        .bind(id).execute(&mut *tx).await?;
    sqlx::query("UPDATE chat_messages SET body = '' WHERE id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let viewers = audience(&mut tx, channel, user).await?;
    tx.commit().await?;
    let _ = state.chat_events.send(Change::Recall(viewers));
    Ok(())
}

#[derive(Serialize, sqlx::FromRow)]
struct RecallEntry {
    id: u64,
    message_id: u64,
    #[serde(with = "time::serde::rfc3339")]
    recalled_at: OffsetDateTime,
}

#[derive(Serialize)]
pub(crate) struct RecallPage {
    cursor: u64,
    recalls: Vec<RecallEntry>,
    has_more: bool,
}

pub(crate) async fn recall_page(
    db: impl sqlx::Executor<'_, Database = MySql>,
    user: u64,
    channel: Channel,
    after: Option<u64>,
) -> Result<RecallPage, ApiError> {
    const FROM: &str = " FROM chat_message_recalls r JOIN chat_messages m ON m.id = r.message_id";
    if let Some(after) = after {
        const LIMIT: usize = 50;
        let mut query = QueryBuilder::<MySql>::new("SELECT r.id, r.message_id, r.recalled_at");
        query.push(FROM);
        push_scope(&mut query, user, channel);
        let mut recalls = query
            .push(" AND r.id > ")
            .push_bind(after)
            .push(" ORDER BY r.id LIMIT ")
            .push_bind((LIMIT + 1) as u32)
            .build_query_as::<RecallEntry>()
            .fetch_all(db)
            .await?;
        let has_more = recalls.len() > LIMIT;
        recalls.truncate(LIMIT);
        let cursor = recalls.last().map_or(after, |recall| recall.id);
        Ok(RecallPage {
            cursor,
            recalls,
            has_more,
        })
    } else {
        let mut query = QueryBuilder::<MySql>::new("SELECT r.id");
        query.push(FROM);
        push_scope(&mut query, user, channel);
        let cursor = query
            .push(" ORDER BY r.id DESC LIMIT 1")
            .build_query_scalar::<u64>()
            .fetch_optional(db)
            .await?
            .unwrap_or_default();
        Ok(RecallPage {
            cursor,
            recalls: Vec::new(),
            has_more: false,
        })
    }
}

async fn save_message(
    state: &AppState,
    sender: u64,
    channel: Channel,
    input: NewMessage,
) -> Result<(StatusCode, Json<Message>), ApiError> {
    let text = input.text.trim();
    if !(1..=2000).contains(&text.chars().count()) {
        return Err(ApiError::bad_request(
            "Message must contain 1 to 2000 characters",
        ));
    }
    let client_id = input
        .client_message_id
        .as_deref()
        .map(|id| {
            let mut bytes = [0; 16];
            hex::decode_to_slice(id, &mut bytes).map_err(|_| {
                ApiError::bad_request("Client message ID must contain 32 hexadecimal digits")
            })?;
            Ok::<_, ApiError>(bytes)
        })
        .transpose()?;
    let (recipient, group_id) = match channel {
        Channel::Room => (None, None),
        Channel::Direct(peer) => (Some(peer), None),
        Channel::Group(group_id) => (None, Some(group_id)),
    };
    let mut transaction = state.pool.begin().await?;
    lock_channel(&mut transaction, channel, sender).await?;
    let replay = if let Some(key) = client_id.as_ref() {
        find_retry(&mut transaction, sender, key).await?
    } else {
        None
    };
    let id = if let Some(replay) = replay.as_ref() {
        replay.verify(text, recipient, group_id, input.reply_to_id)?
    } else {
        if let Some(reply) = input.reply_to_id
            && !contains_message(&mut *transaction, sender, channel, reply).await?
        {
            return Err(ApiError::bad_request(
                "Reply must reference a message in this conversation",
            ));
        }
        let inserted = sqlx::query(
            "INSERT INTO chat_messages (sender_id, recipient_id, group_id, body, reply_to_id, client_message_id) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(sender)
        .bind(recipient)
        .bind(group_id)
        .bind(text)
        .bind(input.reply_to_id)
        .bind(client_id.as_ref().map(|id| id.as_slice()))
        .execute(&mut *transaction)
        .await;
        match inserted {
            Ok(record) => record.last_insert_id(),
            // Another conversation can use the same sender/key concurrently.
            Err(error)
                if error
                    .as_database_error()
                    .is_some_and(|error| error.is_unique_violation()) =>
            {
                return Err(ApiError::request(
                    StatusCode::CONFLICT,
                    "Client message ID is already in use",
                ));
            }
            Err(error) => return Err(error.into()),
        }
    };
    let message = select_messages(sender)
        .push(" WHERE m.id = ")
        .push_bind(id)
        .build_query_as::<Message>()
        .fetch_one(&mut *transaction)
        .await?;
    let change = if replay.is_some() {
        None
    } else {
        Some(Change::Message(
            audience(&mut transaction, channel, sender).await?,
        ))
    };
    transaction.commit().await?;
    if let Some(change) = change {
        let _ = state.chat_events.send(change);
        Ok((StatusCode::CREATED, Json(message)))
    } else {
        Ok((StatusCode::OK, Json(message)))
    }
}

#[derive(sqlx::FromRow)]
struct RetryRecord {
    id: u64,
    recipient_id: Option<u64>,
    group_id: Option<u64>,
    body: String,
    reply_to_id: Option<u64>,
    body_hash: Option<Vec<u8>>,
}

impl RetryRecord {
    fn verify(
        &self,
        text: &str,
        recipient: Option<u64>,
        group: Option<u64>,
        reply: Option<u64>,
    ) -> Result<u64, ApiError> {
        let same_text = self.body_hash.as_ref().map_or_else(
            || self.body == text,
            |hash| hash.as_slice() == &Sha256::digest(text.as_bytes())[..],
        );
        if self.recipient_id == recipient
            && self.group_id == group
            && same_text
            && self.reply_to_id == reply
        {
            Ok(self.id)
        } else {
            Err(ApiError::request(
                StatusCode::CONFLICT,
                "Client message ID is already in use",
            ))
        }
    }
}

async fn find_retry(
    db: &mut MySqlConnection,
    sender: u64,
    key: &[u8; 16],
) -> Result<Option<RetryRecord>, ApiError> {
    Ok(sqlx::query_as(
        "SELECT m.id, m.recipient_id, m.group_id, m.body, m.reply_to_id, r.body_hash \
        FROM chat_messages m LEFT JOIN chat_message_recalls r ON r.message_id = m.id \
        WHERE m.sender_id = ? AND m.client_message_id = ?",
    )
    .bind(sender)
    .bind(key.as_slice())
    .fetch_optional(db)
    .await?)
}
