use std::{borrow::Cow, env, net::SocketAddr};

use argon2::{Argon2, PasswordHasher, password_hash::SaltString};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use ringring::{app, connect_database};
use serde_json::{Value, json};
use sqlx::{
    migrate::Migrator,
    mysql::{MySqlConnectOptions, MySqlPoolOptions},
};
use tower::ServiceExt;

#[tokio::test]
async fn probes_and_http_errors_run_without_mysql() {
    let pool = MySqlPoolOptions::new()
        .connect_lazy("mysql://example:example@127.0.0.1/rust_web_test")
        .unwrap();
    pool.close().await;
    let api = app(pool, 24).await.unwrap();

    let live = call(&api, Method::GET, "/live", None, None).await;
    assert!(live.headers().contains_key("x-request-id"));
    assert_eq!(read(live, StatusCode::OK).await, json!({"status":"ok"}));
    let health = call(&api, Method::GET, "/health", None, None).await;
    assert_eq!(
        read(health, StatusCode::SERVICE_UNAVAILABLE).await["code"],
        "service_unavailable"
    );

    let unknown = call(&api, Method::GET, "/missing", None, None).await;
    assert_eq!(
        read(unknown, StatusCode::NOT_FOUND).await["code"],
        "not_found"
    );
    let invalid = call(&api, Method::PATCH, "/api/chat/room", None, None).await;
    assert!(
        invalid.headers()[header::ALLOW]
            .to_str()
            .unwrap()
            .contains("POST")
    );
    assert_eq!(
        read(invalid, StatusCode::METHOD_NOT_ALLOWED).await["code"],
        "method_not_allowed"
    );

    let docs = call(&api, Method::GET, "/openapi.yaml", None, None).await;
    assert_eq!(docs.status(), StatusCode::OK);
    assert_eq!(docs.headers()[header::CONTENT_TYPE], "application/yaml");
    let docs = to_bytes(docs.into_body(), 64 * 1024).await.unwrap();
    assert!(
        std::str::from_utf8(&docs)
            .unwrap()
            .contains("/api/auth/login:")
    );

    for (path, content_type, marker) in [
        ("/", "text/html; charset=utf-8", r#"id="group-details""#),
        (
            "/assets/chat.css",
            "text/css; charset=utf-8",
            ".chat-history",
        ),
        (
            "/assets/app.js",
            "text/javascript; charset=utf-8",
            "/api/auth/browser/login",
        ),
        (
            "/assets/server-links.js",
            "text/javascript; charset=utf-8",
            "initServerLinks",
        ),
    ] {
        let asset = call(&api, Method::GET, path, None, None).await;
        assert_eq!(asset.status(), StatusCode::OK);
        assert_eq!(asset.headers()[header::CONTENT_TYPE], content_type);
        let asset = to_bytes(asset.into_body(), 64 * 1024).await.unwrap();
        assert!(std::str::from_utf8(&asset).unwrap().contains(marker));
    }

    let removed = call(&api, Method::GET, "/api/todos", None, None).await;
    assert_eq!(removed.status(), StatusCode::NOT_FOUND);
    let chat = call(&api, Method::GET, "/chat", None, None).await;
    assert_eq!(chat.status(), StatusCode::OK);
    assert_eq!(chat.headers()[header::REFERRER_POLICY], "no-referrer");
    let chat = to_bytes(chat.into_body(), 64 * 1024).await.unwrap();
    let chat = std::str::from_utf8(&chat).unwrap();
    assert!(chat.contains("<title>ringring · 聊天</title>"));
    assert!(chat.contains("公共聊天室"));
    assert!(chat.contains(r#"id="connect-server-form""#));
    assert!(chat.contains(r#"id="share-server-form""#));
}

#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL pointing to a dedicated MySQL database ending in _test"]
async fn account_lifecycle_and_password_limits() {
    let url = test_database_url("TEST_DATABASE_URL");
    let pool = connect_database(&url).await.unwrap();
    let api = app(pool.clone(), 24).await.unwrap();

    let health = call(&api, Method::GET, "/health", None, None).await;
    assert_eq!(health.status(), StatusCode::OK);
    let unauthorized = call(&api, Method::GET, "/api/chat/room", None, None).await;
    assert_eq!(unauthorized.headers()[header::WWW_AUTHENTICATE], "Bearer");
    assert_eq!(
        read(unauthorized, StatusCode::UNAUTHORIZED).await["code"],
        "unauthorized"
    );

    let name = unique_username();
    for length in [7, 26] {
        let response = call(
            &api,
            Method::POST,
            "/api/auth/register",
            None,
            Some(json!({"username":name,"password":"a".repeat(length)})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    let maximum_password = "🦀".repeat(25);
    let second_name = unique_username();
    let maximum = register(
        &api,
        json!({"username":second_name,"password":maximum_password}),
    )
    .await;
    let _ = log_in(
        &api,
        json!({"username":second_name,"password":maximum_password}),
    )
    .await;
    let mixed_case = json!({"username":name.to_ascii_uppercase(),"password":"1234密码🦀好"});
    let user = register(&api, mixed_case.clone()).await;
    assert_eq!(user["username"], name);
    let duplicate = call(
        &api,
        Method::POST,
        "/api/auth/register",
        None,
        Some(credentials(&name)),
    )
    .await;
    assert_eq!(
        read(duplicate, StatusCode::CONFLICT).await["code"],
        "conflict"
    );
    let wrong = call(
        &api,
        Method::POST,
        "/api/auth/login",
        None,
        Some(json!({ "username": name, "password":"incorrect" })),
    )
    .await;
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    let token = log_in(&api, mixed_case.clone()).await;
    let profile = call(&api, Method::GET, "/api/auth/me", Some(&token), None).await;
    assert_eq!(read(profile, StatusCode::OK).await, user);

    sqlx::query("UPDATE sessions SET expires_at = UTC_TIMESTAMP(6) WHERE user_id = ?")
        .bind(user["id"].as_u64().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    let expired = call(&api, Method::GET, "/api/auth/me", Some(&token), None).await;
    assert_eq!(expired.status(), StatusCode::UNAUTHORIZED);
    let token = log_in(&api, mixed_case).await;
    let restarted = app(pool.clone(), 24).await.unwrap();
    let logged_out = call(&api, Method::POST, "/api/auth/logout", Some(&token), None).await;
    assert_eq!(logged_out.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        call(&api, Method::GET, "/api/auth/me", Some(&token), None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );

    // A fresh router simulates a new server rate-limit window.
    for _ in 0..20 {
        let denied = call(
            &restarted,
            Method::POST,
            "/api/auth/login",
            None,
            Some(credentials("!")),
        )
        .await;
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    }
    let limited = call(
        &restarted,
        Method::POST,
        "/api/auth/login",
        None,
        Some(credentials("!")),
    )
    .await;
    assert_eq!(limited.headers()[header::RETRY_AFTER], "60");
    assert_eq!(
        read(limited, StatusCode::TOO_MANY_REQUESTS).await["code"],
        "too_many_requests"
    );

    sqlx::query("DELETE FROM users WHERE id IN (?, ?)")
        .bind(user["id"].as_u64().unwrap())
        .bind(maximum["id"].as_u64().unwrap())
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL pointing to a dedicated MySQL database ending in _test"]
async fn web_sessions_use_protected_cookies_and_reject_cross_origin_writes() {
    let pool = connect_database(&test_database_url("TEST_DATABASE_URL"))
        .await
        .unwrap();
    let api = app(pool.clone(), 24).await.unwrap();
    let credentials = credentials(&unique_username());
    let user = register(&api, credentials.clone()).await;
    let host = ("host", "chat.example.test");
    let origin = ("origin", "https://chat.example.test");
    let other_origin = ("origin", "https://other.example.test");
    let login_path = "/api/auth/browser/login";
    let response = call_with_headers(
        &api,
        Method::POST,
        login_path,
        &[host, other_origin],
        Some(credentials.clone()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = call_with_headers(
        &api,
        Method::POST,
        login_path,
        &[host, ("origin", "http://chat.example.test")],
        Some(credentials.clone()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = call_with_headers(
        &api,
        Method::POST,
        login_path,
        &[host, origin],
        Some(credentials),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        response.headers()[header::X_CONTENT_TYPE_OPTIONS],
        "nosniff"
    );
    let cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(cookie.starts_with("__Host-rust-chat="));
    for attribute in ["; Path=/", "; HttpOnly", "; Secure", "; SameSite=Strict"] {
        assert!(cookie.contains(attribute));
    }
    assert!(!cookie.contains("Domain="));
    assert!(
        to_bytes(response.into_body(), 1024)
            .await
            .unwrap()
            .is_empty()
    );
    let cookie = ("cookie", cookie.split_once(';').unwrap().0);
    let response =
        call_with_headers(&api, Method::GET, "/api/auth/me", &[host, cookie], None).await;
    assert_eq!(read(response, StatusCode::OK).await, user);
    let stale = [host, origin, cookie, ("x-rust-chat-account", "0")];
    let response =
        call_with_headers(&api, Method::GET, "/api/chat/conversations", &stale, None).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let response = call_with_headers(
        &api,
        Method::POST,
        "/api/chat/room",
        &stale,
        Some(json!({"text":"stale"})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    for headers in [vec![host, cookie], vec![host, cookie, other_origin]] {
        let response =
            call_with_headers(&api, Method::POST, "/api/auth/logout", &headers, None).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    let response = call_with_headers(
        &api,
        Method::POST,
        "/api/auth/logout",
        &[host, origin, cookie],
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(
        response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .any(|value| {
                let value = value.to_str().unwrap();
                value.starts_with("__Host-rust-chat=;") && value.contains("; Max-Age=0")
            })
    );
    let response =
        call_with_headers(&api, Method::GET, "/api/auth/me", &[host, cookie], None).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    sqlx::query("DELETE FROM users WHERE id = ?")
        .bind(user["id"].as_u64().unwrap())
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires TEST_LEGACY_DATABASE_URL pointing to another dedicated MySQL database ending in _test"]
async fn upgrading_preserves_existing_logins_and_archived_records() {
    let url = test_database_url("TEST_LEGACY_DATABASE_URL");
    let pool = MySqlPoolOptions::new().connect(&url).await.unwrap();
    let all = sqlx::migrate!();
    let original = Migrator {
        migrations: Cow::Owned(
            all.iter()
                .take_while(|migration| migration.version < 202612010006)
                .cloned()
                .collect(),
        ),
        ignore_missing: true,
        ..Migrator::DEFAULT
    };
    original.run(&pool).await.unwrap();
    let username = unique_username();
    let password = "legacy password over twenty-five characters";
    let salt = SaltString::encode_b64(b"disposable legacy salt").unwrap();
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .unwrap()
        .to_string();
    let user_id = sqlx::query("INSERT INTO users (username, password_hash) VALUES (?, ?)")
        .bind(&username)
        .bind(hash)
        .execute(&pool)
        .await
        .unwrap()
        .last_insert_id();
    let legacy_id = sqlx::query("INSERT INTO todos (title) VALUES ('Before account upgrade')")
        .execute(&pool)
        .await
        .unwrap()
        .last_insert_id();
    pool.close().await;

    let pool = connect_database(&url).await.unwrap();
    let api = app(pool.clone(), 24).await.unwrap();
    let token = log_in(&api, json!({"username":username,"password":password})).await;
    let profile = call(&api, Method::GET, "/api/auth/me", Some(&token), None).await;
    assert_eq!(
        read(profile, StatusCode::OK).await,
        json!({"id":user_id,"username":username,"display_name":username})
    );
    let archived = sqlx::query_scalar::<_, String>("SELECT title FROM todos WHERE id = ?")
        .bind(legacy_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(archived, "Before account upgrade");
    sqlx::query("DELETE FROM todos WHERE id = ?")
        .bind(legacy_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM users WHERE id = ?")
        .bind(user_id)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL pointing to a dedicated MySQL database ending in _test"]
async fn chat_keeps_direct_messages_private_and_room_history_shared() {
    let pool = connect_database(&test_database_url("TEST_DATABASE_URL"))
        .await
        .unwrap();
    let api = app(pool.clone(), 24).await.unwrap();

    let guest = call(&api, Method::GET, "/api/chat/room", None, None).await;
    assert_eq!(guest.status(), StatusCode::UNAUTHORIZED);
    let alice = credentials(&unique_username());
    let bob = json!({"username":unique_username(),"password":"rust-test-2026","display_name":"Shared 昵称"});
    let charlie = json!({"username":unique_username(),"password":"rust-test-2026","display_name":"Shared 昵称"});
    let mut accounts = Vec::new();
    for credentials in [&alice, &bob, &charlie] {
        let user = register(&api, credentials.clone()).await;
        accounts.push((
            user["id"].as_u64().unwrap(),
            log_in(&api, credentials.clone()).await,
        ));
    }
    let [
        (alice_id, alice_token),
        (bob_id, bob_token),
        (charlie_id, charlie_token),
    ] = accounts.as_slice()
    else {
        unreachable!("three test accounts were created");
    };
    let alice_path = format!("/api/chat/direct/{}", alice["username"].as_str().unwrap());
    let bob_path = format!("/api/chat/direct/{}", bob["username"].as_str().unwrap());
    let bob_id_path = format!("/api/chat/direct/id/{bob_id}");
    let found = call(
        &api,
        Method::GET,
        "/api/chat/search?q=Shared",
        Some(alice_token),
        None,
    )
    .await;
    let found = read(found, StatusCode::OK).await;
    let matched_users = found["users"].as_array().unwrap();
    assert_eq!(matched_users.len(), 2);
    assert!(matched_users.iter().any(|user| user["id"] == *bob_id));
    assert!(matched_users.iter().any(|user| user["id"] == *charlie_id));
    let exact_search = format!("/api/chat/search?q=%23{bob_id}");
    let exact = call(&api, Method::GET, &exact_search, Some(alice_token), None).await;
    assert_eq!(
        read(exact, StatusCode::OK).await["users"],
        json!([{"id":bob_id,"username":bob["username"],"display_name":"Shared 昵称"}])
    );
    let literal = call(
        &api,
        Method::GET,
        "/api/chat/search?q=%25",
        Some(alice_token),
        None,
    )
    .await;
    assert_eq!(read(literal, StatusCode::OK).await["users"], json!([]));

    let private = call(
        &api,
        Method::POST,
        &bob_id_path,
        Some(alice_token),
        Some(json!({"text":"  你好 🦀\nprivate  "})),
    )
    .await;
    let private = read(private, StatusCode::CREATED).await;
    assert_eq!(private["text"], "你好 🦀\nprivate");
    assert_eq!(private["sender_id"], *alice_id);
    let received = call(&api, Method::GET, &alice_path, Some(bob_token), None).await;
    assert_eq!(
        read(received, StatusCode::OK).await["messages"],
        json!([private])
    );
    let bob_thread = format!("/api/chat/threads/direct/{alice_id}");
    let summary_path = "/api/chat/conversations";
    let summary = call(&api, Method::GET, summary_path, Some(bob_token), None).await;
    let summary = read(summary, StatusCode::OK).await;
    let thread = summary
        .as_array()
        .unwrap()
        .iter()
        .find(|thread| thread["kind"] == "direct")
        .unwrap();
    assert_eq!(thread["id"], *alice_id);
    assert_eq!(thread["preview"], private["text"]);
    assert_eq!(thread["unread"], 1);
    assert_eq!(thread["sent_at"], private["created_at"]);
    let outsider = call(&api, Method::GET, summary_path, Some(charlie_token), None).await;
    assert!(
        read(outsider, StatusCode::OK)
            .await
            .as_array()
            .unwrap()
            .iter()
            .all(|thread| thread["kind"] != "direct")
    );
    let query = format!("{bob_thread}/search?q=private");
    let results = call(&api, Method::GET, &query, Some(bob_token), None).await;
    assert_eq!(
        read(results, StatusCode::OK).await["messages"],
        json!([private])
    );
    let results = call(&api, Method::GET, &query, Some(charlie_token), None).await;
    assert_eq!(read(results, StatusCode::OK).await["messages"], json!([]));
    let context = format!("{bob_thread}/at/{}", private["id"]);
    let result = call(&api, Method::GET, &context, Some(bob_token), None).await;
    assert_eq!(
        read(result, StatusCode::OK).await["messages"],
        json!([private])
    );
    let result = call(&api, Method::GET, &context, Some(charlie_token), None).await;
    assert_eq!(result.status(), StatusCode::NOT_FOUND);
    let read_path = format!("{bob_thread}/read");
    let position = json!({"message_id":private["id"]});
    let result = call(
        &api,
        Method::PUT,
        &read_path,
        Some(charlie_token),
        Some(position.clone()),
    )
    .await;
    assert_eq!(result.status(), StatusCode::NOT_FOUND);
    let result = call(
        &api,
        Method::PUT,
        &read_path,
        Some(bob_token),
        Some(position.clone()),
    )
    .await;
    assert_eq!(result.status(), StatusCode::NO_CONTENT);
    let result = call(
        &api,
        Method::POST,
        "/api/chat/room",
        Some(bob_token),
        Some(json!({"text":"Wrong conversation","reply_to_id":private["id"]})),
    )
    .await;
    assert_eq!(result.status(), StatusCode::BAD_REQUEST);

    let response = call(
        &api,
        Method::POST,
        &alice_path,
        Some(bob_token),
        Some(json!({"text":"Reply", "reply_to_id":private["id"]})),
    )
    .await;
    let reply = read(response, StatusCode::CREATED).await;
    assert_eq!(reply["reply_to_id"], private["id"]);
    assert_eq!(reply["reply_text"], private["text"]);
    assert_eq!(
        reply["reply_sender_display_name"],
        private["sender_display_name"]
    );
    let newer = format!("{alice_path}?after={}", private["id"]);
    let result = call(&api, Method::GET, &newer, Some(bob_token), None).await;
    assert_eq!(
        read(result, StatusCode::OK).await["messages"],
        json!([reply])
    );
    let result = call(
        &api,
        Method::PUT,
        &read_path,
        Some(bob_token),
        Some(json!({"message_id":reply["id"]})),
    )
    .await;
    assert_eq!(result.status(), StatusCode::NO_CONTENT);
    let result = call(
        &api,
        Method::PUT,
        &read_path,
        Some(bob_token),
        Some(position),
    )
    .await;
    assert_eq!(result.status(), StatusCode::NO_CONTENT);
    let stored: u64 = sqlx::query_scalar(
        "SELECT last_read_id FROM chat_read_positions WHERE user_id = ? AND kind = 'direct' AND target_id = ?",
    ).bind(bob_id).bind(alice_id).fetch_one(&pool).await.unwrap();
    assert_eq!(stored, reply["id"].as_u64().unwrap());
    let summary = call(&api, Method::GET, summary_path, Some(bob_token), None).await;
    let summary = read(summary, StatusCode::OK).await;
    let thread = summary
        .as_array()
        .unwrap()
        .iter()
        .find(|thread| thread["kind"] == "direct")
        .unwrap();
    assert_eq!(thread["unread"], 0);
    let contacts = call(
        &api,
        Method::GET,
        "/api/chat/direct",
        Some(alice_token),
        None,
    )
    .await;
    assert_eq!(
        read(contacts, StatusCode::OK).await,
        json!([{"id":bob_id,"username":bob["username"],"display_name":"Shared 昵称","last_message_id":reply["id"]}])
    );
    for path in [&alice_path, &bob_path] {
        let history = call(&api, Method::GET, path, Some(charlie_token), None).await;
        assert_eq!(read(history, StatusCode::OK).await["messages"], json!([]));
    }
    let contacts = call(
        &api,
        Method::GET,
        "/api/chat/direct",
        Some(charlie_token),
        None,
    )
    .await;
    assert_eq!(read(contacts, StatusCode::OK).await, json!([]));

    let room = call(
        &api,
        Method::POST,
        "/api/chat/room",
        Some(bob_token),
        Some(json!({"text":"Public room"})),
    )
    .await;
    let room = read(room, StatusCode::CREATED).await;
    let restarted = app(pool.clone(), 24).await.unwrap();
    let history = call(
        &restarted,
        Method::GET,
        "/api/chat/room",
        Some(charlie_token),
        None,
    )
    .await;
    let history = read(history, StatusCode::OK).await;
    let room_messages = history["messages"].as_array().unwrap();
    assert!(room_messages.contains(&room));
    assert!(!room_messages.contains(&private));
    let history = call(&restarted, Method::GET, &bob_path, Some(alice_token), None).await;
    assert_eq!(
        read(history, StatusCode::OK).await["messages"],
        json!([private, reply])
    );

    for index in 0..50 {
        let response = call(
            &api,
            Method::POST,
            &bob_path,
            Some(alice_token),
            Some(json!({"text":format!("message {index}")})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED);
    }
    let latest = call(&api, Method::GET, &bob_path, Some(alice_token), None).await;
    let latest = read(latest, StatusCode::OK).await;
    assert_eq!(latest["has_more"], true);
    assert_eq!(latest["messages"].as_array().unwrap().len(), 50);
    let older_path = format!("{bob_path}?before={}", latest["messages"][0]["id"]);
    let older = call(&api, Method::GET, &older_path, Some(alice_token), None).await;
    assert_eq!(
        read(older, StatusCode::OK).await,
        json!({"messages":[private,reply],"has_more":false})
    );

    let own = call(&api, Method::GET, &alice_path, Some(alice_token), None).await;
    assert_eq!(own.status(), StatusCode::BAD_REQUEST);
    let empty = call(
        &api,
        Method::POST,
        "/api/chat/room",
        Some(alice_token),
        Some(json!({"text":"   "})),
    )
    .await;
    assert_eq!(empty.status(), StatusCode::BAD_REQUEST);

    let alice_name = alice["username"].as_str().unwrap();
    let bob_name = bob["username"].as_str().unwrap();
    let charlie_name = charlie["username"].as_str().unwrap();
    let friends_path = "/api/chat/friends";
    let friend_request = json!({"user_id": bob_id});
    let sent = call(
        &api,
        Method::POST,
        friends_path,
        Some(alice_token),
        Some(friend_request.clone()),
    )
    .await;
    assert_eq!(sent.status(), StatusCode::NO_CONTENT);
    let crossed = call(
        &api,
        Method::POST,
        friends_path,
        Some(bob_token),
        Some(json!({"username": alice_name})),
    )
    .await;
    assert_eq!(crossed.status(), StatusCode::NO_CONTENT);
    let pending = call(&api, Method::GET, friends_path, Some(bob_token), None).await;
    assert_eq!(
        read(pending, StatusCode::OK).await,
        json!([{"id":alice_id,"username":alice_name,"display_name":alice_name,"status":"incoming"}])
    );
    let accept_path = format!("{friends_path}/{alice_name}/accept");
    let unrelated = call(&api, Method::POST, &accept_path, Some(charlie_token), None).await;
    assert_eq!(unrelated.status(), StatusCode::NOT_FOUND);
    let decline_path = format!("{friends_path}/{alice_name}/decline");
    let declined = call(&api, Method::POST, &decline_path, Some(bob_token), None).await;
    assert_eq!(declined.status(), StatusCode::NO_CONTENT);
    let removed = call(&api, Method::GET, friends_path, Some(alice_token), None).await;
    assert_eq!(read(removed, StatusCode::OK).await, json!([]));
    let resent = call(
        &api,
        Method::POST,
        friends_path,
        Some(alice_token),
        Some(friend_request),
    )
    .await;
    assert_eq!(resent.status(), StatusCode::NO_CONTENT);
    let accepted = call(&api, Method::POST, &accept_path, Some(bob_token), None).await;
    assert_eq!(accepted.status(), StatusCode::NO_CONTENT);
    for (token, id, username, display_name) in [
        (alice_token, bob_id, bob_name, "Shared 昵称"),
        (bob_token, alice_id, alice_name, alice_name),
    ] {
        let confirmed = call(&api, Method::GET, friends_path, Some(token), None).await;
        assert_eq!(
            read(confirmed, StatusCode::OK).await,
            json!([{"id":id,"username":username,"display_name":display_name,"status":"accepted"}])
        );
    }

    let groups_path = "/api/chat/groups";
    let created = call(
        &api,
        Method::POST,
        groups_path,
        Some(alice_token),
        Some(json!({"name":"  周末群聊 🦀  "})),
    )
    .await;
    let group = read(created, StatusCode::CREATED).await;
    assert_eq!(group["name"], "周末群聊 🦀");
    assert_eq!(group["owner_id"], *alice_id);
    let members_path = format!("{groups_path}/{}/members", group["id"]);
    let messages_path = format!("{groups_path}/{}/messages", group["id"]);
    let group_search = format!("/api/chat/search?q=%23{}", group["id"]);
    let hidden_group = call(&api, Method::GET, &group_search, Some(charlie_token), None).await;
    assert_eq!(
        read(hidden_group, StatusCode::OK).await["groups"],
        json!([])
    );
    let content = json!({"text":"Group only"});
    let outsider_read = call(&api, Method::GET, &messages_path, Some(charlie_token), None).await;
    assert_eq!(outsider_read.status(), StatusCode::NOT_FOUND);
    let outsider_post = call(
        &api,
        Method::POST,
        &messages_path,
        Some(charlie_token),
        Some(content.clone()),
    )
    .await;
    assert_eq!(outsider_post.status(), StatusCode::NOT_FOUND);
    for _ in 0..2 {
        let invited = call(
            &api,
            Method::POST,
            &members_path,
            Some(alice_token),
            Some(json!({"user_id":bob_id})),
        )
        .await;
        assert_eq!(invited.status(), StatusCode::NO_CONTENT);
    }
    let outsider_members = call(&api, Method::GET, &members_path, Some(charlie_token), None).await;
    assert_eq!(outsider_members.status(), StatusCode::NOT_FOUND);
    let members = call(&api, Method::GET, &members_path, Some(bob_token), None).await;
    let members = read(members, StatusCode::OK).await;
    assert_eq!(members.as_array().unwrap().len(), 2);
    assert_eq!(members[0]["id"], *alice_id);
    assert_eq!(members[1]["id"], *bob_id);
    let forbidden = call(
        &api,
        Method::POST,
        &members_path,
        Some(bob_token),
        Some(json!({"username":charlie_name})),
    )
    .await;
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    let sent = call(
        &api,
        Method::POST,
        &messages_path,
        Some(bob_token),
        Some(content),
    )
    .await;
    let sent = read(sent, StatusCode::CREATED).await;
    let public = call(&api, Method::GET, "/api/chat/room", Some(alice_token), None).await;
    assert!(
        !read(public, StatusCode::OK).await["messages"]
            .as_array()
            .unwrap()
            .contains(&sent)
    );
    let third = call(
        &api,
        Method::POST,
        &members_path,
        Some(alice_token),
        Some(json!({"username":charlie_name})),
    )
    .await;
    assert_eq!(third.status(), StatusCode::NO_CONTENT);
    for token in [alice_token, bob_token, charlie_token] {
        let listed = call(&api, Method::GET, groups_path, Some(token), None).await;
        assert_eq!(read(listed, StatusCode::OK).await, json!([group]));
        let history = call(&api, Method::GET, &messages_path, Some(token), None).await;
        assert_eq!(
            read(history, StatusCode::OK).await["messages"],
            json!([sent])
        );
    }
    let duplicate = call(
        &api,
        Method::POST,
        groups_path,
        Some(alice_token),
        Some(json!({"name":group["name"]})),
    )
    .await;
    let duplicate = read(duplicate, StatusCode::CREATED).await;
    assert_ne!(group["id"], duplicate["id"]);
    let same_names = call(
        &api,
        Method::GET,
        "/api/chat/search?q=%E5%91%A8%E6%9C%AB",
        Some(alice_token),
        None,
    )
    .await;
    assert_eq!(
        read(same_names, StatusCode::OK).await["groups"],
        json!([duplicate, group])
    );

    let group_path = format!("{groups_path}/{}", group["id"]);
    let owner_path = format!("{group_path}/owner");
    let membership = format!("{group_path}/membership");
    let charlie_member = format!("{members_path}/{charlie_id}");
    let rename = json!({"name":"  新群名  "});
    let response = call(
        &api,
        Method::PATCH,
        &group_path,
        Some(bob_token),
        Some(rename.clone()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = call(
        &api,
        Method::PATCH,
        &group_path,
        Some(alice_token),
        Some(rename),
    )
    .await;
    assert_eq!(read(response, StatusCode::OK).await["name"], "新群名");
    let response = call(&api, Method::DELETE, &membership, Some(alice_token), None).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let response = call(
        &api,
        Method::PUT,
        &owner_path,
        Some(alice_token),
        Some(json!({"user_id":bob_id})),
    )
    .await;
    assert_eq!(read(response, StatusCode::OK).await["owner_id"], *bob_id);
    let response = call(
        &api,
        Method::DELETE,
        &charlie_member,
        Some(alice_token),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = call(&api, Method::DELETE, &charlie_member, Some(bob_token), None).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let response = call(&api, Method::GET, &messages_path, Some(charlie_token), None).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = call(
        &api,
        Method::POST,
        &messages_path,
        Some(charlie_token),
        Some(json!({"text":"removed"})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = call(
        &api,
        Method::PUT,
        &owner_path,
        Some(bob_token),
        Some(json!({"user_id":charlie_id})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = call(&api, Method::DELETE, &membership, Some(alice_token), None).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let response = call(&api, Method::GET, &members_path, Some(bob_token), None).await;
    assert_eq!(read(response, StatusCode::OK).await[0]["id"], *bob_id);

    let key = format!("{:032x}", rand_key());
    let payload = json!({"text":"saved once", "client_message_id":key, "reply_to_id":sent["id"]});
    let (first, second) = tokio::join!(
        call(
            &api,
            Method::POST,
            &messages_path,
            Some(bob_token),
            Some(payload.clone())
        ),
        call(
            &api,
            Method::POST,
            &messages_path,
            Some(bob_token),
            Some(payload.clone())
        ),
    );
    let (created, replayed) = if first.status() == StatusCode::CREATED {
        (first, second)
    } else {
        (second, first)
    };
    let created = read(created, StatusCode::CREATED).await;
    assert_eq!(read(replayed, StatusCode::OK).await, created);
    assert_eq!(created["client_message_id"], key);
    let altered = json!({"text":"different text", "client_message_id":key});
    let response = call(
        &api,
        Method::POST,
        &messages_path,
        Some(bob_token),
        Some(altered.clone()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let response = call(
        &api,
        Method::POST,
        "/api/chat/room",
        Some(bob_token),
        Some(altered),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let response = call(
        &restarted,
        Method::POST,
        &messages_path,
        Some(bob_token),
        Some(payload.clone()),
    )
    .await;
    assert_eq!(read(response, StatusCode::OK).await["id"], created["id"]);
    let history = call(&api, Method::GET, &messages_path, Some(bob_token), None).await;
    assert_eq!(
        read(history, StatusCode::OK).await["messages"],
        json!([sent, created])
    );

    let direct_recall = format!("{bob_thread}/messages/{}/recall", private["id"]);
    let denied = call(&api, Method::POST, &direct_recall, Some(bob_token), None).await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    let thread = format!("/api/chat/threads/group/{}", group["id"]);
    let recall_log = format!("{thread}/recalls?after=0");
    let recall_sent = format!("{thread}/messages/{}/recall", sent["id"]);
    let denied = call(&api, Method::POST, &recall_sent, Some(charlie_token), None).await;
    assert_eq!(denied.status(), StatusCode::NOT_FOUND);
    for _ in 0..2 {
        let recalled = call(&api, Method::POST, &recall_sent, Some(bob_token), None).await;
        assert_eq!(recalled.status(), StatusCode::NO_CONTENT);
    }
    let feed = call(&api, Method::GET, &recall_log, Some(bob_token), None).await;
    let feed = read(feed, StatusCode::OK).await;
    assert_eq!(feed["recalls"].as_array().unwrap().len(), 1);
    assert_eq!(feed["recalls"][0]["message_id"], sent["id"]);
    let inaccessible = call(&api, Method::GET, &recall_log, Some(charlie_token), None).await;
    assert_eq!(inaccessible.status(), StatusCode::NOT_FOUND);
    let history = call(&api, Method::GET, &messages_path, Some(bob_token), None).await;
    let history = read(history, StatusCode::OK).await;
    assert_eq!(history["messages"][0]["text"], "");
    assert_eq!(
        history["messages"][0]["recalled_at"],
        feed["recalls"][0]["recalled_at"]
    );
    assert!(history["messages"][1].get("reply_text").is_none());
    assert_eq!(
        history["messages"][1]["reply_recalled_at"],
        feed["recalls"][0]["recalled_at"]
    );
    let query = format!(
        "{thread}/search?q={}",
        sent["text"].as_str().unwrap().replace(' ', "%20")
    );
    let results = call(&api, Method::GET, &query, Some(bob_token), None).await;
    assert_eq!(read(results, StatusCode::OK).await["messages"], json!([]));
    let recall_latest = format!("{thread}/messages/{}/recall", created["id"]);
    let recalled = call(&api, Method::POST, &recall_latest, Some(bob_token), None).await;
    assert_eq!(recalled.status(), StatusCode::NO_CONTENT);
    let response = call(
        &restarted,
        Method::POST,
        &messages_path,
        Some(bob_token),
        Some(payload),
    )
    .await;
    let replay = read(response, StatusCode::OK).await;
    assert_eq!(replay["id"], created["id"]);
    assert_eq!(replay["text"], "");
    assert!(replay.get("reply_to_id").is_none());
    let summary = call(&api, Method::GET, summary_path, Some(bob_token), None).await;
    let summary = read(summary, StatusCode::OK).await;
    let group_row = summary
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == group["id"] && row["kind"] == "group")
        .unwrap();
    assert_eq!(group_row["last_message_recalled"], true);
    assert!(group_row["preview"].is_null());

    let response = call(
        &api,
        Method::POST,
        &members_path,
        Some(bob_token),
        Some(json!({"user_id":charlie_id})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let mut removal = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM chat_groups WHERE id = ? FOR UPDATE")
        .bind(group["id"].as_u64().unwrap())
        .fetch_one(&mut *removal)
        .await
        .unwrap();
    sqlx::query("DELETE FROM chat_group_members WHERE group_id = ? AND user_id = ?")
        .bind(group["id"].as_u64().unwrap())
        .bind(charlie_id)
        .execute(&mut *removal)
        .await
        .unwrap();
    let reads = [
        messages_path,
        members_path,
        recall_log,
        format!("{thread}/search?q=once"),
        format!("{thread}/at/{}", created["id"]),
    ]
    .into_iter()
    .map(|path| {
        let token = charlie_token.to_string();
        let api = api.clone();
        tokio::spawn(async move {
            call(&api, Method::GET, &path, Some(&token), None)
                .await
                .status()
        })
    })
    .collect::<Vec<_>>();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    removal.commit().await.unwrap();
    for read in reads {
        assert_eq!(read.await.unwrap(), StatusCode::NOT_FOUND);
    }

    sqlx::query("DELETE FROM users WHERE id IN (?, ?, ?)")
        .bind(alice_id)
        .bind(bob_id)
        .bind(charlie_id)
        .execute(&pool)
        .await
        .unwrap();
}

fn rand_key() -> u128 {
    let mut bytes = [0; 16];
    getrandom::getrandom(&mut bytes).unwrap();
    u128::from_be_bytes(bytes)
}

fn test_database_url(variable: &str) -> String {
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    let url = env::var(variable).unwrap_or_else(|_| panic!("{variable} is required"));
    let options: MySqlConnectOptions = url.parse().expect("invalid test database URL");
    assert!(
        options
            .get_database()
            .is_some_and(|database| database.ends_with("_test")),
        "use a dedicated database ending in _test"
    );
    url
}

fn unique_username() -> String {
    let mut bytes = [0; 12];
    getrandom::getrandom(&mut bytes).unwrap();
    format!("test_{}", hex::encode(bytes))
}

fn credentials(username: &str) -> Value {
    json!({"username":username,"password":"rust-test-2026"})
}

async fn register(api: &Router, credentials: Value) -> Value {
    let response = call(
        api,
        Method::POST,
        "/api/auth/register",
        None,
        Some(credentials),
    )
    .await;
    read(response, StatusCode::CREATED).await
}

async fn log_in(api: &Router, credentials: Value) -> String {
    let response = call(
        api,
        Method::POST,
        "/api/auth/login",
        None,
        Some(json!({"username":credentials["username"],"password":credentials["password"]})),
    )
    .await;
    let token = read(response, StatusCode::OK).await;
    assert_eq!(token["expires_in"], 86_400);
    token["access_token"].as_str().unwrap().to_owned()
}

async fn call(
    api: &Router,
    method: Method,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> Response {
    let bearer = token.map(|value| format!("Bearer {value}"));
    let headers = bearer
        .as_ref()
        .map(|value| [("authorization", value.as_str())]);
    call_with_headers(
        api,
        method,
        path,
        headers.as_ref().map_or(&[], |array| &array[..]),
        body,
    )
    .await
}

async fn call_with_headers(
    api: &Router,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Response {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 51000))));
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let body = if let Some(body) = body {
        request = request.header(header::CONTENT_TYPE, "application/json");
        Body::from(body.to_string())
    } else {
        Body::empty()
    };
    api.clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap()
}

async fn read(response: Response, status: StatusCode) -> Value {
    assert_eq!(response.status(), status);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    serde_json::from_slice(&body).unwrap()
}
