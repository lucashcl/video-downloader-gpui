use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use directories::UserDirs;
use rusqlite::{Connection, OptionalExtension, params};
use tempfile::NamedTempFile;

use crate::model::{
    DEFAULT_CONCURRENT_FRAGMENTS, Download, Filter, Metadata, Settings, Status,
    matches_normalized_query, normalize_query,
};

const SCHEMA_VERSION: i64 = 3;
const STATUS_OTHER: i64 = 0;
const STATUS_COMPLETED: i64 = 1;
const STATUS_FAILED: i64 = 2;
/// Prazo de retenção de miniaturas em cache (30 dias).
const THUMBNAIL_TTL_SECS: i64 = 30 * 86_400;
/// Limite máximo de miniaturas no cache LRU do `SQLite`.
const THUMBNAIL_MAX_ITEMS: usize = 500;
/// Limite máximo em bytes do cache LRU de miniaturas no `SQLite` (16 MiB).
pub const THUMBNAIL_MAX_BYTES: u64 = 16 * 1024 * 1024;
/// Intervalo mínimo para atualizar `last_used_at` em leituras, reduzindo escritas no `SQLite`.
const THUMBNAIL_TOUCH_INTERVAL_SECS: i64 = 3_600;

const fn status_kind(status: &Status) -> i64 {
    match status {
        Status::Completed(_) => STATUS_COMPLETED,
        Status::Failed(_) => STATUS_FAILED,
        Status::Pending | Status::Running | Status::Cancelling | Status::Cancelled => STATUS_OTHER,
    }
}

pub struct Store {
    db: Connection,
    config: PathBuf,
    _instance_lock: File,
}

impl Store {
    pub fn open() -> Result<(Self, Settings)> {
        let dirs = crate::paths::project_dirs()
            .context("Não foi possível localizar as pastas do aplicativo.")?;
        let user = UserDirs::new().context("Não foi possível localizar a pasta do usuário.")?;
        let output_folder = user
            .download_dir()
            .map_or_else(|| user.home_dir().join("Downloads"), Path::to_path_buf);
        Self::open_at(dirs.data_local_dir(), dirs.config_dir(), output_folder)
    }

    pub(crate) fn open_at(
        data: &Path,
        config_dir: &Path,
        output_folder: PathBuf,
    ) -> Result<(Self, Settings)> {
        fs::create_dir_all(data)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(data.join("instance.lock"))?;
        lock.try_lock()
            .context("Feche a outra instância do VideoDownloader Rust.")?;
        let config = config_dir.join("config.toml");
        let settings = match fs::read_to_string(&config) {
            Ok(contents) => toml::from_str(&contents).context("Configuração TOML inválida.")?,
            Err(error) if error.kind() == ErrorKind::NotFound => Settings {
                output_folder,
                concurrent_fragments: DEFAULT_CONCURRENT_FRAGMENTS,
                auto_update: true,
                default_format: crate::model::Format::Video,
                default_quality: crate::model::DefaultQuality::Ask,
            },
            Err(error) => return Err(error).context("Não foi possível ler a configuração."),
        };
        settings.validate()?;

        let db = Connection::open(data.join("downloads.sqlite3"))?;
        db.busy_timeout(Duration::from_secs(2))?;
        db.execute_batch(
            "PRAGMA auto_vacuum = INCREMENTAL;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA temp_store = MEMORY;
             PRAGMA cache_size = -8000;
             PRAGMA journal_size_limit = 4194304;
             PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS downloads (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                active INTEGER NOT NULL CHECK (active IN (0, 1)),
                item TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS downloads_history_order
                ON downloads (active, coalesce(json_extract(item, '$.finished_at'), 0) DESC, id DESC);
             CREATE TABLE IF NOT EXISTS metadata (
                url TEXT PRIMARY KEY,
                data TEXT NOT NULL,
                fetched_at INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS metadata_fetched_at ON metadata (fetched_at DESC);",
        )?;
        let mut store = Self {
            db,
            config,
            _instance_lock: lock,
        };
        store.migrate()?;
        store.recover()?;
        Ok((store, settings))
    }

    fn migrate(&mut self) -> Result<()> {
        let version: i64 = self
            .db
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version >= SCHEMA_VERSION {
            return Ok(());
        }
        let tx = self.db.transaction()?;
        if version < 1 {
            let has_status_kind = {
                let mut stmt = tx.prepare("PRAGMA table_info(downloads)")?;
                let names = stmt
                    .query_map([], |row| row.get::<_, String>(1))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                names.iter().any(|name| name == "status_kind")
            };
            if !has_status_kind {
                tx.execute(
                    "ALTER TABLE downloads ADD COLUMN status_kind INTEGER NOT NULL DEFAULT 0",
                    [],
                )?;
            }
            tx.execute_batch(
                "UPDATE downloads
                 SET status_kind = CASE
                    WHEN json_extract(item, '$.status.Completed') IS NOT NULL THEN 1
                    WHEN json_extract(item, '$.status.Failed') IS NOT NULL THEN 2
                    ELSE 0
                 END;
                 DELETE FROM metadata WHERE json_type(data, '$.thumbnail_url') IS NULL;
                 DROP INDEX IF EXISTS downloads_active_id;
                 CREATE INDEX IF NOT EXISTS downloads_history_status_order
                    ON downloads (
                        active,
                        status_kind,
                        coalesce(json_extract(item, '$.finished_at'), 0) DESC,
                        id DESC
                    );
                 PRAGMA user_version = 1;",
            )?;
        }
        if version < 2 {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS thumbnails (
                    url TEXT PRIMARY KEY,
                    data BLOB NOT NULL,
                    fetched_at INTEGER NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS thumbnails_fetched_at
                    ON thumbnails (fetched_at DESC);
                 PRAGMA user_version = 2;",
            )?;
        }
        let mut need_vacuum = false;
        if version < 3 {
            let columns = {
                let mut stmt = tx.prepare("PRAGMA table_info(thumbnails)")?;
                stmt.query_map([], |row| row.get::<_, String>(1))?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            };
            if !columns.iter().any(|name| name == "size_bytes") {
                tx.execute(
                    "ALTER TABLE thumbnails ADD COLUMN size_bytes INTEGER NOT NULL DEFAULT 0",
                    [],
                )?;
            }
            if !columns.iter().any(|name| name == "last_used_at") {
                tx.execute(
                    "ALTER TABLE thumbnails ADD COLUMN last_used_at INTEGER NOT NULL DEFAULT 0",
                    [],
                )?;
            }
            tx.execute_batch(
                "UPDATE thumbnails
                 SET size_bytes = length(data),
                     last_used_at = CASE WHEN last_used_at > 0 THEN last_used_at ELSE fetched_at END
                 WHERE size_bytes = 0 OR last_used_at = 0;
                 DROP INDEX IF EXISTS thumbnails_fetched_at;
                 CREATE INDEX IF NOT EXISTS thumbnails_lru
                    ON thumbnails (last_used_at DESC, size_bytes);
                 PRAGMA user_version = 3;",
            )?;
            need_vacuum = true;
        }
        tx.commit()?;
        if need_vacuum {
            let auto_vacuum: i64 = self
                .db
                .query_row("PRAGMA auto_vacuum", [], |row| row.get(0))?;
            if auto_vacuum != 2 {
                self.db
                    .execute_batch("PRAGMA auto_vacuum = INCREMENTAL; VACUUM;")?;
            }
        }
        Ok(())
    }

    fn recover(&mut self) -> Result<()> {
        let tx = self.db.transaction()?;
        let mut rows = tx.prepare("SELECT id, item FROM downloads WHERE active = 1")?;
        let items = rows
            .query_map([], read_item)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(rows);
        if !items.is_empty() {
            let mut update = tx.prepare(
                "UPDATE downloads SET active = 0, status_kind = ?1, item = ?2 WHERE id = ?3",
            )?;
            for mut item in items {
                item.status =
                    Status::Failed("Download interrompido ao fechar o aplicativo.".into());
                item.finished_at = item.finished_at.or(item.created_at);
                update.execute(params![
                    status_kind(&item.status),
                    serde_json::to_string(&item)?,
                    item.id
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        settings.validate()?;
        let parent = self
            .config
            .parent()
            .context("Caminho de configuração inválido.")?;
        fs::create_dir_all(parent)?;
        let mut temporary = NamedTempFile::new_in(parent)?;
        temporary.write_all(toml::to_string(settings)?.as_bytes())?;
        temporary.as_file().sync_all()?;
        temporary.persist(&self.config)?;
        Ok(())
    }

    pub fn insert(&self, item: &Download) -> Result<i64> {
        let mut stmt = self.db.prepare_cached(
            "INSERT INTO downloads (active, status_kind, item) VALUES (1, ?1, ?2)",
        )?;
        stmt.execute(params![
            status_kind(&item.status),
            serde_json::to_string(item)?
        ])?;
        Ok(self.db.last_insert_rowid())
    }

    pub fn update(&self, item: &Download) -> Result<()> {
        let mut stmt = self.db.prepare_cached(
            "UPDATE downloads SET active = ?1, status_kind = ?2, item = ?3 WHERE id = ?4",
        )?;
        stmt.execute(params![
            item.status.is_active(),
            status_kind(&item.status),
            serde_json::to_string(item)?,
            item.id
        ])?;
        Ok(())
    }

    pub fn update_batch(&mut self, items: &[Download]) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let tx = self.db.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "UPDATE downloads SET active = ?1, status_kind = ?2, item = ?3 WHERE id = ?4",
            )?;
            for item in items {
                stmt.execute(params![
                    item.status.is_active(),
                    status_kind(&item.status),
                    serde_json::to_string(item)?,
                    item.id
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn find(&self, id: i64) -> Result<Option<Download>> {
        let mut stmt = self
            .db
            .prepare_cached("SELECT id, item FROM downloads WHERE id = ?1")?;
        Ok(stmt.query_row([id], read_item).optional()?)
    }

    pub fn remove(&self, id: i64) -> Result<()> {
        let mut stmt = self
            .db
            .prepare_cached("DELETE FROM downloads WHERE id = ?1 AND active = 0")?;
        stmt.execute([id])?;
        Ok(())
    }

    /// Downloads finalizados, do término mais recente ao mais antigo, até `limit` itens.
    /// O segundo valor indica se há mais itens. Registros antigos, sem data, vêm por último.
    pub fn history(
        &self,
        limit: usize,
        filter: Filter,
        query: &str,
    ) -> Result<(Vec<Download>, bool)> {
        let status_filter = match filter {
            Filter::Active => return Ok((Vec::new(), false)),
            Filter::All => None,
            Filter::Completed => Some(STATUS_COMPLETED),
            Filter::Failed => Some(STATUS_FAILED),
        };
        let normalized_query = normalize_query(query);
        let mut items = Vec::with_capacity(limit.saturating_add(1).min(256));
        if let Some(kind) = status_filter {
            let mut statement = self.db.prepare_cached(
                "SELECT d.id, d.item, json_extract(m.data, '$.thumbnail_url')
                 FROM downloads d
                 LEFT JOIN metadata m
                    ON m.url = json_extract(d.item, '$.url')
                   AND m.fetched_at >= unixepoch() - 604800
                   AND json_type(m.data, '$.thumbnail_url') IS NOT NULL
                 WHERE d.active = 0 AND d.status_kind = ?1
                 ORDER BY coalesce(json_extract(d.item, '$.finished_at'), 0) DESC, d.id DESC",
            )?;
            for item in statement.query_map([kind], read_history_item)? {
                let item = item?;
                if matches_normalized_query(&item, &normalized_query) {
                    items.push(item);
                    if items.len() > limit {
                        break;
                    }
                }
            }
        } else {
            let mut statement = self.db.prepare_cached(
                "SELECT d.id, d.item, json_extract(m.data, '$.thumbnail_url')
                 FROM downloads d
                 LEFT JOIN metadata m
                    ON m.url = json_extract(d.item, '$.url')
                   AND m.fetched_at >= unixepoch() - 604800
                   AND json_type(m.data, '$.thumbnail_url') IS NOT NULL
                 WHERE d.active = 0
                 ORDER BY coalesce(json_extract(d.item, '$.finished_at'), 0) DESC, d.id DESC",
            )?;
            // Filtering in Rust keeps the search consistent with Unicode case folding.
            for item in statement.query_map([], read_history_item)? {
                let item = item?;
                if matches_normalized_query(&item, &normalized_query) {
                    items.push(item);
                    if items.len() > limit {
                        break;
                    }
                }
            }
        }
        let more = items.len() > limit;
        items.truncate(limit);
        Ok((items, more))
    }

    /// Quantidade de finalizados: (todos, concluídos, com erro).
    pub fn history_counts(&self) -> Result<(usize, usize, usize)> {
        let mut stmt = self.db.prepare_cached(
            "SELECT count(*),
                    coalesce(sum(CASE WHEN status_kind = 1 THEN 1 ELSE 0 END), 0),
                    coalesce(sum(CASE WHEN status_kind = 2 THEN 1 ELSE 0 END), 0)
             FROM downloads WHERE active = 0",
        )?;
        let (all, completed, failed): (i64, i64, i64) =
            stmt.query_row([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        Ok((
            usize::try_from(all)?,
            usize::try_from(completed)?,
            usize::try_from(failed)?,
        ))
    }

    /// Apaga os registros finalizados. Os arquivos baixados não são tocados.
    pub fn clear_history(&self) -> Result<usize> {
        let removed = self
            .db
            .execute("DELETE FROM downloads WHERE active = 0", [])?;
        if removed > 0 {
            self.db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        }
        Ok(removed)
    }

    /// Deslocamento do horário local em relação ao UTC, em segundos.
    pub fn utc_offset(&self) -> Result<i64> {
        let mut stmt = self
            .db
            .prepare_cached("SELECT unixepoch('now', 'localtime') - unixepoch('now')")?;
        Ok(stmt.query_row([], |row| row.get(0))?)
    }

    pub fn metadata(&self, url: &str) -> Result<Option<Metadata>> {
        let mut stmt = self.db.prepare_cached(
            "SELECT data FROM metadata WHERE url = ?1 AND fetched_at >= unixepoch() - 604800
             AND json_type(data, '$.thumbnail_url') IS NOT NULL",
        )?;
        let data: Option<String> = stmt.query_row([url], |row| row.get(0)).optional()?;
        data.map(|data| serde_json::from_str(&data).map_err(Into::into))
            .transpose()
    }

    pub fn save_metadata(&mut self, url: &str, metadata: &Metadata) -> Result<()> {
        let tx = self.db.transaction()?;
        {
            let mut upsert = tx.prepare_cached(
                "INSERT INTO metadata VALUES (?1, ?2, unixepoch())
                 ON CONFLICT(url) DO UPDATE SET data = excluded.data, fetched_at = excluded.fetched_at",
            )?;
            upsert.execute(params![url, serde_json::to_string(metadata)?])?;
            let mut prune = tx.prepare_cached(
                "DELETE FROM metadata
                 WHERE fetched_at < unixepoch() - 604800
                    OR rowid IN (
                        SELECT rowid FROM metadata ORDER BY fetched_at DESC, rowid DESC LIMIT -1 OFFSET 500
                    )",
            )?;
            prune.execute([])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Lê os bytes comprimidos da miniatura em cache (até 30 dias), atualizando o LRU sem
    /// gerar escritas repetidas dentro da mesma hora.
    pub fn thumbnail(&self, url: &str) -> Result<Option<Vec<u8>>> {
        let mut stmt = self.db.prepare_cached(
            "SELECT data, last_used_at, unixepoch() FROM thumbnails
             WHERE url = ?1 AND fetched_at >= unixepoch() - ?2",
        )?;
        let entry: Option<(Vec<u8>, i64, i64)> = stmt
            .query_row(params![url, THUMBNAIL_TTL_SECS], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .optional()?;
        let Some((data, last_used_at, now)) = entry else {
            return Ok(None);
        };
        if now.saturating_sub(last_used_at) >= THUMBNAIL_TOUCH_INTERVAL_SECS {
            let mut touch = self
                .db
                .prepare_cached("UPDATE thumbnails SET last_used_at = ?1 WHERE url = ?2")?;
            let _ = touch.execute(params![now, url]);
        }
        Ok(Some(data))
    }

    /// Quantidade e tamanho total em bytes das miniaturas salvas no cache do `SQLite`.
    pub fn thumbnail_cache_stats(&self) -> Result<(usize, u64)> {
        let mut stmt = self
            .db
            .prepare_cached("SELECT count(*), coalesce(sum(size_bytes), 0) FROM thumbnails")?;
        let (count, bytes): (i64, i64) =
            stmt.query_row([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok((usize::try_from(count)?, u64::try_from(bytes)?))
    }

    /// Salva a miniatura comprimida em `BLOB`, aplicando política LRU por quantidade e bytes.
    /// Retorna `(quantidade, bytes)` atuais do cache.
    pub fn save_thumbnail(&mut self, url: &str, data: &[u8]) -> Result<(usize, u64)> {
        self.save_thumbnail_with_limits(url, data, THUMBNAIL_MAX_ITEMS, THUMBNAIL_MAX_BYTES)
    }

    fn save_thumbnail_with_limits(
        &mut self,
        url: &str,
        data: &[u8],
        max_items: usize,
        max_bytes: u64,
    ) -> Result<(usize, u64)> {
        let size_bytes = i64::try_from(data.len()).unwrap_or(i64::MAX);
        let (stats, pruned) = {
            let tx = self.db.transaction()?;
            let mut upsert = tx.prepare_cached(
                "INSERT INTO thumbnails (url, data, size_bytes, fetched_at, last_used_at)
                 VALUES (?1, ?2, ?3, unixepoch(), unixepoch())
                 ON CONFLICT(url) DO UPDATE SET
                    data = excluded.data,
                    size_bytes = excluded.size_bytes,
                    fetched_at = excluded.fetched_at,
                    last_used_at = excluded.last_used_at",
            )?;
            upsert.execute(params![url, data, size_bytes])?;
            drop(upsert);

            let mut prune_expired =
                tx.prepare_cached("DELETE FROM thumbnails WHERE fetched_at < unixepoch() - ?1")?;
            let mut pruned = prune_expired.execute([THUMBNAIL_TTL_SECS])?;
            drop(prune_expired);

            let (count, bytes): (i64, i64) = {
                let mut stats_stmt = tx.prepare_cached(
                    "SELECT count(*), coalesce(sum(size_bytes), 0) FROM thumbnails",
                )?;
                stats_stmt.query_row([], |row| Ok((row.get(0)?, row.get(1)?)))?
            };
            let mut count = usize::try_from(count)?;
            let mut bytes = u64::try_from(bytes)?;

            if count > max_items || bytes > max_bytes {
                let rows: Vec<(i64, u64)> = {
                    let mut scan = tx.prepare_cached(
                        "SELECT rowid, size_bytes FROM thumbnails
                         ORDER BY last_used_at DESC, rowid DESC",
                    )?;
                    scan.query_map([], |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            u64::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
                        ))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?
                };
                let mut kept_count = 0usize;
                let mut kept_bytes = 0u64;
                let mut victims = Vec::new();
                for (rowid, size) in rows {
                    let fits = kept_count == 0
                        || (kept_count < max_items && kept_bytes.saturating_add(size) <= max_bytes);
                    if fits {
                        kept_count += 1;
                        kept_bytes = kept_bytes.saturating_add(size);
                    } else {
                        victims.push(rowid);
                    }
                }
                if !victims.is_empty() {
                    let mut delete_stmt =
                        tx.prepare_cached("DELETE FROM thumbnails WHERE rowid = ?1")?;
                    for rowid in victims {
                        pruned += delete_stmt.execute([rowid])?;
                    }
                    count = kept_count;
                    bytes = kept_bytes;
                }
            }
            tx.commit()?;
            ((count, bytes), pruned)
        };
        if pruned > 0 {
            self.db.execute_batch("PRAGMA incremental_vacuum(64);")?;
        }
        Ok(stats)
    }

    /// Remove todas as miniaturas em cache e compacta o arquivo do banco para devolver espaço.
    /// Retorna `(quantidade_removida, bytes_liberados)`.
    pub fn clear_thumbnail_cache(&mut self) -> Result<(usize, u64)> {
        let (count, bytes) = self.thumbnail_cache_stats()?;
        if count == 0 {
            return Ok((0, 0));
        }
        self.db.execute("DELETE FROM thumbnails", [])?;
        self.db
            .execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok((count, bytes))
    }
}

fn read_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<Download> {
    let data: String = row.get(1)?;
    let mut item: Download = serde_json::from_str(&data).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(error))
    })?;
    item.id = row.get(0)?;
    if item.thumbnail_url.is_none() {
        item.thumbnail_url = crate::model::youtube_thumbnail(&item.url);
    }
    Ok(item)
}

fn read_history_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<Download> {
    let mut item = read_item(row)?;
    if item.thumbnail_url.is_none() {
        let cached: Option<String> = row.get(2)?;
        item.thumbnail_url = cached.map(Arc::from);
    }
    Ok(item)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Format;

    #[test]
    fn refreshes_metadata_cached_before_thumbnail_support() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path();
        let (mut store, _) = Store::open_at(path, path, path.into())?;
        let url = "https://example.org/video";
        store.db.execute(
            "INSERT INTO metadata VALUES (?1, ?2, unixepoch())",
            params![url, r#"{"title":"Vídeo","author":null}"#],
        )?;
        assert!(store.metadata(url)?.is_none());
        store.save_metadata(
            url,
            &Metadata {
                title: "Vídeo".into(),
                author: None,
                thumbnail_url: None,
                duration: None,
                qualities: None,
                height: None,
            },
        )?;
        assert!(store.metadata(url)?.is_some());
        Ok(())
    }

    #[test]
    fn recovers_downloads_and_keeps_settings_in_a_separate_directory() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path();
        let data = path.join("data");
        let config = path.join("config");
        let (store, _) = Store::open_at(&data, &config, path.join("downloads"))?;
        let mut item = Download {
            id: 0,
            url: "https://example.org/video".into(),
            format: Format::Audio,
            folder: path.into(),
            title: None,
            thumbnail_url: None,
            status: Status::Running,
            progress: 0,
            created_at: Some(10),
            finished_at: None,
            duration: None,
            speed: None,
            eta: None,
            file: crate::model::FileState::Unknown,
            max_height: None,
            subtitles: false,
            height: None,
        };
        item.id = store.insert(&item)?;
        assert!(Store::open_at(&data, &config, path.into()).is_err());
        assert!(store.history(25, Filter::All, "")?.0.is_empty());
        store.save_settings(&Settings {
            output_folder: path.into(),
            concurrent_fragments: 2,
            auto_update: true,
            default_format: Format::Audio,
            default_quality: crate::model::DefaultQuality::Ask,
        })?;
        drop(store);

        let (store, settings) = Store::open_at(&data, &config, path.join("downloads"))?;
        assert_eq!(settings.concurrent_fragments, 2);
        assert_eq!(settings.default_format, Format::Audio);
        let (items, more) = store.history(25, Filter::All, "")?;
        assert!(!more);
        assert_eq!(items[0].id, item.id);
        assert!(matches!(items[0].status, Status::Failed(_)));
        assert_eq!(items[0].finished_at, Some(10));
        Ok(())
    }

    #[test]
    fn lists_history_by_finish_time_with_filters_and_clears_it() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path();
        let (store, _) = Store::open_at(path, path, path.into())?;
        let item = |title: &str, status: Status, finished_at: Option<i64>| Download {
            id: 0,
            url: format!("https://example.org/{title}").into(),
            format: Format::Video,
            folder: path.into(),
            title: Some(title.into()),
            thumbnail_url: None,
            status,
            progress: 0,
            created_at: None,
            finished_at,
            duration: None,
            speed: None,
            eta: None,
            file: crate::model::FileState::Unknown,
            max_height: None,
            subtitles: false,
            height: None,
        };
        let mut ids = Vec::new();
        for download in [
            item("Antigo", Status::Completed("/a.mp4".into()), None),
            item("Tarde", Status::Failed("ERROR: x".into()), Some(300)),
            item("Cedo", Status::Completed("/b.mp4".into()), Some(100)),
        ] {
            let id = store.insert(&download)?;
            store.update(&Download { id, ..download })?;
            ids.push(id);
        }
        let (items, more) = store.history(25, Filter::All, "")?;
        let titles: Vec<_> = items
            .iter()
            .filter_map(|item| item.title.as_deref())
            .collect();
        assert_eq!(titles, ["Tarde", "Cedo", "Antigo"]);
        assert!(!more);

        let (items, more) = store.history(1, Filter::Completed, "")?;
        assert_eq!(items[0].title.as_deref(), Some("Cedo"));
        assert!(more);
        assert_eq!(store.history(25, Filter::Failed, "")?.0.len(), 1);
        assert!(store.history(25, Filter::Active, "")?.0.is_empty());
        assert_eq!(store.history(25, Filter::All, "CEDO")?.0.len(), 1);
        assert_eq!(store.history_counts()?, (3, 2, 1));

        assert_eq!(store.clear_history()?, 3);
        assert!(store.history(25, Filter::All, "")?.0.is_empty());
        assert!(store.utc_offset()?.abs() <= 14 * 3_600);
        Ok(())
    }

    #[test]
    fn configures_pragmas_and_uses_indexes_for_history_and_metadata() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path();
        let (store, _) = Store::open_at(path, path, path.into())?;

        let temp_store: i64 = store
            .db
            .query_row("PRAGMA temp_store", [], |row| row.get(0))?;
        let cache_size: i64 = store
            .db
            .query_row("PRAGMA cache_size", [], |row| row.get(0))?;
        let journal_size_limit: i64 =
            store
                .db
                .query_row("PRAGMA journal_size_limit", [], |row| row.get(0))?;
        assert_eq!(temp_store, 2);
        assert_eq!(cache_size, -8000);
        assert_eq!(journal_size_limit, 4_194_304);

        let explain = |sql: &str| -> Result<Vec<String>> {
            let mut stmt = store.db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(3))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        };

        let history_plan = explain(
            "SELECT d.id, d.item, json_extract(m.data, '$.thumbnail_url')
             FROM downloads d
             LEFT JOIN metadata m
                ON m.url = json_extract(d.item, '$.url')
               AND m.fetched_at >= unixepoch() - 604800
               AND json_type(m.data, '$.thumbnail_url') IS NOT NULL
             WHERE d.active = 0
             ORDER BY coalesce(json_extract(d.item, '$.finished_at'), 0) DESC, d.id DESC",
        )?;
        assert!(
            history_plan
                .iter()
                .any(|line| line.contains("downloads_history_order")),
            "unexpected history plan: {history_plan:?}"
        );
        assert!(
            !history_plan
                .iter()
                .any(|line| line.contains("USE TEMP B-TREE")),
            "history query still sorts with temp B-tree: {history_plan:?}"
        );

        let filtered_plan = explain(
            "SELECT d.id, d.item, json_extract(m.data, '$.thumbnail_url')
             FROM downloads d
             LEFT JOIN metadata m
                ON m.url = json_extract(d.item, '$.url')
               AND m.fetched_at >= unixepoch() - 604800
               AND json_type(m.data, '$.thumbnail_url') IS NOT NULL
             WHERE d.active = 0 AND d.status_kind = 1
             ORDER BY coalesce(json_extract(d.item, '$.finished_at'), 0) DESC, d.id DESC",
        )?;
        assert!(
            filtered_plan
                .iter()
                .any(|line| line.contains("downloads_history_status_order")),
            "unexpected filtered plan: {filtered_plan:?}"
        );
        assert!(
            !filtered_plan
                .iter()
                .any(|line| line.contains("USE TEMP B-TREE")),
            "filtered history query still sorts with temp B-tree: {filtered_plan:?}"
        );

        let counts_plan = explain(
            "SELECT count(*),
                    coalesce(sum(CASE WHEN status_kind = 1 THEN 1 ELSE 0 END), 0),
                    coalesce(sum(CASE WHEN status_kind = 2 THEN 1 ELSE 0 END), 0)
             FROM downloads WHERE active = 0",
        )?;
        assert!(
            counts_plan
                .iter()
                .any(|line| line.contains("COVERING INDEX downloads_history_status_order")),
            "counts query did not use covering index: {counts_plan:?}"
        );

        let metadata_plan = explain(
            "SELECT rowid FROM metadata ORDER BY fetched_at DESC, rowid DESC LIMIT -1 OFFSET 500",
        )?;
        assert!(
            metadata_plan
                .iter()
                .any(|line| line.contains("metadata_fetched_at")),
            "unexpected metadata plan: {metadata_plan:?}"
        );
        Ok(())
    }

    #[test]
    fn migrates_legacy_v0_database_and_joins_cached_thumbnails() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path();
        {
            let db = Connection::open(path.join("downloads.sqlite3"))?;
            db.execute_batch(
                "CREATE TABLE downloads (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    active INTEGER NOT NULL CHECK (active IN (0, 1)),
                    item TEXT NOT NULL
                 );
                 CREATE INDEX downloads_active_id ON downloads (active, id DESC);
                 CREATE TABLE metadata (
                    url TEXT PRIMARY KEY,
                    data TEXT NOT NULL,
                    fetched_at INTEGER NOT NULL
                 );",
            )?;
            let completed = Download {
                id: 0,
                url: "https://vimeo.com/123".into(),
                format: Format::Video,
                folder: path.into(),
                title: Some("Vimeo".into()),
                thumbnail_url: None,
                status: Status::Completed("/v.mp4".into()),
                progress: 0,
                created_at: Some(10),
                finished_at: Some(20),
                duration: None,
                speed: None,
                eta: None,
                file: crate::model::FileState::Unknown,
                max_height: None,
                subtitles: false,
                height: None,
            };
            let failed = Download {
                url: "https://vimeo.com/456".into(),
                status: Status::Failed("err".into()),
                finished_at: Some(30),
                ..completed.clone()
            };
            db.execute(
                "INSERT INTO downloads (active, item) VALUES (0, ?1)",
                [serde_json::to_string(&completed)?],
            )?;
            db.execute(
                "INSERT INTO downloads (active, item) VALUES (0, ?1)",
                [serde_json::to_string(&failed)?],
            )?;
            db.execute(
                "INSERT INTO metadata VALUES (?1, ?2, unixepoch())",
                params![
                    "https://vimeo.com/123",
                    r#"{"title":"Vimeo","author":null,"thumbnail_url":"https://img.example/v.jpg"}"#
                ],
            )?;
            db.execute(
                "INSERT INTO metadata VALUES (?1, ?2, unixepoch())",
                params![
                    "https://legacy.example/no-thumb",
                    r#"{"title":"Legacy","author":null}"#
                ],
            )?;
        }

        let (store, _) = Store::open_at(path, path, path.into())?;
        assert_eq!(store.history_counts()?, (2, 1, 1));
        let (completed, _) = store.history(25, Filter::Completed, "")?;
        assert_eq!(completed.len(), 1);
        assert_eq!(
            completed[0].thumbnail_url.as_deref(),
            Some("https://img.example/v.jpg")
        );
        let (failed, _) = store.history(25, Filter::Failed, "")?;
        assert_eq!(failed.len(), 1);
        assert!(store.metadata("https://legacy.example/no-thumb")?.is_none());
        Ok(())
    }

    #[test]
    fn enforces_lru_thumbnail_budget_and_reclaims_space_on_clear() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path();
        let (mut store, _) = Store::open_at(path, path, path.into())?;

        let auto_vacuum: i64 = store
            .db
            .query_row("PRAGMA auto_vacuum", [], |row| row.get(0))?;
        assert_eq!(auto_vacuum, 2);

        let payload = vec![0xAB; 100];
        assert_eq!(
            store.save_thumbnail_with_limits("https://img.example/a.jpg", &payload, 10, 250)?,
            (1, 100)
        );
        assert_eq!(
            store.save_thumbnail_with_limits("https://img.example/b.jpg", &payload, 10, 250)?,
            (2, 200)
        );
        // Make `a` older than 1h and `b` even older, then read `a` so `a` becomes MRU.
        store.db.execute(
            "UPDATE thumbnails SET last_used_at = unixepoch() - 7200 WHERE url = ?1",
            ["https://img.example/a.jpg"],
        )?;
        store.db.execute(
            "UPDATE thumbnails SET last_used_at = unixepoch() - 10800 WHERE url = ?1",
            ["https://img.example/b.jpg"],
        )?;
        assert_eq!(
            store.thumbnail("https://img.example/a.jpg")?.as_deref(),
            Some(payload.as_slice())
        );

        // Inserting `c` (100 B) exceeds the 250 B cap -> must evict `b` (LRU), keeping `a` and `c`.
        assert_eq!(
            store.save_thumbnail_with_limits("https://img.example/c.jpg", &payload, 10, 250)?,
            (2, 200)
        );
        assert!(store.thumbnail("https://img.example/b.jpg")?.is_none());
        assert!(store.thumbnail("https://img.example/a.jpg")?.is_some());
        assert!(store.thumbnail("https://img.example/c.jpg")?.is_some());

        // Covering index check for stats and LRU scan.
        let plan = {
            let mut stmt = store.db.prepare(
                "EXPLAIN QUERY PLAN SELECT count(*), coalesce(sum(size_bytes), 0) FROM thumbnails",
            )?;
            stmt.query_map([], |row| row.get::<_, String>(3))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        assert!(
            plan.iter()
                .any(|line| line.contains("COVERING INDEX thumbnails_lru")),
            "unexpected thumbnail stats plan: {plan:?}"
        );

        assert_eq!(store.clear_thumbnail_cache()?, (2, 200));
        assert_eq!(store.thumbnail_cache_stats()?, (0, 0));
        assert_eq!(store.clear_thumbnail_cache()?, (0, 0));
        Ok(())
    }
}
