//! REST endpoints for multi-agent roundtable discussions.

use super::{ApiResult, GatewayState};
use crate::db::discussions::{AgentDiscussion, DiscussionTurn};
use crate::discussions::{DiscussionDetail, StartDiscussionRequest};
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use om_core::auth::{Action, Principal};
use serde::{Deserialize, Serialize};

pub(super) fn router() -> Router<GatewayState> {
    Router::new()
        .route("/team/discussions", get(list).post(start))
        .route("/team/discussions/{id}", get(detail))
        .route("/team/discussions/{id}/interject", post(interject))
        .route("/team/discussions/{id}/stop", post(stop))
        .route("/team/discussions/{id}/continue", post(continue_rounds))
}

#[derive(Deserialize, Default)]
struct ListDiscussionsQuery {
    room_id: Option<String>,
}

#[derive(Serialize)]
struct ListDiscussionsResponse {
    discussions: Vec<AgentDiscussion>,
}

#[derive(Deserialize)]
struct InterjectRequest {
    text: String,
}

#[derive(Deserialize, Default)]
struct ContinueDiscussionRequest {
    #[serde(default)]
    extra_rounds: Option<u32>,
}

async fn list(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Query(query): Query<ListDiscussionsQuery>,
) -> ApiResult<Json<ListDiscussionsResponse>> {
    gw.auth.require(&p, Action::ViewSessions)?;
    let room_id = query
        .room_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let discussions = gw.discussions.list(&p, room_id).await?;
    Ok(Json(ListDiscussionsResponse { discussions }))
}

async fn start(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Json(req): Json<StartDiscussionRequest>,
) -> ApiResult<(StatusCode, Json<AgentDiscussion>)> {
    gw.auth.require(&p, Action::PromptSession)?;
    let created = gw.discussions.start_discussion(&p, req).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn detail(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<DiscussionDetail>> {
    gw.auth.require(&p, Action::ViewSessions)?;
    Ok(Json(gw.discussions.get_detail(&p, &id).await?))
}

async fn interject(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(req): Json<InterjectRequest>,
) -> ApiResult<(StatusCode, Json<DiscussionTurn>)> {
    gw.auth.require(&p, Action::PromptSession)?;
    let turn = gw.discussions.interject(&p, &id, &req.text).await?;
    Ok((StatusCode::CREATED, Json(turn)))
}

async fn stop(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<AgentDiscussion>> {
    gw.auth.require(&p, Action::PromptSession)?;
    Ok(Json(gw.discussions.stop(&p, &id).await?))
}

async fn continue_rounds(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(req): Json<ContinueDiscussionRequest>,
) -> ApiResult<Json<AgentDiscussion>> {
    gw.auth.require(&p, Action::PromptSession)?;
    let extra = req.extra_rounds.unwrap_or(1);
    Ok(Json(gw.discussions.continue_rounds(&p, &id, extra).await?))
}
