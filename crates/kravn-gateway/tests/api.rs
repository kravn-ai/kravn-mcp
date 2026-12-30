//! La API de punta a punta, sin red: el alta, el ingreso y las sesiones, con sus guardas. Corre en SQLite y,
//! si `KRAVN_TEST_POSTGRES` trae un servidor de pruebas, también en PostgreSQL.

mod common;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, Method, Request, StatusCode};
use common::boot;
use http_body_util::BodyExt;
use kravn_gateway::params;
use serde_json::{json, Value};
use std::net::SocketAddr;
use tower::ServiceExt;

#[tokio::test]
async fn a_new_install_is_set_up_once() {
    for k in boot(&[]).await {
        let before = k.get("/api/bootstrap", "").await;
        assert_eq!(before.body["setupRequired"], true);
        let token = k.setup().await;
        let me = k.get("/api/auth/me", &token).await;
        assert_eq!(me.body["user"]["permissions"], json!(["*"]));
        assert_eq!(me.body["user"]["teams"], json!(["team_platform_admins"]));
        assert_eq!(
            k.get("/api/bootstrap", "").await.body["setupRequired"],
            false
        );
        let body = json!({ "email": "x@b.co", "password": "12345678" });
        let again = k.post("/api/setup", body).await;
        assert_eq!(
            (again.status, again.error()),
            (StatusCode::CONFLICT, "already_initialized")
        );
    }
}

#[tokio::test]
async fn the_admin_can_come_from_the_environment() {
    let vars = [
        ("KRAVN_ADMIN_EMAIL", "Root@B.co"),
        ("KRAVN_ADMIN_PASSWORD", "12345678"),
    ];
    for k in boot(&vars).await {
        assert_eq!(
            k.get("/api/bootstrap", "").await.body["setupRequired"],
            false
        );
        assert_eq!(
            k.login("root@b.co", "12345678").await.status,
            StatusCode::OK
        );
    }
}

#[tokio::test]
async fn a_closed_session_stops_working_at_once() {
    for k in boot(&[]).await {
        let token = k.setup().await;
        let logout = k.call(Method::POST, "/api/auth/logout", &token, None).await;
        assert_eq!(logout.body, json!({ "ok": true }));
        let me = k.get("/api/auth/me", &token).await;
        assert_eq!(
            (me.status, me.error()),
            (StatusCode::UNAUTHORIZED, "token_revoked")
        );
    }
}

#[tokio::test]
async fn refreshing_replaces_the_token() {
    for k in boot(&[]).await {
        let old = k.setup().await;
        let new = k
            .call(Method::POST, "/api/auth/refresh", &old, None)
            .await
            .token();
        assert_eq!(k.get("/api/auth/me", &old).await.error(), "token_revoked");
        assert_eq!(k.get("/api/auth/me", &new).await.status, StatusCode::OK);
    }
}

#[tokio::test]
async fn everyone_sees_and_closes_only_their_own_sessions() {
    for k in boot(&[]).await {
        let ana = k.setup().await;
        k.configure(
            &ana,
            json!({ "auth": { "publicRegistrationEnabled": true } }),
        )
        .await;
        let body = json!({ "email": "beto@b.co", "password": "12345678" });
        let beto = k.post("/api/auth/register", body).await;
        assert_eq!(beto.status, StatusCode::CREATED);
        let beto = beto.token();
        let other = k.login("ana@b.co", "12345678").await.token();

        let mine = k.get("/api/auth/sessions", &ana).await.body;
        let mine = mine["sessions"].as_array().unwrap();
        assert_eq!(mine.len(), 2);
        assert_eq!(mine.iter().filter(|s| s["current"] == true).count(), 1);
        let jti = mine.iter().find(|s| s["current"] == true).unwrap()["jti"]
            .as_str()
            .unwrap();

        let path = format!("/api/auth/sessions/{jti}");
        let foreign = k.call(Method::DELETE, &path, &beto, None).await;
        assert_eq!(
            (foreign.status, foreign.error()),
            (StatusCode::NOT_FOUND, "not_found")
        );

        let closed = k
            .call(Method::POST, "/api/auth/sessions/revoke-others", &ana, None)
            .await;
        assert_eq!(closed.body, json!({ "ok": true, "revoked": 1 }));
        assert_eq!(k.get("/api/auth/me", &other).await.error(), "token_revoked");
        assert_eq!(k.get("/api/auth/me", &ana).await.status, StatusCode::OK);
        assert_eq!(k.get("/api/auth/me", &beto).await.status, StatusCode::OK);

        assert_eq!(
            k.call(Method::DELETE, &path, &ana, None).await.status,
            StatusCode::OK
        );
        assert_eq!(k.get("/api/auth/me", &ana).await.error(), "token_revoked");
    }
}

#[tokio::test]
async fn a_consumer_does_not_enter_the_console() {
    for k in boot(&[]).await {
        let ana = k.setup().await;
        k.configure(
            &ana,
            json!({ "auth": { "publicRegistrationEnabled": true } }),
        )
        .await;
        let body = json!({ "email": "beto@b.co", "password": "12345678" });
        let beto = k.post("/api/auth/register", body).await.token();
        for method in [Method::GET, Method::PUT] {
            let answer = k
                .call(method, "/api/settings", &beto, Some(json!({})))
                .await;
            assert_eq!(
                (answer.status, answer.error()),
                (StatusCode::FORBIDDEN, "not_platform_admin")
            );
        }
        assert_eq!(k.get("/api/settings", "").await.error(), "invalid_token");
        let none = k.send(Method::GET, "/api/settings", &[], None).await;
        assert_eq!(none.error(), "unauthenticated");
    }
}

#[tokio::test]
async fn a_disabled_account_is_out_even_with_a_valid_token() {
    for k in boot(&[]).await {
        let token = k.setup().await;
        k.app
            .db
            .run("UPDATE users SET disabled = 1", &[])
            .await
            .unwrap();
        let me = k.get("/api/auth/me", &token).await;
        assert_eq!(
            (me.status, me.error()),
            (StatusCode::FORBIDDEN, "account_disabled")
        );
        k.app.db.run("DELETE FROM users", &[]).await.unwrap();
        assert_eq!(k.get("/api/auth/me", &token).await.error(), "unknown_user");
    }
}

#[tokio::test]
async fn an_idle_session_expires_and_stays_closed() {
    for k in boot(&[]).await {
        let token = k.setup().await;
        k.configure(&token, json!({ "auth": { "idleTimeoutMinutes": 5 } }))
            .await;
        let old = "2020-01-01T00:00:00.000Z";
        k.app
            .db
            .run("UPDATE sessions SET last_seen_at = ?", params![old])
            .await
            .unwrap();
        assert_eq!(k.get("/api/auth/me", &token).await.error(), "session_idle");
        assert_eq!(k.get("/api/auth/me", &token).await.error(), "token_revoked");
    }
}

#[tokio::test]
async fn guessing_passwords_is_stopped_without_locking_the_owner_out() {
    for k in boot(&[]).await {
        let token = k.setup().await;
        k.configure(
            &token,
            json!({ "auth": { "loginRateLimit": { "maxAttempts": 3 } } }),
        )
        .await;
        let from = |ip: &'static str, password: &'static str| {
            let body = json!({ "email": "ana@b.co", "password": password });
            let k = &k;
            async move {
                k.send(
                    Method::POST,
                    "/api/auth/login",
                    &[("x-forwarded-for", ip)],
                    Some(body),
                )
                .await
            }
        };
        assert_eq!(from("6.6.6.6", "mala").await.error(), "invalid_credentials");
        assert_eq!(from("6.6.6.6", "mala").await.error(), "invalid_credentials");
        let blocked = from("6.6.6.6", "mala").await;
        assert_eq!(blocked.status, StatusCode::TOO_MANY_REQUESTS);
        assert!(blocked.headers.contains_key(header::RETRY_AFTER));
        // Esa IP ya no puede ni con la contraseña correcta; la dueña, desde otra, sí.
        assert_eq!(
            from("6.6.6.6", "12345678").await.error(),
            "too_many_attempts"
        );
        assert_eq!(from("7.7.7.7", "12345678").await.status, StatusCode::OK);
    }
}

#[tokio::test]
async fn hanging_up_does_not_hide_a_failed_attempt() {
    for k in boot(&[]).await {
        let token = k.setup().await;
        k.configure(
            &token,
            json!({ "auth": { "loginRateLimit": { "maxAttempts": 3 } } }),
        )
        .await;
        for _ in 0..3 {
            // Se abandona apenas empieza, como quien corta la conexión.
            let attempt = k.login("ana@b.co", "mala");
            let _ = tokio::time::timeout(std::time::Duration::from_micros(1), attempt).await;
        }
        let blocked = async {
            while k.app.logins.blocked_for("ip:10.0.0.1", 3).await.is_none() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        };
        let limit = std::time::Duration::from_secs(10);
        tokio::time::timeout(limit, blocked)
            .await
            .expect("los intentos se contaron");
        assert_eq!(
            k.login("ana@b.co", "mala").await.error(),
            "too_many_attempts"
        );
    }
}

#[tokio::test]
async fn a_strange_byte_does_not_hide_the_client_ip() {
    for k in boot(&[]).await {
        k.setup().await;
        let mut req = Request::post("/api/auth/login")
            .header(
                "x-forwarded-for",
                header::HeaderValue::from_bytes(b"\x80, 6.6.6.6").unwrap(),
            )
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"email":"ana@b.co","password":"mala"}"#))
            .unwrap();
        let peer: SocketAddr = "10.0.0.1:5000".parse().unwrap();
        req.extensions_mut().insert(ConnectInfo(peer));
        k.routes.clone().oneshot(req).await.unwrap();
        assert!(k.app.logins.blocked_for("ip:6.6.6.6", 1).await.is_some());
        assert!(k.app.logins.blocked_for("ip:10.0.0.1", 1).await.is_none());
    }
}

#[tokio::test]
async fn passwords_cannot_be_turned_off_without_another_way_in() {
    for k in boot(&[]).await {
        let token = k.setup().await;
        let patch = json!({ "auth": { "passwordLoginEnabled": false } });
        let answer = k
            .call(Method::PUT, "/api/settings", &token, Some(patch))
            .await;
        assert_eq!(
            (answer.status, answer.error()),
            (StatusCode::BAD_REQUEST, "passwordless_lockout")
        );
        assert_eq!(
            k.get("/api/bootstrap", "").await.body["passwordLoginEnabled"],
            true
        );
    }
}

#[tokio::test]
async fn an_sso_admin_email_cannot_be_registered_with_a_password() {
    use kravn_gateway::db::settings::{write, Document};
    for k in boot(&[]).await {
        let token = k.setup().await;
        k.configure(
            &token,
            json!({ "auth": { "publicRegistrationEnabled": true } }),
        )
        .await;
        write(
            &k.app.db,
            Document::Auth,
            r#"{"adminEmails":["jefa@b.co"]}"#,
        )
        .await
        .unwrap();
        let body = json!({ "email": "Jefa@B.co", "password": "12345678" });
        assert_eq!(
            k.post("/api/auth/register", body).await.error(),
            "reserved_email"
        );
    }
}

#[tokio::test]
async fn a_cookie_session_needs_the_csrf_value_to_change_things() {
    for k in boot(&[]).await {
        let token = k.setup().await;
        let cookie = format!("kravn_token={token}; kravn_csrf=abc");
        let read = k
            .send(Method::GET, "/api/auth/me", &[("cookie", &cookie)], None)
            .await;
        assert_eq!(read.status, StatusCode::OK);
        for headers in [
            vec![("cookie", cookie.as_str())],
            vec![("cookie", cookie.as_str()), ("x-csrf-token", "otro")],
        ] {
            let answer = k
                .send(Method::POST, "/api/auth/logout", &headers, None)
                .await;
            assert_eq!(
                (answer.status, answer.error()),
                (StatusCode::FORBIDDEN, "csrf")
            );
        }
        let headers = [("cookie", cookie.as_str()), ("x-csrf-token", "abc")];
        let answer = k
            .send(Method::POST, "/api/auth/logout", &headers, None)
            .await;
        assert_eq!(answer.status, StatusCode::OK);
    }
}

#[tokio::test]
async fn scoped_tokens_do_not_open_the_control_api() {
    use kravn_gateway::auth::jwt::{Scope, Subject};
    for k in boot(&[]).await {
        k.setup().await;
        for scope in [Scope::Mcp, Scope::Handoff] {
            let subject = Subject {
                user_id: "u",
                email: "ana@b.co",
                role: "admin",
            };
            let (token, _) = k
                .app
                .jwt
                .sign(subject, Some(scope), time::Duration::HOUR)
                .unwrap();
            let answer = k.get("/api/auth/me", &token).await;
            assert_eq!(
                (answer.status, answer.error()),
                (StatusCode::FORBIDDEN, "wrong_scope")
            );
        }
    }
}

#[tokio::test]
async fn when_the_database_fails_the_door_stays_closed() {
    for k in boot(&[]).await {
        let token = k.setup().await;
        k.app.db.close().await;
        assert_eq!(
            k.get("/api/auth/me", &token).await.status,
            StatusCode::UNAUTHORIZED
        );
        let answer = k.login("ana@b.co", "12345678").await;
        assert_eq!(
            (answer.status, answer.error()),
            (StatusCode::INTERNAL_SERVER_ERROR, "internal")
        );
    }
}

#[tokio::test]
async fn the_chat_role_does_not_serve_the_console() {
    for k in boot(&[("KRAVN_ROLE", "chat")]).await {
        let token = k.setup().await;
        assert_eq!(
            k.get("/api/settings", &token).await.status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(k.get("/", "").await.error(), "not_found");
    }
}

#[tokio::test]
async fn every_answer_carries_the_security_headers() {
    for k in boot(&[]).await {
        for path in ["/healthz", "/api/no-existe", "/api/auth/me"] {
            let answer = k.send(Method::GET, path, &[], None).await;
            assert_eq!(answer.headers["x-frame-options"], "DENY", "{path}");
            assert_eq!(answer.headers["vary"], "Origin", "{path}");
            assert!(answer.headers.contains_key("content-security-policy"));
        }
    }
}

#[tokio::test]
async fn only_the_configured_sites_can_read_the_api_from_a_browser() {
    let vars = [("KRAVN_CLIENT_URL", "https://chat.example")];
    for k in boot(&vars).await {
        let from = |origin: &'static str| {
            let k = &k;
            async move {
                k.send(Method::GET, "/healthz", &[("origin", origin)], None)
                    .await
            }
        };
        let own = from("https://chat.example").await;
        assert_eq!(
            own.headers["access-control-allow-origin"],
            "https://chat.example"
        );
        for foreign in ["https://evil.example", "https://chat.example.evil", "null"] {
            let answer = from(foreign).await;
            assert!(
                !answer.headers.contains_key("access-control-allow-origin"),
                "{foreign}"
            );
        }
        let headers = [
            ("origin", "https://chat.example"),
            ("access-control-request-method", "PUT"),
            ("access-control-request-headers", "authorization"),
        ];
        let preflight = k
            .send(Method::OPTIONS, "/api/settings", &headers, None)
            .await;
        assert_eq!(preflight.status, StatusCode::NO_CONTENT);
        assert_eq!(
            preflight.headers["access-control-allow-headers"],
            "authorization"
        );
    }
}

#[tokio::test]
async fn kravn_never_runs_out_of_admins() {
    for k in boot(&[]).await {
        let ana = k.setup().await;
        let (beto, _) = k.account(&ana, "beto@b.co", "admin").await;
        let me = k.get("/api/auth/me", &ana).await.body["user"]["id"].clone();
        let me = format!("/api/users/{}", me.as_str().unwrap());
        let off = Some(json!({ "disabled": true }));
        let beto = format!("/api/users/{beto}");
        k.call(Method::PATCH, &beto, &ana, off).await;
        // Queda otro administrador, pero deshabilitado: no puede entrar, así que no cuenta.
        let demote = Some(json!({ "role": "viewer" }));
        let answer = k.call(Method::PATCH, &me, &ana, demote.clone()).await;
        assert_eq!(answer.error(), "last_admin");

        let on = Some(json!({ "disabled": false }));
        assert_eq!(k.call(Method::PATCH, &beto, &ana, on).await.status, 200);
        let beto_token = k.login("beto@b.co", "12345678").await.token();
        // Los dos se degradan entre sí a la vez: solo uno puede lograrlo.
        let (a, b) = tokio::join!(
            k.call(Method::PATCH, &beto, &ana, demote.clone()),
            k.call(Method::PATCH, &me, &beto_token, demote),
        );
        let done = [&a, &b].iter().filter(|r| r.status == 200).count();
        assert_eq!(done, 1, "{} {}", a.body, b.body);
    }
}

#[tokio::test]
async fn an_account_change_applies_at_once() {
    for k in boot(&[]).await {
        let ana = k.setup().await;
        let (id, token) = k.account(&ana, "beto@b.co", "viewer").await;
        let path = format!("/api/users/{id}");
        assert_eq!(k.get("/api/settings", &token).await.status, 403);
        let up = Some(json!({ "role": "admin" }));
        let answer = k.call(Method::PATCH, &path, &ana, up).await;
        assert!(!answer.body.to_string().contains("scrypt"));
        assert_eq!(k.get("/api/settings", &token).await.status, 200);
        let down = Some(json!({ "role": "editor" }));
        k.call(Method::PATCH, &path, &ana, down).await;
        assert_eq!(k.get("/api/settings", &token).await.status, 403);
        let password = Some(json!({ "password": "otra-clave" }));
        k.call(Method::PATCH, &path, &ana, password).await;
        assert_eq!(k.login("beto@b.co", "12345678").await.status, 401);
        assert_eq!(k.login("beto@b.co", "otra-clave").await.status, 200);
        assert_eq!(k.call(Method::DELETE, &path, &ana, None).await.status, 204);
        assert_eq!(k.get("/api/auth/me", &token).await.status, 401);
    }
}

#[tokio::test]
async fn a_team_gets_only_the_tools_it_was_given() {
    for k in boot(&[]).await {
        let ana = k.setup().await;
        let team = Some(json!({ "name": "Datos" }));
        let team = k.call(Method::POST, "/api/teams", &ana, team).await;
        let id = team.body["team"]["id"].as_str().unwrap().to_owned();
        let at = "2026-01-01T00:00:00.000Z";
        k.app.db.run(
            "INSERT INTO virtual_servers (id, name, slug, description, tool_ids, resource_ids, prompt_ids, access,
               allowed_roles, allowed_teams, enabled, created_at, updated_at) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params!["e1", "Uno", "uno", "", "[\"t1\",\"t2\"]", "[]", "[]", "public", "[]", "[]", 1i64, at, at],
        ).await.unwrap();
        let path = format!("/api/teams/{id}/servers/e1");
        let give = |body: Value| k.call(Method::PUT, &path, &ana, Some(body));

        let some = give(json!({ "granted": true, "toolIds": ["t1", "ajena"] })).await;
        let server = &some.body["server"];
        assert_eq!(server["toolIds"], json!(["t1"]), "{}", some.body);
        assert_eq!(
            (&server["access"], &server["allTools"]),
            (&json!("restricted"), &json!(false))
        );
        // Elegir solo herramientas ajenas no puede terminar en "todas".
        let none = give(json!({ "granted": true, "toolIds": ["ajena"] })).await;
        assert_eq!(none.error(), "invalid_tools");
        let list = k.get(&format!("/api/teams/{id}/servers"), &ana).await;
        assert_eq!(list.body["servers"][0]["toolIds"], json!(["t1"]));

        let all = give(json!({ "granted": true })).await;
        assert_eq!(all.body["server"]["allTools"], true);
        k.call(Method::DELETE, &format!("/api/teams/{id}"), &ana, None)
            .await;
        let row = k
            .app
            .db
            .get("SELECT allowed_teams FROM virtual_servers", &[])
            .await
            .unwrap();
        assert_eq!(row.unwrap().text("allowed_teams").unwrap(), "[]");
    }
}

#[tokio::test]
async fn every_change_is_recorded_without_its_secrets() {
    for k in boot(&[]).await {
        let ana = k.setup().await;
        k.account(&ana, "beto@b.co", "viewer").await;
        let long = "9".repeat(500);
        let auth = format!("Bearer {ana}");
        let headers = [("authorization", auth.as_str()), ("x-forwarded-for", &long)];
        k.send(Method::DELETE, "/api/teams/nada", &headers, None)
            .await;
        k.post("/api/users", json!({ "email": "z@b.co" })).await;

        let found = k.get("/api/audit", &ana).await;
        let events = found.body["events"].as_array().unwrap();
        let actions: Vec<_> = events
            .iter()
            .map(|e| e["action"].as_str().unwrap())
            .collect();
        // Ni el alta, ni los ingresos, ni el pedido sin sesión.
        assert_eq!(actions, ["DELETE /api/teams/nada", "POST /api/users"]);
        assert_eq!(events[1]["actorEmail"], "ana@b.co");
        let details = events[1]["details"].as_str().unwrap();
        assert!(
            details.contains("beto@b.co") && !details.contains("12345678"),
            "{details}"
        );
        let verified = k.call(Method::POST, "/api/audit/verify", &ana, None).await;
        assert_eq!(
            verified.body,
            json!({ "ok": true, "checked": 2, "total": 2 })
        );
    }
}

#[tokio::test]
async fn the_live_log_opens_once_with_its_own_ticket() {
    use kravn_gateway::logstore::Level;
    for k in boot(&[]).await {
        let ana = k.setup().await;
        k.app.logs.add(Level::Info, "antes", None);
        let ticket = k
            .call(Method::POST, "/api/logs/stream-ticket", &ana, None)
            .await;
        let ticket = ticket.body["ticket"].as_str().unwrap().to_owned();
        // El pase no sirve como sesión, ni la sesión como pase.
        assert_eq!(k.get("/api/auth/me", &ticket).await.status, 403);
        let path = format!("/api/logs/stream?ticket={ana}");
        assert_eq!(k.get(&path, "").await.status, 401);

        let path = format!("/api/logs/stream?ticket={ticket}");
        let req = Request::get(&path).body(Body::empty()).unwrap();
        let res = k.routes.clone().oneshot(req).await.unwrap();
        assert_eq!(res.headers()["content-type"], "text/event-stream");
        k.app.logs.add(Level::Warn, "después", None);
        let mut text = String::new();
        let mut body = res.into_body();
        while let Some(Ok(frame)) = body.frame().await {
            text += std::str::from_utf8(frame.data_ref().unwrap()).unwrap();
            if text.contains("después") {
                // Al apagar, la transmisión termina sola.
                k.app.stopping.cancel();
            }
        }
        assert!(
            text.starts_with("data: {") && text.contains("antes"),
            "{text}"
        );
        assert_eq!(k.get(&path, "").await.status, 401);
    }
}

#[tokio::test]
async fn the_record_shows_what_happened_and_never_a_password() {
    for k in boot(&[]).await {
        let ana = k.setup().await;
        let (id, token) = k.account(&ana, "beto@b.co", "viewer").await;
        let auth = format!("Bearer {ana}");
        // Un JSON mandado con otro tipo: los campos no se reconocen, así que no se guarda nada de él.
        for kind in ["text/plain", "application/x-www-form-urlencoded"] {
            let mut req = Request::post("/api/users").header("authorization", &auth);
            req = req.header("content-type", kind);
            let body = Body::from(r#"{"email":"x@b.co","password":"secreta-123"}"#);
            let mut req = req.body(body).unwrap();
            let peer: SocketAddr = "10.0.0.1:5000".parse().unwrap();
            req.extensions_mut().insert(ConnectInfo(peer));
            let res = k.routes.clone().oneshot(req).await.unwrap();
            assert_eq!(res.status(), 400);
        }
        // Sin permiso, solo se anota que se intentó.
        let big = Some(json!({ "relleno": "x".repeat(1000) }));
        k.call(Method::DELETE, "/api/users/x", &token, big).await;
        // El id escrito de otra forma se encuentra igual.
        let odd: String = id.bytes().map(|b| format!("%{b:02x}")).collect();
        k.call(Method::DELETE, &format!("/api/users/{odd}"), &ana, None)
            .await;

        let all = k.get("/api/audit", &ana).await.body.to_string();
        assert!(
            !all.contains("secreta-123") && !all.contains("xxxx"),
            "{all}"
        );
        let found = k.get(&format!("/api/audit?resource={id}"), &ana).await;
        assert_eq!(found.body["total"], 1);
        assert_eq!(
            found.body["events"][0]["action"],
            format!("DELETE /api/users/{id}")
        );
        let edge = "/api/audit?from=9999-12-31T23:59:59-23:59";
        assert_eq!(k.get(edge, &ana).await.status, 200);
    }
}

#[tokio::test]
async fn a_new_password_closes_the_open_sessions() {
    for k in boot(&[]).await {
        let ana = k.setup().await;
        let (id, token) = k.account(&ana, "beto@b.co", "admin").await;
        let own = k.login("beto@b.co", "12345678").await.token();
        let path = format!("/api/users/{id}");
        let body = Some(json!({ "password": "otra-clave" }));
        // La cambia el dueño: sigue adentro donde la cambió, y en ningún otro lado.
        assert_eq!(
            k.call(Method::PATCH, &path, &own, body.clone())
                .await
                .status,
            200
        );
        assert_eq!(k.get("/api/auth/me", &own).await.status, 200);
        assert_eq!(k.get("/api/auth/me", &token).await.status, 401);
        assert_eq!(k.call(Method::PATCH, &path, &ana, body).await.status, 200);
        assert_eq!(k.get("/api/auth/me", &own).await.status, 401);
    }
}
