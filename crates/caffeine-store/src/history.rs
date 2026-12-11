//! Histórico de respostas, em SQLite dentro de `.local/` (não sincroniza).
//! Guarda as últimas [`History::KEEP`] respostas de cada request.

use std::path::Path;

use caffeine_core::Id;
use rusqlite::{Connection, OptionalExtension, params};

use crate::{Result, StoreError};

/// Uma resposta recebida, pronta para gravar.
#[derive(Debug, Clone, PartialEq)]
pub struct NewEntry {
    pub request_id: Id,
    /// Milissegundos desde 1970 (UTC).
    pub sent_at_ms: i64,
    pub method: String,
    pub url: String,
    pub status: u16,
    pub reason: String,
    pub http_version: String,
    pub elapsed_ms: u64,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Uma resposta do histórico, completa.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryEntry {
    pub id: i64,
    pub entry: NewEntry,
}

/// Linha da lista do histórico, sem o corpo.
#[derive(Debug, Clone, PartialEq)]
pub struct HistorySummary {
    pub id: i64,
    pub sent_at_ms: i64,
    pub method: String,
    pub url: String,
    pub status: u16,
    pub elapsed_ms: u64,
    pub size: usize,
}

pub struct History {
    conn: Connection,
}

fn db_err(e: rusqlite::Error) -> StoreError {
    StoreError::History(e.to_string())
}

impl History {
    pub const KEEP: i64 = 50;

    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|source| StoreError::Io {
                path: dir.to_path_buf(),
                source,
            })?;
        }
        let conn = Connection::open(path).map_err(db_err)?;
        Self::init(conn)
    }

    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory().map_err(db_err)?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS responses (
                 id           INTEGER PRIMARY KEY AUTOINCREMENT,
                 request_id   TEXT    NOT NULL,
                 sent_at_ms   INTEGER NOT NULL,
                 method       TEXT    NOT NULL,
                 url          TEXT    NOT NULL,
                 status       INTEGER NOT NULL,
                 reason       TEXT    NOT NULL,
                 http_version TEXT    NOT NULL,
                 elapsed_ms   INTEGER NOT NULL,
                 headers      TEXT    NOT NULL,
                 body         BLOB    NOT NULL
             );
             CREATE INDEX IF NOT EXISTS responses_by_request
                 ON responses (request_id, id DESC);",
        )
        .map_err(db_err)?;
        Ok(Self { conn })
    }

    /// Grava a resposta e descarta as mais antigas da mesma request.
    pub fn record(&self, e: &NewEntry) -> Result<i64> {
        let headers =
            serde_json::to_string(&e.headers).map_err(|x| StoreError::History(x.to_string()))?;
        let rid = e.request_id.to_string();
        self.conn
            .execute(
                "INSERT INTO responses
                 (request_id, sent_at_ms, method, url, status, reason, http_version, elapsed_ms, headers, body)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    rid,
                    e.sent_at_ms,
                    e.method,
                    e.url,
                    e.status,
                    e.reason,
                    e.http_version,
                    e.elapsed_ms as i64,
                    headers,
                    e.body
                ],
            )
            .map_err(db_err)?;
        let id = self.conn.last_insert_rowid();
        self.conn
            .execute(
                "DELETE FROM responses WHERE request_id = ?1 AND id NOT IN
                 (SELECT id FROM responses WHERE request_id = ?1 ORDER BY id DESC LIMIT ?2)",
                params![rid, Self::KEEP],
            )
            .map_err(db_err)?;
        Ok(id)
    }

    /// Respostas da request, da mais nova para a mais antiga.
    pub fn list(&self, request_id: Id) -> Result<Vec<HistorySummary>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, sent_at_ms, method, url, status, elapsed_ms, length(body)
                 FROM responses WHERE request_id = ?1 ORDER BY id DESC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![request_id.to_string()], |r| {
                Ok(HistorySummary {
                    id: r.get(0)?,
                    sent_at_ms: r.get(1)?,
                    method: r.get(2)?,
                    url: r.get(3)?,
                    status: r.get(4)?,
                    elapsed_ms: r.get::<_, i64>(5)? as u64,
                    size: r.get::<_, i64>(6)? as usize,
                })
            })
            .map_err(db_err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(db_err)
    }

    pub fn get(&self, id: i64) -> Result<Option<HistoryEntry>> {
        let row = self
            .conn
            .query_row(
                "SELECT request_id, sent_at_ms, method, url, status, reason, http_version,
                        elapsed_ms, headers, body
                 FROM responses WHERE id = ?1",
                params![id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, u16>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, i64>(7)?,
                        r.get::<_, String>(8)?,
                        r.get::<_, Vec<u8>>(9)?,
                    ))
                },
            )
            .optional()
            .map_err(db_err)?;
        let Some((rid, sent, method, url, status, reason, ver, elapsed, headers, body)) = row
        else {
            return Ok(None);
        };
        let request_id = rid
            .parse()
            .map_err(|_| StoreError::History(format!("ID inválido no histórico: {rid}")))?;
        let headers =
            serde_json::from_str(&headers).map_err(|e| StoreError::History(e.to_string()))?;
        Ok(Some(HistoryEntry {
            id,
            entry: NewEntry {
                request_id,
                sent_at_ms: sent,
                method,
                url,
                status,
                reason,
                http_version: ver,
                elapsed_ms: elapsed as u64,
                headers,
                body,
            },
        }))
    }

    /// Apaga o histórico de uma request (ao limpar ou ao excluir a request).
    pub fn clear(&self, request_id: Id) -> Result<()> {
        self.conn
            .execute(
                "DELETE FROM responses WHERE request_id = ?1",
                params![request_id.to_string()],
            )
            .map_err(db_err)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(rid: Id, status: u16) -> NewEntry {
        NewEntry {
            request_id: rid,
            sent_at_ms: 1_765_000_000_000 + i64::from(status),
            method: "GET".into(),
            url: "http://x/a".into(),
            status,
            reason: "OK".into(),
            http_version: "HTTP/1.1".into(),
            elapsed_ms: 12,
            headers: vec![("content-type".into(), "application/json".into())],
            body: br#"{"ok":true}"#.to_vec(),
        }
    }

    #[test]
    fn records_and_reads_back() {
        let h = History::in_memory().unwrap();
        let rid = Id::new();
        let id = h.record(&entry(rid, 200)).unwrap();
        let list = h.list(rid).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].status, 200);
        assert_eq!(list[0].size, 11);
        let full = h.get(id).unwrap().unwrap();
        assert_eq!(full.entry, entry(rid, 200));
        assert!(h.get(id + 1).unwrap().is_none());
    }

    #[test]
    fn lists_newest_first_and_per_request() {
        let h = History::in_memory().unwrap();
        let (a, b) = (Id::new(), Id::new());
        h.record(&entry(a, 200)).unwrap();
        h.record(&entry(b, 404)).unwrap();
        h.record(&entry(a, 500)).unwrap();
        let st: Vec<u16> = h.list(a).unwrap().iter().map(|s| s.status).collect();
        assert_eq!(st, vec![500, 200]);
        assert_eq!(h.list(b).unwrap().len(), 1);
        h.clear(a).unwrap();
        assert!(h.list(a).unwrap().is_empty());
        assert_eq!(h.list(b).unwrap().len(), 1);
    }

    #[test]
    fn keeps_only_the_latest() {
        let h = History::in_memory().unwrap();
        let rid = Id::new();
        for i in 0..(History::KEEP + 5) {
            h.record(&entry(rid, 200 + i as u16)).unwrap();
        }
        let list = h.list(rid).unwrap();
        assert_eq!(list.len() as i64, History::KEEP);
        assert_eq!(list[0].status, 200 + (History::KEEP + 4) as u16);
    }
}
