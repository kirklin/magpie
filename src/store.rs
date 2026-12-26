//! The history on disk: one SQLite database, and a file for each image.
//!
//! What the list needs and the contents live in separate tables, so loading
//! the list never reads past long texts.

use std::collections::{HashMap, HashSet};
use std::io::{BufWriter, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result, bail};
use chrono::{DateTime, Local, Utc};
use gpui::SharedString;
use image::{DynamicImage, ImageFormat, ImageReader, RgbaImage};
use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, Value, ValueRef};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::classify;
use crate::search::fold;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Kind {
    #[default]
    Text,
    Image,
    File,
    Url,
    Color,
    Code,
    Email,
}

impl Kind {
    pub const ALL: [Self; 7] = [
        Self::Text,
        Self::Image,
        Self::File,
        Self::Url,
        Self::Code,
        Self::Color,
        Self::Email,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Image => "image",
            Self::File => "file",
            Self::Url => "url",
            Self::Color => "color",
            Self::Code => "code",
            Self::Email => "email",
        }
    }
}

impl ToSql for Kind {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(self.name().into())
    }
}

impl FromSql for Kind {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let name = value.as_str()?;
        Self::ALL
            .into_iter()
            .find(|kind| kind.name() == name)
            .ok_or(FromSqlError::InvalidType)
    }
}

/// How much of a text is kept in memory for searching. The rest of the few
/// longer ones is read from the database when it matters.
pub const INDEXED: usize = 4096;
const TITLE_LENGTH: usize = 120;
const THUMBNAIL_EDGE: u32 = 128;
/// Copies of files take no space where the disk can share it, but they do once
/// the original is gone.
const KEPT_LIMIT: u64 = 256 * 1024 * 1024;

/// What the list shows and searches.
#[derive(Debug)]
pub struct Entry {
    pub id: i64,
    pub kind: Kind,
    /// The first words of the content, or the name the user gave it.
    pub title: SharedString,
    pub named: bool,
    /// The file name of an image inside the images folder.
    pub image: Option<SharedString>,
    /// The first file, and how many there are.
    pub files: Option<(Arc<Path>, usize)>,
    pub app: Option<App>,
    pub pinned: Option<DateTime<Local>>,
    pub copies: u32,
    pub used: DateTime<Local>,
    /// The beginning of the content, folded for searching.
    pub body: Box<str>,
    /// Whether `body` leaves some of the content out.
    pub truncated: bool,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct App {
    pub id: SharedString,
    pub name: SharedString,
}

/// Everything about one entry.
#[derive(Clone, Debug, PartialEq)]
pub struct Detail {
    pub id: i64,
    pub kind: Kind,
    pub name: Option<String>,
    pub contents: Contents,
    pub app: Option<App>,
    pub pinned: Option<DateTime<Local>>,
    pub copies: u32,
    pub bytes: u64,
    pub created: DateTime<Local>,
    pub used: DateTime<Local>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Contents {
    Text {
        text: SharedString,
        html: Option<Arc<str>>,
        rtf: Option<Arc<[u8]>>,
    },
    Image {
        path: Arc<Path>,
        width: u32,
        height: u32,
    },
    Files(Arc<[PathBuf]>),
}

impl Contents {
    pub fn text(&self) -> Option<&SharedString> {
        match self {
            Self::Text { text, .. } => Some(text),
            _ => None,
        }
    }

    /// The content as text without formatting: for files, their paths.
    pub fn to_plain(&self) -> Self {
        let text = match self {
            Self::Text { text, .. } => text.clone(),
            Self::Files(files) => paths_text(files).into(),
            Self::Image { .. } => return self.clone(),
        };
        Self::Text {
            text,
            html: None,
            rtf: None,
        }
    }
}

fn paths_text(files: &[PathBuf]) -> String {
    let paths: Vec<_> = files.iter().map(|path| path.to_string_lossy()).collect();
    paths.join("\n")
}

/// Something newly copied.
pub enum Copied {
    Text {
        text: String,
        html: Option<String>,
        rtf: Option<Vec<u8>>,
    },
    /// The bytes of an image file.
    Image(Vec<u8>),
    /// An image that came without compression.
    #[cfg_attr(target_os = "linux", expect(dead_code))]
    Pixels(RgbaImage),
    Files(Vec<PathBuf>),
}

const SCHEMA: &str = "
    CREATE TABLE entries (
        -- Never used twice, because deleted entries can come back.
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        kind TEXT NOT NULL,
        hash BLOB NOT NULL UNIQUE,
        title TEXT NOT NULL,
        name TEXT,
        bytes INTEGER NOT NULL,
        app_id TEXT,
        app_name TEXT,
        -- When it was pinned, so pinned entries keep their places; 0 if it is not.
        pinned INTEGER NOT NULL DEFAULT 0,
        copies INTEGER NOT NULL DEFAULT 1,
        created INTEGER NOT NULL,
        used INTEGER NOT NULL
    ) STRICT;
    CREATE INDEX entries_in_order ON entries (pinned DESC, used DESC);
    CREATE TABLE contents (
        id INTEGER PRIMARY KEY REFERENCES entries (id) ON DELETE CASCADE,
        text TEXT,
        html TEXT,
        rtf BLOB,
        image TEXT,
        width INTEGER,
        height INTEGER,
        files TEXT
    ) STRICT;
    PRAGMA user_version = 1;";

const ENTRY: &str = "
    SELECT id, kind, coalesce(name, title), name IS NOT NULL, image, files, app_id, app_name,
           pinned, copies, used, substr(text, 1, 4096), coalesce(length(text), 0) > 4096
    FROM entries JOIN contents USING (id)";

#[derive(Clone)]
pub struct Store {
    connection: Arc<Mutex<Connection>>,
    /// Its own connection, so opening an entry never waits for a write.
    reader: Arc<Mutex<Connection>>,
    folder: Arc<Path>,
}

impl Store {
    pub fn open(folder: &Path) -> Result<Self> {
        std::fs::create_dir_all(folder.join("images"))?;
        std::fs::create_dir_all(folder.join("thumbnails"))?;
        std::fs::create_dir_all(folder.join("files"))?;
        let open = || -> Result<Connection> {
            let connection = Connection::open(folder.join("history.db"))?;
            connection.busy_timeout(Duration::from_secs(5))?;
            connection.pragma_update(None, "journal_mode", "WAL")?;
            connection.pragma_update(None, "synchronous", "NORMAL")?;
            connection.pragma_update(None, "foreign_keys", true)?;
            Ok(connection)
        };
        let mut connection = open()?;
        let transaction = connection.transaction()?;
        let version: i64 =
            transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;
        match version {
            0 => transaction.execute_batch(SCHEMA)?,
            1 => {}
            newer => bail!("the history was written by a newer version of Magpie (format {newer})"),
        }
        transaction.commit()?;
        Ok(Self {
            connection: Arc::new(Mutex::new(connection)),
            reader: Arc::new(Mutex::new(open()?)),
            folder: folder.into(),
        })
    }

    fn write(&self) -> MutexGuard<'_, Connection> {
        self.connection.lock().expect("database lock poisoned")
    }

    fn read(&self) -> MutexGuard<'_, Connection> {
        self.reader.lock().expect("database lock poisoned")
    }

    fn image_path(&self, name: &str) -> PathBuf {
        self.folder.join("images").join(name)
    }

    /// The small copy of an image that the list shows.
    pub fn thumbnail(&self, image: &str) -> PathBuf {
        self.folder
            .join("thumbnails")
            .join(image)
            .with_extension("png")
    }

    /// The folder with Magpie's own copies of the files of an entry.
    fn files_folder(&self, id: i64) -> PathBuf {
        self.folder.join("files").join(id.to_string())
    }

    /// Where Magpie's own copy of a file is, or would be.
    fn kept_path(&self, id: i64, index: usize, path: &Path) -> Option<PathBuf> {
        let is_own = path.starts_with(self.folder.join("files"));
        let name = path.file_name().filter(|_| is_own || is_borrowed(path))?;
        Some(self.files_folder(id).join(index.to_string()).join(name))
    }

    /// Magpie's own copy of a file if there is one.
    fn kept(&self, id: i64, index: usize, path: &Path) -> Option<PathBuf> {
        self.kept_path(id, index, path).filter(|kept| kept.exists())
    }

    /// Copies the files of an entry that belong to another application, as far
    /// as the system lets Magpie read them. They are soon gone, and nobody
    /// else could read them when they are pasted.
    pub fn keep_files(&self, id: i64) {
        if let Err(error) = self.copy_files(id) {
            log::warn!("cannot keep the copied files: {error:#}");
        }
    }

    fn copy_files(&self, id: i64) -> Result<()> {
        let json: Option<String> =
            self.write()
                .query_row("SELECT files FROM contents WHERE id = ?1", [id], |row| {
                    row.get(0)
                })?;
        let mut room = KEPT_LIMIT;
        for (index, path) in files(&json.unwrap_or_default()).iter().enumerate() {
            let Some(kept) = self.kept_path(id, index, path) else {
                continue;
            };
            let Ok(metadata) = std::fs::metadata(path) else {
                continue;
            };
            if kept.exists() || !metadata.is_file() || metadata.len() > room {
                continue;
            }
            room -= metadata.len();
            std::fs::create_dir_all(kept.parent().context("it is in a folder")?)?;
            if let Err(error) = std::fs::copy(path, &kept) {
                let _ = std::fs::remove_file(&kept);
                log::info!("cannot keep a copied file: {error}");
            }
        }
        Ok(())
    }

    /// Every entry, the pinned ones first and then the most recent.
    pub fn entries(&self) -> Result<Vec<Arc<Entry>>> {
        let connection = self.read();
        let mut statement =
            connection.prepare(&format!("{ENTRY} ORDER BY pinned DESC, used DESC, id DESC"))?;
        // The same few applications repeat; share their names.
        let mut apps: HashMap<String, App> = HashMap::new();
        let mut rows = statement.query([])?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next()? {
            let mut entry = self.with_kept(entry(row)?);
            if let Some(app) = &mut entry.app {
                *app = apps
                    .entry(app.id.to_string())
                    .or_insert_with(|| app.clone())
                    .clone();
            }
            entries.push(Arc::new(entry));
        }
        Ok(entries)
    }

    pub fn entry(&self, id: i64) -> Result<Arc<Entry>> {
        let connection = self.write();
        let mut statement = connection.prepare_cached(&format!("{ENTRY} WHERE id = ?1"))?;
        let entry = statement.query_row([id], entry)?;
        Ok(Arc::new(self.with_kept(entry)))
    }

    fn with_kept(&self, mut entry: Entry) -> Entry {
        if let Some((path, _)) = &mut entry.files
            && let Some(kept) = self.kept(entry.id, 0, path)
        {
            *path = kept.into();
        }
        entry
    }

    pub fn detail(&self, id: i64) -> Result<Detail> {
        let mut detail = self.original(id)?;
        if let Contents::Files(paths) = &mut detail.contents {
            let kept = paths.iter().enumerate().map(|(index, path)| {
                self.kept(id, index, path)
                    .unwrap_or_else(|| path.to_path_buf())
            });
            *paths = kept.collect();
        }
        Ok(detail)
    }

    /// An entry with its files where they were when they were copied.
    fn original(&self, id: i64) -> Result<Detail> {
        let connection = self.read();
        let mut statement = connection.prepare_cached(
            "SELECT kind, name, text, html, rtf, image, width, height, files, app_id, app_name, \
                    pinned, copies, bytes, created, used \
             FROM entries JOIN contents USING (id) WHERE id = ?1",
        )?;
        let detail = statement.query_row([id], |row| {
            let kind: Kind = row.get(0)?;
            let contents = match kind {
                Kind::Image => Contents::Image {
                    path: self.image_path(row.get_ref(5)?.as_str()?).into(),
                    width: row.get(6)?,
                    height: row.get(7)?,
                },
                Kind::File => Contents::Files(files(row.get_ref(8)?.as_str()?).into()),
                _ => Contents::Text {
                    text: row.get::<_, String>(2)?.into(),
                    html: row.get::<_, Option<String>>(3)?.map(Into::into),
                    rtf: row.get::<_, Option<Vec<u8>>>(4)?.map(Into::into),
                },
            };
            Ok(Detail {
                id,
                kind,
                name: row.get(1)?,
                contents,
                app: app(row, 9)?,
                pinned: pinned(row.get(11)?),
                copies: row.get(12)?,
                bytes: row.get(13)?,
                created: time(row.get(14)?),
                used: time(row.get(15)?),
            })
        })?;
        Ok(detail)
    }

    /// Whether the content of an entry, which must be folded like `term`,
    /// contains `term` anywhere.
    pub fn contains(&self, id: i64, term: &str) -> bool {
        // Others may read while this looks through the text.
        let text = self
            .read()
            .prepare_cached("SELECT text FROM contents WHERE id = ?1")
            .and_then(|mut statement| statement.query_row([id], |row| row.get::<_, String>(0)));
        text.is_ok_and(|text| fold(&text).contains(term))
    }

    /// Records something copied, or moves it to the top when it is already in
    /// the history. Returns its id, or `None` when there is nothing to keep.
    pub fn insert(&self, copied: Copied, app: Option<&App>) -> Result<Option<i64>> {
        let now = Utc::now().timestamp_millis();
        let row = match copied {
            Copied::Text { text, html, rtf } => {
                if text.trim().is_empty() {
                    return Ok(None);
                }
                NewEntry {
                    kind: classify::classify(&text),
                    hash: digest(b"text", &[text.as_bytes()]),
                    title: classify::summary(&text, TITLE_LENGTH),
                    bytes: text.len() as u64,
                    text: Some(text),
                    html,
                    rtf,
                    ..NewEntry::default()
                }
            }
            Copied::Image(bytes) => self.image_entry(compact(bytes)?)?,
            Copied::Pixels(pixels) => {
                let image = DynamicImage::from(pixels);
                self.image_entry((png(&image)?, "png", image))?
            }
            Copied::Files(paths) => {
                let paths: Vec<PathBuf> = paths
                    .into_iter()
                    .filter(|path| !path.as_os_str().is_empty())
                    .collect();
                if paths.is_empty() {
                    return Ok(None);
                }
                let names: Vec<_> = paths
                    .iter()
                    .map(|path| {
                        path.file_name()
                            .unwrap_or(path.as_os_str())
                            .to_string_lossy()
                    })
                    .collect();
                NewEntry {
                    kind: Kind::File,
                    hash: files_digest(&paths),
                    title: classify::summary(&names.join(", "), TITLE_LENGTH),
                    bytes: paths
                        .iter()
                        .filter_map(|path| std::fs::metadata(path).ok())
                        .filter(std::fs::Metadata::is_file)
                        .map(|metadata| metadata.len())
                        .sum(),
                    // Searching finds the folders of a file too.
                    text: Some(paths_text(&paths)),
                    files: Some(serde_json::to_string(&paths)?),
                    ..NewEntry::default()
                }
            }
        };

        let mut connection = self.write();
        let transaction = connection.transaction()?;
        let id: i64 = transaction.query_row(
            "INSERT INTO entries (kind, hash, title, bytes, app_id, app_name, created, used) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7) \
             ON CONFLICT (hash) DO UPDATE SET used = excluded.used, copies = copies + 1 \
             RETURNING id",
            params![
                row.kind,
                row.hash,
                row.title,
                row.bytes,
                app.map(|app| app.id.as_ref()),
                app.map(|app| app.name.as_ref()),
                now,
            ],
            |row| row.get(0),
        )?;
        let (width, height) = row.size.unzip();
        // The same text copied from elsewhere brings its own formatting.
        transaction.execute(
            "INSERT INTO contents (id, text, html, rtf, image, width, height, files) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
             ON CONFLICT (id) DO UPDATE SET html = excluded.html, rtf = excluded.rtf",
            params![
                id, row.text, row.html, row.rtf, row.image, width, height, row.files
            ],
        )?;
        transaction.commit()?;
        drop(connection);
        self.keep_files(id);
        Ok(Some(id))
    }

    /// Writes the files of an image and describes it.
    fn image_entry(
        &self,
        (bytes, extension, image): (Vec<u8>, &str, DynamicImage),
    ) -> Result<NewEntry> {
        let hash = digest(b"image", &[&bytes]);
        let name = format!("{}.{extension}", hex(&hash));
        let path = self.image_path(&name);
        if path.exists() {
            // It may be left from a deleted entry and about to be removed.
            renew(&path);
        } else {
            std::fs::write(&path, &bytes)?;
        }
        // The list falls back to the image itself without a thumbnail.
        let thumbnail = self.thumbnail(&name);
        if let Err(error) = image
            .thumbnail(THUMBNAIL_EDGE, THUMBNAIL_EDGE)
            .into_rgba8()
            .save(&thumbnail)
        {
            log::warn!("cannot write {}: {error}", thumbnail.display());
        }
        Ok(NewEntry {
            kind: Kind::Image,
            hash,
            title: format!("{} × {}", image.width(), image.height()),
            bytes: bytes.len() as u64,
            image: Some(name),
            size: Some((image.width(), image.height())),
            ..NewEntry::default()
        })
    }

    /// Moves an entry to the top because it was used again.
    pub fn touch(&self, id: i64) -> Result<()> {
        let now = Utc::now().timestamp_millis();
        self.write()
            .execute("UPDATE entries SET used = ?2 WHERE id = ?1", [id, now])?;
        Ok(())
    }

    pub fn set_pinned(&self, id: i64, pinned: bool) -> Result<()> {
        let at = if pinned {
            Utc::now().timestamp_millis()
        } else {
            0
        };
        self.write()
            .execute("UPDATE entries SET pinned = ?2 WHERE id = ?1", [id, at])?;
        Ok(())
    }

    pub fn rename(&self, id: i64, name: &str) -> Result<()> {
        let name = Some(name.trim()).filter(|name| !name.is_empty());
        self.write().execute(
            "UPDATE entries SET name = ?2 WHERE id = ?1",
            params![id, name],
        )?;
        Ok(())
    }

    /// Replaces the text of an entry, unless another entry has that text
    /// already. Returns whether it did.
    pub fn set_text(&self, id: i64, text: &str) -> Result<bool> {
        let mut connection = self.write();
        let transaction = connection.transaction()?;
        let is_same = transaction.query_row(
            "SELECT text IS ?2 FROM contents WHERE id = ?1",
            params![id, text],
            |row| row.get(0),
        )?;
        // It would lose its formatting for nothing.
        if is_same {
            return Ok(true);
        }
        let changed = transaction.execute(
            "UPDATE OR IGNORE entries SET kind = ?2, hash = ?3, title = ?4, bytes = ?5 WHERE id = ?1",
            params![
                id,
                classify::classify(text),
                digest(b"text", &[text.as_bytes()]),
                classify::summary(text, TITLE_LENGTH),
                text.len() as u64,
            ],
        )?;
        if changed == 0 {
            return Ok(false);
        }
        transaction.execute(
            "UPDATE contents SET text = ?2, html = NULL, rtf = NULL WHERE id = ?1",
            params![id, text],
        )?;
        transaction.commit()?;
        Ok(true)
    }

    /// Deletes an entry. Its image and its files stay until [`Store::sweep`], so
    /// the entry can be put back.
    pub fn delete(&self, id: i64) -> Result<Deleted> {
        let mut connection = self.write();
        let transaction = connection.transaction()?;
        let row = |table: &str| -> Result<Vec<Value>> {
            let mut statement =
                transaction.prepare(&format!("SELECT * FROM {table} WHERE id = ?1"))?;
            let columns = statement.column_count();
            Ok(statement.query_row([id], |row| (0..columns).map(|at| row.get(at)).collect())?)
        };
        let deleted = Deleted {
            id,
            hash: transaction.query_row("SELECT hash FROM entries WHERE id = ?1", [id], |row| {
                row.get(0)
            })?,
            rows: [("entries", row("entries")?), ("contents", row("contents")?)],
        };
        let image: Option<String> =
            transaction.query_row("SELECT image FROM contents WHERE id = ?1", [id], |row| {
                row.get(0)
            })?;
        if let Some(image) = image {
            // How long it stays counts from now.
            renew(&self.image_path(&image));
        }
        let files = self.files_folder(id);
        if files.exists() {
            // This renews the folder in a way that works everywhere.
            std::fs::write(files.join("deleted"), [])?;
        }
        transaction.execute("DELETE FROM entries WHERE id = ?1", [id])?;
        transaction.commit()?;
        Ok(deleted)
    }

    /// Puts a deleted entry back, in place of what was copied anew since.
    pub fn restore(&self, deleted: &Deleted) -> Result<()> {
        let mut connection = self.write();
        let transaction = connection.transaction()?;
        let again: Option<(i64, i64, i64)> = transaction
            .query_row(
                "DELETE FROM entries WHERE hash = ?1 RETURNING copies, used, pinned",
                [&deleted.hash],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        for (table, row) in &deleted.rows {
            let places = vec!["?"; row.len()].join(", ");
            transaction.execute(
                &format!("INSERT INTO {table} VALUES ({places})"),
                rusqlite::params_from_iter(row),
            )?;
        }
        if let Some((copies, used, pinned)) = again {
            transaction.execute(
                "UPDATE entries SET copies = copies + ?2, used = max(used, ?3), \
                                    pinned = max(pinned, ?4) WHERE id = ?1",
                [deleted.id, copies, used, pinned],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Deletes everything that is not pinned.
    pub fn clear(&self) -> Result<()> {
        let connection = self.write();
        connection.execute("DELETE FROM entries WHERE pinned = 0", [])?;
        // What was deleted should not linger in the file.
        connection.execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")?;
        drop(connection);
        self.sweep(Duration::ZERO)
    }

    /// Deletes entries beyond the limits; zero or less means no limit. Returns
    /// whether anything was deleted.
    pub fn prune(&self, max_entries: i64, retention_days: i64) -> Result<bool> {
        let connection = self.write();
        let mut deleted = 0;
        if max_entries > 0 {
            deleted += connection.execute(
                "DELETE FROM entries WHERE id IN (SELECT id FROM entries WHERE pinned = 0 \
                 ORDER BY used DESC, id DESC LIMIT -1 OFFSET ?1)",
                [max_entries],
            )?;
        }
        if retention_days > 0 {
            let oldest = Utc::now() - chrono::Duration::days(retention_days);
            deleted += connection.execute(
                "DELETE FROM entries WHERE pinned = 0 AND used < ?1",
                [oldest.timestamp_millis()],
            )?;
        }
        Ok(deleted > 0)
    }

    /// Removes images and copies of files that no entry refers to and that have
    /// been around for at least `age`.
    pub fn sweep(&self, age: Duration) -> Result<()> {
        let names = |query: &str| -> Result<HashSet<String>> {
            let connection = self.write();
            let mut statement = connection.prepare(query)?;
            let names = statement.query_map([], |row| row.get(0))?;
            Ok(names.collect::<rusqlite::Result<_>>()?)
        };
        let unused = |folder: &str, kept: HashSet<String>| -> Result<Vec<PathBuf>> {
            let now = SystemTime::now();
            let files = std::fs::read_dir(self.folder.join(folder))?.flatten();
            Ok(files
                .filter(|file| {
                    let modified = file.metadata().and_then(|metadata| metadata.modified());
                    !kept.contains(&*file.file_name().to_string_lossy())
                        && modified.is_ok_and(|modified| {
                            now.duration_since(modified).unwrap_or_default() >= age
                        })
                })
                .map(|file| file.path())
                .collect())
        };
        let images = names("SELECT image FROM contents WHERE image IS NOT NULL")?;
        for image in unused("images", images)? {
            let name = image.file_name().unwrap_or_default().to_string_lossy();
            let _ = std::fs::remove_file(self.thumbnail(&name));
            std::fs::remove_file(&image)?;
        }
        let entries = names("SELECT CAST(id AS TEXT) FROM contents WHERE files IS NOT NULL")?;
        for files in unused("files", entries)? {
            std::fs::remove_dir_all(files)?;
        }
        Ok(())
    }

    /// Writes the whole history to a JSON file and returns how many entries it
    /// holds. Images are included.
    pub fn export(&self, path: &Path) -> Result<usize> {
        let ids: Vec<i64> = {
            let connection = self.read();
            let mut statement = connection.prepare("SELECT id FROM entries ORDER BY used")?;
            let ids = statement.query_map([], |row| row.get(0))?;
            ids.collect::<rusqlite::Result<_>>()?
        };
        let entries = ids
            .iter()
            .map(|id| self.original(*id).and_then(Exported::new))
            .collect::<Result<Vec<_>>>()?;
        let count = entries.len();
        let mut file = BufWriter::new(std::fs::File::create(path)?);
        serde_json::to_writer_pretty(
            &mut file,
            &Export {
                app: EXPORT_NAME.into(),
                version: EXPORT_VERSION,
                entries,
            },
        )?;
        // Dropping it would hide that the disk is full.
        file.into_inner().map_err(|error| error.into_error())?;
        Ok(count)
    }

    /// Adds the entries of an exported file that the history does not have.
    pub fn import(&self, path: &Path) -> Result<Imported> {
        let export: Export =
            serde_json::from_reader(std::io::BufReader::new(std::fs::File::open(path)?))?;
        if export.app != EXPORT_NAME || export.version != EXPORT_VERSION {
            bail!("not a Magpie export of version {EXPORT_VERSION}");
        }
        let mut imported = Imported::default();
        for entry in export.entries {
            match self.import_entry(entry) {
                Ok(true) => imported.added += 1,
                Ok(false) => {}
                Err(error) => {
                    log::warn!("skipping an entry: {error:#}");
                    imported.damaged += 1;
                }
            }
        }
        Ok(imported)
    }

    /// Returns whether the history did not have the entry yet.
    fn import_entry(&self, entry: Exported) -> Result<bool> {
        let (hash, copied) = match (entry.text, entry.image, entry.files) {
            (Some(text), ..) => {
                let rtf = entry.rtf.as_deref().map(unhex);
                let hash = digest(b"text", &[text.as_bytes()]);
                let copied = Copied::Text {
                    text,
                    html: entry.html,
                    rtf: rtf
                        .map(|rtf| rtf.context("the formatting is damaged"))
                        .transpose()?,
                };
                (hash, copied)
            }
            (_, Some(image), _) => {
                let bytes = unhex(&image).context("an image is damaged")?;
                (digest(b"image", &[&bytes]), Copied::Image(bytes))
            }
            (.., Some(files)) => (files_digest(&files), Copied::Files(files)),
            _ => bail!("it has no content"),
        };
        let known = self
            .write()
            .query_row("SELECT 1 FROM entries WHERE hash = ?1", [hash], |_| Ok(()))
            .optional()?;
        if known.is_some() {
            return Ok(false);
        }
        let app = entry.app_id.zip(entry.app_name).map(|(id, name)| App {
            id: id.into(),
            name: name.into(),
        });
        let Some(id) = self.insert(copied, app.as_ref())? else {
            return Ok(false);
        };
        self.write().execute(
            "UPDATE entries SET name = ?2, pinned = ?3, copies = ?4, created = ?5, \
                                used = ?6 WHERE id = ?1",
            params![
                id,
                entry.name,
                entry.pinned,
                entry.copies,
                entry.created,
                entry.used
            ],
        )?;
        Ok(true)
    }
}

/// How an import went.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Imported {
    pub added: usize,
    /// Entries that could not be read.
    pub damaged: usize,
}

/// Makes a file count as new.
fn renew(path: &Path) {
    let renewed = std::fs::File::options()
        .append(true)
        .open(path)
        .and_then(|file| file.set_modified(SystemTime::now()));
    if let Err(error) = renewed {
        log::warn!("cannot renew {}: {error}", path.display());
    }
}

/// An entry that can still be put back.
pub struct Deleted {
    pub id: i64,
    hash: Vec<u8>,
    rows: [(&'static str, Vec<Value>); 2],
}

#[derive(Default)]
struct NewEntry {
    kind: Kind,
    hash: Vec<u8>,
    title: String,
    bytes: u64,
    text: Option<String>,
    html: Option<String>,
    rtf: Option<Vec<u8>>,
    image: Option<String>,
    size: Option<(u32, u32)>,
    files: Option<String>,
}

const EXPORT_NAME: &str = "Magpie";
const EXPORT_VERSION: u32 = 2;

#[derive(Serialize, Deserialize)]
struct Export {
    app: String,
    version: u32,
    entries: Vec<Exported>,
}

#[derive(Serialize, Deserialize)]
struct Exported {
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    html: Option<String>,
    /// In hexadecimal, as is the image.
    #[serde(skip_serializing_if = "Option::is_none")]
    rtf: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<Vec<PathBuf>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    app_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    app_name: Option<String>,
    /// When it was pinned, or 0.
    pinned: i64,
    copies: u32,
    created: i64,
    used: i64,
}

impl Exported {
    fn new(detail: Detail) -> Result<Self> {
        let (mut text, mut html, mut rtf, mut image, mut files) = (None, None, None, None, None);
        match detail.contents {
            Contents::Text {
                text: content,
                html: markup,
                rtf: rich,
            } => {
                text = Some(content.to_string());
                html = markup.map(|markup| markup.to_string());
                rtf = rich.map(|rich| hex(&rich));
            }
            Contents::Image { path, .. } => {
                image = std::fs::read(path).ok().map(|bytes| hex(&bytes))
            }
            Contents::Files(paths) => files = Some(paths.to_vec()),
        }
        let (app_id, app_name) = detail
            .app
            .map(|app| (app.id.to_string(), app.name.to_string()))
            .unzip();
        Ok(Self {
            text,
            html,
            rtf,
            image,
            files,
            name: detail.name,
            app_id,
            app_name,
            pinned: detail.pinned.map_or(0, |at| at.timestamp_millis()),
            copies: detail.copies,
            created: detail.created.timestamp_millis(),
            used: detail.used.timestamp_millis(),
        })
    }
}

/// The bytes of an image, the extension for them, and the decoded image. What
/// systems copy uncompressed becomes a PNG, which takes a fraction of the space.
fn compact(bytes: Vec<u8>) -> Result<(Vec<u8>, &'static str, DynamicImage)> {
    let reader = ImageReader::new(Cursor::new(&bytes)).with_guessed_format()?;
    let format = reader
        .format()
        .context("the image format is not supported")?;
    let image = reader.decode()?;
    if !matches!(
        format,
        ImageFormat::Tiff | ImageFormat::Bmp | ImageFormat::Ico
    ) {
        let extension = format.extensions_str().first().copied().unwrap_or("png");
        return Ok((bytes, extension, image));
    }
    // As RGBA, because PNG has no room for some of the colors of a TIFF.
    let image = DynamicImage::from(image.into_rgba8());
    Ok((png(&image)?, "png", image))
}

fn png(image: &DynamicImage) -> Result<Vec<u8>> {
    let mut png = Cursor::new(Vec::new());
    image.write_to(&mut png, ImageFormat::Png)?;
    Ok(png.into_inner())
}

fn entry(row: &Row) -> rusqlite::Result<Entry> {
    let text = row.get_ref(11)?.as_str_or_null()?.unwrap_or_default();
    let body = &text[..text.floor_char_boundary(INDEXED)];
    let files = match row.get_ref(5)?.as_str_or_null()? {
        Some(json) => {
            let files = files(json);
            files
                .first()
                .map(|first| (Arc::from(first.as_path()), files.len()))
        }
        None => None,
    };
    Ok(Entry {
        id: row.get(0)?,
        kind: row.get(1)?,
        title: row.get::<_, String>(2)?.into(),
        named: row.get(3)?,
        image: row.get::<_, Option<String>>(4)?.map(Into::into),
        files,
        app: app(row, 6)?,
        pinned: pinned(row.get(8)?),
        copies: row.get(9)?,
        used: time(row.get(10)?),
        body: fold(body).into(),
        truncated: row.get::<_, bool>(12)? || body.len() < text.len(),
    })
}

fn app(row: &Row, column: usize) -> rusqlite::Result<Option<App>> {
    let id: Option<String> = row.get(column)?;
    let name: Option<String> = row.get(column + 1)?;
    Ok(id.zip(name).map(|(id, name)| App {
        id: id.into(),
        name: name.into(),
    }))
}

fn files(json: &str) -> Vec<PathBuf> {
    serde_json::from_str(json).unwrap_or_default()
}

fn time(milliseconds: i64) -> DateTime<Local> {
    DateTime::from_timestamp_millis(milliseconds)
        .unwrap_or_default()
        .with_timezone(&Local)
}

fn pinned(at: i64) -> Option<DateTime<Local>> {
    (at > 0).then(|| time(at))
}

fn digest(domain: &[u8], parts: &[&[u8]]) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part);
    }
    hasher.finalize().to_vec()
}

/// Whether another application only lends a file: it is in the folder that
/// macOS keeps for that application alone, or among the temporary ones.
fn is_borrowed(path: &Path) -> bool {
    let parts: Vec<_> = path.iter().collect();
    path.starts_with("/private/var/folders")
        || path.starts_with("/var/folders")
        || parts.windows(2).any(|pair| {
            pair[0] == "Library" && (pair[1] == "Containers" || pair[1] == "Group Containers")
        })
}

/// Files count as the same as long as nobody edited them: the path, size and
/// time of change of each, and its beginning and end.
fn files_digest(paths: &[PathBuf]) -> Vec<u8> {
    const SAMPLE: u64 = 64 * 1024;
    let mut parts: Vec<Vec<u8>> = Vec::new();
    for path in paths {
        parts.push(path.as_os_str().as_encoded_bytes().to_vec());
        let Ok(metadata) = std::fs::metadata(path) else {
            continue;
        };
        parts.push(metadata.len().to_le_bytes().to_vec());
        if let Ok(modified) = metadata.modified() {
            let since = modified
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default();
            parts.push(since.as_nanos().to_le_bytes().to_vec());
        }
        if metadata.is_file()
            && let Ok(mut file) = std::fs::File::open(path)
        {
            let mut read = |parts: &mut Vec<Vec<u8>>| {
                let mut sample = Vec::new();
                let _ = file.by_ref().take(SAMPLE).read_to_end(&mut sample);
                parts.push(sample);
                if metadata.len() > SAMPLE {
                    let from = metadata.len().saturating_sub(SAMPLE).max(SAMPLE);
                    let mut sample = Vec::new();
                    if file.seek(SeekFrom::Start(from)).is_ok() {
                        let _ = file.by_ref().take(SAMPLE).read_to_end(&mut sample);
                    }
                    parts.push(sample);
                }
            };
            read(&mut parts);
        }
    }
    let parts: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
    digest(b"files", &parts)
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|byte| {
            [
                DIGITS[usize::from(byte >> 4)],
                DIGITS[usize::from(byte & 15)],
            ]
        })
        .map(char::from)
        .collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text
        .chars()
        .map(|digit| digit.to_digit(16).map(|digit| digit as u8))
        .collect::<Option<_>>()?;
    let (pairs, []) = digits.as_chunks::<2>() else {
        return None;
    };
    Some(pairs.iter().map(|[high, low]| high << 4 | low).collect())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A store in its own folder, removed when dropped.
    pub struct TestStore(pub Store);

    impl TestStore {
        pub fn new() -> Self {
            use std::sync::atomic::{AtomicU32, Ordering};
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let number = NEXT.fetch_add(1, Ordering::Relaxed);
            let folder =
                std::env::temp_dir().join(format!("magpie-test-{}-{number}", std::process::id()));
            Self(Store::open(&folder).unwrap())
        }

        pub fn text(&self, text: &str) -> i64 {
            let copied = Copied::Text {
                text: text.into(),
                html: None,
                rtf: None,
            };
            self.0.insert(copied, None).unwrap().unwrap()
        }

        fn ids(&self) -> Vec<i64> {
            self.0
                .entries()
                .unwrap()
                .iter()
                .map(|entry| entry.id)
                .collect()
        }

        fn set_used(&self, id: i64, used: i64) {
            let connection = self.0.write();
            connection
                .execute("UPDATE entries SET used = ?2 WHERE id = ?1", [id, used])
                .unwrap();
        }
    }

    impl Drop for TestStore {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0.folder);
        }
    }

    fn png(color: u8) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(300, 200, image::Rgba([color, 0, 0, 255]))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    #[test]
    fn copying_the_same_text_again_moves_it_to_the_top() {
        let store = TestStore::new();
        let first = store.text("one");
        let second = store.text("two");
        store.set_used(first, 1);
        store.set_used(second, 2);
        assert_eq!(store.ids(), [second, first]);
        assert_eq!(store.text("one"), first);
        assert_eq!(store.ids(), [first, second]);
        assert_eq!(store.0.detail(first).unwrap().copies, 2);
    }

    #[test]
    fn pinned_entries_come_first_and_survive_clearing() {
        let store = TestStore::new();
        let kept = store.text("keep");
        let other = store.text("other");
        store.set_used(kept, 1);
        store.0.set_pinned(kept, true).unwrap();
        assert_eq!(store.ids(), [kept, other]);
        store.0.clear().unwrap();
        assert_eq!(store.ids(), [kept]);
    }

    #[test]
    fn an_image_is_kept_as_it_was_and_goes_with_its_entry() {
        let store = TestStore::new();
        let bytes = png(200);
        let id = store
            .0
            .insert(Copied::Image(bytes.clone()), None)
            .unwrap()
            .unwrap();
        let Contents::Image {
            path,
            width,
            height,
        } = store.0.detail(id).unwrap().contents
        else {
            panic!("an image")
        };
        assert_eq!((width, height), (300, 200));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let name = path.file_name().unwrap().to_str().unwrap();
        let thumbnail = store.0.thumbnail(name);
        assert_eq!(image::image_dimensions(&thumbnail).unwrap(), (128, 85));

        store.0.delete(id).unwrap();
        store.0.sweep(Duration::from_secs(60)).unwrap();
        assert!(path.exists(), "young files can still be restored");
        store.0.sweep(Duration::ZERO).unwrap();
        assert!(!path.exists() && !thumbnail.exists());
    }

    #[test]
    fn a_deleted_entry_comes_back_whole() {
        let store = TestStore::new();
        let app = App {
            id: "a.b".into(),
            name: "App".into(),
        };
        let text = Copied::Text {
            text: "rich".into(),
            html: Some("<b>rich</b>".into()),
            rtf: Some(vec![1, 2]),
        };
        let entries = [
            store.0.insert(text, Some(&app)).unwrap().unwrap(),
            store
                .0
                .insert(Copied::Image(png(1)), None)
                .unwrap()
                .unwrap(),
            store
                .0
                .insert(Copied::Files(vec!["/a/b.txt".into()]), None)
                .unwrap()
                .unwrap(),
        ];
        store.0.rename(entries[0], " Name ").unwrap();
        for id in entries {
            let before = store.0.detail(id).unwrap();
            let title = store.0.entry(id).unwrap().title.clone();
            let deleted = store.0.delete(id).unwrap();
            assert!(store.0.detail(id).is_err());
            store.0.restore(&deleted).unwrap();
            assert_eq!(store.0.detail(id).unwrap(), before);
            assert_eq!(store.0.entry(id).unwrap().title, title);
        }
        assert_eq!(store.0.entry(entries[0]).unwrap().title, "Name");
    }

    #[test]
    fn undo_works_after_something_else_was_copied() {
        let store = TestStore::new();
        let id = store.text("deleted");
        store.0.rename(id, "Name").unwrap();
        let deleted = store.0.delete(id).unwrap();
        let other = store.text("other");
        let again = store.text("deleted");
        store.0.restore(&deleted).unwrap();
        let mut ids = store.ids();
        ids.sort_unstable();
        assert_eq!(ids, [id, other], "{again} is the same as {id}");
        let entry = store.0.entry(id).unwrap();
        assert_eq!((entry.title.as_ref(), entry.copies), ("Name", 2));
    }

    #[test]
    fn a_deleted_image_can_be_restored_however_old_it_is() {
        let store = TestStore::new();
        let image = Copied::Image(png(3));
        let id = store.0.insert(image, None).unwrap().unwrap();
        let Contents::Image { path, .. } = store.0.detail(id).unwrap().contents else {
            panic!("an image")
        };
        let hour = Duration::from_secs(60 * 60);
        let file = std::fs::File::options().append(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() - hour).unwrap();
        let deleted = store.0.delete(id).unwrap();
        store.0.sweep(hour / 2).unwrap();
        store.0.restore(&deleted).unwrap();
        assert!(path.exists());
    }

    #[test]
    fn a_damaged_entry_does_not_stop_an_import() {
        let store = TestStore::new();
        store.text("before");
        store.0.insert(Copied::Image(png(4)), None).unwrap();
        let rich = Copied::Text {
            text: "after".into(),
            html: None,
            rtf: Some(vec![7, 8]),
        };
        store.0.insert(rich, None).unwrap();
        let path = store.0.folder.join("export.json");
        store.0.export(&path).unwrap();
        let export = std::fs::read_to_string(&path).unwrap();
        // The signature of a PNG.
        std::fs::write(&path, export.replace("89504e47", "00000000")).unwrap();
        let other = TestStore::new();
        let imported = other.0.import(&path).unwrap();
        assert_eq!((imported.added, imported.damaged), (2, 1));
        let newest = other.ids()[0];
        let Contents::Text { rtf, .. } = other.0.detail(newest).unwrap().contents else {
            panic!("a text")
        };
        assert_eq!(rtf.as_deref(), Some(&[7, 8][..]));
    }

    #[test]
    fn limits_delete_the_oldest() {
        let store = TestStore::new();
        let ids: Vec<i64> = (0..5)
            .map(|number| store.text(&format!("text {number}")))
            .collect();
        for (age, id) in ids.iter().enumerate() {
            store.set_used(*id, 1000 - age as i64);
        }
        store.0.set_pinned(ids[4], true).unwrap();
        assert!(!store.0.prune(-1, -1).unwrap());
        assert!(store.0.prune(2, -1).unwrap());
        assert_eq!(store.ids(), [ids[4], ids[0], ids[1]]);
        assert!(store.0.prune(-1, 30).unwrap());
        assert_eq!(store.ids(), [ids[4]]);
    }

    #[test]
    fn saving_an_unchanged_text_keeps_its_formatting() {
        let store = TestStore::new();
        let rich = Copied::Text {
            text: "rich".into(),
            html: Some("<b>rich</b>".into()),
            rtf: None,
        };
        let id = store.0.insert(rich, None).unwrap().unwrap();
        let before = store.0.detail(id).unwrap();
        assert!(store.0.set_text(id, "rich").unwrap());
        assert_eq!(store.0.detail(id).unwrap(), before);
    }

    #[test]
    fn an_edited_text_is_classified_again() {
        let store = TestStore::new();
        let id = store.text("plain");
        assert!(store.0.set_text(id, "https://example.com").unwrap());
        let entry = store.0.entry(id).unwrap();
        assert_eq!(
            (entry.kind, entry.title.as_ref()),
            (Kind::Url, "https://example.com")
        );
        store.text("taken");
        assert!(!store.0.set_text(id, "taken").unwrap());
        assert_eq!(store.0.entry(id).unwrap().title, "https://example.com");
    }

    #[test]
    fn an_export_brings_everything_back() {
        let store = TestStore::new();
        store.text("one");
        let pinned = store.text("two");
        store.0.set_pinned(pinned, true).unwrap();
        store.0.insert(Copied::Image(png(9)), None).unwrap();
        store
            .0
            .insert(Copied::Files(vec!["/a/b".into(), "/c".into()]), None)
            .unwrap();
        let path = store.0.folder.join("export.json");
        assert_eq!(store.0.export(&path).unwrap(), 4);
        assert_eq!(
            store.0.import(&path).unwrap(),
            Imported::default(),
            "everything is already there"
        );

        let other = TestStore::new();
        assert_eq!(other.0.import(&path).unwrap().added, 4);
        let titles = |store: &Store| -> Vec<(String, bool)> {
            let entries = store.entries().unwrap();
            entries
                .iter()
                .map(|entry| (entry.title.to_string(), entry.pinned.is_some()))
                .collect()
        };
        assert_eq!(titles(&other.0), titles(&store.0));
    }

    #[test]
    fn a_file_of_another_application_is_kept() {
        let store = TestStore::new();
        let lent = store.0.folder.join("Library/Containers/chat/Data/temp");
        std::fs::create_dir_all(&lent).unwrap();
        let paths: Vec<PathBuf> = ["a.jpg", "b.pdf"].map(|name| lent.join(name)).into();
        for path in &paths {
            std::fs::write(path, path.to_str().unwrap()).unwrap();
        }
        let files = |id| match store.0.detail(id).unwrap().contents {
            Contents::Files(files) => files.to_vec(),
            _ => panic!("files"),
        };
        let id = store.0.insert(Copied::Files(paths.clone()), None).unwrap();
        let id = id.unwrap();
        std::fs::remove_dir_all(&lent).unwrap();
        let kept = files(id);
        for (kept, path) in kept.iter().zip(&paths) {
            assert_eq!(kept.file_name(), path.file_name());
            assert_eq!(
                std::fs::read_to_string(kept).unwrap(),
                path.to_str().unwrap()
            );
        }
        let entry = store.0.entry(id).unwrap();
        assert_eq!(&*entry.files.as_ref().unwrap().0, &*kept[0]);

        // What is exported says where they were.
        let export = store.0.folder.join("export.json");
        store.0.export(&export).unwrap();
        let export = std::fs::read_to_string(export).unwrap();
        assert!(export.contains("chat") && !export.contains(kept[0].to_str().unwrap()));

        let deleted = store.0.delete(id).unwrap();
        store.0.sweep(Duration::from_secs(60)).unwrap();
        store.0.restore(&deleted).unwrap();
        store.0.sweep(Duration::ZERO).unwrap();
        assert_eq!(files(id), kept);
        store.0.delete(id).unwrap();
        store.0.sweep(Duration::ZERO).unwrap();
        assert!(!kept[0].exists() && !store.0.files_folder(id).exists());
    }

    #[test]
    fn only_files_of_other_applications_are_borrowed() {
        for path in [
            "/Users/me/Library/Containers/com.example.chat/Data/Documents/temp/a.jpg",
            "/Users/me/Library/Group Containers/TEAM.example/a.jpg",
            "/var/folders/zz/T/a.jpg",
        ] {
            assert!(is_borrowed(Path::new(path)), "{path}");
        }
        for path in [
            "/Users/me/Desktop/a.jpg",
            "/Users/me/Containers/a.jpg",
            "/Users/me/Library/Mobile Documents/com~apple~CloudDocs/a.jpg",
        ] {
            assert!(!is_borrowed(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn an_edited_file_is_a_new_entry() {
        let store = TestStore::new();
        let path = store.0.folder.join("note.txt");
        std::fs::write(&path, "first").unwrap();
        let copy = || {
            store
                .0
                .insert(Copied::Files(vec![path.clone()]), None)
                .unwrap()
                .unwrap()
        };
        let first = copy();
        assert_eq!(copy(), first);
        std::fs::write(&path, "second, longer").unwrap();
        assert_ne!(copy(), first);
    }
}
