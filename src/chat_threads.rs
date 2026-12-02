use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::StatusCode,
    routing::{get, post, put},
};
use serde::{Deserialize, Serialize};
use sqlx::{MySql, Transaction};
use time::OffsetDateTime;

use crate::{
    AppState,
    auth::Session,
    chat::{
        Channel, HistoryQuery, MessagePage, RecallPage, contains_message, history, recall_message,
        recall_page,
    },
    chat_live::Change,
    chat_social::{self, UserTarget},
    error::{ApiError, ApiJson},
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/conversations", get(conversations))
        .route("/threads/{kind}/{id}/read", put(mark_read))
        .route("/threads/{kind}/{id}/search", get(search))
        .route("/threads/{kind}/{id}/at/{message_id}", get(at_message))
        .route("/threads/{kind}/{id}/recalls", get(recalls))
        .route(
            "/threads/{kind}/{id}/messages/{message_id}/recall",
            post(recall),
        )
}

#[derive(Deserialize)]
struct ThreadPath {
    kind: String,
    id: u64,
    message_id: Option<u64>,
}

impl ThreadPath {
    fn channel(&self, user: u64) -> Result<Channel, ApiError> {
        match self.kind.as_str() {
            "room" if self.id == 0 => Ok(Channel::Room),
            "direct" if self.id > 0 && self.id != user => Ok(Channel::Direct(self.id)),
            "group" if self.id > 0 => Ok(Channel::Group(self.id)),
            _ => Err(ApiError::not_found("Conversation not found")),
        }
    }

    async fn open(
        &self,
        state: &AppState,
        user: u64,
    ) -> Result<(Transaction<'static, MySql>, Channel), ApiError> {
        let channel = self.channel(user)?;
        let mut tx = state.pool.begin().await?;
        match channel {
            Channel::Room => {}
            Channel::Direct(peer) => {
                chat_social::resolve_target(&mut *tx, user, UserTarget::from_id(peer)).await?;
            }
            Channel::Group(id) => {
                // Hold access through the query so membership cannot change between check and read.
                chat_social::lock_group_for_read(&mut tx, id, user).await?;
            }
        }
        Ok((tx, channel))
    }
}

#[derive(Serialize, sqlx::FromRow)]
struct ThreadSummary {
    kind: String,
    id: u64,
    name: String,
    username: Option<String>,
    owner_id: Option<u64>,
    last_message_id: Option<u64>,
    preview: Option<String>,
    last_message_recalled: bool,
    #[serde(with = "time::serde::rfc3339::option")]
    sent_at: Option<OffsetDateTime>,
    unread: u64,
}

async fn conversations(
    State(state): State<AppState>,
    session: Session,
) -> Result<Json<Vec<ThreadSummary>>, ApiError> {
    let items = sqlx::query_as::<_, ThreadSummary>(
        "WITH me AS (SELECT CAST(? AS UNSIGNED) AS user_id), direct_latest AS (
            SELECT peer_id, CAST(MAX(last_id) AS UNSIGNED) AS last_id FROM (
                SELECT recipient_id AS peer_id, MAX(id) AS last_id FROM chat_messages CROSS JOIN me
                    WHERE sender_id = me.user_id AND recipient_id IS NOT NULL GROUP BY recipient_id
                UNION ALL
                SELECT sender_id AS peer_id, MAX(id) AS last_id FROM chat_messages CROSS JOIN me
                    WHERE recipient_id = me.user_id GROUP BY sender_id
            ) peers GROUP BY peer_id
        ), threads AS (
            SELECT 'room' AS kind, CAST(0 AS UNSIGNED) AS id, '' AS name, NULL AS username, NULL AS owner_id,
                (SELECT id FROM chat_messages WHERE recipient_id IS NULL AND group_id IS NULL ORDER BY id DESC LIMIT 1) AS last_id
            UNION ALL
            SELECT 'direct', u.id,
                COALESCE(u.display_name, CONVERT(u.username USING utf8mb4) COLLATE utf8mb4_unicode_ci),
                CONVERT(u.username USING utf8mb4), NULL, recent.last_id
                FROM direct_latest recent JOIN users u ON u.id = recent.peer_id
            UNION ALL
            SELECT 'group', g.id, g.name, NULL, g.owner_id,
                (SELECT id FROM chat_messages WHERE group_id = g.id ORDER BY id DESC LIMIT 1)
                FROM chat_group_members gm JOIN chat_groups g ON g.id = gm.group_id CROSS JOIN me
                WHERE gm.user_id = me.user_id
        )
        SELECT t.kind, t.id, t.name, t.username, t.owner_id, t.last_id AS last_message_id,
            CASE WHEN latest_recall.id IS NULL THEN LEFT(latest.body, 120) END AS preview,
            latest_recall.id IS NOT NULL AS last_message_recalled, latest.created_at AS sent_at,
            CAST(CASE t.kind
                WHEN 'room' THEN (SELECT COUNT(*) FROM chat_messages
                    WHERE recipient_id IS NULL AND group_id IS NULL AND sender_id <> me.user_id
                    AND id > COALESCE(r.last_read_id, 0) AND OCTET_LENGTH(body) > 0)
                WHEN 'direct' THEN (SELECT COUNT(*) FROM chat_messages
                    WHERE sender_id = t.id AND recipient_id = me.user_id AND id > COALESCE(r.last_read_id, 0)
                    AND OCTET_LENGTH(body) > 0)
                ELSE (SELECT COUNT(*) FROM chat_messages
                    WHERE group_id = t.id AND sender_id <> me.user_id AND id > COALESCE(r.last_read_id, 0)
                    AND OCTET_LENGTH(body) > 0)
            END AS UNSIGNED) AS unread
        FROM threads t CROSS JOIN me
        LEFT JOIN chat_read_positions r ON r.user_id = me.user_id AND r.kind = t.kind AND r.target_id = t.id
        LEFT JOIN chat_messages latest ON latest.id = t.last_id
        LEFT JOIN chat_message_recalls latest_recall ON latest_recall.message_id = latest.id
        ORDER BY t.last_id DESC, t.kind, t.id DESC",
    )
    .bind(session.user_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(items))
}

#[derive(Deserialize)]
struct RecallQuery {
    after: Option<u64>,
}

async fn recalls(
    State(state): State<AppState>,
    session: Session,
    Path(path): Path<ThreadPath>,
    query: Result<Query<RecallQuery>, QueryRejection>,
) -> Result<Json<RecallPage>, ApiError> {
    let Query(query) = query.map_err(|_| ApiError::bad_request("Invalid recall cursor"))?;
    let user = session.user_id;
    let (mut tx, channel) = path.open(&state, user).await?;
    let page = recall_page(&mut *tx, user, channel, query.after).await?;
    tx.commit().await?;
    Ok(Json(page))
}

async fn recall(
    State(state): State<AppState>,
    session: Session,
    Path(path): Path<ThreadPath>,
) -> Result<StatusCode, ApiError> {
    let user = session.user_id;
    let channel = path.channel(user)?;
    let id = path
        .message_id
        .ok_or_else(|| ApiError::not_found("Message not found"))?;
    recall_message(&state, user, channel, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadPosition {
    message_id: u64,
}

async fn mark_read(
    State(state): State<AppState>,
    session: Session,
    Path(path): Path<ThreadPath>,
    ApiJson(position): ApiJson<ReadPosition>,
) -> Result<StatusCode, ApiError> {
    let user = session.user_id;
    let (mut tx, channel) = path.open(&state, user).await?;
    if !contains_message(&mut *tx, user, channel, position.message_id).await? {
        return Err(ApiError::not_found("Message not found"));
    }
    let (kind, id) = channel.key();
    sqlx::query(
        "INSERT INTO chat_read_positions (user_id, kind, target_id, last_read_id) VALUES (?, ?, ?, ?) AS incoming
         ON DUPLICATE KEY UPDATE last_read_id = GREATEST(chat_read_positions.last_read_id, incoming.last_read_id)",
    )
    .bind(user)
    .bind(kind)
    .bind(id)
    .bind(position.message_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let _ = state.chat_events.send(Change::Read(user));
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    before: Option<u64>,
}

async fn search(
    State(state): State<AppState>,
    session: Session,
    Path(path): Path<ThreadPath>,
    query: Result<Query<SearchQuery>, QueryRejection>,
) -> Result<Json<MessagePage>, ApiError> {
    let Query(query) = query.map_err(|_| ApiError::bad_request("Invalid message search"))?;
    let keyword = query.q.trim();
    if !(1..=80).contains(&keyword.chars().count()) || query.before == Some(0) {
        return Err(ApiError::bad_request(
            "Search must contain 1 to 80 characters and a positive cursor",
        ));
    }
    let user = session.user_id;
    let (mut tx, channel) = path.open(&state, user).await?;
    let pattern = format!(
        "%{}%",
        keyword
            .replace('!', "!!")
            .replace('%', "!%")
            .replace('_', "!_")
    );
    let page = history(
        &mut *tx,
        user,
        channel,
        HistoryQuery {
            before: query.before,
            pattern: Some(pattern),
            ..Default::default()
        },
    )
    .await?;
    tx.commit().await?;
    Ok(Json(page))
}

async fn at_message(
    State(state): State<AppState>,
    session: Session,
    Path(path): Path<ThreadPath>,
) -> Result<Json<MessagePage>, ApiError> {
    let user = session.user_id;
    let (mut tx, channel) = path.open(&state, user).await?;
    let id = path
        .message_id
        .ok_or_else(|| ApiError::not_found("Message not found"))?;
    if !contains_message(&mut *tx, user, channel, id).await? {
        return Err(ApiError::not_found("Message not found"));
    }
    let page = history(
        &mut *tx,
        user,
        channel,
        HistoryQuery {
            through: Some(id),
            ..Default::default()
        },
    )
    .await?;
    tx.commit().await?;
    Ok(Json(page))
}
