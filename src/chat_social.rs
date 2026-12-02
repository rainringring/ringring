use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::StatusCode,
    routing::{delete, get, patch, post, put},
};
use serde::{Deserialize, Serialize};
use sqlx::{MySql, MySqlConnection};

use crate::{
    AppState,
    auth::{Session, User, normalize_username},
    chat_live::Change,
    error::{ApiError, ApiJson},
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/groups", get(list_groups).post(create_group))
        .route("/groups/{id}", patch(rename_group))
        .route("/groups/{id}/membership", delete(leave_group))
        .route("/groups/{id}/members/{user_id}", delete(remove_member))
        .route("/groups/{id}/owner", put(transfer_group))
        .route(
            "/groups/{id}/members",
            get(list_members).post(invite_member),
        )
        .route("/friends", get(list_friends).post(request_friend))
        .route("/friends/{username}/accept", post(accept_friend))
        .route("/friends/{username}/decline", post(decline_friend))
        .route("/search", get(search))
}

#[derive(Serialize, sqlx::FromRow)]
pub(crate) struct Group {
    id: u64,
    name: String,
    owner_id: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupInput {
    name: String,
}

impl GroupInput {
    fn name(&self) -> Result<&str, ApiError> {
        let name = self.name.trim();
        if !(1..=80).contains(&name.chars().count()) {
            return Err(ApiError::bad_request(
                "Group name must contain 1 to 80 characters",
            ));
        }
        Ok(name)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UserTarget {
    username: Option<String>,
    user_id: Option<u64>,
}

impl UserTarget {
    pub(crate) fn from_id(id: u64) -> Self {
        Self {
            username: None,
            user_id: Some(id),
        }
    }
}

#[derive(Deserialize)]
struct SearchQuery {
    q: Option<String>,
}

#[derive(Serialize)]
struct SearchResult {
    users: Vec<User>,
    groups: Vec<Group>,
}

async fn search(
    State(state): State<AppState>,
    session: Session,
    query: Result<Query<SearchQuery>, QueryRejection>,
) -> Result<Json<SearchResult>, ApiError> {
    let Query(query) = query.map_err(|_| ApiError::bad_request("Invalid search query"))?;
    let keyword = query.q.as_deref().unwrap_or_default().trim();
    if keyword.chars().count() > 80 {
        return Err(ApiError::bad_request(
            "Search must contain at most 80 characters",
        ));
    }
    let exact_id = keyword
        .strip_prefix('#')
        .unwrap_or(keyword)
        .parse::<u64>()
        .ok();
    let pattern = if keyword.starts_with('#') && exact_id.is_some() {
        None
    } else {
        Some(format!(
            "%{}%",
            keyword
                .replace('!', "!!")
                .replace('%', "!%")
                .replace('_', "!_")
        ))
    };

    let users = sqlx::query_as::<_, User>(
        "SELECT u.id, CONVERT(u.username USING utf8mb4) AS username, \
         COALESCE(u.display_name, CONVERT(u.username USING utf8mb4) COLLATE utf8mb4_unicode_ci) AS display_name \
         FROM users u WHERE u.id <> ? AND (u.id = ? \
         OR CONVERT(u.username USING utf8mb4) COLLATE utf8mb4_unicode_ci LIKE ? ESCAPE '!' \
         OR u.display_name LIKE ? ESCAPE '!') ORDER BY (u.id <=> ?) DESC, u.id LIMIT 25",
    )
    .bind(session.user_id)
    .bind(exact_id)
    .bind(pattern.as_deref())
    .bind(pattern.as_deref())
    .bind(exact_id)
    .fetch_all(&state.pool)
    .await?;
    let groups = sqlx::query_as::<_, Group>(
        "SELECT g.id, g.name, g.owner_id FROM chat_group_members m JOIN chat_groups g ON g.id = m.group_id \
         WHERE m.user_id = ? AND (g.id = ? OR g.name LIKE ? ESCAPE '!') \
         ORDER BY (g.id <=> ?) DESC, g.id DESC LIMIT 25",
    )
    .bind(session.user_id)
    .bind(exact_id)
    .bind(pattern.as_deref())
    .bind(exact_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(SearchResult { users, groups }))
}

async fn list_groups(
    State(state): State<AppState>,
    session: Session,
) -> Result<Json<Vec<Group>>, ApiError> {
    let groups = sqlx::query_as::<_, Group>(
        "SELECT g.id, g.name, g.owner_id FROM chat_group_members m \
         JOIN chat_groups g ON g.id = m.group_id WHERE m.user_id = ? ORDER BY g.id DESC",
    )
    .bind(session.user_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(groups))
}

async fn create_group(
    State(state): State<AppState>,
    session: Session,
    ApiJson(input): ApiJson<GroupInput>,
) -> Result<(StatusCode, Json<Group>), ApiError> {
    let name = input.name()?;
    let mut transaction = state.pool.begin().await?;
    let id = sqlx::query("INSERT INTO chat_groups (name, owner_id) VALUES (?, ?)")
        .bind(name)
        .bind(session.user_id)
        .execute(&mut *transaction)
        .await?
        .last_insert_id();
    sqlx::query("INSERT INTO chat_group_members (group_id, user_id) VALUES (?, ?)")
        .bind(id)
        .bind(session.user_id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(Group {
            id,
            name: name.to_owned(),
            owner_id: session.user_id,
        }),
    ))
}

async fn list_members(
    State(state): State<AppState>,
    session: Session,
    Path(group_id): Path<u64>,
) -> Result<Json<Vec<User>>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let group = lock_group_for_read(&mut tx, group_id, session.user_id).await?;
    let members = sqlx::query_as::<_, User>(
        "SELECT u.id, CONVERT(u.username USING utf8mb4) AS username, \
         COALESCE(u.display_name, CONVERT(u.username USING utf8mb4) COLLATE utf8mb4_unicode_ci) AS display_name \
         FROM chat_group_members m JOIN users u ON u.id = m.user_id \
         WHERE m.group_id = ? ORDER BY (u.id = ?) DESC, u.username",
    )
    .bind(group_id)
    .bind(group.owner_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(members))
}

async fn invite_member(
    State(state): State<AppState>,
    session: Session,
    Path(group_id): Path<u64>,
    ApiJson(input): ApiJson<UserTarget>,
) -> Result<StatusCode, ApiError> {
    let mut tx = state.pool.begin().await?;
    let group = lock_group(&mut tx, group_id, session.user_id).await?;
    require_owner(&group, session.user_id)?;
    let member = resolve_target(&mut *tx, session.user_id, input).await?;
    sqlx::query(
        "INSERT INTO chat_group_members (group_id, user_id) VALUES (?, ?) \
         ON DUPLICATE KEY UPDATE user_id = chat_group_members.user_id",
    )
    .bind(group_id)
    .bind(member)
    .execute(&mut *tx)
    .await?;
    publish_group_update(&state, tx, group_id, None).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn rename_group(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<u64>,
    ApiJson(input): ApiJson<GroupInput>,
) -> Result<Json<Group>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let mut group = lock_group(&mut tx, id, session.user_id).await?;
    require_owner(&group, session.user_id)?;
    group.name = input.name()?.to_owned();
    sqlx::query("UPDATE chat_groups SET name = ? WHERE id = ?")
        .bind(&group.name)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    publish_group_update(&state, tx, id, None).await?;
    Ok(Json(group))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewOwner {
    user_id: u64,
}

async fn transfer_group(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<u64>,
    ApiJson(input): ApiJson<NewOwner>,
) -> Result<Json<Group>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let mut group = lock_group(&mut tx, id, session.user_id).await?;
    require_owner(&group, session.user_id)?;
    if input.user_id == session.user_id {
        return Ok(Json(group));
    }
    require_member(&mut *tx, id, input.user_id).await?;
    group.owner_id = input.user_id;
    sqlx::query("UPDATE chat_groups SET owner_id = ? WHERE id = ?")
        .bind(group.owner_id)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    publish_group_update(&state, tx, id, None).await?;
    Ok(Json(group))
}

async fn leave_group(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<u64>,
) -> Result<StatusCode, ApiError> {
    let mut tx = state.pool.begin().await?;
    let group = lock_group(&mut tx, id, session.user_id).await?;
    if group.owner_id == session.user_id {
        return Err(ApiError::request(
            StatusCode::CONFLICT,
            "Transfer ownership before leaving",
        ));
    }
    delete_membership(&mut tx, id, session.user_id).await?;
    publish_group_update(&state, tx, id, Some(session.user_id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_member(
    State(state): State<AppState>,
    session: Session,
    Path((id, member)): Path<(u64, u64)>,
) -> Result<StatusCode, ApiError> {
    let mut tx = state.pool.begin().await?;
    let group = lock_group(&mut tx, id, session.user_id).await?;
    require_owner(&group, session.user_id)?;
    if member == group.owner_id {
        return Err(ApiError::request(
            StatusCode::CONFLICT,
            "Transfer ownership before leaving",
        ));
    }
    delete_membership(&mut tx, id, member).await?;
    publish_group_update(&state, tx, id, Some(member)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_membership(db: &mut MySqlConnection, id: u64, member: u64) -> Result<(), ApiError> {
    let result = sqlx::query("DELETE FROM chat_group_members WHERE group_id = ? AND user_id = ?")
        .bind(id)
        .bind(member)
        .execute(db)
        .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::not_found("Group member not found"));
    }
    Ok(())
}

async fn publish_group_update(
    state: &AppState,
    mut tx: sqlx::Transaction<'_, MySql>,
    id: u64,
    departed: Option<u64>,
) -> Result<(), ApiError> {
    let mut members = group_member_ids(&mut tx, id).await?;
    members.extend(departed);
    tx.commit().await?;
    let _ = state.chat_events.send(Change::GroupUpdated {
        id,
        members: members.into(),
    });
    Ok(())
}

pub(crate) async fn group_member_ids(
    db: &mut MySqlConnection,
    id: u64,
) -> Result<Vec<u64>, ApiError> {
    Ok(
        sqlx::query_scalar("SELECT user_id FROM chat_group_members WHERE group_id = ?")
            .bind(id)
            .fetch_all(db)
            .await?,
    )
}

fn require_owner(group: &Group, user_id: u64) -> Result<(), ApiError> {
    if group.owner_id != user_id {
        return Err(ApiError::request(
            StatusCode::FORBIDDEN,
            "Only the group owner can manage this group",
        ));
    }
    Ok(())
}

pub(crate) async fn lock_group(
    db: &mut MySqlConnection,
    group_id: u64,
    user_id: u64,
) -> Result<Group, ApiError> {
    lock_group_member(
        db,
        group_id,
        user_id,
        "SELECT id, name, owner_id FROM chat_groups WHERE id = ? FOR UPDATE",
    )
    .await
}

pub(crate) async fn lock_group_for_read(
    db: &mut MySqlConnection,
    group_id: u64,
    user_id: u64,
) -> Result<Group, ApiError> {
    lock_group_member(
        db,
        group_id,
        user_id,
        "SELECT id, name, owner_id FROM chat_groups WHERE id = ? FOR SHARE",
    )
    .await
}

async fn lock_group_member(
    db: &mut MySqlConnection,
    group_id: u64,
    user_id: u64,
    query: &'static str,
) -> Result<Group, ApiError> {
    let group = sqlx::query_as::<_, Group>(query)
        .bind(group_id)
        .fetch_optional(&mut *db)
        .await?
        .ok_or_else(|| ApiError::not_found("Group not found"))?;
    let member: Option<u64> = sqlx::query_scalar(
        "SELECT user_id FROM chat_group_members WHERE group_id = ? AND user_id = ?",
    )
    .bind(group_id)
    .bind(user_id)
    .fetch_optional(db)
    .await?;
    member
        .map(|_| group)
        .ok_or_else(|| ApiError::not_found("Group not found"))
}

pub(crate) async fn require_member(
    db: impl sqlx::Executor<'_, Database = MySql>,
    group_id: u64,
    user_id: u64,
) -> Result<Group, ApiError> {
    sqlx::query_as::<_, Group>(
        "SELECT g.id, g.name, g.owner_id FROM chat_group_members m \
         JOIN chat_groups g ON g.id = m.group_id WHERE m.group_id = ? AND m.user_id = ?",
    )
    .bind(group_id)
    .bind(user_id)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| ApiError::not_found("Group not found"))
}

#[derive(Serialize, sqlx::FromRow)]
struct Friend {
    #[serde(flatten)]
    #[sqlx(flatten)]
    user: User,
    status: String,
}

async fn list_friends(
    State(state): State<AppState>,
    session: Session,
) -> Result<Json<Vec<Friend>>, ApiError> {
    let friends = sqlx::query_as::<_, Friend>(
        "SELECT u.id, CONVERT(u.username USING utf8mb4) AS username, \
         COALESCE(u.display_name, CONVERT(u.username USING utf8mb4) COLLATE utf8mb4_unicode_ci) AS display_name, \
         CASE WHEN f.accepted THEN 'accepted' WHEN f.requester_id = ? THEN 'outgoing' ELSE 'incoming' END AS status \
         FROM chat_friends f \
         JOIN users u ON u.id = IF(f.low_user_id = ?, f.high_user_id, f.low_user_id) \
         WHERE f.low_user_id = ? OR f.high_user_id = ? ORDER BY u.username",
    )
    .bind(session.user_id)
    .bind(session.user_id)
    .bind(session.user_id)
    .bind(session.user_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(friends))
}

async fn request_friend(
    State(state): State<AppState>,
    session: Session,
    ApiJson(input): ApiJson<UserTarget>,
) -> Result<StatusCode, ApiError> {
    let user_id = session.user_id;
    let other = resolve_target(&state.pool, user_id, input).await?;
    sqlx::query(
        "INSERT INTO chat_friends (low_user_id, high_user_id, requester_id) VALUES (?, ?, ?) \
         ON DUPLICATE KEY UPDATE requester_id = chat_friends.requester_id",
    )
    .bind(user_id.min(other))
    .bind(user_id.max(other))
    .bind(user_id)
    .execute(&state.pool)
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn accept_friend(
    State(state): State<AppState>,
    session: Session,
    Path(username): Path<String>,
) -> Result<StatusCode, ApiError> {
    let user_id = session.user_id;
    let requester = find_other_user(&state.pool, user_id, &username).await?;
    let updated = sqlx::query(
        "UPDATE chat_friends SET accepted = TRUE \
         WHERE low_user_id = ? AND high_user_id = ? AND requester_id = ? AND accepted = FALSE",
    )
    .bind(user_id.min(requester))
    .bind(user_id.max(requester))
    .bind(requester)
    .execute(&state.pool)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(ApiError::not_found("Pending friend request not found"));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn decline_friend(
    State(state): State<AppState>,
    session: Session,
    Path(username): Path<String>,
) -> Result<StatusCode, ApiError> {
    let user_id = session.user_id;
    let requester = find_other_user(&state.pool, user_id, &username).await?;
    let deleted = sqlx::query(
        "DELETE FROM chat_friends \
         WHERE low_user_id = ? AND high_user_id = ? AND requester_id = ? AND accepted = FALSE",
    )
    .bind(user_id.min(requester))
    .bind(user_id.max(requester))
    .bind(requester)
    .execute(&state.pool)
    .await?;
    if deleted.rows_affected() == 0 {
        return Err(ApiError::not_found("Pending friend request not found"));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn find_other_user(
    db: impl sqlx::Executor<'_, Database = MySql>,
    user_id: u64,
    username: &str,
) -> Result<u64, ApiError> {
    let username = normalize_username(username)?;
    let other = sqlx::query_scalar::<_, u64>("SELECT id FROM users WHERE username = ?")
        .bind(username)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| ApiError::not_found("User not found"))?;
    if other == user_id {
        return Err(ApiError::bad_request("Choose another user"));
    }
    Ok(other)
}

pub(crate) async fn resolve_target(
    db: impl sqlx::Executor<'_, Database = MySql>,
    user_id: u64,
    input: UserTarget,
) -> Result<u64, ApiError> {
    match (input.username, input.user_id) {
        (Some(username), None) => find_other_user(db, user_id, &username).await,
        (None, Some(other)) => find_other_user_by_id(db, user_id, other).await,
        _ => Err(ApiError::bad_request(
            "Provide exactly one username or user ID",
        )),
    }
}

async fn find_other_user_by_id(
    db: impl sqlx::Executor<'_, Database = MySql>,
    user_id: u64,
    other: u64,
) -> Result<u64, ApiError> {
    if other == user_id {
        return Err(ApiError::bad_request("Choose another user"));
    }
    sqlx::query_scalar::<_, u64>("SELECT id FROM users WHERE id = ?")
        .bind(other)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| ApiError::not_found("User not found"))
}
