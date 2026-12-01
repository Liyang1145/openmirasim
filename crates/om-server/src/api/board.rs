//! REST endpoints for the interactive Team Kanban Board (`/api/v1/team/board/*`).

use super::{ApiResult, GatewayState};
use crate::db::board::{BoardCard, CreateBoardCard, MoveBoardCard, UpdateBoardCard};
use crate::orchestrator::Orchestrator;
use crate::team::TeamService;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use om_core::auth::{Action, Principal};
use om_core::content::Prompt;
use om_core::event::EventPayload;
use om_core::ids::{MemberId, SessionId};
use om_core::queue::SubmitMode;
use om_core::sandbox::SandboxMode;
use om_core::session::{SessionConfig, SessionStatus};
use om_core::session_sharing::ScopedSessionAccess;
use om_core::team::TeamAssistant;
use om_core::{CoreError, CoreResult};
use serde::{Deserialize, Serialize};
use std::time::Duration;

const MAX_DELEGATE_PROMPT_CHARS: usize = 16_000;
const INLINE_READY_WAIT: Duration = Duration::from_millis(1_500);
const BACKGROUND_READY_WAIT: Duration = Duration::from_secs(30);

/// Mounts all `/team/board/*` routes onto the authenticated `/api/v1` router.
pub(super) fn router() -> Router<GatewayState> {
    Router::new()
        .route("/team/board/cards", get(list_cards).post(create_card))
        .route(
            "/team/board/cards/{id}",
            patch(update_card).delete(delete_card),
        )
        .route("/team/board/cards/{id}/move", post(move_card))
        .route("/team/board/cards/{id}/delegate", post(delegate_card))
}

#[derive(Debug, Serialize)]
struct ListBoardCardsResponse {
    cards: Vec<BoardCard>,
}

#[derive(Debug, Default, Deserialize)]
struct DelegateBoardCardRequest {
    #[serde(default)]
    assistant_id: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
}

#[derive(Debug, Serialize)]
struct DelegateBoardCardResponse {
    card: BoardCard,
    session_id: String,
}

async fn validate_card_references(
    gw: &GatewayState,
    principal: &Principal,
    assignee_member_id: Option<&str>,
    assignee_assistant_id: Option<&str>,
    session_id: Option<&str>,
) -> CoreResult<()> {
    let db = gw.team.db();
    if let Some(member_id) = assignee_member_id.map(str::trim).filter(|s| !s.is_empty()) {
        let member = db.get_member(&MemberId::from(member_id)).await?;
        if member.space_id != principal.space_id || !member.is_active() {
            return Err(CoreError::InvalidInput(
                "指派成员不属于当前空间或已停用".into(),
            ));
        }
    }
    if let Some(assistant_id) = assignee_assistant_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (roster, _) = db.team_roster(&principal.space_id).await?;
        if !roster.iter().any(|a| a.id == assistant_id) {
            return Err(CoreError::NotFound("assistant".into()));
        }
    }
    if let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
        let sid = SessionId::from(sid);
        db.visible_session(&sid, principal).await?;
        if db.session_access(&sid, principal).await?.private {
            return Err(CoreError::Forbidden(
                "私有会话不能关联到空间看板卡片".into(),
            ));
        }
    }
    Ok(())
}

async fn list_cards(
    State(gw): State<GatewayState>,
    Extension(principal): Extension<Principal>,
) -> ApiResult<Json<ListBoardCardsResponse>> {
    gw.auth.require(&principal, Action::ViewSessions)?;
    gw.team.ready().await?;
    let cards = gw.team.db().list_board_cards(&principal.space_id).await?;
    Ok(Json(ListBoardCardsResponse { cards }))
}

async fn create_card(
    State(gw): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    Json(body): Json<CreateBoardCard>,
) -> ApiResult<(StatusCode, Json<BoardCard>)> {
    gw.auth.require(&principal, Action::PromptSession)?;
    gw.team.ready().await?;
    validate_card_references(
        &gw,
        &principal,
        body.assignee_member_id.as_deref(),
        body.assignee_assistant_id.as_deref(),
        body.session_id.as_deref(),
    )
    .await?;
    let card = gw
        .team
        .db()
        .create_board_card(&principal.space_id, &principal.member_id, body)
        .await?;
    gw.team.notify();
    Ok((StatusCode::CREATED, Json(card)))
}

async fn update_card(
    State(gw): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<UpdateBoardCard>,
) -> ApiResult<Json<BoardCard>> {
    gw.auth.require(&principal, Action::PromptSession)?;
    gw.team.ready().await?;
    let member_id = body.assignee_member_id.as_ref().and_then(Option::as_deref);
    let assistant_id = body
        .assignee_assistant_id
        .as_ref()
        .and_then(Option::as_deref);
    let session_id = body.session_id.as_ref().and_then(Option::as_deref);
    validate_card_references(&gw, &principal, member_id, assistant_id, session_id).await?;
    let card = gw
        .team
        .db()
        .update_board_card(&principal.space_id, &id, body)
        .await?;
    gw.team.notify();
    Ok(Json(card))
}

async fn move_card(
    State(gw): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<MoveBoardCard>,
) -> ApiResult<Json<BoardCard>> {
    gw.auth.require(&principal, Action::PromptSession)?;
    gw.team.ready().await?;
    let card = gw
        .team
        .db()
        .move_board_card(&principal.space_id, &id, body.column, body.position)
        .await?;
    gw.team.notify();
    Ok(Json(card))
}

async fn delete_card(
    State(gw): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    gw.auth.require(&principal, Action::PromptSession)?;
    gw.team.ready().await?;
    let card = gw
        .team
        .db()
        .get_board_card(&principal.space_id, &id)
        .await?;
    if card.created_by != principal.member_id.as_str() && !principal.can(Action::ManageMembers) {
        return Err(CoreError::Forbidden("仅卡片创建者或空间管理员可以删除此卡片".into()).into());
    }
    gw.team
        .db()
        .delete_board_card(&principal.space_id, &id)
        .await?;
    gw.team.notify();
    Ok(StatusCode::NO_CONTENT)
}

async fn delegate_card(
    State(gw): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<DelegateBoardCardRequest>,
) -> ApiResult<Json<DelegateBoardCardResponse>> {
    gw.auth.require(&principal, Action::PromptSession)?;
    gw.team.ready().await?;

    let extra_prompt = body
        .prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(prompt) = extra_prompt
        && prompt.chars().take(MAX_DELEGATE_PROMPT_CHARS + 1).count() > MAX_DELEGATE_PROMPT_CHARS
    {
        return Err(CoreError::InvalidInput(format!(
            "补充指令最多 {MAX_DELEGATE_PROMPT_CHARS} 个字符"
        ))
        .into());
    }

    let db = gw.team.db();
    let card = db.get_board_card(&principal.space_id, &id).await?;
    let (roster, coordinator_id) = db.team_roster(&principal.space_id).await?;
    let requested_assistant_id = body
        .assistant_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(card.assignee_assistant_id.as_deref());

    let assistant = if let Some(aid) = requested_assistant_id {
        roster
            .into_iter()
            .find(|a| a.id == aid)
            .ok_or_else(|| CoreError::NotFound("assistant".into()))?
    } else {
        let fallback = coordinator_id
            .as_deref()
            .and_then(|cid| roster.iter().find(|a| a.id == cid).cloned())
            .or_else(|| roster.into_iter().next());
        fallback
            .ok_or_else(|| CoreError::InvalidInput("请先在空间助手中配置可用的 AI 助手".into()))?
    };

    db.team_require_requester(&principal.space_id, &principal.member_id)
        .await?;
    gw.app
        .orchestrator
        .registry()
        .require_for_space(&assistant.harness_id, &principal.space_id)?;

    let session_title: String = format!("看板 · {}", card.title).chars().take(120).collect();
    let config = build_assistant_session_config(&gw.app.orchestrator, &assistant, &session_title)?;
    let session = gw
        .app
        .orchestrator
        .create_scoped_session(
            principal.space_id.clone(),
            config,
            principal.member_id.clone(),
            ScopedSessionAccess {
                private: false,
                shared: false,
                requester_approvals_only: true,
            },
        )
        .await?;

    let updated_card = db
        .bind_board_card_delegation(&principal.space_id, &id, &assistant.id, &session.id)
        .await?;
    gw.team.notify();

    let prompt_text = build_delegation_prompt(&card, &assistant, extra_prompt);
    dispatch_delegated_prompt(
        gw.app.orchestrator.clone(),
        gw.team.clone(),
        session.id.clone(),
        principal.member_id.clone(),
        prompt_text,
    )
    .await;

    Ok(Json(DelegateBoardCardResponse {
        card: updated_card,
        session_id: session.id.to_string(),
    }))
}

fn build_assistant_session_config(
    orchestrator: &Orchestrator,
    assistant: &TeamAssistant,
    title: &str,
) -> CoreResult<SessionConfig> {
    // Always prefer Bubblewrap when configured so Team assistants cannot escape into
    // the host even if `allow_direct_sandbox` is also enabled.
    let sandbox = if orchestrator.has_bwrap_sandbox() {
        SandboxMode::Bwrap
    } else if orchestrator.allow_direct_sandbox() {
        SandboxMode::Direct
    } else {
        SandboxMode::Bwrap
    };
    // Never use OM_DATA_DIR (where SQLite and credentials live) as a session cwd.
    let cwd = if sandbox == SandboxMode::Bwrap || orchestrator.workspaces().is_some() {
        String::new()
    } else {
        let scratch = std::env::temp_dir().join("openmirasim-team-scratch");
        std::fs::create_dir_all(&scratch)?;
        std::path::absolute(&scratch)?
            .to_string_lossy()
            .into_owned()
    };
    Ok(SessionConfig {
        harness_id: assistant.harness_id.clone(),
        cwd,
        workspace_id: assistant.workspace_id.clone(),
        model: assistant.model.clone(),
        sandbox,
        title: Some(title.to_owned()),
    })
}

fn build_delegation_prompt(
    card: &BoardCard,
    assistant: &TeamAssistant,
    extra_prompt: Option<&str>,
) -> String {
    let mut sections = Vec::new();
    let instructions = assistant.instructions.trim();
    if !instructions.is_empty() {
        sections.push(format!("助手职责与工作约定\n{instructions}"));
    }
    let title = &card.title;
    let priority = card.priority.label();
    let mut header = format!("看板任务：{title}\n优先级：{priority}");
    if !card.labels.is_empty() {
        header.push_str("\n标签：");
        header.push_str(&card.labels.join("、"));
    }
    sections.push(header);
    if !card.description.trim().is_empty() {
        sections.push(format!("任务说明：\n{}", card.description.trim()));
    }
    if let Some(extra) = extra_prompt {
        sections.push(format!("补充要求：\n{extra}"));
    }
    sections.join("\n\n")
}

enum ReadyProbe {
    Ready,
    Ended,
    Pending,
}

async fn probe_session_ready(
    orchestrator: &Orchestrator,
    session_id: &SessionId,
    timeout: Duration,
) -> ReadyProbe {
    let Ok(mut sub) = orchestrator.subscribe(session_id, 0).await else {
        return ReadyProbe::Ended;
    };
    let wait = async {
        loop {
            match sub.next().await {
                Ok(Some(ev)) => {
                    if let EventPayload::StatusChanged { to, .. } = ev.payload {
                        match to {
                            SessionStatus::Idle => return ReadyProbe::Ready,
                            SessionStatus::Failed | SessionStatus::Closed => {
                                return ReadyProbe::Ended;
                            }
                            _ => {}
                        }
                    }
                }
                Ok(None) | Err(_) => return ReadyProbe::Ended,
            }
        }
    };
    tokio::time::timeout(timeout, wait)
        .await
        .unwrap_or(ReadyProbe::Pending)
}

async fn send_delegated_prompt(
    orchestrator: &Orchestrator,
    team: &TeamService,
    session_id: &SessionId,
    member_id: MemberId,
    prompt_text: String,
) {
    match orchestrator
        .send_prompt(
            session_id,
            Some(member_id),
            Prompt::text(prompt_text),
            SubmitMode::Queue,
        )
        .await
    {
        Ok(_) => team.notify(),
        Err(error) => {
            tracing::warn!(%error, session = %session_id, "failed to dispatch kanban card prompt");
        }
    }
}

async fn dispatch_delegated_prompt(
    orchestrator: Orchestrator,
    team: TeamService,
    session_id: SessionId,
    member_id: MemberId,
    prompt_text: String,
) {
    match probe_session_ready(&orchestrator, &session_id, INLINE_READY_WAIT).await {
        ReadyProbe::Ready => {
            send_delegated_prompt(&orchestrator, &team, &session_id, member_id, prompt_text).await;
        }
        ReadyProbe::Pending => {
            tokio::spawn(async move {
                match crate::scheduler::wait_ready(
                    &orchestrator,
                    &session_id,
                    BACKGROUND_READY_WAIT,
                )
                .await
                {
                    Ok(()) => {
                        send_delegated_prompt(
                            &orchestrator,
                            &team,
                            &session_id,
                            member_id,
                            prompt_text,
                        )
                        .await;
                    }
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            session = %session_id,
                            "delegated kanban session did not become ready"
                        );
                    }
                }
            });
        }
        ReadyProbe::Ended => {
            tracing::warn!(
                session = %session_id,
                "delegated kanban session ended before prompt dispatch"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{ApiConfig, AppState, build_router};
    use crate::auth::Auth;
    use crate::db::Db;
    use crate::db::board::{BoardColumn, BoardPriority};
    use crate::harness::{HarnessRegistry, MockHarness};
    use crate::orchestrator::OrchestratorConfig;
    use axum::body::Body;
    use axum::http::{Method, Request};
    use om_core::auth::Role;
    use om_core::team::SaveTeamAssistant;
    use std::sync::Arc;
    use tower::ServiceExt;

    struct TestApp {
        _dir: tempfile::TempDir,
        app: Router,
        db: Db,
        owner_tok: String,
        member_tok: String,
        viewer_tok: String,
    }

    async fn setup_app() -> TestApp {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("api-board.sqlite")).unwrap();
        db.write(|conn| {
            conn.execute_batch(include_str!("../db/migrations/board.sql"))
                .map_err(|e| CoreError::Storage(e.to_string()))
        })
        .await
        .unwrap();
        let space = db.ensure_space("KanbanSpace").await.unwrap();
        let auth = Auth::new(db.clone());
        let (_owner, owner_tok) = auth
            .bootstrap_owner(&space, "Owner", "test")
            .await
            .unwrap()
            .unwrap();
        let owner_principal = auth.authenticate(&owner_tok.secret).await.unwrap();
        let member = auth
            .add_member(&owner_principal, "Member", Role::Member)
            .await
            .unwrap();
        let member_tok = auth
            .issue_token(&owner_principal, &member.id, "dev", None)
            .await
            .unwrap();
        let viewer = auth
            .add_member(&owner_principal, "Viewer", Role::Viewer)
            .await
            .unwrap();
        let viewer_tok = auth
            .issue_token(&owner_principal, &viewer.id, "view", None)
            .await
            .unwrap();

        let registry = HarnessRegistry::new();
        registry.register(Arc::new(MockHarness::instant()));
        let orch = Orchestrator::new(
            db.clone(),
            registry,
            OrchestratorConfig {
                allow_direct_sandbox: true,
                ..Default::default()
            },
        );
        let app = build_router(AppState {
            orchestrator: orch,
            config: ApiConfig {
                auth_token: String::new(),
                default_space_id: space,
                static_dir: None,
                allow_cors_origin: None,
            },
        });
        TestApp {
            _dir: dir,
            app,
            db,
            owner_tok: owner_tok.secret,
            member_tok: member_tok.secret,
            viewer_tok: viewer_tok.secret,
        }
    }

    async fn send_json(
        app: &Router,
        method: Method,
        path: &str,
        token: &str,
        body: Option<serde_json::Value>,
    ) -> (StatusCode, serde_json::Value) {
        let req_body = match body {
            Some(v) => Body::from(serde_json::to_vec(&v).unwrap()),
            None => Body::empty(),
        };
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(req_body)
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let json = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
        };
        (status, json)
    }

    #[tokio::test]
    async fn board_crud_move_rbac_and_delegate_flow() {
        let TestApp {
            _dir,
            app,
            db,
            owner_tok,
            member_tok,
            viewer_tok,
        } = setup_app().await;
        let auth = Auth::new(db.clone());
        let owner = auth.authenticate(&owner_tok).await.unwrap();

        // Viewer can list but cannot create
        let (status, list) = send_json(
            &app,
            Method::GET,
            "/api/v1/team/board/cards",
            &viewer_tok,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list["cards"].as_array().unwrap().len(), 0);

        let (status, _) = send_json(
            &app,
            Method::POST,
            "/api/v1/team/board/cards",
            &viewer_tok,
            Some(serde_json::json!({ "title": "Denied" })),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Member creates a card
        let (status, created) = send_json(
            &app,
            Method::POST,
            "/api/v1/team/board/cards",
            &member_tok,
            Some(serde_json::json!({
                "title": "Build Kanban",
                "description": "Drag and drop + delegation",
                "priority": "p1",
                "labels": ["frontend", "rust"]
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let card: BoardCard = serde_json::from_value(created).unwrap();
        assert_eq!(card.column, BoardColumn::Todo);
        assert_eq!(card.priority, BoardPriority::P1);

        // Create a second card by owner; member cannot delete owner's card
        let (status, owner_card_val) = send_json(
            &app,
            Method::POST,
            "/api/v1/team/board/cards",
            &owner_tok,
            Some(serde_json::json!({ "title": "Owner card" })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let owner_card_id = owner_card_val["id"].as_str().unwrap().to_owned();

        let (status, _) = send_json(
            &app,
            Method::DELETE,
            &format!("/api/v1/team/board/cards/{owner_card_id}"),
            &member_tok,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Owner can delete their own card
        let (status, _) = send_json(
            &app,
            Method::DELETE,
            &format!("/api/v1/team/board/cards/{owner_card_id}"),
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        // Configure a space assistant and delegate the member's card
        let assistant = db
            .update_team_assistant(
                &owner,
                None,
                SaveTeamAssistant {
                    name: "Builder".into(),
                    description: "Implements features".into(),
                    instructions: "Be thorough".into(),
                    harness_id: "mock".into(),
                    model: None,
                    workspace_id: None,
                },
            )
            .await
            .unwrap();

        let (status, delegated) = send_json(
            &app,
            Method::POST,
            &format!("/api/v1/team/board/cards/{}/delegate", card.id),
            &member_tok,
            Some(serde_json::json!({
                "assistant_id": assistant.id,
                "prompt": "Focus on tests"
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let delegated_card: BoardCard = serde_json::from_value(delegated["card"].clone()).unwrap();
        let session_id = delegated["session_id"].as_str().unwrap().to_owned();
        assert_eq!(delegated_card.column, BoardColumn::InProgress);
        assert_eq!(
            delegated_card.session_id.as_deref(),
            Some(session_id.as_str())
        );
        assert_eq!(
            delegated_card.assignee_assistant_id.as_deref(),
            Some(assistant.id.as_str())
        );
        let events = db
            .list_events(&SessionId::from(session_id.as_str()), 0, 50)
            .await
            .unwrap()
            .events;
        assert!(
            events
                .iter()
                .any(|ev| matches!(ev.payload, EventPayload::PromptSubmitted { .. }))
        );

        // Move card to in_review
        let (status, moved_val) = send_json(
            &app,
            Method::POST,
            &format!("/api/v1/team/board/cards/{}/move", card.id),
            &member_tok,
            Some(serde_json::json!({ "column": "in_review", "position": 0 })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let moved: BoardCard = serde_json::from_value(moved_val).unwrap();
        assert_eq!(moved.column, BoardColumn::InReview);
        assert_eq!(moved.position, 0);
    }
}
