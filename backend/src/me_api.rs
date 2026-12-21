//! API de quem entrou com a Conta Kobbo. Autenticação: `Authorization: Bearer <access token>`.
//!
//! GET    /api/me/history          { items: [{ q, t }] } (mais novo primeiro; t em ms)
//! POST   /api/me/history          { q } ou { items: [{ q, t }] } (traz buscas de um aparelho)
//! DELETE /api/me/history?q=...    remove uma busca; sem `q`, apaga tudo

use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use tracing::{debug, error};

use crate::accounts::Identity;
use crate::server::AppState;
use crate::userdata::{MAX_HISTORY, Recent};

pub fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/me/history",
        get(history_get).post(history_post).delete(history_delete),
    )
}

/// RFC 6750: 401 com WWW-Authenticate.
fn unauthorized(error: Option<&str>) -> Response {
    let challenge = match error {
        Some(e) => format!(r#"Bearer realm="kobbo-search", error="{e}""#),
        None => r#"Bearer realm="kobbo-search""#.to_string(),
    };
    let mut r = (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "ok": false, "error": "entre com a Conta Kobbo" })),
    )
        .into_response();
    if let Ok(v) = HeaderValue::from_str(&challenge) {
        r.headers_mut().insert(header::WWW_AUTHENTICATE, v);
    }
    r
}

fn fail(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "ok": false, "error": msg }))).into_response()
}

fn items(list: Vec<Recent>) -> Response {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "items": list })),
    )
        .into_response()
}

async fn who(st: &AppState, headers: &HeaderMap) -> Result<Identity, Response> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("bearer "))
        })
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| unauthorized(None))?;
    st.accounts.verify_access_token(token).await.map_err(|e| {
        debug!("access token recusado: {e:#}");
        unauthorized(Some("invalid_token"))
    })
}

macro_rules! open {
    ($st:expr, $h:expr) => {{
        let who = match who(&$st, &$h).await {
            Ok(w) => w,
            Err(r) => return r,
        };
        let Some(users) = $st.users.clone() else {
            return fail(StatusCode::SERVICE_UNAVAILABLE, "histórico indisponível");
        };
        (who, users)
    }};
}

fn db_error(e: anyhow::Error) -> Response {
    error!("histórico: {e:#}");
    fail(
        StatusCode::INTERNAL_SERVER_ERROR,
        "erro ao gravar o histórico",
    )
}

async fn history_get(State(st): State<AppState>, headers: HeaderMap) -> Response {
    let (who, users) = open!(st, headers);
    match tokio::task::spawn_blocking(move || users.history(&who.sub)).await {
        Ok(Ok(list)) => items(list),
        Ok(Err(e)) => db_error(e),
        Err(e) => db_error(e.into()),
    }
}

#[derive(Deserialize)]
struct PostBody {
    q: Option<String>,
    #[serde(default)]
    items: Vec<Recent>,
}

async fn history_post(
    State(st): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<PostBody>>,
) -> Response {
    let (who, users) = open!(st, headers);
    let Some(Json(b)) = body else {
        return fail(StatusCode::BAD_REQUEST, "corpo JSON inválido");
    };
    let mut add = b.items;
    add.truncate(MAX_HISTORY);
    if let Some(q) = b.q {
        add.push(Recent {
            q,
            t: chrono::Utc::now().timestamp_millis(),
        });
    }
    if add.is_empty() {
        return fail(StatusCode::BAD_REQUEST, "informe q ou items");
    }
    match tokio::task::spawn_blocking(move || users.merge(&who.sub, add)).await {
        Ok(Ok(list)) => items(list),
        Ok(Err(e)) => db_error(e),
        Err(e) => db_error(e.into()),
    }
}

#[derive(Deserialize)]
struct DeleteParams {
    q: Option<String>,
}

async fn history_delete(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(p): Query<DeleteParams>,
) -> Response {
    let (who, users) = open!(st, headers);
    let r = tokio::task::spawn_blocking(move || match p.q {
        Some(q) => users.remove(&who.sub, &q),
        None => users.clear(&who.sub).map(|_| Vec::new()),
    })
    .await;
    match r {
        Ok(Ok(list)) => items(list),
        Ok(Err(e)) => db_error(e),
        Err(e) => db_error(e.into()),
    }
}
