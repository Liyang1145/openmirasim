//! Persistence for multi-agent roundtable discussions and their turn transcripts.

use super::team::{
    NewMessage, active_assistant, append_message, bump_room, bump_space, ensure_lobby, id,
    room_by_id, visible_room,
};
use super::{Db, enum_str, from_json, parse_enum, storage, to_json};
use om_core::auth::Principal;
use om_core::ids::{MemberId, SessionId, SpaceId};
use om_core::team::{TeamAssistant, TeamMessage, TeamRoom, TeamRoomKind, TeamSpeaker};
use om_core::{CoreError, CoreResult, now_ms};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

const DISCUSSION_COLUMNS: &str = "id, space_id, room_id, thread_id, topic, mode, \
    participant_ids_json, max_rounds, current_round, status, summary, error, board_card_id, \
    created_by, created_at, updated_at";

const TURN_COLUMNS: &str = "id, discussion_id, round, seq, speaker_kind, speaker_id, \
    speaker_name, session_id, message_id, content, agreed, created_at";

const MAX_LIST_DISCUSSIONS: u32 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DiscussionMode {
    #[default]
    RoundRobin,
    Debate,
    Review,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscussionStatus {
    Running,
    Paused,
    Completed,
    Stopped,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscussionSpeakerKind {
    Assistant,
    Member,
    Summary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDiscussion {
    pub id: String,
    pub space_id: SpaceId,
    pub room_id: String,
    pub thread_id: String,
    pub topic: String,
    pub mode: DiscussionMode,
    pub participant_ids: Vec<String>,
    pub max_rounds: u32,
    pub current_round: u32,
    pub status: DiscussionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_card_id: Option<String>,
    pub created_by: MemberId,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscussionTurn {
    pub id: String,
    pub discussion_id: String,
    pub round: u32,
    pub seq: u32,
    pub speaker_kind: DiscussionSpeakerKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker_id: Option<String>,
    pub speaker_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    pub content: String,
    pub agreed: bool,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateDiscussionRecord {
    pub space_id: SpaceId,
    pub room_id: String,
    pub thread_id: String,
    pub topic: String,
    pub mode: DiscussionMode,
    pub participant_ids: Vec<String>,
    pub max_rounds: u32,
    pub board_card_id: Option<String>,
    pub created_by: MemberId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewDiscussionTurn {
    pub discussion_id: String,
    pub round: u32,
    pub speaker_kind: DiscussionSpeakerKind,
    pub speaker_id: Option<String>,
    pub speaker_name: String,
    pub session_id: Option<SessionId>,
    pub message_id: Option<String>,
    pub content: String,
    pub agreed: bool,
}

fn discussion_row(row: &Row<'_>) -> rusqlite::Result<AgentDiscussion> {
    let mode_str: String = row.get(5)?;
    let participants_json: String = row.get(6)?;
    let status_str: String = row.get(9)?;
    Ok(AgentDiscussion {
        id: row.get(0)?,
        space_id: SpaceId(row.get(1)?),
        room_id: row.get(2)?,
        thread_id: row.get(3)?,
        topic: row.get(4)?,
        mode: parse_enum(5, &mode_str)?,
        participant_ids: from_json(6, &participants_json)?,
        max_rounds: row.get(7)?,
        current_round: row.get(8)?,
        status: parse_enum(9, &status_str)?,
        summary: row.get(10)?,
        error: row.get(11)?,
        board_card_id: row.get(12)?,
        created_by: MemberId(row.get(13)?),
        created_at: row.get(14)?,
        updated_at: row.get(15)?,
    })
}

fn turn_row(row: &Row<'_>) -> rusqlite::Result<DiscussionTurn> {
    let kind_str: String = row.get(4)?;
    Ok(DiscussionTurn {
        id: row.get(0)?,
        discussion_id: row.get(1)?,
        round: row.get(2)?,
        seq: row.get(3)?,
        speaker_kind: parse_enum(4, &kind_str)?,
        speaker_id: row.get(5)?,
        speaker_name: row.get(6)?,
        session_id: row.get::<_, Option<String>>(7)?.map(SessionId),
        message_id: row.get(8)?,
        content: row.get(9)?,
        agreed: row.get(10)?,
        created_at: row.get(11)?,
    })
}

fn discussion_by_id(
    conn: &Connection,
    space_id: &SpaceId,
    discussion_id: &str,
) -> CoreResult<AgentDiscussion> {
    conn.query_row(
        &format!(
            "SELECT {DISCUSSION_COLUMNS} FROM agent_discussions
             WHERE space_id = ?1 AND id = ?2"
        ),
        params![space_id.as_str(), discussion_id],
        discussion_row,
    )
    .optional()
    .map_err(storage)?
    .ok_or_else(|| CoreError::NotFound("discussion".into()))
}

impl Db {
    pub(crate) async fn resolve_discussion_room(
        &self,
        p: &Principal,
        room_id: Option<String>,
    ) -> CoreResult<TeamRoom> {
        let p = p.clone();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let location = match room_id.as_deref() {
                Some(rid) if !rid.trim().is_empty() => {
                    let room = visible_room(&tx, &p, rid.trim())?;
                    if room.room.kind != TeamRoomKind::Channel {
                        return Err(CoreError::InvalidInput(
                            "multi-agent discussions can only run in a space channel".into(),
                        ));
                    }
                    room
                }
                _ => ensure_lobby(&tx, &p.space_id)?,
            };
            tx.commit().map_err(storage)?;
            Ok(location.room)
        })
        .await
    }

    pub(crate) async fn resolve_discussion_participants(
        &self,
        space_id: &SpaceId,
        participant_ids: &[String],
    ) -> CoreResult<Vec<TeamAssistant>> {
        let space_id = space_id.clone();
        let participant_ids = participant_ids.to_vec();
        self.read(move |conn| {
            let mut resolved = Vec::with_capacity(participant_ids.len());
            for assistant_id in &participant_ids {
                resolved.push(active_assistant(conn, &space_id, assistant_id)?);
            }
            Ok(resolved)
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn post_discussion_message(
        &self,
        room_id: String,
        thread_id: Option<String>,
        speaker: TeamSpeaker,
        author_name: String,
        member_id: Option<MemberId>,
        assistant_id: Option<String>,
        session_id: Option<SessionId>,
        text: String,
    ) -> CoreResult<TeamMessage> {
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let room = room_by_id(&tx, &room_id)?;
            let message = append_message(
                &tx,
                &room,
                NewMessage {
                    thread: thread_id.as_deref(),
                    speaker,
                    name: &author_name,
                    member_id: member_id.as_ref(),
                    assistant_id: assistant_id.as_deref(),
                    text: &text,
                    session_id: session_id.as_ref(),
                },
            )?;
            tx.commit().map_err(storage)?;
            Ok(message)
        })
        .await
    }

    pub(crate) async fn create_discussion(
        &self,
        rec: CreateDiscussionRecord,
    ) -> CoreResult<AgentDiscussion> {
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let discussion_id = id();
            let now = now_ms();
            let participants_json = to_json(&rec.participant_ids).map_err(storage)?;
            tx.execute(
                "INSERT INTO agent_discussions (
                    id, space_id, room_id, thread_id, topic, mode, participant_ids_json,
                    max_rounds, current_round, status, summary, error, board_card_id,
                    created_by, created_at, updated_at
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                    ?8, 0, 'running', NULL, NULL, ?9,
                    ?10, ?11, ?11
                 )",
                params![
                    discussion_id,
                    rec.space_id.as_str(),
                    rec.room_id,
                    rec.thread_id,
                    rec.topic,
                    enum_str(&rec.mode),
                    participants_json,
                    rec.max_rounds,
                    rec.board_card_id,
                    rec.created_by.as_str(),
                    now,
                ],
            )
            .map_err(storage)?;
            if let Some(card_id) = rec.board_card_id.as_deref() {
                let updated = tx
                    .execute(
                        "UPDATE team_board_cards
                         SET discussion_id = ?1, updated_at = ?2
                         WHERE space_id = ?3 AND id = ?4",
                        params![discussion_id, now, rec.space_id.as_str(), card_id],
                    )
                    .map_err(storage)?;
                if updated > 0 {
                    bump_space(&tx, &rec.space_id)?;
                }
            }
            let room = room_by_id(&tx, &rec.room_id)?;
            bump_room(&tx, &room)?;
            let created = discussion_by_id(&tx, &rec.space_id, &discussion_id)?;
            tx.commit().map_err(storage)?;
            Ok(created)
        })
        .await
    }

    pub(crate) async fn get_discussion(
        &self,
        space_id: &SpaceId,
        discussion_id: &str,
    ) -> CoreResult<AgentDiscussion> {
        let space_id = space_id.clone();
        let discussion_id = discussion_id.to_owned();
        self.read(move |conn| discussion_by_id(conn, &space_id, &discussion_id))
            .await
    }

    pub(crate) async fn list_discussions(
        &self,
        space_id: &SpaceId,
        room_id: Option<&str>,
    ) -> CoreResult<Vec<AgentDiscussion>> {
        let space_id = space_id.clone();
        let room_id = room_id.map(str::to_owned);
        self.read(move |conn| {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {DISCUSSION_COLUMNS} FROM agent_discussions
                     WHERE space_id = ?1 AND (?2 IS NULL OR room_id = ?2)
                     ORDER BY updated_at DESC, id DESC LIMIT ?3"
                ))
                .map_err(storage)?;
            let rows = stmt
                .query_map(
                    params![space_id.as_str(), room_id, MAX_LIST_DISCUSSIONS],
                    discussion_row,
                )
                .map_err(storage)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(storage)
        })
        .await
    }

    pub(crate) async fn update_discussion_progress(
        &self,
        space_id: &SpaceId,
        discussion_id: &str,
        status: DiscussionStatus,
        current_round: u32,
        summary: Option<String>,
        error: Option<String>,
    ) -> CoreResult<AgentDiscussion> {
        let space_id = space_id.clone();
        let discussion_id = discussion_id.to_owned();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let changed = tx
                .execute(
                    "UPDATE agent_discussions
                     SET status = ?3, current_round = ?4, summary = ?5, error = ?6, updated_at = ?7
                     WHERE space_id = ?1 AND id = ?2",
                    params![
                        space_id.as_str(),
                        discussion_id,
                        enum_str(&status),
                        current_round,
                        summary,
                        error,
                        now_ms(),
                    ],
                )
                .map_err(storage)?;
            if changed == 0 {
                return Err(CoreError::NotFound("discussion".into()));
            }
            let updated = discussion_by_id(&tx, &space_id, &discussion_id)?;
            bump_room(&tx, &room_by_id(&tx, &updated.room_id)?)?;
            tx.commit().map_err(storage)?;
            Ok(updated)
        })
        .await
    }

    pub(crate) async fn bump_discussion_max_rounds(
        &self,
        space_id: &SpaceId,
        discussion_id: &str,
        extra_rounds: u32,
        hard_cap: u32,
    ) -> CoreResult<AgentDiscussion> {
        let space_id = space_id.clone();
        let discussion_id = discussion_id.to_owned();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let current = discussion_by_id(&tx, &space_id, &discussion_id)?;
            if current.status == DiscussionStatus::Running {
                return Err(CoreError::InvalidInput(
                    "discussion is already running".into(),
                ));
            }
            let extra = extra_rounds.clamp(1, 3);
            if current.current_round >= hard_cap {
                return Err(CoreError::LimitExceeded(format!(
                    "discussion reached the maximum of {hard_cap} rounds"
                )));
            }
            let next_max = current.current_round.saturating_add(extra).min(hard_cap);
            if next_max <= current.current_round {
                return Err(CoreError::LimitExceeded(format!(
                    "discussion reached the maximum of {hard_cap} rounds"
                )));
            }
            tx.execute(
                "UPDATE agent_discussions
                 SET max_rounds = ?3, status = 'running', summary = NULL, error = NULL,
                     updated_at = ?4
                 WHERE space_id = ?1 AND id = ?2",
                params![space_id.as_str(), discussion_id, next_max, now_ms()],
            )
            .map_err(storage)?;
            bump_room(&tx, &room_by_id(&tx, &current.room_id)?)?;
            let updated = discussion_by_id(&tx, &space_id, &discussion_id)?;
            tx.commit().map_err(storage)?;
            Ok(updated)
        })
        .await
    }

    pub(crate) async fn append_discussion_turn(
        &self,
        turn: NewDiscussionTurn,
    ) -> CoreResult<DiscussionTurn> {
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let room_id: String = tx
                .query_row(
                    "SELECT room_id FROM agent_discussions WHERE id = ?1",
                    [&turn.discussion_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(storage)?
                .ok_or_else(|| CoreError::NotFound("discussion".into()))?;
            let turn_id = id();
            let now = now_ms();
            let seq: u32 = tx
                .query_row(
                    "INSERT INTO agent_discussion_turns (
                        id, discussion_id, round, seq, speaker_kind, speaker_id, speaker_name,
                        session_id, message_id, content, agreed, created_at
                     )
                     SELECT ?1, ?2, ?3, COALESCE(MAX(seq), 0) + 1, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11
                     FROM agent_discussion_turns
                     WHERE discussion_id = ?2
                     RETURNING seq",
                    params![
                        turn_id,
                        turn.discussion_id,
                        turn.round,
                        enum_str(&turn.speaker_kind),
                        turn.speaker_id,
                        turn.speaker_name,
                        turn.session_id.as_ref().map(SessionId::as_str),
                        turn.message_id,
                        turn.content,
                        turn.agreed,
                        now,
                    ],
                    |r| r.get(0),
                )
                .map_err(storage)?;
            tx.execute(
                "UPDATE agent_discussions SET updated_at = ?2 WHERE id = ?1",
                params![turn.discussion_id, now],
            )
            .map_err(storage)?;
            bump_room(&tx, &room_by_id(&tx, &room_id)?)?;
            tx.commit().map_err(storage)?;
            Ok(DiscussionTurn {
                id: turn_id,
                discussion_id: turn.discussion_id,
                round: turn.round,
                seq,
                speaker_kind: turn.speaker_kind,
                speaker_id: turn.speaker_id,
                speaker_name: turn.speaker_name,
                session_id: turn.session_id,
                message_id: turn.message_id,
                content: turn.content,
                agreed: turn.agreed,
                created_at: now,
            })
        })
        .await
    }

    pub(crate) async fn list_discussion_turns(
        &self,
        space_id: &SpaceId,
        discussion_id: &str,
    ) -> CoreResult<Vec<DiscussionTurn>> {
        let space_id = space_id.clone();
        let discussion_id = discussion_id.to_owned();
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            discussion_by_id(&tx, &space_id, &discussion_id)?;
            let mut stmt = tx
                .prepare(&format!(
                    "SELECT {TURN_COLUMNS} FROM agent_discussion_turns
                     WHERE discussion_id = ?1 ORDER BY seq ASC"
                ))
                .map_err(storage)?;
            let rows = stmt
                .query_map([discussion_id.as_str()], turn_row)
                .map_err(storage)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(storage)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Auth;
    use tempfile::TempDir;

    async fn setup_fixture() -> (TempDir, Db, Principal, TeamRoom, TeamMessage) {
        let temp = tempfile::tempdir().unwrap();
        let db = Db::open(temp.path().join("discussions.sqlite")).unwrap();
        db.write(|conn| {
            conn.execute_batch(include_str!("migrations/discussions.sql"))
                .map_err(storage)
        })
        .await
        .unwrap();
        let space = db.ensure_space("Alpha").await.unwrap();
        let auth = Auth::new(db.clone());
        let (_, issued) = auth
            .bootstrap_owner(&space, "Owner", "test")
            .await
            .unwrap()
            .unwrap();
        let principal = auth.authenticate(&issued.secret).await.unwrap();
        let room = db.resolve_discussion_room(&principal, None).await.unwrap();
        let anchor = db
            .post_discussion_message(
                room.id.clone(),
                None,
                TeamSpeaker::Member,
                principal.display_name.clone(),
                Some(principal.member_id.clone()),
                None,
                None,
                "Roundtable anchor".into(),
            )
            .await
            .unwrap();
        (temp, db, principal, room, anchor)
    }

    #[tokio::test]
    async fn discussion_crud_turns_and_progress() {
        let (_temp, db, p, room, anchor) = setup_fixture().await;
        let created = db
            .create_discussion(CreateDiscussionRecord {
                space_id: p.space_id.clone(),
                room_id: room.id.clone(),
                thread_id: anchor.id.clone(),
                topic: "Compare event sourcing vs snapshots".into(),
                mode: DiscussionMode::Debate,
                participant_ids: vec!["asst-1".into(), "asst-2".into()],
                max_rounds: 3,
                board_card_id: Some("card-42".into()),
                created_by: p.member_id.clone(),
            })
            .await
            .unwrap();
        assert_eq!(created.status, DiscussionStatus::Running);
        assert_eq!(created.current_round, 0);
        assert_eq!(created.mode, DiscussionMode::Debate);
        assert_eq!(created.board_card_id.as_deref(), Some("card-42"));

        let listed = db
            .list_discussions(&p.space_id, Some(&room.id))
            .await
            .unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, created.id);

        let t1 = db
            .append_discussion_turn(NewDiscussionTurn {
                discussion_id: created.id.clone(),
                round: 1,
                speaker_kind: DiscussionSpeakerKind::Assistant,
                speaker_id: Some("asst-1".into()),
                speaker_name: "Architect".into(),
                session_id: None,
                message_id: None,
                content: "Event sourcing keeps complete auditability.".into(),
                agreed: false,
            })
            .await
            .unwrap();
        let t2 = db
            .append_discussion_turn(NewDiscussionTurn {
                discussion_id: created.id.clone(),
                round: 1,
                speaker_kind: DiscussionSpeakerKind::Member,
                speaker_id: Some(p.member_id.to_string()),
                speaker_name: p.display_name.clone(),
                session_id: None,
                message_id: None,
                content: "Consider SQLite write amplification.".into(),
                agreed: false,
            })
            .await
            .unwrap();
        let t3 = db
            .append_discussion_turn(NewDiscussionTurn {
                discussion_id: created.id.clone(),
                round: 2,
                speaker_kind: DiscussionSpeakerKind::Assistant,
                speaker_id: Some("asst-2".into()),
                speaker_name: "DBA".into(),
                session_id: None,
                message_id: None,
                content: "Hybrid snapshots every 100 events solve both.".into(),
                agreed: true,
            })
            .await
            .unwrap();
        assert_eq!((t1.seq, t2.seq, t3.seq), (1, 2, 3));
        assert!(t3.agreed);

        let turns = db
            .list_discussion_turns(&p.space_id, &created.id)
            .await
            .unwrap();
        assert_eq!(turns.len(), 3);
        assert_eq!(turns[1].speaker_kind, DiscussionSpeakerKind::Member);

        let done = db
            .update_discussion_progress(
                &p.space_id,
                &created.id,
                DiscussionStatus::Completed,
                2,
                Some("Agreed on hybrid snapshots.".into()),
                None,
            )
            .await
            .unwrap();
        assert_eq!(done.status, DiscussionStatus::Completed);
        assert_eq!(done.current_round, 2);
        assert_eq!(done.summary.as_deref(), Some("Agreed on hybrid snapshots."));
    }

    #[tokio::test]
    async fn bump_max_rounds_enforces_running_guard_and_hard_cap() {
        let (_temp, db, p, room, anchor) = setup_fixture().await;
        let created = db
            .create_discussion(CreateDiscussionRecord {
                space_id: p.space_id.clone(),
                room_id: room.id.clone(),
                thread_id: anchor.id.clone(),
                topic: "API pagination strategy".into(),
                mode: DiscussionMode::Review,
                participant_ids: vec!["a1".into(), "a2".into()],
                max_rounds: 2,
                board_card_id: None,
                created_by: p.member_id.clone(),
            })
            .await
            .unwrap();

        let err = db
            .bump_discussion_max_rounds(&p.space_id, &created.id, 1, 12)
            .await;
        assert!(matches!(err, Err(CoreError::InvalidInput(_))));

        db.update_discussion_progress(
            &p.space_id,
            &created.id,
            DiscussionStatus::Completed,
            2,
            Some("Initial consensus".into()),
            None,
        )
        .await
        .unwrap();

        let continued = db
            .bump_discussion_max_rounds(&p.space_id, &created.id, 2, 12)
            .await
            .unwrap();
        assert_eq!(continued.status, DiscussionStatus::Running);
        assert_eq!(continued.max_rounds, 4);
        assert!(continued.summary.is_none());

        db.update_discussion_progress(
            &p.space_id,
            &created.id,
            DiscussionStatus::Stopped,
            12,
            None,
            None,
        )
        .await
        .unwrap();

        let err = db
            .bump_discussion_max_rounds(&p.space_id, &created.id, 1, 12)
            .await;
        assert!(matches!(err, Err(CoreError::LimitExceeded(_))));
    }

    #[tokio::test]
    async fn discussions_are_isolated_across_spaces() {
        let (_temp, db, p, room, anchor) = setup_fixture().await;
        let created = db
            .create_discussion(CreateDiscussionRecord {
                space_id: p.space_id.clone(),
                room_id: room.id.clone(),
                thread_id: anchor.id.clone(),
                topic: "Private space topic".into(),
                mode: DiscussionMode::RoundRobin,
                participant_ids: vec!["a1".into(), "a2".into()],
                max_rounds: 3,
                board_card_id: None,
                created_by: p.member_id.clone(),
            })
            .await
            .unwrap();

        let other_space = db.ensure_space("Beta").await.unwrap();
        assert!(matches!(
            db.get_discussion(&other_space, &created.id).await,
            Err(CoreError::NotFound(_))
        ));
        assert!(matches!(
            db.list_discussion_turns(&other_space, &created.id).await,
            Err(CoreError::NotFound(_))
        ));
        assert!(
            db.list_discussions(&other_space, None)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn create_discussion_links_board_card_and_bumps_space_revision() {
        let (_temp, db, p, room, anchor) = setup_fixture().await;
        let card = db
            .create_board_card(
                &p.space_id,
                &p.member_id,
                crate::db::board::CreateBoardCard {
                    title: "Linked Kanban task".into(),
                    description: "Needs roundtable review".into(),
                    column: crate::db::board::BoardColumn::Todo,
                    priority: crate::db::board::BoardPriority::P1,
                    labels: vec![],
                    assignee_member_id: None,
                    assignee_assistant_id: None,
                    session_id: None,
                    discussion_id: None,
                    linked_file_ids: vec![],
                },
            )
            .await
            .unwrap();
        assert!(card.discussion_id.is_none());

        let rev_before = db.team_revision(&p).await.unwrap();
        let created = db
            .create_discussion(CreateDiscussionRecord {
                space_id: p.space_id.clone(),
                room_id: room.id.clone(),
                thread_id: anchor.id.clone(),
                topic: "Linked discussion".into(),
                mode: DiscussionMode::Review,
                participant_ids: vec!["a1".into(), "a2".into()],
                max_rounds: 2,
                board_card_id: Some(card.id.clone()),
                created_by: p.member_id.clone(),
            })
            .await
            .unwrap();

        let reloaded = db.get_board_card(&p.space_id, &card.id).await.unwrap();
        assert_eq!(reloaded.discussion_id.as_deref(), Some(created.id.as_str()));
        assert!(db.team_revision(&p).await.unwrap() > rev_before);
    }
}
