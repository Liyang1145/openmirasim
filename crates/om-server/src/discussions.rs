//! Multi-agent roundtable discussion orchestration service.
//!
//! Coordinates 2–6 space assistants across multiple structured rounds (`round_robin`,
//! `debate`, or `review`), streams every turn and human interjection into both the
//! `agent_discussion_turns` table and the linked channel thread, supports mid-flight
//! cancellation and continuation rounds, and synthesizes a final consensus summary.

use crate::db::discussions::{
    AgentDiscussion, CreateDiscussionRecord, DiscussionMode, DiscussionSpeakerKind,
    DiscussionStatus, DiscussionTurn, NewDiscussionTurn,
};
use crate::db::team::bounded_text;
use crate::team::TeamService;
use om_core::auth::{Action, Principal};
use om_core::content::{ContentBlock, Prompt};
use om_core::event::EventPayload;
use om_core::ids::{MemberId, SessionId, SpaceId};
use om_core::queue::{QueueRemoval, SubmitMode, SubmitOutcome};
use om_core::sandbox::SandboxMode;
use om_core::session::{SessionConfig, SessionStatus, StopReason};
use om_core::session_sharing::ScopedSessionAccess;
use om_core::team::{TeamAssistant, TeamSpeaker};
use om_core::{CoreError, CoreResult};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Semaphore;

const MIN_PARTICIPANTS: usize = 2;
const MAX_PARTICIPANTS: usize = 6;
const DEFAULT_ROUNDS: u32 = 3;
const MAX_INITIAL_ROUNDS: u32 = 8;
const MAX_TOTAL_ROUNDS: u32 = 12;
const MAX_TOPIC_CHARS: usize = 4_000;
const MAX_INTERJECTION_CHARS: usize = 4_000;
const MAX_TRANSCRIPT_CHARS: usize = 12_000;
const MAX_OUTPUT_BYTES: usize = 32 * 1024;
const MAX_CONCURRENT_DISCUSSIONS: usize = 6;
const SESSION_READY_TIMEOUT: Duration = Duration::from_secs(30);
const SPEAKER_TURN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const SUMMARY_TURN_TIMEOUT: Duration = Duration::from_secs(90);
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(200);
const CONSENSUS_MARKER: &str = "[CONSENSUS]";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartDiscussionRequest {
    pub topic: String,
    pub participant_ids: Vec<String>,
    #[serde(default)]
    pub mode: DiscussionMode,
    #[serde(default)]
    pub max_rounds: Option<u32>,
    #[serde(default)]
    pub room_id: Option<String>,
    #[serde(default)]
    pub board_card_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscussionDetail {
    pub discussion: AgentDiscussion,
    pub turns: Vec<DiscussionTurn>,
}

enum TurnAbort {
    Cancelled,
    Error(CoreError),
}

struct ActiveGuard {
    active: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    discussion_id: String,
    cancel: Arc<AtomicBool>,
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        let mut map = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if map
            .get(&self.discussion_id)
            .is_some_and(|existing| Arc::ptr_eq(existing, &self.cancel))
        {
            map.remove(&self.discussion_id);
        }
    }
}

#[derive(Clone)]
pub(crate) struct DiscussionService {
    team: Arc<TeamService>,
    active: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    slots: Arc<Semaphore>,
}

impl DiscussionService {
    pub(crate) fn new(team: Arc<TeamService>) -> Self {
        Self {
            team,
            active: Arc::new(Mutex::new(HashMap::new())),
            slots: Arc::new(Semaphore::new(MAX_CONCURRENT_DISCUSSIONS)),
        }
    }

    pub(crate) async fn list(
        &self,
        principal: &Principal,
        room_id: Option<&str>,
    ) -> CoreResult<Vec<AgentDiscussion>> {
        if !principal.can(Action::ViewSessions) {
            return Err(CoreError::Forbidden(
                "viewing discussions requires session read permission".into(),
            ));
        }
        self.team.ready().await?;
        self.team
            .db()
            .list_discussions(&principal.space_id, room_id)
            .await
    }

    pub(crate) async fn get_detail(
        &self,
        principal: &Principal,
        id: &str,
    ) -> CoreResult<DiscussionDetail> {
        if !principal.can(Action::ViewSessions) {
            return Err(CoreError::Forbidden(
                "viewing discussions requires session read permission".into(),
            ));
        }
        self.team.ready().await?;
        let discussion = self
            .team
            .db()
            .get_discussion(&principal.space_id, id)
            .await?;
        let turns = self
            .team
            .db()
            .list_discussion_turns(&principal.space_id, id)
            .await?;
        Ok(DiscussionDetail { discussion, turns })
    }

    pub(crate) async fn start_discussion(
        &self,
        principal: &Principal,
        req: StartDiscussionRequest,
    ) -> CoreResult<AgentDiscussion> {
        self.require_write(principal).await?;
        self.team.ready().await?;

        let topic = bounded_text("discussion topic", &req.topic, MAX_TOPIC_CHARS)?;
        let participant_ids = validate_participant_ids(&req.participant_ids)?;
        let participants = self
            .team
            .db()
            .resolve_discussion_participants(&principal.space_id, &participant_ids)
            .await?;
        self.validate_participants(&principal.space_id, &participants)?;

        let max_rounds = req
            .max_rounds
            .unwrap_or(DEFAULT_ROUNDS)
            .clamp(1, MAX_INITIAL_ROUNDS);
        let board_card_id = req
            .board_card_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| bounded_text("board card id", s, 128))
            .transpose()?;

        let room = self
            .team
            .db()
            .resolve_discussion_room(principal, req.room_id)
            .await?;
        let opening_text = format_opening_message(&topic, req.mode, &participants, max_rounds);
        let anchor = self
            .team
            .db()
            .post_discussion_message(
                room.id.clone(),
                None,
                TeamSpeaker::Member,
                principal.display_name.clone(),
                Some(principal.member_id.clone()),
                None,
                None,
                opening_text,
            )
            .await?;

        let discussion = self
            .team
            .db()
            .create_discussion(CreateDiscussionRecord {
                space_id: principal.space_id.clone(),
                room_id: room.id,
                thread_id: anchor.id,
                topic,
                mode: req.mode,
                participant_ids,
                max_rounds,
                board_card_id,
                created_by: principal.member_id.clone(),
            })
            .await?;

        let cancel = self.register_cancel(&discussion.id)?;
        self.team.notify();
        self.spawn_loop(
            discussion.clone(),
            participants,
            principal.member_id.clone(),
            1,
            cancel,
        );
        Ok(discussion)
    }

    pub(crate) async fn interject(
        &self,
        principal: &Principal,
        id: &str,
        text: &str,
    ) -> CoreResult<DiscussionTurn> {
        self.require_write(principal).await?;
        self.team.ready().await?;
        let content = bounded_text("interjection", text, MAX_INTERJECTION_CHARS)?;
        let discussion = self
            .team
            .db()
            .get_discussion(&principal.space_id, id)
            .await?;

        let message = self
            .team
            .db()
            .post_discussion_message(
                discussion.room_id.clone(),
                Some(discussion.thread_id.clone()),
                TeamSpeaker::Member,
                principal.display_name.clone(),
                Some(principal.member_id.clone()),
                None,
                None,
                format!("【人工插话】\n{content}"),
            )
            .await?;

        let turn = self
            .team
            .db()
            .append_discussion_turn(NewDiscussionTurn {
                discussion_id: discussion.id,
                round: discussion.current_round,
                speaker_kind: DiscussionSpeakerKind::Member,
                speaker_id: Some(principal.member_id.to_string()),
                speaker_name: principal.display_name.clone(),
                session_id: None,
                message_id: Some(message.id),
                content,
                agreed: false,
            })
            .await?;
        self.team.notify();
        Ok(turn)
    }

    pub(crate) async fn stop(
        &self,
        principal: &Principal,
        id: &str,
    ) -> CoreResult<AgentDiscussion> {
        self.require_write(principal).await?;
        self.team.ready().await?;
        let discussion = self
            .team
            .db()
            .get_discussion(&principal.space_id, id)
            .await?;

        if let Some(flag) = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&discussion.id)
            .cloned()
        {
            flag.store(true, Ordering::SeqCst);
        }

        if matches!(
            discussion.status,
            DiscussionStatus::Running | DiscussionStatus::Paused
        ) {
            let updated = self
                .team
                .db()
                .update_discussion_progress(
                    &principal.space_id,
                    &discussion.id,
                    DiscussionStatus::Stopped,
                    discussion.current_round,
                    discussion.summary,
                    None,
                )
                .await?;
            self.team.notify();
            return Ok(updated);
        }

        Ok(discussion)
    }

    pub(crate) async fn continue_rounds(
        &self,
        principal: &Principal,
        id: &str,
        extra_rounds: u32,
    ) -> CoreResult<AgentDiscussion> {
        self.require_write(principal).await?;
        self.team.ready().await?;
        let existing = self
            .team
            .db()
            .get_discussion(&principal.space_id, id)
            .await?;
        let participants = self
            .team
            .db()
            .resolve_discussion_participants(&principal.space_id, &existing.participant_ids)
            .await?;
        self.validate_participants(&principal.space_id, &participants)?;

        let added = extra_rounds.clamp(1, 3);
        let updated = self
            .team
            .db()
            .bump_discussion_max_rounds(&principal.space_id, id, added, MAX_TOTAL_ROUNDS)
            .await?;
        let start_round = updated.current_round.saturating_add(1);
        let cancel = self.register_cancel(&updated.id)?;

        let _ = self
            .team
            .db()
            .post_discussion_message(
                updated.room_id.clone(),
                Some(updated.thread_id.clone()),
                TeamSpeaker::Member,
                principal.display_name.clone(),
                Some(principal.member_id.clone()),
                None,
                None,
                format!(
                    "继续圆桌讨论：追加至第 {} 轮（从第 {} 轮继续）",
                    updated.max_rounds, start_round
                ),
            )
            .await;

        self.team.notify();
        self.spawn_loop(
            updated.clone(),
            participants,
            principal.member_id.clone(),
            start_round,
            cancel,
        );
        Ok(updated)
    }

    async fn require_write(&self, principal: &Principal) -> CoreResult<()> {
        if !principal.can(Action::PromptSession) {
            return Err(CoreError::Forbidden(
                "modifying discussions requires prompt permission".into(),
            ));
        }
        self.team
            .db()
            .team_require_requester(&principal.space_id, &principal.member_id)
            .await
    }

    fn validate_participants(
        &self,
        space_id: &SpaceId,
        participants: &[TeamAssistant],
    ) -> CoreResult<()> {
        if !(MIN_PARTICIPANTS..=MAX_PARTICIPANTS).contains(&participants.len()) {
            return Err(CoreError::InvalidInput(format!(
                "select between {MIN_PARTICIPANTS} and {MAX_PARTICIPANTS} active assistants"
            )));
        }
        let registry = self.team.orchestrator().registry();
        for assistant in participants {
            let harness = registry.require_for_space(&assistant.harness_id, space_id)?;
            if harness.capabilities().remote_screen {
                return Err(CoreError::InvalidInput(format!(
                    "assistant `{}` uses a GUI harness that cannot join autonomous discussions",
                    assistant.name
                )));
            }
            if !harness.capabilities().native_approval {
                return Err(CoreError::InvalidInput(format!(
                    "assistant `{}` requires a harness with native approval for discussions",
                    assistant.name
                )));
            }
        }
        Ok(())
    }

    fn register_cancel(&self, discussion_id: &str) -> CoreResult<Arc<AtomicBool>> {
        let mut map = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if map
            .get(discussion_id)
            .is_some_and(|existing| !existing.load(Ordering::SeqCst))
        {
            return Err(CoreError::InvalidInput(
                "discussion is already running".into(),
            ));
        }
        let flag = Arc::new(AtomicBool::new(false));
        map.insert(discussion_id.to_owned(), flag.clone());
        Ok(flag)
    }

    fn spawn_loop(
        &self,
        discussion: AgentDiscussion,
        participants: Vec<TeamAssistant>,
        requester: MemberId,
        start_round: u32,
        cancel: Arc<AtomicBool>,
    ) {
        let service = self.clone();
        tokio::spawn(async move {
            service
                .run_loop(discussion, participants, requester, start_round, cancel)
                .await;
        });
    }

    async fn run_loop(
        &self,
        discussion: AgentDiscussion,
        participants: Vec<TeamAssistant>,
        requester: MemberId,
        start_round: u32,
        cancel: Arc<AtomicBool>,
    ) {
        let _guard = ActiveGuard {
            active: self.active.clone(),
            discussion_id: discussion.id.clone(),
            cancel: cancel.clone(),
        };

        let _permit = tokio::select! {
            res = self.slots.clone().acquire_owned() => match res {
                Ok(p) => p,
                Err(_) => return,
            },
            () = wait_cancelled(&cancel) => {
                self.finalize_stopped(&discussion, discussion.current_round).await;
                return;
            }
        };

        let mut sessions: HashMap<String, SessionId> = HashMap::new();
        if let Ok(existing_turns) = self
            .team
            .db()
            .list_discussion_turns(&discussion.space_id, &discussion.id)
            .await
        {
            for turn in existing_turns {
                if turn.speaker_kind == DiscussionSpeakerKind::Assistant
                    && let (Some(speaker_id), Some(sid)) = (turn.speaker_id, turn.session_id)
                {
                    sessions.insert(speaker_id, sid);
                }
            }
        }

        let mut last_round = discussion.current_round;
        let mut early_consensus = false;
        let mut loop_error: Option<CoreError> = None;

        'rounds: for round in start_round..=discussion.max_rounds {
            if cancel.load(Ordering::SeqCst) {
                break;
            }
            if let Err(err) = self
                .team
                .db()
                .update_discussion_progress(
                    &discussion.space_id,
                    &discussion.id,
                    DiscussionStatus::Running,
                    round,
                    None,
                    None,
                )
                .await
            {
                loop_error = Some(err);
                break;
            }
            last_round = round;
            self.team.notify();

            let mut round_agreed = 0usize;
            let mut round_spoken = 0usize;

            for assistant in &participants {
                if cancel.load(Ordering::SeqCst) {
                    break 'rounds;
                }
                let turns = match self
                    .team
                    .db()
                    .list_discussion_turns(&discussion.space_id, &discussion.id)
                    .await
                {
                    Ok(turns) => turns,
                    Err(err) => {
                        loop_error = Some(err);
                        break 'rounds;
                    }
                };
                let prompt =
                    build_turn_prompt(&discussion, assistant, &participants, round, &turns);
                let turn_result = self
                    .execute_assistant_turn(
                        &discussion,
                        assistant,
                        &requester,
                        &mut sessions,
                        prompt,
                        SPEAKER_TURN_TIMEOUT,
                        &cancel,
                    )
                    .await;
                let (sid, raw_reply) = match turn_result {
                    Ok(res) => res,
                    Err(TurnAbort::Cancelled) => break 'rounds,
                    Err(TurnAbort::Error(err)) => {
                        loop_error = Some(err);
                        break 'rounds;
                    }
                };
                if cancel.load(Ordering::SeqCst) {
                    break 'rounds;
                }

                let (content, agreed) = parse_consensus_reply(&raw_reply);
                let thread_text = if agreed {
                    format!("【第 {round} 轮 · 已达共识】\n{content}")
                } else {
                    format!("【第 {round} 轮】\n{content}")
                };
                let msg = match self
                    .team
                    .db()
                    .post_discussion_message(
                        discussion.room_id.clone(),
                        Some(discussion.thread_id.clone()),
                        TeamSpeaker::Assistant,
                        assistant.name.clone(),
                        None,
                        Some(assistant.id.clone()),
                        Some(sid.clone()),
                        thread_text,
                    )
                    .await
                {
                    Ok(msg) => msg,
                    Err(err) => {
                        loop_error = Some(err);
                        break 'rounds;
                    }
                };
                if let Err(err) = self
                    .team
                    .db()
                    .append_discussion_turn(NewDiscussionTurn {
                        discussion_id: discussion.id.clone(),
                        round,
                        speaker_kind: DiscussionSpeakerKind::Assistant,
                        speaker_id: Some(assistant.id.clone()),
                        speaker_name: assistant.name.clone(),
                        session_id: Some(sid),
                        message_id: Some(msg.id),
                        content,
                        agreed,
                    })
                    .await
                {
                    loop_error = Some(err);
                    break 'rounds;
                }
                self.team.notify();

                round_spoken += 1;
                if agreed {
                    round_agreed += 1;
                }
            }

            if round >= 2
                && round_spoken == participants.len()
                && round_agreed == participants.len()
            {
                early_consensus = true;
                break;
            }
        }

        if cancel.load(Ordering::SeqCst) {
            self.finalize_stopped(&discussion, last_round).await;
            self.close_sessions(&sessions).await;
            return;
        }

        if let Some(err) = loop_error {
            tracing::warn!(
                %err,
                discussion_id = %discussion.id,
                "multi-agent discussion ended with error"
            );
            let turns = self
                .team
                .db()
                .list_discussion_turns(&discussion.space_id, &discussion.id)
                .await
                .unwrap_or_default();
            let partial_summary = if turns.is_empty() {
                None
            } else {
                Some(synthesize_deterministic_summary(
                    &discussion,
                    &participants,
                    &turns,
                    false,
                ))
            };
            let err_msg = truncate_chars(&err.to_string(), 500);
            let _ = self
                .team
                .db()
                .update_discussion_progress(
                    &discussion.space_id,
                    &discussion.id,
                    DiscussionStatus::Failed,
                    last_round,
                    partial_summary,
                    Some(err_msg.clone()),
                )
                .await;
            let _ = self
                .team
                .db()
                .post_discussion_message(
                    discussion.room_id.clone(),
                    Some(discussion.thread_id.clone()),
                    TeamSpeaker::Mira,
                    "圆桌主持".into(),
                    None,
                    None,
                    None,
                    format!("讨论因异常提前中止：{err_msg}"),
                )
                .await;
            self.team.notify();
            self.close_sessions(&sessions).await;
            return;
        }

        let final_turns = self
            .team
            .db()
            .list_discussion_turns(&discussion.space_id, &discussion.id)
            .await
            .unwrap_or_default();
        let (summary, summary_sid) = self
            .generate_summary(
                &discussion,
                &participants,
                &requester,
                &mut sessions,
                &final_turns,
                early_consensus,
                &cancel,
            )
            .await;

        if cancel.load(Ordering::SeqCst) {
            self.finalize_stopped(&discussion, last_round).await;
            self.close_sessions(&sessions).await;
            return;
        }

        let summary_msg = self
            .team
            .db()
            .post_discussion_message(
                discussion.room_id.clone(),
                Some(discussion.thread_id.clone()),
                TeamSpeaker::Mira,
                "圆桌共识总结".into(),
                None,
                None,
                summary_sid.clone(),
                format!("【最终共识总结】\n{summary}"),
            )
            .await
            .ok();

        let _ = self
            .team
            .db()
            .append_discussion_turn(NewDiscussionTurn {
                discussion_id: discussion.id.clone(),
                round: last_round,
                speaker_kind: DiscussionSpeakerKind::Summary,
                speaker_id: None,
                speaker_name: "最终共识总结".into(),
                session_id: summary_sid,
                message_id: summary_msg.map(|m| m.id),
                content: summary.clone(),
                agreed: early_consensus,
            })
            .await;

        let _ = self
            .team
            .db()
            .update_discussion_progress(
                &discussion.space_id,
                &discussion.id,
                DiscussionStatus::Completed,
                last_round,
                Some(summary),
                None,
            )
            .await;
        self.team.notify();
        self.close_sessions(&sessions).await;
    }

    async fn finalize_stopped(&self, discussion: &AgentDiscussion, last_round: u32) {
        let turns = self
            .team
            .db()
            .list_discussion_turns(&discussion.space_id, &discussion.id)
            .await
            .unwrap_or_default();
        let participants = self
            .team
            .db()
            .resolve_discussion_participants(&discussion.space_id, &discussion.participant_ids)
            .await
            .unwrap_or_default();
        let summary = if turns.is_empty() {
            None
        } else {
            Some(synthesize_deterministic_summary(
                discussion,
                &participants,
                &turns,
                false,
            ))
        };
        let _ = self
            .team
            .db()
            .update_discussion_progress(
                &discussion.space_id,
                &discussion.id,
                DiscussionStatus::Stopped,
                last_round,
                summary,
                None,
            )
            .await;
        self.team.notify();
    }

    #[allow(clippy::too_many_arguments)]
    async fn generate_summary(
        &self,
        discussion: &AgentDiscussion,
        participants: &[TeamAssistant],
        requester: &MemberId,
        sessions: &mut HashMap<String, SessionId>,
        turns: &[DiscussionTurn],
        early_consensus: bool,
        cancel: &Arc<AtomicBool>,
    ) -> (String, Option<SessionId>) {
        if let Some(lead) = participants.first() {
            let prompt = build_summary_prompt(discussion, participants, turns, early_consensus);
            if let Ok((sid, text)) = self
                .execute_assistant_turn(
                    discussion,
                    lead,
                    requester,
                    sessions,
                    prompt,
                    SUMMARY_TURN_TIMEOUT,
                    cancel,
                )
                .await
            {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    return (trimmed.to_owned(), Some(sid));
                }
            }
        }
        (
            synthesize_deterministic_summary(discussion, participants, turns, early_consensus),
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_assistant_turn(
        &self,
        discussion: &AgentDiscussion,
        assistant: &TeamAssistant,
        requester: &MemberId,
        sessions: &mut HashMap<String, SessionId>,
        prompt: String,
        timeout: Duration,
        cancel: &Arc<AtomicBool>,
    ) -> Result<(SessionId, String), TurnAbort> {
        if cancel.load(Ordering::SeqCst) {
            return Err(TurnAbort::Cancelled);
        }
        self.team
            .db()
            .team_require_requester(&discussion.space_id, requester)
            .await
            .map_err(TurnAbort::Error)?;

        let sid = self
            .ensure_assistant_session(discussion, assistant, requester, sessions)
            .await
            .map_err(TurnAbort::Error)?;
        self.wait_ready(&sid, cancel).await?;
        let output = self
            .run_turn_cancellable(&sid, requester, prompt, timeout, cancel)
            .await?;
        let cleaned = if output.trim().is_empty() {
            "本轮未输出文本内容。".to_owned()
        } else {
            output
        };
        Ok((sid, cleaned))
    }

    async fn ensure_assistant_session(
        &self,
        discussion: &AgentDiscussion,
        assistant: &TeamAssistant,
        requester: &MemberId,
        sessions: &mut HashMap<String, SessionId>,
    ) -> CoreResult<SessionId> {
        let orchestrator = self.team.orchestrator();
        if let Some(existing) = sessions.get(&assistant.id).cloned() {
            if orchestrator.is_session_live(&existing) {
                return Ok(existing);
            }
            if orchestrator.resume_session(&existing).await.is_ok() {
                return Ok(existing);
            }
        }

        let title = format!(
            "圆桌讨论 · {} · {}",
            short_title(&discussion.topic),
            assistant.name
        );
        let config = self.discussion_session_config(assistant, &title)?;
        let session = orchestrator
            .create_scoped_session(
                discussion.space_id.clone(),
                config,
                requester.clone(),
                ScopedSessionAccess {
                    private: false,
                    shared: false,
                    requester_approvals_only: true,
                },
            )
            .await?;
        sessions.insert(assistant.id.clone(), session.id.clone());
        Ok(session.id)
    }

    fn discussion_session_config(
        &self,
        assistant: &TeamAssistant,
        title: &str,
    ) -> CoreResult<SessionConfig> {
        let orchestrator = self.team.orchestrator();
        // Always prefer Bubblewrap when configured so discussion assistants cannot escape
        // into the host even if `allow_direct_sandbox` is also enabled.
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
            workspace_id: None,
            model: assistant.model.clone(),
            sandbox,
            title: Some(title.to_owned()),
        })
    }

    async fn wait_ready(
        &self,
        session: &SessionId,
        cancel: &Arc<AtomicBool>,
    ) -> Result<(), TurnAbort> {
        let deadline = tokio::time::Instant::now() + SESSION_READY_TIMEOUT;
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err(TurnAbort::Cancelled);
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(TurnAbort::Error(CoreError::Harness(
                    "discussion assistant session startup timed out".into(),
                )));
            }
            match self
                .team
                .db()
                .get_session(session)
                .await
                .map_err(TurnAbort::Error)?
                .status
            {
                SessionStatus::Starting => tokio::time::sleep(Duration::from_millis(25)).await,
                SessionStatus::Closed | SessionStatus::Failed => {
                    return Err(TurnAbort::Error(CoreError::Harness(
                        "discussion assistant session could not start".into(),
                    )));
                }
                _ => return Ok(()),
            }
        }
    }

    async fn run_turn_cancellable(
        &self,
        session: &SessionId,
        actor: &MemberId,
        text: String,
        timeout: Duration,
        cancel: &Arc<AtomicBool>,
    ) -> Result<String, TurnAbort> {
        let orchestrator = self.team.orchestrator();
        let head = self
            .team
            .db()
            .get_session(session)
            .await
            .map_err(TurnAbort::Error)?
            .head_seq;
        let mut events = orchestrator
            .subscribe(session, head)
            .await
            .map_err(TurnAbort::Error)?;
        let outcome = orchestrator
            .send_prompt(
                session,
                Some(actor.clone()),
                Prompt::text(text),
                SubmitMode::Queue,
            )
            .await
            .map_err(TurnAbort::Error)?;

        let (mut turn, queued) = match outcome {
            SubmitOutcome::Started { turn_id } | SubmitOutcome::Steered { turn_id } => {
                (Some(turn_id), None)
            }
            SubmitOutcome::Queued { queued_id, .. } | SubmitOutcome::Interrupting { queued_id } => {
                (None, Some(queued_id))
            }
        };

        let mut output = String::new();
        let deadline = tokio::time::Instant::now() + timeout;

        loop {
            let next_event = tokio::select! {
                ev = events.next() => ev,
                () = wait_cancelled(cancel) => {
                    if let Some(qid) = queued.clone() {
                        let _ = orchestrator
                            .withdraw_queued(session, qid, Some(actor.clone()))
                            .await;
                    }
                    let _ = orchestrator.cancel_turn(session).await;
                    return Err(TurnAbort::Cancelled);
                }
                () = tokio::time::sleep_until(deadline) => {
                    if let Some(qid) = queued.clone() {
                        let _ = orchestrator
                            .withdraw_queued(session, qid, Some(actor.clone()))
                            .await;
                    }
                    let _ = orchestrator.cancel_turn(session).await;
                    return Err(TurnAbort::Error(CoreError::Harness(
                        "discussion assistant turn timed out".into(),
                    )));
                }
            };

            let Some(event) = next_event.map_err(TurnAbort::Error)? else {
                return Err(TurnAbort::Error(CoreError::Harness(
                    "discussion assistant event stream ended".into(),
                )));
            };

            match event.payload {
                EventPayload::QueueItemRemoved { queued_id, reason }
                    if queued.as_ref() == Some(&queued_id) =>
                {
                    let QueueRemoval::Started { turn_id } = reason else {
                        return Err(TurnAbort::Error(CoreError::Harness(
                            "discussion prompt left the queue".into(),
                        )));
                    };
                    turn = Some(turn_id);
                }
                EventPayload::QueuePaused { paused: true } if turn.is_none() => {
                    if let Some(qid) = queued.clone() {
                        let _ = orchestrator
                            .withdraw_queued(session, qid, Some(actor.clone()))
                            .await;
                    }
                    return Err(TurnAbort::Error(CoreError::Harness(
                        "discussion session queue was paused".into(),
                    )));
                }
                EventPayload::StatusChanged {
                    to: SessionStatus::WaitingApproval,
                    ..
                } if turn.is_some() => {
                    let _ = orchestrator.cancel_turn(session).await;
                    return Err(TurnAbort::Error(CoreError::Harness(
                        "discussion assistant requested interactive tool permission".into(),
                    )));
                }
                EventPayload::StatusChanged {
                    to: SessionStatus::Closed | SessionStatus::Failed,
                    ..
                } => {
                    return Err(TurnAbort::Error(CoreError::Harness(
                        "discussion assistant session ended unexpectedly".into(),
                    )));
                }
                EventPayload::AgentMessageChunk {
                    turn_id,
                    content: ContentBlock::Text { text },
                } if turn.as_ref() == Some(&turn_id) => append_bounded(&mut output, &text),
                EventPayload::TurnEnded {
                    turn_id,
                    stop_reason,
                    ..
                } if turn.as_ref() == Some(&turn_id) => {
                    return if stop_reason == StopReason::EndTurn {
                        Ok(output)
                    } else if stop_reason == StopReason::Cancelled && cancel.load(Ordering::SeqCst)
                    {
                        Err(TurnAbort::Cancelled)
                    } else {
                        Err(TurnAbort::Error(CoreError::Harness(
                            "discussion assistant turn stopped before completion".into(),
                        )))
                    };
                }
                _ => {}
            }
        }
    }

    async fn close_sessions(&self, sessions: &HashMap<String, SessionId>) {
        let orchestrator = self.team.orchestrator();
        for sid in sessions.values() {
            if orchestrator.is_session_live(sid)
                && let Err(err) = orchestrator.close_session(sid).await
            {
                tracing::debug!(%err, session = %sid, "discussion session already closed");
            }
        }
    }
}

async fn wait_cancelled(cancel: &Arc<AtomicBool>) {
    while !cancel.load(Ordering::SeqCst) {
        tokio::time::sleep(CANCEL_POLL_INTERVAL).await;
    }
}

fn validate_participant_ids(raw_ids: &[String]) -> CoreResult<Vec<String>> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(raw_ids.len());
    for raw in raw_ids {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidInput(
                "participant assistant id cannot be empty".into(),
            ));
        }
        if !seen.insert(trimmed.to_owned()) {
            return Err(CoreError::InvalidInput(
                "select distinct assistants for a discussion".into(),
            ));
        }
        out.push(trimmed.to_owned());
    }
    if !(MIN_PARTICIPANTS..=MAX_PARTICIPANTS).contains(&out.len()) {
        return Err(CoreError::InvalidInput(format!(
            "select between {MIN_PARTICIPANTS} and {MAX_PARTICIPANTS} assistants"
        )));
    }
    Ok(out)
}

fn mode_label(mode: DiscussionMode) -> &'static str {
    match mode {
        DiscussionMode::RoundRobin => "轮流讨论",
        DiscussionMode::Debate => "观点辩论",
        DiscussionMode::Review => "方案评审",
    }
}

fn mode_guidance(mode: DiscussionMode) -> &'static str {
    match mode {
        DiscussionMode::RoundRobin => {
            "模式：轮流讨论。请结合其他助手的观点补充新视角、修正细节并推动可执行结论，保持建设性与精炼。"
        }
        DiscussionMode::Debate => {
            "模式：观点辩论。请直面同伴论点中的薄弱假设或权衡漏洞，给出有依据的反驳与立场辩护，并正面回应针对你观点的质疑。"
        }
        DiscussionMode::Review => {
            "模式：方案评审。请进行结构化技术与设计审查，明确指出潜在风险、边界条件、架构缺陷与可落地的改进建议，并推动收敛。"
        }
    }
}

fn format_opening_message(
    topic: &str,
    mode: DiscussionMode,
    participants: &[TeamAssistant],
    max_rounds: u32,
) -> String {
    let names = participants
        .iter()
        .map(|a| a.name.as_str())
        .collect::<Vec<_>>()
        .join("、");
    format!(
        "【多 Agent 圆桌讨论 · {}】\n{}\n\n参与助手：{}（最多 {} 轮）",
        mode_label(mode),
        topic,
        names,
        max_rounds
    )
}

fn build_turn_prompt(
    discussion: &AgentDiscussion,
    speaker: &TeamAssistant,
    participants: &[TeamAssistant],
    round: u32,
    turns: &[DiscussionTurn],
) -> String {
    let peers = participants
        .iter()
        .filter(|p| p.id != speaker.id)
        .map(|p| format!("- {}：{}", p.name, p.description))
        .collect::<Vec<_>>()
        .join("\n");
    let transcript = format_bounded_transcript(turns, MAX_TRANSCRIPT_CHARS);
    let role_extra = if speaker.instructions.trim().is_empty() {
        String::new()
    } else {
        format!(
            "\n补充工作约定：{}",
            truncate_chars(speaker.instructions.trim(), 1_500)
        )
    };

    format!(
        "你正在参与一场多 Agent 圆桌讨论。\n\
你的身份：{}（职责：{}）{}\n\
同伴列表：\n{}\n\n\
讨论议题：\n{}\n\n\
{}\n\
当前进度：第 {} / {} 轮。\n\n\
已有发言记录（如包含【人工插话】请优先响应）：\n{}\n\n\
发言规则：\n\
1. 仅输出纯文本讨论观点，不要调用外部工具、不要执行命令、不要修改文件。\n\
2. 使用与议题一致的语言，紧扣要点、避免空话，控制在 200–500 字以内。\n\
3. 将已有发言视为参考上下文，不要偏离讨论议题。\n\
4. 如果你认为各方已就核心结论达成一致、无需继续争论，请在回复最后单独一行写上 {}。",
        speaker.name,
        speaker.description,
        role_extra,
        peers,
        discussion.topic,
        mode_guidance(discussion.mode),
        round,
        discussion.max_rounds,
        transcript,
        CONSENSUS_MARKER,
    )
}

fn build_summary_prompt(
    discussion: &AgentDiscussion,
    participants: &[TeamAssistant],
    turns: &[DiscussionTurn],
    early_consensus: bool,
) -> String {
    let names = participants
        .iter()
        .map(|p| p.name.as_str())
        .collect::<Vec<_>>()
        .join("、");
    let transcript = format_bounded_transcript(turns, MAX_TRANSCRIPT_CHARS);
    let convergence = if early_consensus {
        "各方已提前达成一致"
    } else {
        "已完成预定轮次讨论"
    };

    format!(
        "你是本次多 Agent 圆桌讨论的记录总结人。请根据完整讨论记录输出一份清晰、精炼的结构化共识总结。\n\
议题：{}\n\
模式：{}\n\
参与助手：{}\n\
结束状态：{}\n\n\
讨论记录：\n{}\n\n\
输出要求（纯文本 Markdown，不要调用工具或修改文件）：\n\
- 核心结论（2–4 条要点）\n\
- 关键分歧或待确认风险（如有）\n\
- 推荐的下一步行动项",
        discussion.topic,
        mode_label(discussion.mode),
        names,
        convergence,
        transcript,
    )
}

fn format_bounded_transcript(turns: &[DiscussionTurn], max_chars: usize) -> String {
    let relevant: Vec<&DiscussionTurn> = turns
        .iter()
        .filter(|t| t.speaker_kind != DiscussionSpeakerKind::Summary)
        .collect();
    if relevant.is_empty() {
        return "（暂无历史发言，请率先阐述你的核心观点。）".into();
    }

    let mut chosen: Vec<String> = Vec::new();
    let mut used_chars = 0usize;

    for turn in relevant.iter().rev() {
        let header = match turn.speaker_kind {
            DiscussionSpeakerKind::Member => format!("[人工插话 · {}]", turn.speaker_name),
            DiscussionSpeakerKind::Assistant => {
                if turn.agreed {
                    format!("[第 {} 轮 · {} · 已达共识]", turn.round, turn.speaker_name)
                } else {
                    format!("[第 {} 轮 · {}]", turn.round, turn.speaker_name)
                }
            }
            DiscussionSpeakerKind::Summary => continue,
        };
        let entry = format!("{header}\n{}", turn.content.trim());
        let entry_chars = entry.chars().count();
        let separator_chars = if chosen.is_empty() { 0 } else { 2 };

        if used_chars + separator_chars + entry_chars <= max_chars {
            used_chars += separator_chars + entry_chars;
            chosen.push(entry);
        } else if chosen.is_empty() {
            chosen.push(truncate_chars(&entry, max_chars));
            break;
        } else {
            break;
        }
    }

    chosen.reverse();
    let omitted = relevant.len().saturating_sub(chosen.len());
    if omitted > 0 {
        format!("（已省略较早的 {omitted} 条发言）\n\n{}", chosen.join("\n\n"))
    } else {
        chosen.join("\n\n")
    }
}

fn parse_consensus_reply(raw: &str) -> (String, bool) {
    let trimmed = raw.trim();
    let agreed = detect_consensus(trimmed);
    if !agreed {
        return (trimmed.to_owned(), false);
    }
    let cleaned = strip_consensus_marker(trimmed);
    let final_text = if cleaned.is_empty() {
        "已与同伴达成一致共识。".to_owned()
    } else {
        cleaned
    };
    (final_text, true)
}

fn detect_consensus(text: &str) -> bool {
    text.to_ascii_uppercase().contains(CONSENSUS_MARKER)
}

fn strip_consensus_marker(text: &str) -> String {
    let upper = text.to_ascii_uppercase();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(rel) = upper[cursor..].find(CONSENSUS_MARKER) {
        let start = cursor + rel;
        out.push_str(&text[cursor..start]);
        cursor = start + CONSENSUS_MARKER.len();
    }
    out.push_str(&text[cursor..]);
    out.trim().to_owned()
}

fn synthesize_deterministic_summary(
    discussion: &AgentDiscussion,
    participants: &[TeamAssistant],
    turns: &[DiscussionTurn],
    early_consensus: bool,
) -> String {
    let names = if participants.is_empty() {
        discussion.participant_ids.join("、")
    } else {
        participants
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>()
            .join("、")
    };
    let status_note = if early_consensus {
        "所有参与助手已达成共识"
    } else {
        "已完成当前讨论阶段"
    };

    let mut latest_by_speaker: Vec<(String, String)> = Vec::new();
    for turn in turns.iter().rev() {
        if turn.speaker_kind == DiscussionSpeakerKind::Summary {
            continue;
        }
        if !latest_by_speaker.iter().any(|(name, _)| name == &turn.speaker_name) {
            latest_by_speaker.push((
                turn.speaker_name.clone(),
                truncate_chars(turn.content.trim(), 220),
            ));
        }
    }
    latest_by_speaker.reverse();

    let highlights = if latest_by_speaker.is_empty() {
        "- 尚未产生发言记录。".to_owned()
    } else {
        latest_by_speaker
            .into_iter()
            .map(|(name, excerpt)| format!("- **{name}**：{excerpt}"))
            .collect::<Vec<_>>()
            .join("\n")
    };

    format!(
        "### 讨论概览\n\
         - **议题**：{}\n\
         - **模式**：{}\n\
         - **参与方**：{}\n\
         - **状态**：{}\n\n\
         ### 各方最新核心观点\n{}",
        short_title(&discussion.topic),
        mode_label(discussion.mode),
        names,
        status_note,
        highlights
    )
}

fn short_title(text: &str) -> String {
    let line = text.trim().lines().next().unwrap_or("多 Agent 讨论");
    truncate_chars(line, 64)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    if max_chars <= 1 {
        return "…".to_owned();
    }
    let prefix: String = text.chars().take(max_chars - 1).collect();
    format!("{prefix}…")
}

fn append_bounded(output: &mut String, text: &str) {
    let mut end = text
        .len()
        .min(MAX_OUTPUT_BYTES.saturating_sub(output.len()));
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    output.push_str(&text[..end]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_discussion(mode: DiscussionMode) -> AgentDiscussion {
        AgentDiscussion {
            id: "disc-1".into(),
            space_id: SpaceId("space-1".into()),
            room_id: "room-1".into(),
            thread_id: "thread-1".into(),
            topic: "设计分布式任务队列的幂等重试方案".into(),
            mode,
            participant_ids: vec!["a1".into(), "a2".into()],
            max_rounds: 3,
            current_round: 1,
            status: DiscussionStatus::Running,
            summary: None,
            error: None,
            board_card_id: None,
            created_by: MemberId("m1".into()),
            created_at: 1,
            updated_at: 1,
        }
    }

    fn sample_assistants() -> Vec<TeamAssistant> {
        vec![
            TeamAssistant {
                id: "a1".into(),
                name: "后端架构师".into(),
                description: "负责高并发与存储设计".into(),
                instructions: "关注数据一致性".into(),
                harness_id: "mock".into(),
                model: None,
                workspace_id: None,
            },
            TeamAssistant {
                id: "a2".into(),
                name: "稳定性专家".into(),
                description: "负责容错与可观测性".into(),
                instructions: String::new(),
                harness_id: "mock".into(),
                model: None,
                workspace_id: None,
            },
        ]
    }

    #[test]
    fn consensus_marker_detection_and_stripping() {
        let (clean, agreed) = parse_consensus_reply("赞同采用幂等键 + 死信队列。\n[consensus]");
        assert!(agreed);
        assert_eq!(clean, "赞同采用幂等键 + 死信队列。");

        let (fallback, agreed_only) = parse_consensus_reply("[CONSENSUS]");
        assert!(agreed_only);
        assert!(!fallback.is_empty());

        let (plain, not_agreed) = parse_consensus_reply("还需要评估背压策略。");
        assert!(!not_agreed);
        assert_eq!(plain, "还需要评估背压策略。");
    }

    #[test]
    fn bounded_transcript_keeps_latest_turns_within_budget() {
        let turns = (1..=6)
            .map(|seq| DiscussionTurn {
                id: format!("t-{seq}"),
                discussion_id: "disc-1".into(),
                round: seq,
                seq,
                speaker_kind: if seq == 5 {
                    DiscussionSpeakerKind::Member
                } else {
                    DiscussionSpeakerKind::Assistant
                },
                speaker_id: Some(format!("s-{seq}")),
                speaker_name: if seq == 5 {
                    "Alice".into()
                } else {
                    format!("Agent-{seq}")
                },
                session_id: None,
                message_id: None,
                content: "甲".repeat(300),
                agreed: false,
                created_at: i64::from(seq),
            })
            .collect::<Vec<_>>();

        let rendered = format_bounded_transcript(&turns, 700);
        assert!(rendered.contains("已省略较早的"));
        assert!(rendered.contains("[人工插话 · Alice]"));
        assert!(rendered.contains("Agent-6"));
        assert!(!rendered.contains("Agent-1"));
    }

    #[test]
    fn prompt_templates_avoid_mock_harness_trigger_keywords() {
        let assistants = sample_assistants();
        for mode in [
            DiscussionMode::RoundRobin,
            DiscussionMode::Debate,
            DiscussionMode::Review,
        ] {
            let discussion = sample_discussion(mode);
            let turn_prompt = build_turn_prompt(&discussion, &assistants[0], &assistants, 1, &[]);
            let summary_prompt = build_summary_prompt(&discussion, &assistants, &[], false);
            let forbidden_words = [
                "approve",
                "deploy",
                "fail",
                "slow",
                "审批",
                "慢速",
                "触发失败",
            ];
            for prompt in [&turn_prompt, &summary_prompt] {
                let lower = prompt.to_lowercase();
                for forbidden in forbidden_words {
                    assert!(
                        !lower.contains(forbidden) && !prompt.contains(forbidden),
                        "prompt must not contain mock trigger `{forbidden}`"
                    );
                }
            }
        }
    }

    #[test]
    fn deterministic_summary_includes_key_viewpoints() {
        let discussion = sample_discussion(DiscussionMode::Review);
        let assistants = sample_assistants();
        let turns = vec![DiscussionTurn {
            id: "t1".into(),
            discussion_id: discussion.id.clone(),
            round: 1,
            seq: 1,
            speaker_kind: DiscussionSpeakerKind::Assistant,
            speaker_id: Some("a1".into()),
            speaker_name: "后端架构师".into(),
            session_id: None,
            message_id: None,
            content: "建议在任务表引入唯一幂等键。".into(),
            agreed: true,
            created_at: 10,
        }];
        let summary = synthesize_deterministic_summary(&discussion, &assistants, &turns, true);
        assert!(summary.contains("后端架构师"));
        assert!(summary.contains("唯一幂等键"));
        assert!(summary.contains("达成共识"));
    }
}
