use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use directories::{ProjectDirs, UserDirs};
use rusqlite::{Connection, OptionalExtension, params};
use tempfile::NamedTempFile;

use crate::model::{
    DEFAULT_CONCURRENT_FRAGMENTS, Download, Filter, Metadata, Settings, Status,
    matches_normalized_query, normalize_query,
};

pub struct Store {
    db: Connection,
    config: PathBuf,
    _instance_lock: File,
}

impl Store {
    pub fn open() -> Result<(Self, Settings)> {
        let dirs = ProjectDirs::from("dev", "lucashcl", "VideoDownloaderRust")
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
            "PRAGMA journal_mode = WAL;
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
             CREATE INDEX IF NOT EXISTS downloads_active_id ON downloads (active, id DESC);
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
        store.recover()?;
        Ok((store, settings))
    }

    fn recover(&mut self) -> Result<()> {
        let tx = self.db.transaction()?;
        let mut rows = tx.prepare("SELECT id, item FROM downloads WHERE active = 1")?;
        let items = rows
            .query_map([], read_item)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(rows);
        for mut item in items {
            item.status = Status::Failed("Download interrompido ao fechar o aplicativo.".into());
            item.finished_at = item.finished_at.or(item.created_at);
            tx.execute(
                "UPDATE downloads SET active = 0, item = ?1 WHERE id = ?2",
                params![serde_json::to_string(&item)?, item.id],
            )?;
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
        self.db.execute(
            "INSERT INTO downloads (active, item) VALUES (1, ?1)",
            [serde_json::to_string(item)?],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    pub fn update(&self, item: &Download) -> Result<()> {
        self.db.execute(
            "UPDATE downloads SET active = ?1, item = ?2 WHERE id = ?3",
            params![
                item.status.is_active(),
                serde_json::to_string(item)?,
                item.id
            ],
        )?;
        Ok(())
    }

    pub fn find(&self, id: i64) -> Result<Option<Download>> {
        Ok(self
            .db
            .query_row(
                "SELECT id, item FROM downloads WHERE id = ?1",
                [id],
                read_item,
            )
            .optional()?)
    }

    pub fn remove(&self, id: i64) -> Result<()> {
        self.db
            .execute("DELETE FROM downloads WHERE id = ?1 AND active = 0", [id])?;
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
        if filter == Filter::Active {
            return Ok((Vec::new(), false));
        }
        let mut statement = self.db.prepare_cached(
            "SELECT id, item FROM downloads WHERE active = 0
             ORDER BY coalesce(json_extract(item, '$.finished_at'), 0) DESC, id DESC",
        )?;
        let normalized_query = normalize_query(query);
        let mut items = Vec::with_capacity(limit.saturating_add(1).min(256));
        // Filtering in Rust keeps the search consistent with Unicode case folding.
        for item in statement.query_map([], read_item)? {
            let item = item?;
            if filter.accepts(&item.status) && matches_normalized_query(&item, &normalized_query) {
                items.push(item);
                if items.len() > limit {
                    break;
                }
            }
        }
        let more = items.len() > limit;
        items.truncate(limit);
        Ok((items, more))
    }

    /// Quantidade de finalizados: (todos, concluídos, com erro).
    pub fn history_counts(&self) -> Result<(usize, usize, usize)> {
        let (all, completed, failed): (i64, i64, i64) = self.db.query_row(
            "SELECT count(*),
                    count(json_extract(item, '$.status.Completed')),
                    count(json_extract(item, '$.status.Failed'))
             FROM downloads WHERE active = 0",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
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
        Ok(self.db.query_row(
            "SELECT unixepoch('now', 'localtime') - unixepoch('now')",
            [],
            |row| row.get(0),
        )?)
    }

    pub fn metadata(&self, url: &str) -> Result<Option<Metadata>> {
        let data: Option<String> = self
            .db
            .query_row(
                "SELECT data FROM metadata WHERE url = ?1 AND fetched_at >= unixepoch() - 604800
                 AND json_type(data, '$.thumbnail_url') IS NOT NULL",
                [url],
                |row| row.get(0),
            )
            .optional()?;
        data.map(|data| serde_json::from_str(&data).map_err(Into::into))
            .transpose()
    }

    pub fn save_metadata(&mut self, url: &str, metadata: &Metadata) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO metadata VALUES (?1, ?2, unixepoch())
             ON CONFLICT(url) DO UPDATE SET data = excluded.data, fetched_at = excluded.fetched_at",
            params![url, serde_json::to_string(metadata)?],
        )?;
        tx.execute(
            "DELETE FROM metadata WHERE rowid IN (
                SELECT rowid FROM metadata ORDER BY fetched_at DESC, rowid DESC LIMIT -1 OFFSET 500
            )",
            [],
        )?;
        tx.commit()?;
        Ok(())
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
            url: format!("https://example.org/{title}"),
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
            "SELECT id, item FROM downloads WHERE active = 0
             ORDER BY coalesce(json_extract(item, '$.finished_at'), 0) DESC, id DESC",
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
}
