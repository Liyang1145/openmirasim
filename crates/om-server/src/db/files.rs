//! Persistence for Quick File Transfer (`team_files`).

use super::team::bump_space;
use super::{Db, storage};
use om_core::ids::{MemberId, SpaceId};
use om_core::{CoreError, CoreResult};
use rusqlite::{OptionalExtension, Row, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

const FILE_COLUMNS: &str = "id, space_id, room_id, session_id, filename, content_type, \
    size_bytes, sha256, storage_rel_path, note, uploaded_by, created_at, expires_at, \
    download_count";
const MAX_LIST_FILES: i64 = 200;

/// A persisted space quick-transfer file record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamFileRecord {
    pub id: String,
    pub space_id: SpaceId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub filename: String,
    pub content_type: String,
    pub size_bytes: u64,
    pub sha256: String,
    #[serde(skip_serializing, default)]
    pub storage_rel_path: String,
    pub note: String,
    pub uploaded_by: MemberId,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    pub download_count: u64,
}

/// Input payload used to insert a new `team_files` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewTeamFile {
    pub id: String,
    pub space_id: SpaceId,
    pub room_id: Option<String>,
    pub session_id: Option<String>,
    pub filename: String,
    pub content_type: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub storage_rel_path: String,
    pub note: String,
    pub uploaded_by: MemberId,
    pub created_at: i64,
    pub expires_at: Option<i64>,
}

fn non_neg_u64(col: usize, raw: i64) -> rusqlite::Result<u64> {
    u64::try_from(raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(col, rusqlite::types::Type::Integer, Box::new(e))
    })
}

fn row_to_team_file(row: &Row<'_>) -> rusqlite::Result<TeamFileRecord> {
    Ok(TeamFileRecord {
        id: row.get(0)?,
        space_id: SpaceId(row.get(1)?),
        room_id: row.get(2)?,
        session_id: row.get(3)?,
        filename: row.get(4)?,
        content_type: row.get(5)?,
        size_bytes: non_neg_u64(6, row.get(6)?)?,
        sha256: row.get(7)?,
        storage_rel_path: row.get(8)?,
        note: row.get(9)?,
        uploaded_by: MemberId(row.get(10)?),
        created_at: row.get(11)?,
        expires_at: row.get(12)?,
        download_count: non_neg_u64(13, row.get(13)?)?,
    })
}

impl Db {
    /// Persists a newly uploaded space file and bumps the space team revision.
    pub(crate) async fn create_team_file(&self, file: NewTeamFile) -> CoreResult<TeamFileRecord> {
        let size_i64 = i64::try_from(file.size_bytes)
            .map_err(|_| CoreError::InvalidInput("file size exceeds database range".into()))?;
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            tx.execute(
                "INSERT INTO team_files (
                    id, space_id, room_id, session_id, filename, content_type, size_bytes,
                    sha256, storage_rel_path, note, uploaded_by, created_at, expires_at,
                    download_count
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 0)",
                params![
                    file.id,
                    file.space_id.as_str(),
                    file.room_id,
                    file.session_id,
                    file.filename,
                    file.content_type,
                    size_i64,
                    file.sha256,
                    file.storage_rel_path,
                    file.note,
                    file.uploaded_by.as_str(),
                    file.created_at,
                    file.expires_at,
                ],
            )
            .map_err(storage)?;
            bump_space(&tx, &file.space_id)?;
            tx.commit().map_err(storage)?;
            Ok(TeamFileRecord {
                id: file.id,
                space_id: file.space_id,
                room_id: file.room_id,
                session_id: file.session_id,
                filename: file.filename,
                content_type: file.content_type,
                size_bytes: file.size_bytes,
                sha256: file.sha256,
                storage_rel_path: file.storage_rel_path,
                note: file.note,
                uploaded_by: file.uploaded_by,
                created_at: file.created_at,
                expires_at: file.expires_at,
                download_count: 0,
            })
        })
        .await
    }

    /// Fetches a single file scoped strictly to `space_id`.
    pub(crate) async fn get_team_file(
        &self,
        space_id: &SpaceId,
        id: &str,
    ) -> CoreResult<Option<TeamFileRecord>> {
        let space_id = space_id.clone();
        let id = id.to_owned();
        self.read(move |conn| {
            conn.query_row(
                &format!("SELECT {FILE_COLUMNS} FROM team_files WHERE space_id = ?1 AND id = ?2"),
                params![space_id.as_str(), id],
                row_to_team_file,
            )
            .optional()
            .map_err(storage)
        })
        .await
    }

    /// Lists non-expired files in `space_id`, newest first, with optional room, session, and
    /// case-insensitive filename/note search filters.
    pub(crate) async fn list_team_files(
        &self,
        space_id: &SpaceId,
        room_id: Option<String>,
        session_id: Option<String>,
        query: Option<String>,
        now_ms: i64,
    ) -> CoreResult<Vec<TeamFileRecord>> {
        let space_id = space_id.clone();
        let search = query.unwrap_or_default().trim().to_owned();
        self.read(move |conn| {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {FILE_COLUMNS} FROM team_files
                     WHERE space_id = ?1
                       AND (expires_at IS NULL OR expires_at > ?2)
                       AND (?3 IS NULL OR room_id = ?3)
                       AND (?4 IS NULL OR session_id = ?4)
                       AND (?5 = ''
                            OR instr(lower(filename), lower(?5)) > 0
                            OR instr(lower(note), lower(?5)) > 0)
                     ORDER BY created_at DESC, id DESC
                     LIMIT ?6"
                ))
                .map_err(storage)?;
            let rows = stmt
                .query_map(
                    params![
                        space_id.as_str(),
                        now_ms,
                        room_id,
                        session_id,
                        search,
                        MAX_LIST_FILES,
                    ],
                    row_to_team_file,
                )
                .map_err(storage)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(storage)
        })
        .await
    }

    /// Increments `download_count` for a file in `space_id`. Returns `true` if updated.
    pub(crate) async fn increment_team_file_downloads(
        &self,
        space_id: &SpaceId,
        id: &str,
    ) -> CoreResult<bool> {
        let space_id = space_id.clone();
        let id = id.to_owned();
        self.write(move |conn| {
            let changed = conn
                .execute(
                    "UPDATE team_files SET download_count = download_count + 1
                     WHERE space_id = ?1 AND id = ?2",
                    params![space_id.as_str(), id],
                )
                .map_err(storage)?;
            Ok(changed > 0)
        })
        .await
    }

    /// Deletes a file scoped to `space_id` and bumps the space team revision.
    /// Returns the removed record if it existed.
    pub(crate) async fn delete_team_file(
        &self,
        space_id: &SpaceId,
        id: &str,
    ) -> CoreResult<Option<TeamFileRecord>> {
        let space_id = space_id.clone();
        let id = id.to_owned();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let existing = tx
                .query_row(
                    &format!(
                        "SELECT {FILE_COLUMNS} FROM team_files WHERE space_id = ?1 AND id = ?2"
                    ),
                    params![space_id.as_str(), id],
                    row_to_team_file,
                )
                .optional()
                .map_err(storage)?;
            let Some(record) = existing else {
                return Ok(None);
            };
            tx.execute(
                "DELETE FROM team_files WHERE space_id = ?1 AND id = ?2",
                params![space_id.as_str(), id],
            )
            .map_err(storage)?;
            bump_space(&tx, &space_id)?;
            tx.commit().map_err(storage)?;
            Ok(Some(record))
        })
        .await
    }

    /// Returns expired file records (`expires_at <= now_ms`) across all spaces for cleanup.
    pub(crate) async fn list_expired_team_files(
        &self,
        now_ms: i64,
        limit: u32,
    ) -> CoreResult<Vec<TeamFileRecord>> {
        let limit = i64::from(limit.max(1));
        self.read(move |conn| {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {FILE_COLUMNS} FROM team_files
                     WHERE expires_at IS NOT NULL AND expires_at <= ?1
                     ORDER BY expires_at ASC, id ASC
                     LIMIT ?2"
                ))
                .map_err(storage)?;
            let rows = stmt
                .query_map(params![now_ms, limit], row_to_team_file)
                .map_err(storage)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(storage)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn setup() -> (tempfile::TempDir, Db, SpaceId) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("om.db")).unwrap();
        db.write(|conn| {
            conn.execute_batch(include_str!("migrations/files.sql"))
                .map_err(storage)?;
            Ok(())
        })
        .await
        .unwrap();
        let space = db.ensure_space("default").await.unwrap();
        (dir, db, space)
    }

    fn sample_file(
        space_id: &SpaceId,
        id: &str,
        filename: &str,
        created_at: i64,
        expires_at: Option<i64>,
    ) -> NewTeamFile {
        NewTeamFile {
            id: id.to_owned(),
            space_id: space_id.clone(),
            room_id: None,
            session_id: None,
            filename: filename.to_owned(),
            content_type: "text/plain".into(),
            size_bytes: 128,
            sha256: "a".repeat(64),
            storage_rel_path: format!("{}/{id}", space_id.as_str()),
            note: String::new(),
            uploaded_by: MemberId::from("member-1"),
            created_at,
            expires_at,
        }
    }

    #[tokio::test]
    async fn crud_and_download_counter() {
        let (_dir, db, s) = setup().await;
        let f1 = sample_file(&s, "f1", "notes.txt", 1_000, None);
        let created = db.create_team_file(f1).await.unwrap();
        assert_eq!(created.id, "f1");
        assert_eq!(created.download_count, 0);

        let fetched = db.get_team_file(&s, "f1").await.unwrap().unwrap();
        assert_eq!(fetched, created);

        assert!(db.increment_team_file_downloads(&s, "f1").await.unwrap());
        assert!(db.increment_team_file_downloads(&s, "f1").await.unwrap());
        let after_dl = db.get_team_file(&s, "f1").await.unwrap().unwrap();
        assert_eq!(after_dl.download_count, 2);

        let deleted = db.delete_team_file(&s, "f1").await.unwrap().unwrap();
        assert_eq!(deleted.id, "f1");
        assert_eq!(deleted.download_count, 2);
        assert!(db.get_team_file(&s, "f1").await.unwrap().is_none());
        assert!(db.delete_team_file(&s, "f1").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn expiry_filtering_and_expired_listing() {
        let (_dir, db, space) = setup().await;
        let perm = sample_file(&space, "perm", "perm.png", 1_000, None);
        let active = sample_file(&space, "active", "active.png", 2_000, Some(5_000));
        let boundary = sample_file(&space, "boundary", "boundary.png", 3_000, Some(4_000));
        let expired = sample_file(&space, "expired", "old.png", 4_000, Some(3_000));
        db.create_team_file(perm).await.unwrap();
        db.create_team_file(active).await.unwrap();
        db.create_team_file(boundary).await.unwrap();
        db.create_team_file(expired).await.unwrap();

        let listed = db
            .list_team_files(&space, None, None, None, 4_000)
            .await
            .unwrap();
        let ids: Vec<&str> = listed.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, vec!["active", "perm"]);

        let expired_rows = db.list_expired_team_files(4_000, 10).await.unwrap();
        let exp_ids: Vec<&str> = expired_rows.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(exp_ids, vec!["expired", "boundary"]);
    }

    #[tokio::test]
    async fn search_room_and_session_filters() {
        let (_dir, db, space) = setup().await;
        let mut f1 = sample_file(&space, "f1", "DesignSpec.PDF", 1_000, None);
        f1.room_id = Some("room-a".into());
        f1.note = "Homepage wireframe".into();
        db.create_team_file(f1).await.unwrap();

        let mut f2 = sample_file(&space, "f2", "crash.log", 2_000, None);
        f2.room_id = Some("room-b".into());
        f2.session_id = Some("sess-9".into());
        f2.note = "Android startup trace".into();
        db.create_team_file(f2).await.unwrap();

        let by_name = db
            .list_team_files(&space, None, None, Some("designspec".into()), 10_000)
            .await
            .unwrap();
        assert_eq!(by_name.len(), 1);
        assert_eq!(by_name[0].id, "f1");

        let by_note = db
            .list_team_files(&space, None, None, Some("startup".into()), 10_000)
            .await
            .unwrap();
        assert_eq!(by_note.len(), 1);
        assert_eq!(by_note[0].id, "f2");

        let by_room = db
            .list_team_files(&space, Some("room-a".into()), None, None, 10_000)
            .await
            .unwrap();
        assert_eq!(by_room.len(), 1);
        assert_eq!(by_room[0].id, "f1");

        let by_session = db
            .list_team_files(&space, None, Some("sess-9".into()), None, 10_000)
            .await
            .unwrap();
        assert_eq!(by_session.len(), 1);
        assert_eq!(by_session[0].id, "f2");
    }

    #[tokio::test]
    async fn cross_space_isolation() {
        let (_dir, db, space_a) = setup().await;
        let space_b = db.ensure_space("other").await.unwrap();

        let secret = sample_file(&space_a, "f-sec", "keys.txt", 1_000, None);
        db.create_team_file(secret).await.unwrap();

        let got = db.get_team_file(&space_b, "f-sec").await.unwrap();
        assert!(got.is_none());
        let b_list = db
            .list_team_files(&space_b, None, None, None, 2_000)
            .await
            .unwrap();
        assert!(b_list.is_empty());
        let bumped = db
            .increment_team_file_downloads(&space_b, "f-sec")
            .await
            .unwrap();
        assert!(!bumped);
        let removed = db.delete_team_file(&space_b, "f-sec").await.unwrap();
        assert!(removed.is_none());

        // Original space still owns the record untouched.
        let intact = db.get_team_file(&space_a, "f-sec").await.unwrap().unwrap();
        assert_eq!(intact.download_count, 0);
    }
}
