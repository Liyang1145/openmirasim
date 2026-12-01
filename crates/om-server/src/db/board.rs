//! SQLite persistence for the interactive Team Kanban Board (`team_board_cards`).

use super::team::{bump_space, id as new_id};
use super::{Db, from_json, parse_enum, storage, to_json};
use om_core::ids::{MemberId, SessionId, SpaceId};
use om_core::{CoreError, CoreResult, now_ms};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Deserializer, Serialize};

const MAX_TITLE_CHARS: usize = 200;
const MAX_DESCRIPTION_CHARS: usize = 8_000;
const MAX_LABELS: usize = 12;
const MAX_LABEL_CHARS: usize = 32;
const MAX_LINKED_FILES: usize = 32;
const MAX_REF_ID_CHARS: usize = 128;

const CARD_COLUMNS: &str = "id, space_id, column_key, position, title, description, priority, \
    labels_json, assignee_member_id, assignee_assistant_id, session_id, discussion_id, \
    linked_file_ids_json, created_by, created_at, updated_at";

/// Workflow column on the team Kanban board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardColumn {
    #[default]
    Todo,
    InProgress,
    InReview,
    Done,
}

impl BoardColumn {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::InProgress => "in_progress",
            Self::InReview => "in_review",
            Self::Done => "done",
        }
    }
}

/// Priority level of a Kanban board card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardPriority {
    P0,
    P1,
    #[default]
    P2,
    P3,
}

impl BoardPriority {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::P0 => "p0",
            Self::P1 => "p1",
            Self::P2 => "p2",
            Self::P3 => "p3",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::P0 => "P0",
            Self::P1 => "P1",
            Self::P2 => "P2",
            Self::P3 => "P3",
        }
    }
}

/// A persisted Kanban card scoped to a team space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardCard {
    pub id: String,
    pub space_id: String,
    pub column: BoardColumn,
    pub position: usize,
    pub title: String,
    pub description: String,
    pub priority: BoardPriority,
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee_member_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee_assistant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discussion_id: Option<String>,
    #[serde(default)]
    pub linked_file_ids: Vec<String>,
    pub created_by: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Input payload for creating a Kanban card.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CreateBoardCard {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, alias = "column_key")]
    pub column: BoardColumn,
    #[serde(default)]
    pub priority: BoardPriority,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub assignee_member_id: Option<String>,
    #[serde(default)]
    pub assignee_assistant_id: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub discussion_id: Option<String>,
    #[serde(default)]
    pub linked_file_ids: Vec<String>,
}

// An absent PATCH field preserves the existing value; an explicit `null` clears it.
fn nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Partial update payload for editing a Kanban card.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UpdateBoardCard {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, alias = "column_key")]
    pub column: Option<BoardColumn>,
    #[serde(default)]
    pub priority: Option<BoardPriority>,
    #[serde(default)]
    pub labels: Option<Vec<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub assignee_member_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub assignee_assistant_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub session_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub discussion_id: Option<Option<String>>,
    #[serde(default)]
    pub linked_file_ids: Option<Vec<String>>,
}

/// Payload for moving/reordering a card within or across columns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveBoardCard {
    #[serde(alias = "column_key")]
    pub column: BoardColumn,
    pub position: usize,
}

fn validate_title(raw: &str) -> CoreResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::InvalidInput("卡片标题不能为空".into()));
    }
    if trimmed.chars().take(MAX_TITLE_CHARS + 1).count() > MAX_TITLE_CHARS {
        return Err(CoreError::InvalidInput(format!(
            "卡片标题最多 {MAX_TITLE_CHARS} 个字符"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(CoreError::InvalidInput("卡片标题不能包含控制字符".into()));
    }
    Ok(trimmed.to_owned())
}

fn validate_description(raw: &str) -> CoreResult<String> {
    let trimmed = raw.trim();
    if trimmed.chars().take(MAX_DESCRIPTION_CHARS + 1).count() > MAX_DESCRIPTION_CHARS {
        return Err(CoreError::InvalidInput(format!(
            "卡片描述最多 {MAX_DESCRIPTION_CHARS} 个字符"
        )));
    }
    Ok(trimmed.to_owned())
}

fn validate_labels(raw: &[String]) -> CoreResult<Vec<String>> {
    let mut out = Vec::with_capacity(raw.len().min(MAX_LABELS));
    for item in raw {
        let label = item.trim();
        if label.is_empty() {
            return Err(CoreError::InvalidInput("标签不能为空".into()));
        }
        if label.chars().take(MAX_LABEL_CHARS + 1).count() > MAX_LABEL_CHARS {
            return Err(CoreError::InvalidInput(format!(
                "单个标签最多 {MAX_LABEL_CHARS} 个字符"
            )));
        }
        if label.chars().any(char::is_control) {
            return Err(CoreError::InvalidInput("标签不能包含控制字符".into()));
        }
        if !out.iter().any(|seen| seen == label) {
            out.push(label.to_owned());
        }
    }
    if out.len() > MAX_LABELS {
        return Err(CoreError::InvalidInput(format!(
            "每张卡片最多添加 {MAX_LABELS} 个标签"
        )));
    }
    Ok(out)
}

fn validate_optional_ref(field: &str, raw: Option<String>) -> CoreResult<Option<String>> {
    let Some(value) = raw else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().take(MAX_REF_ID_CHARS + 1).count() > MAX_REF_ID_CHARS
        || trimmed.chars().any(char::is_control)
    {
        return Err(CoreError::InvalidInput(format!("{field} 格式无效")));
    }
    Ok(Some(trimmed.to_owned()))
}

fn validate_linked_file_ids(raw: &[String]) -> CoreResult<Vec<String>> {
    let mut out = Vec::with_capacity(raw.len().min(MAX_LINKED_FILES));
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty()
            || trimmed.chars().take(MAX_REF_ID_CHARS + 1).count() > MAX_REF_ID_CHARS
            || trimmed.chars().any(char::is_control)
        {
            return Err(CoreError::InvalidInput("关联文件 ID 格式无效".into()));
        }
        if !out.iter().any(|seen| seen == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    if out.len() > MAX_LINKED_FILES {
        return Err(CoreError::InvalidInput(format!(
            "每张卡片最多关联 {MAX_LINKED_FILES} 个文件"
        )));
    }
    Ok(out)
}

fn card_row(row: &Row<'_>) -> rusqlite::Result<BoardCard> {
    let pos: i64 = row.get(3)?;
    Ok(BoardCard {
        id: row.get(0)?,
        space_id: row.get(1)?,
        column: parse_enum(2, &row.get::<_, String>(2)?)?,
        position: usize::try_from(pos.max(0)).unwrap_or(0),
        title: row.get(4)?,
        description: row.get(5)?,
        priority: parse_enum(6, &row.get::<_, String>(6)?)?,
        labels: from_json(7, &row.get::<_, String>(7)?)?,
        assignee_member_id: row.get(8)?,
        assignee_assistant_id: row.get(9)?,
        session_id: row.get(10)?,
        discussion_id: row.get(11)?,
        linked_file_ids: from_json(12, &row.get::<_, String>(12)?)?,
        created_by: row.get(13)?,
        created_at: row.get(14)?,
        updated_at: row.get(15)?,
    })
}

fn load_card(conn: &Connection, space_id: &SpaceId, id: &str) -> CoreResult<BoardCard> {
    conn.query_row(
        &format!("SELECT {CARD_COLUMNS} FROM team_board_cards WHERE space_id = ?1 AND id = ?2"),
        params![space_id.as_str(), id],
        card_row,
    )
    .optional()
    .map_err(storage)?
    .ok_or_else(|| CoreError::NotFound("看板卡片".into()))
}

fn column_card_ids_excluding(
    tx: &Transaction<'_>,
    space_id: &SpaceId,
    column: BoardColumn,
    exclude_id: Option<&str>,
) -> CoreResult<Vec<String>> {
    let mut stmt = tx
        .prepare(
            "SELECT id FROM team_board_cards
             WHERE space_id = ?1 AND column_key = ?2 AND (?3 IS NULL OR id <> ?3)
             ORDER BY position ASC, updated_at DESC, id ASC",
        )
        .map_err(storage)?;
    let rows = stmt
        .query_map(params![space_id.as_str(), column.as_str(), exclude_id], |r| {
            r.get::<_, String>(0)
        })
        .map_err(storage)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(storage)
}

fn reindex_column_positions(
    tx: &Transaction<'_>,
    space_id: &SpaceId,
    ids: &[String],
) -> CoreResult<()> {
    let mut stmt = tx
        .prepare(
            "UPDATE team_board_cards SET position = ?1 WHERE space_id = ?2 AND id = ?3",
        )
        .map_err(storage)?;
    for (idx, card_id) in ids.iter().enumerate() {
        stmt.execute(params![idx as i64, space_id.as_str(), card_id])
            .map_err(storage)?;
    }
    Ok(())
}

fn move_card_in_tx(
    tx: &Transaction<'_>,
    space_id: &SpaceId,
    card: &BoardCard,
    to_column: BoardColumn,
    to_position: usize,
    now: i64,
) -> CoreResult<()> {
    if card.column == to_column {
        let mut siblings = column_card_ids_excluding(tx, space_id, to_column, Some(&card.id))?;
        let target = to_position.min(siblings.len());
        siblings.insert(target, card.id.clone());
        reindex_column_positions(tx, space_id, &siblings)?;
        tx.execute(
            "UPDATE team_board_cards SET updated_at = ?1 WHERE space_id = ?2 AND id = ?3",
            params![now, space_id.as_str(), card.id],
        )
        .map_err(storage)?;
    } else {
        let source_ids = column_card_ids_excluding(tx, space_id, card.column, Some(&card.id))?;
        reindex_column_positions(tx, space_id, &source_ids)?;

        let mut dest_ids = column_card_ids_excluding(tx, space_id, to_column, Some(&card.id))?;
        let target = to_position.min(dest_ids.len());
        dest_ids.insert(target, card.id.clone());

        tx.execute(
            "UPDATE team_board_cards SET column_key = ?1, position = ?2, updated_at = ?3
             WHERE space_id = ?4 AND id = ?5",
            params![
                to_column.as_str(),
                target as i64,
                now,
                space_id.as_str(),
                card.id
            ],
        )
        .map_err(storage)?;
        reindex_column_positions(tx, space_id, &dest_ids)?;
    }
    Ok(())
}

impl Db {
    /// Lists every board card in `space_id`, ordered by column, `position ASC`, `updated_at DESC`.
    pub async fn list_board_cards(&self, space_id: &SpaceId) -> CoreResult<Vec<BoardCard>> {
        let space_id = space_id.clone();
        self.read(move |conn| {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {CARD_COLUMNS} FROM team_board_cards
                     WHERE space_id = ?1
                     ORDER BY CASE column_key
                         WHEN 'todo' THEN 0
                         WHEN 'in_progress' THEN 1
                         WHEN 'in_review' THEN 2
                         WHEN 'done' THEN 3
                         ELSE 4
                     END ASC, position ASC, updated_at DESC, id ASC"
                ))
                .map_err(storage)?;
            let rows = stmt
                .query_map([space_id.as_str()], card_row)
                .map_err(storage)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(storage)
        })
        .await
    }

    /// Loads a single board card by id, scoped to `space_id`.
    pub async fn get_board_card(&self, space_id: &SpaceId, id: &str) -> CoreResult<BoardCard> {
        let space_id = space_id.clone();
        let id = id.to_owned();
        self.read(move |conn| load_card(conn, &space_id, &id)).await
    }

    /// Creates a new board card at the end of its target column inside `BEGIN IMMEDIATE`.
    pub async fn create_board_card(
        &self,
        space_id: &SpaceId,
        created_by: &MemberId,
        input: CreateBoardCard,
    ) -> CoreResult<BoardCard> {
        let title = validate_title(&input.title)?;
        let description = validate_description(&input.description)?;
        let labels = validate_labels(&input.labels)?;
        let assignee_member_id =
            validate_optional_ref("assignee_member_id", input.assignee_member_id)?;
        let assignee_assistant_id =
            validate_optional_ref("assignee_assistant_id", input.assignee_assistant_id)?;
        let session_id = validate_optional_ref("session_id", input.session_id)?;
        let discussion_id = validate_optional_ref("discussion_id", input.discussion_id)?;
        let linked_file_ids = validate_linked_file_ids(&input.linked_file_ids)?;

        let space_id = space_id.clone();
        let created_by = created_by.clone();
        let column = input.column;
        let priority = input.priority;

        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let next_pos: i64 = tx
                .query_row(
                    "SELECT COALESCE(MAX(position) + 1, 0) FROM team_board_cards
                     WHERE space_id = ?1 AND column_key = ?2",
                    params![space_id.as_str(), column.as_str()],
                    |r| r.get(0),
                )
                .map_err(storage)?;
            let card_id = new_id();
            let now = now_ms();
            let labels_json = to_json(&labels).map_err(storage)?;
            let linked_files_json = to_json(&linked_file_ids).map_err(storage)?;

            tx.execute(
                "INSERT INTO team_board_cards (
                    id, space_id, column_key, position, title, description, priority,
                    labels_json, assignee_member_id, assignee_assistant_id, session_id,
                    discussion_id, linked_file_ids_json, created_by, created_at, updated_at
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?15
                 )",
                params![
                    card_id,
                    space_id.as_str(),
                    column.as_str(),
                    next_pos,
                    title,
                    description,
                    priority.as_str(),
                    labels_json,
                    assignee_member_id,
                    assignee_assistant_id,
                    session_id,
                    discussion_id,
                    linked_files_json,
                    created_by.as_str(),
                    now,
                ],
            )
            .map_err(storage)?;
            bump_space(&tx, &space_id)?;
            let card = load_card(&tx, &space_id, &card_id)?;
            tx.commit().map_err(storage)?;
            Ok(card)
        })
        .await
    }

    /// Updates mutable fields of a board card and refreshes `updated_at`.
    pub async fn update_board_card(
        &self,
        space_id: &SpaceId,
        id: &str,
        input: UpdateBoardCard,
    ) -> CoreResult<BoardCard> {
        let title = input.title.as_deref().map(validate_title).transpose()?;
        let description = input
            .description
            .as_deref()
            .map(validate_description)
            .transpose()?;
        let labels = input.labels.as_deref().map(validate_labels).transpose()?;
        let assignee_member_id = input
            .assignee_member_id
            .map(|v| validate_optional_ref("assignee_member_id", v))
            .transpose()?;
        let assignee_assistant_id = input
            .assignee_assistant_id
            .map(|v| validate_optional_ref("assignee_assistant_id", v))
            .transpose()?;
        let session_id = input
            .session_id
            .map(|v| validate_optional_ref("session_id", v))
            .transpose()?;
        let discussion_id = input
            .discussion_id
            .map(|v| validate_optional_ref("discussion_id", v))
            .transpose()?;
        let linked_file_ids = input
            .linked_file_ids
            .as_deref()
            .map(validate_linked_file_ids)
            .transpose()?;

        let space_id = space_id.clone();
        let id = id.to_owned();
        let next_column = input.column;
        let next_priority = input.priority;

        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let existing = load_card(&tx, &space_id, &id)?;
            let now = now_ms();

            let merged_title = title.unwrap_or_else(|| existing.title.clone());
            let merged_description = description.unwrap_or_else(|| existing.description.clone());
            let merged_priority = next_priority.unwrap_or(existing.priority);
            let merged_labels = labels.unwrap_or_else(|| existing.labels.clone());
            let merged_assignee_member =
                assignee_member_id.unwrap_or_else(|| existing.assignee_member_id.clone());
            let merged_assignee_assistant =
                assignee_assistant_id.unwrap_or_else(|| existing.assignee_assistant_id.clone());
            let merged_session_id = session_id.unwrap_or_else(|| existing.session_id.clone());
            let merged_discussion_id =
                discussion_id.unwrap_or_else(|| existing.discussion_id.clone());
            let merged_linked_files =
                linked_file_ids.unwrap_or_else(|| existing.linked_file_ids.clone());

            let labels_json = to_json(&merged_labels).map_err(storage)?;
            let linked_files_json = to_json(&merged_linked_files).map_err(storage)?;

            tx.execute(
                "UPDATE team_board_cards
                 SET title = ?1, description = ?2, priority = ?3, labels_json = ?4,
                     assignee_member_id = ?5, assignee_assistant_id = ?6, session_id = ?7,
                     discussion_id = ?8, linked_file_ids_json = ?9, updated_at = ?10
                 WHERE space_id = ?11 AND id = ?12",
                params![
                    merged_title,
                    merged_description,
                    merged_priority.as_str(),
                    labels_json,
                    merged_assignee_member,
                    merged_assignee_assistant,
                    merged_session_id,
                    merged_discussion_id,
                    linked_files_json,
                    now,
                    space_id.as_str(),
                    id,
                ],
            )
            .map_err(storage)?;

            if let Some(target_col) = next_column
                && target_col != existing.column
            {
                move_card_in_tx(&tx, &space_id, &existing, target_col, usize::MAX, now)?;
            }

            bump_space(&tx, &space_id)?;
            let card = load_card(&tx, &space_id, &id)?;
            tx.commit().map_err(storage)?;
            Ok(card)
        })
        .await
    }

    /// Atomically moves a card to `(to_column, to_position)` inside `BEGIN IMMEDIATE`,
    /// reindexing source and destination columns so positions stay contiguous `0..N-1`.
    pub async fn move_board_card(
        &self,
        space_id: &SpaceId,
        id: &str,
        to_column: BoardColumn,
        to_position: usize,
    ) -> CoreResult<BoardCard> {
        let space_id = space_id.clone();
        let id = id.to_owned();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let existing = load_card(&tx, &space_id, &id)?;
            let now = now_ms();
            move_card_in_tx(&tx, &space_id, &existing, to_column, to_position, now)?;
            bump_space(&tx, &space_id)?;
            let card = load_card(&tx, &space_id, &id)?;
            tx.commit().map_err(storage)?;
            Ok(card)
        })
        .await
    }

    /// Links a delegated assistant session to a card and moves the card into `in_progress`.
    pub(crate) async fn bind_board_card_delegation(
        &self,
        space_id: &SpaceId,
        id: &str,
        assistant_id: &str,
        session_id: &SessionId,
    ) -> CoreResult<BoardCard> {
        let space_id = space_id.clone();
        let id = id.to_owned();
        let assistant_id = assistant_id.to_owned();
        let session_id = session_id.as_str().to_owned();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let existing = load_card(&tx, &space_id, &id)?;
            let now = now_ms();
            tx.execute(
                "UPDATE team_board_cards
                 SET assignee_assistant_id = ?1, session_id = ?2, updated_at = ?3
                 WHERE space_id = ?4 AND id = ?5",
                params![assistant_id, session_id, now, space_id.as_str(), id],
            )
            .map_err(storage)?;
            if existing.column != BoardColumn::InProgress {
                move_card_in_tx(&tx, &space_id, &existing, BoardColumn::InProgress, 0, now)?;
            }
            bump_space(&tx, &space_id)?;
            let card = load_card(&tx, &space_id, &id)?;
            tx.commit().map_err(storage)?;
            Ok(card)
        })
        .await
    }

    /// Deletes a board card and reindexes remaining cards in its column.
    pub async fn delete_board_card(&self, space_id: &SpaceId, id: &str) -> CoreResult<()> {
        let space_id = space_id.clone();
        let id = id.to_owned();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let existing = load_card(&tx, &space_id, &id)?;
            tx.execute(
                "DELETE FROM team_board_cards WHERE space_id = ?1 AND id = ?2",
                params![space_id.as_str(), id],
            )
            .map_err(storage)?;
            let remaining = column_card_ids_excluding(&tx, &space_id, existing.column, None)?;
            reindex_column_positions(&tx, &space_id, &remaining)?;
            bump_space(&tx, &space_id)?;
            tx.commit().map_err(storage)?;
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn setup_board_db() -> (tempfile::TempDir, Db, SpaceId, MemberId) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("board.sqlite")).unwrap();
        // Ensure board migration is applied even before integration wires it into MIGRATIONS.
        db.write(|conn| {
            conn.execute_batch(include_str!("migrations/board.sql"))
                .map_err(storage)
        })
        .await
        .unwrap();
        let space = db.ensure_space("BoardSpace").await.unwrap();
        (dir, db, space, MemberId::from("member_owner"))
    }

    fn card_input(title: &str, column: BoardColumn) -> CreateBoardCard {
        CreateBoardCard {
            title: title.into(),
            column,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn create_validate_and_update_card() {
        let (_dir, db, space, member) = setup_board_db().await;

        // Validation rejections
        assert!(
            db.create_board_card(&space, &member, card_input("   ", BoardColumn::Todo))
                .await
                .is_err()
        );
        assert!(
            db.create_board_card(
                &space,
                &member,
                card_input(&"a".repeat(201), BoardColumn::Todo)
            )
            .await
            .is_err()
        );
        assert!(
            db.create_board_card(
                &space,
                &member,
                CreateBoardCard {
                    title: "Valid".into(),
                    description: "x".repeat(8001),
                    ..Default::default()
                }
            )
            .await
            .is_err()
        );
        assert!(
            db.create_board_card(
                &space,
                &member,
                CreateBoardCard {
                    title: "Too many labels".into(),
                    labels: (0..13).map(|i| format!("tag-{i}")).collect(),
                    ..Default::default()
                }
            )
            .await
            .is_err()
        );
        assert!(
            db.create_board_card(
                &space,
                &member,
                CreateBoardCard {
                    title: "Long label".into(),
                    labels: vec!["x".repeat(33)],
                    ..Default::default()
                }
            )
            .await
            .is_err()
        );

        let created = db
            .create_board_card(
                &space,
                &member,
                CreateBoardCard {
                    title: "  Ship Kanban  ".into(),
                    description: "Build drag-and-drop board".into(),
                    column: BoardColumn::Todo,
                    priority: BoardPriority::P1,
                    labels: vec!["ui".into(), "ui".into(), "backend".into()],
                    assignee_member_id: Some("mem_1".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(created.title, "Ship Kanban");
        assert_eq!(created.position, 0);
        assert_eq!(created.priority, BoardPriority::P1);
        assert_eq!(created.labels, vec!["ui", "backend"]);
        assert_eq!(created.assignee_member_id.as_deref(), Some("mem_1"));

        let updated = db
            .update_board_card(
                &space,
                &created.id,
                UpdateBoardCard {
                    title: Some("Ship Kanban v2".into()),
                    priority: Some(BoardPriority::P0),
                    assignee_member_id: Some(None),
                    assignee_assistant_id: Some(Some("ast_1".into())),
                    discussion_id: Some(Some("disc_1".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(updated.title, "Ship Kanban v2");
        assert_eq!(updated.priority, BoardPriority::P0);
        assert_eq!(updated.assignee_member_id, None);
        assert_eq!(updated.assignee_assistant_id.as_deref(), Some("ast_1"));
        assert_eq!(updated.discussion_id.as_deref(), Some("disc_1"));
    }

    #[tokio::test]
    async fn within_column_reorder_maintains_contiguous_positions() {
        let (_dir, db, space, member) = setup_board_db().await;
        let a = db
            .create_board_card(&space, &member, card_input("A", BoardColumn::Todo))
            .await
            .unwrap();
        let b = db
            .create_board_card(&space, &member, card_input("B", BoardColumn::Todo))
            .await
            .unwrap();
        let c = db
            .create_board_card(&space, &member, card_input("C", BoardColumn::Todo))
            .await
            .unwrap();
        assert_eq!((a.position, b.position, c.position), (0, 1, 2));

        // Move C from 2 -> 0: order becomes C(0), A(1), B(2)
        let moved_c = db
            .move_board_card(&space, &c.id, BoardColumn::Todo, 0)
            .await
            .unwrap();
        assert_eq!(moved_c.position, 0);
        let list = db.list_board_cards(&space).await.unwrap();
        let titles: Vec<(&str, usize)> = list
            .iter()
            .map(|card| (card.title.as_str(), card.position))
            .collect();
        assert_eq!(titles, vec![("C", 0), ("A", 1), ("B", 2)]);

        // Move C from 0 -> 99 (clamped to end): order becomes A(0), B(1), C(2)
        let moved_end = db
            .move_board_card(&space, &c.id, BoardColumn::Todo, 99)
            .await
            .unwrap();
        assert_eq!(moved_end.position, 2);
        let list = db.list_board_cards(&space).await.unwrap();
        let titles: Vec<(&str, usize)> = list
            .iter()
            .map(|card| (card.title.as_str(), card.position))
            .collect();
        assert_eq!(titles, vec![("A", 0), ("B", 1), ("C", 2)]);
    }

    #[tokio::test]
    async fn cross_column_move_and_delete_reindex_both_columns() {
        let (_dir, db, space, member) = setup_board_db().await;
        let t0 = db
            .create_board_card(&space, &member, card_input("T0", BoardColumn::Todo))
            .await
            .unwrap();
        let t1 = db
            .create_board_card(&space, &member, card_input("T1", BoardColumn::Todo))
            .await
            .unwrap();
        let t2 = db
            .create_board_card(&space, &member, card_input("T2", BoardColumn::Todo))
            .await
            .unwrap();
        let p0 = db
            .create_board_card(&space, &member, card_input("P0", BoardColumn::InProgress))
            .await
            .unwrap();
        let p1 = db
            .create_board_card(&space, &member, card_input("P1", BoardColumn::InProgress))
            .await
            .unwrap();

        // Move T1 from Todo(1) to InProgress(1)
        let moved = db
            .move_board_card(&space, &t1.id, BoardColumn::InProgress, 1)
            .await
            .unwrap();
        assert_eq!(moved.column, BoardColumn::InProgress);
        assert_eq!(moved.position, 1);

        let cards = db.list_board_cards(&space).await.unwrap();
        let todo: Vec<(&str, usize)> = cards
            .iter()
            .filter(|c| c.column == BoardColumn::Todo)
            .map(|c| (c.title.as_str(), c.position))
            .collect();
        let in_progress: Vec<(&str, usize)> = cards
            .iter()
            .filter(|c| c.column == BoardColumn::InProgress)
            .map(|c| (c.title.as_str(), c.position))
            .collect();
        assert_eq!(todo, vec![("T0", 0), ("T2", 1)]);
        assert_eq!(in_progress, vec![("P0", 0), ("T1", 1), ("P1", 2)]);
        assert_eq!(t0.id, cards[0].id);
        assert_eq!(t2.id, cards[1].id);
        assert_eq!(p0.id, cards[2].id);
        assert_eq!(p1.id, cards[4].id);

        // Deleting T1 reindexes InProgress back to P0(0), P1(1)
        db.delete_board_card(&space, &t1.id).await.unwrap();
        let after_del = db.list_board_cards(&space).await.unwrap();
        let in_progress: Vec<(&str, usize)> = after_del
            .iter()
            .filter(|c| c.column == BoardColumn::InProgress)
            .map(|c| (c.title.as_str(), c.position))
            .collect();
        assert_eq!(in_progress, vec![("P0", 0), ("P1", 1)]);
    }

    #[tokio::test]
    async fn cards_are_strictly_isolated_per_space() {
        let (_dir, db, space_a, member) = setup_board_db().await;
        let space_b = db.ensure_space("OtherSpace").await.unwrap();

        let card_a = db
            .create_board_card(
                &space_a,
                &member,
                card_input("Space A Card", BoardColumn::Todo),
            )
            .await
            .unwrap();
        let card_b = db
            .create_board_card(
                &space_b,
                &member,
                card_input("Space B Card", BoardColumn::Todo),
            )
            .await
            .unwrap();

        assert_eq!(db.list_board_cards(&space_a).await.unwrap().len(), 1);
        assert_eq!(db.list_board_cards(&space_b).await.unwrap().len(), 1);
        assert!(db.get_board_card(&space_b, &card_a.id).await.is_err());
        assert!(
            db.update_board_card(
                &space_b,
                &card_a.id,
                UpdateBoardCard {
                    title: Some("Hijack".into()),
                    ..Default::default()
                }
            )
            .await
            .is_err()
        );
        assert!(
            db.move_board_card(&space_b, &card_a.id, BoardColumn::Done, 0)
                .await
                .is_err()
        );
        assert!(db.delete_board_card(&space_b, &card_a.id).await.is_err());

        // Original space A card remains untouched
        assert_eq!(
            db.get_board_card(&space_a, &card_a.id).await.unwrap().title,
            "Space A Card"
        );
        assert_eq!(
            db.get_board_card(&space_b, &card_b.id).await.unwrap().title,
            "Space B Card"
        );
    }
}
