//! What the chart workspace keeps between visits: JSON documents it alone
//! understands, its alerts and their log. In Postgres when there is one, else
//! in one file, so that it works with nothing set up.

use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{DefaultBodyLimit, Path as UrlPath, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use tokio::sync::Mutex;

use crate::api::AppState;
use crate::model::now_ms;

const MOST_BODY: usize = 1 << 20;
const MOST_DOCS: usize = 5000;
const MOST_BYTES: usize = 64 << 20;
/// Alerts told of are kept this many back.
const MOST_LOG: usize = 1000;

/// An error as every route here tells it.
pub type Fault = (StatusCode, Json<Value>);

pub fn fault(status: StatusCode, message: impl std::fmt::Display) -> Fault {
    (status, Json(json!({ "error": message.to_string() })))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Doc {
    body: Box<RawValue>,
    updated_at: i64,
}

/// The file, whole: read once at the start and written after every change.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Contents {
    docs: BTreeMap<String, BTreeMap<String, Doc>>,
    alerts: BTreeMap<i64, Value>,
    alert_log: VecDeque<Value>,
    next_alert: i64,
    next_log: i64,
}

pub struct FileStore {
    path: PathBuf,
    now: Mutex<Contents>,
}

#[derive(Clone)]
pub enum Store {
    Pg(PgPool),
    File(Arc<FileStore>),
    /// Configured, but it can't be used: keeping things elsewhere meanwhile
    /// would lose them once it is back.
    Down(Arc<str>),
}

#[derive(Debug)]
pub enum StoreError {
    Down(String),
    Full(String),
    Failed(anyhow::Error),
}

impl<E: Into<anyhow::Error>> From<E> for StoreError {
    fn from(e: E) -> Self {
        Self::Failed(e.into())
    }
}

impl From<StoreError> for Fault {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::Down(m) => fault(StatusCode::SERVICE_UNAVAILABLE, m),
            StoreError::Full(m) => fault(StatusCode::INSUFFICIENT_STORAGE, m),
            StoreError::Failed(e) => {
                tracing::warn!("workspace: {e:#}");
                fault(StatusCode::INTERNAL_SERVER_ERROR, "the workspace could not be read or written")
            }
        }
    }
}

type Kept<T> = Result<T, StoreError>;

/// Writes beside the file and puts it in its place: whoever reads it, or a
/// crash midway, finds the old one or the new one, never half.
fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut temp = path.as_os_str().to_owned();
    temp.push(".tmp");
    let mut f = std::fs::File::create(&temp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&temp, path)
}

impl FileStore {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let now = match std::fs::read(path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(c) => c,
                Err(e) => {
                    // Kept aside: overwriting it would lose what can be saved.
                    let aside = PathBuf::from(format!("{}.bad-{}", path.display(), now_ms()));
                    std::fs::rename(path, &aside)?;
                    tracing::warn!("workspace: {} is damaged ({e}); moved to {}", path.display(), aside.display());
                    Contents::default()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Contents::default(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self { path: path.to_path_buf(), now: Mutex::new(now) })
    }

    /// Changes the contents and the file; the change is undone if the file
    /// can't be written, so that memory never says more than the disk.
    async fn change<T>(&self, f: impl FnOnce(&mut Contents) -> Kept<(T, Undo)>) -> Kept<T> {
        let mut now = self.now.lock().await;
        let (out, undo) = f(&mut now)?;
        let bytes = serde_json::to_vec(&*now)?;
        let path = self.path.clone();
        let written = tokio::task::spawn_blocking(move || write_atomically(&path, &bytes)).await;
        match written.map_err(anyhow::Error::from).and_then(|w| w.map_err(anyhow::Error::from)) {
            Ok(()) => Ok(out),
            Err(e) => {
                undo(&mut now);
                Err(e.into())
            }
        }
    }
}

type Undo = Box<dyn FnOnce(&mut Contents) + Send>;

pub async fn ensure_schema(pool: &PgPool) -> anyhow::Result<()> {
    for sql in [
        "CREATE TABLE IF NOT EXISTS workspace_docs (
            kind       TEXT NOT NULL,
            id         TEXT NOT NULL,
            body       TEXT NOT NULL,
            updated_at BIGINT NOT NULL,
            PRIMARY KEY (kind, id)
        )",
        "CREATE TABLE IF NOT EXISTS alerts (
            id   BIGSERIAL PRIMARY KEY,
            body TEXT NOT NULL
        )",
        "CREATE TABLE IF NOT EXISTS alert_log (
            id   BIGSERIAL PRIMARY KEY,
            body TEXT NOT NULL
        )",
    ] {
        sqlx::query(sql).execute(pool).await?;
    }
    Ok(())
}

fn full() -> StoreError {
    StoreError::Full(format!("the workspace is full: {MOST_DOCS} documents or {} MiB", MOST_BYTES >> 20))
}

impl Store {
    /// Postgres where there is one; the file where none is configured.
    pub async fn open(pool: Option<PgPool>, configured: bool, file: &Path) -> Self {
        let down = |m: String| {
            tracing::warn!("workspace: {m}");
            Store::Down(m.into())
        };
        match pool {
            Some(p) => match ensure_schema(&p).await {
                Ok(()) => Store::Pg(p),
                Err(e) => down(format!("the workspace tables could not be made: {e:#}")),
            },
            None if configured => down("DATABASE_URL is set but the database can't be used".into()),
            None => match FileStore::open(file) {
                Ok(f) => {
                    tracing::info!("workspace kept in {}", file.display());
                    Store::File(Arc::new(f))
                }
                Err(e) => down(format!("{} can't be used: {e:#}", file.display())),
            },
        }
    }

    fn down<T>(m: &str) -> Kept<T> {
        Err(StoreError::Down(m.to_string()))
    }

    async fn list(&self, kind: &str) -> Kept<Vec<(String, Doc)>> {
        match self {
            Store::Down(m) => Self::down(m),
            Store::File(f) => {
                let now = f.now.lock().await;
                Ok(now.docs.get(kind).map(|d| d.iter().map(|(id, d)| (id.clone(), d.clone())).collect()).unwrap_or_default())
            }
            Store::Pg(p) => {
                let rows = sqlx::query("SELECT id, body, updated_at FROM workspace_docs WHERE kind = $1 ORDER BY id")
                    .bind(kind)
                    .fetch_all(p)
                    .await?;
                rows.iter().map(|r| Ok((r.try_get("id")?, doc_of(r)?))).collect()
            }
        }
    }

    async fn get(&self, kind: &str, id: &str) -> Kept<Option<Doc>> {
        match self {
            Store::Down(m) => Self::down(m),
            Store::File(f) => Ok(f.now.lock().await.docs.get(kind).and_then(|d| d.get(id)).cloned()),
            Store::Pg(p) => sqlx::query("SELECT body, updated_at FROM workspace_docs WHERE kind = $1 AND id = $2")
                .bind(kind)
                .bind(id)
                .fetch_optional(p)
                .await?
                .map(|r| doc_of(&r))
                .transpose(),
        }
    }

    async fn put(&self, kind: &str, id: &str, body: Box<RawValue>) -> Kept<i64> {
        let updated_at = now_ms();
        match self {
            Store::Down(m) => Self::down(m),
            Store::File(f) => {
                let (kind, id) = (kind.to_string(), id.to_string());
                f.change(move |c| {
                    let (mut count, mut bytes) = (1, body.get().len());
                    for (k, docs) in &c.docs {
                        for (i, d) in docs {
                            if (k, i) != (&kind, &id) {
                                count += 1;
                                bytes += d.body.get().len();
                            }
                        }
                    }
                    if count > MOST_DOCS || bytes > MOST_BYTES {
                        return Err(full());
                    }
                    let was = c.docs.entry(kind.clone()).or_default().insert(id.clone(), Doc { body, updated_at });
                    Ok((updated_at, restore(kind, id, was)))
                })
                .await
            }
            Store::Pg(p) => {
                let r = sqlx::query(
                    "SELECT COUNT(*) AS n, COALESCE(SUM(LENGTH(body)), 0)::BIGINT AS size
                     FROM workspace_docs WHERE NOT (kind = $1 AND id = $2)",
                )
                .bind(kind)
                .bind(id)
                .fetch_one(p)
                .await?;
                let (n, size): (i64, i64) = (r.try_get("n")?, r.try_get("size")?);
                if n as usize >= MOST_DOCS || size as usize + body.get().len() > MOST_BYTES {
                    return Err(full());
                }
                sqlx::query(
                    "INSERT INTO workspace_docs (kind, id, body, updated_at) VALUES ($1, $2, $3, $4)
                     ON CONFLICT (kind, id) DO UPDATE SET body = EXCLUDED.body, updated_at = EXCLUDED.updated_at",
                )
                .bind(kind)
                .bind(id)
                .bind(body.get())
                .bind(updated_at)
                .execute(p)
                .await?;
                Ok(updated_at)
            }
        }
    }

    async fn delete(&self, kind: &str, id: &str) -> Kept<bool> {
        match self {
            Store::Down(m) => Self::down(m),
            Store::File(f) => {
                if f.now.lock().await.docs.get(kind).is_none_or(|d| !d.contains_key(id)) {
                    return Ok(false);
                }
                let (kind, id) = (kind.to_string(), id.to_string());
                f.change(move |c| {
                    let docs = c.docs.entry(kind.clone()).or_default();
                    let was = docs.remove(&id);
                    if docs.is_empty() {
                        c.docs.remove(&kind);
                    }
                    Ok((was.is_some(), restore(kind, id, was)))
                })
                .await
            }
            Store::Pg(p) => {
                let r = sqlx::query("DELETE FROM workspace_docs WHERE kind = $1 AND id = $2").bind(kind).bind(id).execute(p).await?;
                Ok(r.rows_affected() > 0)
            }
        }
    }

    // --- alerts, as `alerts.rs` writes them ---

    pub async fn alerts(&self) -> Kept<Vec<(i64, Value)>> {
        match self {
            Store::Down(m) => Self::down(m),
            Store::File(f) => Ok(f.now.lock().await.alerts.iter().map(|(id, a)| (*id, a.clone())).collect()),
            Store::Pg(p) => sqlx::query("SELECT id, body FROM alerts ORDER BY id")
                .fetch_all(p)
                .await?
                .iter()
                .map(|r| Ok((r.try_get("id")?, serde_json::from_str(r.try_get("body")?)?)))
                .collect(),
        }
    }

    pub async fn add_alert(&self, body: Value) -> Kept<i64> {
        match self {
            Store::Down(m) => Self::down(m),
            Store::File(f) => {
                f.change(|c| {
                    c.next_alert += 1;
                    let id = c.next_alert;
                    c.alerts.insert(id, body);
                    Ok((id, Box::new(move |c: &mut Contents| { c.alerts.remove(&id); }) as Undo))
                })
                .await
            }
            Store::Pg(p) => {
                let r = sqlx::query("INSERT INTO alerts (body) VALUES ($1) RETURNING id").bind(body.to_string()).fetch_one(p).await?;
                Ok(r.try_get("id")?)
            }
        }
    }

    pub async fn set_alert(&self, id: i64, body: Value) -> Kept<()> {
        match self {
            Store::Down(m) => Self::down(m),
            Store::File(f) => {
                f.change(|c| {
                    // One deleted meanwhile stays deleted.
                    let was = match c.alerts.get_mut(&id) {
                        Some(a) => Some(std::mem::replace(a, body)),
                        None => None,
                    };
                    Ok(((), Box::new(move |c: &mut Contents| { if let Some(a) = was { c.alerts.insert(id, a); } }) as Undo))
                })
                .await
            }
            Store::Pg(p) => {
                sqlx::query("UPDATE alerts SET body = $2 WHERE id = $1").bind(id).bind(body.to_string()).execute(p).await?;
                Ok(())
            }
        }
    }

    pub async fn delete_alert(&self, id: i64) -> Kept<bool> {
        match self {
            Store::Down(m) => Self::down(m),
            Store::File(f) => {
                f.change(|c| {
                    let was = c.alerts.remove(&id);
                    Ok((was.is_some(), Box::new(move |c: &mut Contents| { if let Some(a) = was { c.alerts.insert(id, a); } }) as Undo))
                })
                .await
            }
            Store::Pg(p) => Ok(sqlx::query("DELETE FROM alerts WHERE id = $1").bind(id).execute(p).await?.rows_affected() > 0),
        }
    }

    pub async fn log_alert(&self, mut entry: Value) -> Kept<i64> {
        match self {
            Store::Down(m) => Self::down(m),
            Store::File(f) => {
                f.change(|c| {
                    c.next_log += 1;
                    let id = c.next_log;
                    entry["id"] = id.into();
                    c.alert_log.push_back(entry);
                    let over = c.alert_log.len().saturating_sub(MOST_LOG);
                    c.alert_log.drain(..over);
                    Ok((id, Box::new(|c: &mut Contents| { c.alert_log.pop_back(); }) as Undo))
                })
                .await
            }
            Store::Pg(p) => {
                let r = sqlx::query("INSERT INTO alert_log (body) VALUES ($1) RETURNING id").bind(entry.to_string()).fetch_one(p).await?;
                let id: i64 = r.try_get("id")?;
                sqlx::query("DELETE FROM alert_log WHERE id <= $1").bind(id - MOST_LOG as i64).execute(p).await?;
                Ok(id)
            }
        }
    }

    /// Newest first.
    pub async fn alert_log(&self, limit: usize) -> Kept<Vec<Value>> {
        match self {
            Store::Down(m) => Self::down(m),
            Store::File(f) => Ok(f.now.lock().await.alert_log.iter().rev().take(limit).cloned().collect()),
            Store::Pg(p) => sqlx::query("SELECT id, body FROM alert_log ORDER BY id DESC LIMIT $1")
                .bind(limit as i64)
                .fetch_all(p)
                .await?
                .iter()
                .map(|r| {
                    let mut v: Value = serde_json::from_str(r.try_get("body")?)?;
                    v["id"] = r.try_get::<i64, _>("id")?.into();
                    Ok(v)
                })
                .collect(),
        }
    }
}

/// Puts a document back as it was.
fn restore(kind: String, id: String, was: Option<Doc>) -> Undo {
    Box::new(move |c| {
        let docs = c.docs.entry(kind).or_default();
        match was {
            Some(d) => docs.insert(id, d),
            None => docs.remove(&id),
        };
    })
}

fn doc_of(r: &sqlx::postgres::PgRow) -> Kept<Doc> {
    Ok(Doc { body: RawValue::from_string(r.try_get("body")?)?, updated_at: r.try_get("updated_at")? })
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/workspace/{kind}", get(list))
        .route("/api/workspace/{kind}/{id}", get(read).put(write).delete(remove))
        // A little over, so that the answer to one too large is ours.
        .layer(DefaultBodyLimit::max(MOST_BODY + 1))
}

/// Names are short and plain: they are keys, never paths.
fn name(s: &str) -> Result<&str, Fault> {
    let plain = !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b));
    plain.then_some(s).ok_or_else(|| {
        fault(StatusCode::BAD_REQUEST, "kind and id must be 1 to 64 of A-Z a-z 0-9 _ . : -")
    })
}

/// `{"id": …, "body": …, "updated_at": …}` with the body as it was written.
fn item(id: &str, d: &Doc) -> String {
    let head = json!({ "id": id, "updated_at": d.updated_at }).to_string();
    format!("{},\"body\":{}}}", &head[..head.len() - 1], d.body.get())
}

type JsonText = ([(axum::http::HeaderName, &'static str); 1], String);

fn json_text(s: String) -> JsonText {
    ([(axum::http::header::CONTENT_TYPE, "application/json")], s)
}

async fn list(State(s): State<AppState>, UrlPath(kind): UrlPath<String>) -> Result<JsonText, Fault> {
    let kind = name(&kind)?;
    let docs = s.store.list(kind).await?;
    let items: Vec<String> = docs.iter().map(|(id, d)| item(id, d)).collect();
    Ok(json_text(format!("{{\"kind\":{},\"items\":[{}]}}", json!(kind), items.join(","))))
}

async fn read(State(s): State<AppState>, UrlPath((kind, id)): UrlPath<(String, String)>) -> Result<JsonText, Fault> {
    let doc = s.store.get(name(&kind)?, name(&id)?).await?;
    let doc = doc.ok_or_else(|| fault(StatusCode::NOT_FOUND, format!("no {kind} {id}")))?;
    Ok(json_text(item(&id, &doc)))
}

async fn write(
    State(s): State<AppState>,
    UrlPath((kind, id)): UrlPath<(String, String)>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, Fault> {
    let (kind, id) = (name(&kind)?, name(&id)?);
    let too_large = || fault(StatusCode::PAYLOAD_TOO_LARGE, "a document can be 1 MiB at most");
    let body = body.map_err(|e| if e.status() == StatusCode::PAYLOAD_TOO_LARGE { too_large() } else { fault(e.status(), e.body_text()) })?;
    if body.len() > MOST_BODY {
        return Err(too_large());
    }
    let body: Box<RawValue> =
        serde_json::from_slice(&body).map_err(|e| fault(StatusCode::BAD_REQUEST, format!("the body is not JSON: {e}")))?;
    // Postgres' text can't hold it, and nothing means it.
    if body.get().contains('\0') {
        return Err(fault(StatusCode::BAD_REQUEST, "the body is not JSON"));
    }
    let updated_at = s.store.put(kind, id, body).await?;
    Ok(Json(json!({ "id": id, "updated_at": updated_at })))
}

async fn remove(State(s): State<AppState>, UrlPath((kind, id)): UrlPath<(String, String)>) -> Result<Json<Value>, Fault> {
    Ok(Json(json!({ "deleted": s.store.delete(name(&kind)?, name(&id)?).await? })))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A file of its own for a test, removed when it ends.
    pub struct Temp(pub PathBuf);

    impl Temp {
        pub fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("salt-bread-{}-{name}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir.join("workspace.json"))
        }

        pub async fn store(&self) -> Store {
            Store::open(None, false, &self.0).await
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.0.parent().unwrap());
        }
    }

    fn raw(s: &str) -> Box<RawValue> {
        RawValue::from_string(s.to_string()).unwrap()
    }

    #[tokio::test]
    async fn documents_outlive_a_restart() {
        let t = Temp::new("docs");
        let s = t.store().await;
        assert!(s.get("layout", "a").await.unwrap().is_none());
        s.put("layout", "a", raw(r#"{"z": 1.10, "a": [1, 2]}"#)).await.unwrap();
        s.put("layout", "b", raw("null")).await.unwrap();
        s.put("note", "a", raw("\"hi\"")).await.unwrap();
        s.put("layout", "b", raw("7")).await.unwrap();

        let s = t.store().await;
        // As it was written: spaces, order and 1.10.
        assert_eq!(s.get("layout", "a").await.unwrap().unwrap().body.get(), r#"{"z": 1.10, "a": [1, 2]}"#);
        let ids: Vec<(String, String)> = s.list("layout").await.unwrap().into_iter().map(|(id, d)| (id, d.body.get().into())).collect();
        assert_eq!(ids[1], ("b".to_string(), "7".to_string()));
        assert!(s.delete("layout", "a").await.unwrap());
        assert!(!s.delete("layout", "a").await.unwrap());
        assert_eq!(t.store().await.list("layout").await.unwrap().len(), 1);
        assert!(!t.0.with_extension("json.tmp").exists());
    }

    #[tokio::test]
    async fn a_damaged_file_is_kept_aside() {
        let t = Temp::new("bad");
        std::fs::write(&t.0, "{\"docs\": {").unwrap();
        let s = t.store().await;
        assert!(s.list("layout").await.unwrap().is_empty());
        s.put("layout", "a", raw("1")).await.unwrap();
        let aside = std::fs::read_dir(t.0.parent().unwrap()).unwrap().filter_map(|e| e.ok()).any(|e| e.file_name().to_string_lossy().contains(".bad-"));
        assert!(aside);
    }

    #[tokio::test]
    async fn a_failed_write_changes_nothing() {
        let t = Temp::new("fail");
        let s = t.store().await;
        s.put("layout", "a", raw("1")).await.unwrap();
        // A folder where the temporary file should go.
        std::fs::create_dir(format!("{}.tmp", t.0.display())).unwrap();
        assert!(s.put("layout", "a", raw("2")).await.is_err());
        assert!(s.put("layout", "b", raw("2")).await.is_err());
        assert!(s.delete("layout", "a").await.is_err());
        assert_eq!(s.get("layout", "a").await.unwrap().unwrap().body.get(), "1");
        assert!(s.get("layout", "b").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn alerts_and_their_log() {
        let t = Temp::new("alerts");
        let s = t.store().await;
        let a = s.add_alert(json!({"n": 1})).await.unwrap();
        let b = s.add_alert(json!({"n": 2})).await.unwrap();
        s.set_alert(a, json!({"n": 3})).await.unwrap();
        assert!(s.delete_alert(b).await.unwrap() && !s.delete_alert(b).await.unwrap());
        s.set_alert(b, json!({"n": 9})).await.unwrap(); // gone: stays so
        s.log_alert(json!({"message": "one"})).await.unwrap();
        s.log_alert(json!({"message": "two"})).await.unwrap();
        let s = t.store().await;
        assert_eq!(s.alerts().await.unwrap(), [(a, json!({"n": 3}))]);
        // An id is never given twice.
        assert!(s.add_alert(json!({})).await.unwrap() > b);
        let log = s.alert_log(1).await.unwrap();
        assert_eq!(log, [json!({"id": 2, "message": "two"})]);
    }

    /// The same as with the file, where `TEST_DATABASE_URL` names a database
    /// whose tables may be emptied; without it this passes untried.
    #[tokio::test]
    async fn a_database_keeps_the_same() {
        let Ok(url) = std::env::var("TEST_DATABASE_URL") else { return };
        let t = Temp::new("pg");
        let pool = sqlx::postgres::PgPoolOptions::new().max_connections(5).connect(&url).await.expect("test database");
        let s = Store::open(Some(pool.clone()), true, &t.0).await;
        assert!(matches!(s, Store::Pg(_)));
        sqlx::query("TRUNCATE workspace_docs, alerts, alert_log RESTART IDENTITY").execute(&pool).await.unwrap();

        assert!(s.get("layout", "a").await.unwrap().is_none());
        s.put("layout", "b", raw("null")).await.unwrap();
        s.put("layout", "a", raw(r#"{"z": 1.10, "a": [1, 2]}"#)).await.unwrap();
        s.put("note", "a", raw("\"hi\"")).await.unwrap();
        s.put("layout", "b", raw("7")).await.unwrap();
        assert_eq!(s.get("layout", "a").await.unwrap().unwrap().body.get(), r#"{"z": 1.10, "a": [1, 2]}"#);
        let docs: Vec<(String, String)> = s.list("layout").await.unwrap().into_iter().map(|(id, d)| (id, d.body.get().into())).collect();
        assert_eq!((docs.len(), docs[1].clone()), (2, ("b".to_string(), "7".to_string())));
        assert!(s.delete("layout", "a").await.unwrap() && !s.delete("layout", "a").await.unwrap());

        let a = s.add_alert(json!({"n": 1})).await.unwrap();
        let b = s.add_alert(json!({"n": 2})).await.unwrap();
        s.set_alert(a, json!({"n": 3})).await.unwrap();
        assert!(s.delete_alert(b).await.unwrap() && !s.delete_alert(b).await.unwrap());
        s.set_alert(b, json!({"n": 9})).await.unwrap();
        assert_eq!(s.alerts().await.unwrap(), [(a, json!({"n": 3}))]);
        assert!(s.add_alert(json!({})).await.unwrap() > b);
        for n in 1..=MOST_LOG + 5 {
            s.log_alert(json!({"message": n})).await.unwrap();
        }
        let log = s.alert_log(MOST_LOG + 100).await.unwrap();
        assert_eq!((log.len(), &log[0]), (MOST_LOG, &json!({"id": MOST_LOG + 5, "message": MOST_LOG + 5})));
        // The tables are made once: opened again, all is still there.
        let again = Store::open(Some(pool), true, &t.0).await;
        assert_eq!(again.list("note").await.unwrap().len(), 1);
        assert!(!t.0.exists());
    }

    #[tokio::test]
    async fn an_unusable_database_is_said_so() {
        let t = Temp::new("down");
        let s = Store::open(None, true, &t.0).await;
        assert!(matches!(s.list("layout").await, Err(StoreError::Down(_))));
        assert!(!t.0.exists());
    }

    #[test]
    fn names_are_plain() {
        assert!(name("layout").is_ok() && name("BINANCE:BTCUSDT_1h.v2-x").is_ok());
        for bad in ["", "a/b", "a b", "é", "a%2Fb", &"a".repeat(65)] {
            assert!(name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn answers_carry_the_body_as_written() {
        let d = Doc { body: raw(r#"{"a": 1.0}"#), updated_at: 5 };
        assert_eq!(item("x", &d), r#"{"id":"x","updated_at":5,"body":{"a": 1.0}}"#);
    }
}
