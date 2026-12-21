use r2d2::Pool;
use r2d2_sqlite::SqliteConnectionManager;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Note {
    pub id: String,
    pub title: String,
    pub content: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted: bool,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ProbeEvent {
    pub id: Option<i64>,
    pub session_id: String,
    pub layer: String,
    pub protocol: String,
    pub step: String,
    pub status: String,
    pub message: String,
    pub timestamp: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct SyncLog {
    pub id: Option<i64>,
    pub timestamp: String,
    pub level: String,
    pub message: String,
    pub session_id: Option<String>,
    pub protocol: Option<String>,
    pub step: Option<String>,
}

pub type DbPool = Pool<SqliteConnectionManager>;

pub fn init_db<P: AsRef<Path>>(db_path: P) -> Result<DbPool, String> {
    let path_ref = db_path.as_ref();
    println!("[DB] Starting database engine initialization for format path: {:?}", path_ref);
    
    let manager = SqliteConnectionManager::file(path_ref);
    let pool = Pool::builder()
        .max_size(10)
        .build(manager)
        .map_err(|e| format!("Failed to build SQLite pool: {}", e))?;

    println!("[DB] SQLite pool created successfully. Acquiring setup connection...");
    let conn = pool.get()
        .map_err(|e| format!("Failed to acquire connection from pool: {}", e))?;
    
    println!("[DB] Connection acquired. Ensuring 'notes' table schema exists...");
    // 初始化具有 LWW tombstone 删除状态标志的 notes 数据库表
    conn.execute(
        "CREATE TABLE IF NOT EXISTS notes (
            id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            content TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            deleted INTEGER NOT NULL DEFAULT 0
        )",
        [],
    )
    .map_err(|e| format!("Failed to create notes table: {}", e))?;

    // Drop then recreate table to ensure new columns (session_id, protocol, step) exist
    println!("[DB] Re-initializing 'sync_logs' schema... Attempting drop existing if present...");
    let _ = conn.execute("DROP TABLE IF EXISTS sync_logs", []);
    
    println!("[DB] Creating 'sync_logs' table...");
    conn.execute(
        "CREATE TABLE IF NOT EXISTS sync_logs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            timestamp TEXT NOT NULL,
            level TEXT NOT NULL,
            message TEXT NOT NULL,
            session_id TEXT,
            protocol TEXT,
            step TEXT
        )",
        [],
    )
    .map_err(|e| format!("Failed to create sync_logs table: {}", e))?;

    println!("[DB] Creating 'sync_probe' table if not exists...");
    conn.execute(
        "CREATE TABLE IF NOT EXISTS sync_probe (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            layer TEXT NOT NULL,
            protocol TEXT NOT NULL,
            step TEXT NOT NULL,
            status TEXT NOT NULL,
            message TEXT NOT NULL,
            timestamp DATETIME DEFAULT CURRENT_TIMESTAMP
        )",
        [],
    )
    .map_err(|e| format!("Failed to create sync_probe table: {}", e))?;

    println!("[DB] All database schemas successfully validated & ready.");
    Ok(pool)
}

pub fn add_sync_log(pool: &DbPool, level: &str, message: &str) -> Result<(), rusqlite::Error> {
    add_sync_log_detailed(pool, None, None, None, level, message)
}

pub fn add_sync_log_detailed(
    pool: &DbPool,
    session_id: Option<&str>,
    protocol: Option<&str>,
    step: Option<&str>,
    level: &str,
    message: &str,
) -> Result<(), rusqlite::Error> {
    let conn = pool.get().map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

    conn.execute(
        "INSERT INTO sync_logs (timestamp, level, message, session_id, protocol, step) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![timestamp, level, message, session_id, protocol, step],
    )?;
    
    // Auto-mirror this to the probe table for "backend" layer backward compatibility
    if let (Some(sid), Some(prot), Some(st)) = (session_id, protocol, step) {
        let status = if level == "ERROR" { "error" } else if level == "SUCCESS" { "ok" } else { "start" };
        let _ = conn.execute(
            "INSERT INTO sync_probe (session_id, layer, protocol, step, status, message, timestamp) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![sid, "backend", prot, st, status, message, timestamp],
        );
    }

    // 限制最近的1000条，循环保留最新
    conn.execute(
        "DELETE FROM sync_logs WHERE id NOT IN (
            SELECT id FROM sync_logs ORDER BY id DESC LIMIT 1000
        )",
        [],
    )?;

    Ok(())
}

pub fn get_sync_logs(pool: &DbPool) -> Result<Vec<SyncLog>, rusqlite::Error> {
    let conn = pool.get().map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let mut stmt = conn.prepare("SELECT id, timestamp, level, message, session_id, protocol, step FROM sync_logs ORDER BY id DESC")?;
    let logs_iter = stmt.query_map([], |row| {
        Ok(SyncLog {
            id: Some(row.get(0)?),
            timestamp: row.get(1)?,
            level: row.get(2)?,
            message: row.get(3)?,
            session_id: row.get(4)?,
            protocol: row.get(5)?,
            step: row.get(6)?,
        })
    })?;

    let mut logs = Vec::new();
    for log in logs_iter {
        logs.push(log?);
    }
    Ok(logs)
}

pub fn get_sync_logs_by_session(pool: &DbPool, session_id: &str) -> Result<Vec<SyncLog>, rusqlite::Error> {
    let conn = pool.get().map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let mut stmt = conn.prepare("SELECT id, timestamp, level, message, session_id, protocol, step FROM sync_logs WHERE session_id = ?1 ORDER BY id ASC")?;
    let logs_iter = stmt.query_map([session_id], |row| {
        Ok(SyncLog {
            id: Some(row.get(0)?),
            timestamp: row.get(1)?,
            level: row.get(2)?,
            message: row.get(3)?,
            session_id: row.get(4)?,
            protocol: row.get(5)?,
            step: row.get(6)?,
        })
    })?;

    let mut logs = Vec::new();
    for log in logs_iter {
        logs.push(log?);
    }
    Ok(logs)
}

pub fn add_probe_event(
    pool: &DbPool,
    session_id: &str,
    layer: &str,
    protocol: &str,
    step: &str,
    status: &str,
    message: &str,
) -> Result<(), rusqlite::Error> {
    let conn = pool.get().map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

    conn.execute(
        "INSERT INTO sync_probe (session_id, layer, protocol, step, status, message, timestamp) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![session_id, layer, protocol, step, status, message, timestamp],
    )?;
    Ok(())
}

pub fn get_probe_events(pool: &DbPool) -> Result<Vec<ProbeEvent>, rusqlite::Error> {
    let conn = pool.get().map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let mut stmt = conn.prepare("SELECT id, session_id, layer, protocol, step, status, message, timestamp FROM sync_probe ORDER BY id DESC")?;
    let events_iter = stmt.query_map([], |row| {
        Ok(ProbeEvent {
            id: Some(row.get(0)?),
            session_id: row.get(1)?,
            layer: row.get(2)?,
            protocol: row.get(3)?,
            step: row.get(4)?,
            status: row.get(5)?,
            message: row.get(6)?,
            timestamp: Some(row.get(7)?),
        })
    })?;

    let mut events = Vec::new();
    for event in events_iter {
        events.push(event?);
    }
    Ok(events)
}

pub fn clear_sync_logs(pool: &DbPool) -> Result<(), rusqlite::Error> {
    let conn = pool.get().map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    conn.execute("DELETE FROM sync_logs", [])?;
    Ok(())
}

pub fn get_all_notes(pool: &DbPool) -> Result<Vec<Note>, rusqlite::Error> {
    let conn = pool.get().map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let mut stmt = conn.prepare("SELECT id, title, content, created_at, updated_at, deleted FROM notes")?;
    let notes_iter = stmt.query_map([], |row| {
        let deleted_val: i32 = row.get(5)?;
        Ok(Note {
            id: row.get(0)?,
            title: row.get(1)?,
            content: row.get(2)?,
            created_at: row.get(3)?,
            updated_at: row.get(4)?,
            deleted: deleted_val != 0,
        })
    })?;

    let mut notes = Vec::new();
    for note in notes_iter {
        notes.push(note?);
    }
    Ok(notes)
}

pub fn sync_notes(pool: &DbPool, incoming_notes: Vec<Note>) -> Result<Vec<Note>, rusqlite::Error> {
    let mut conn = pool.get().map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let tx = conn.transaction()?;

    for note in incoming_notes {
        // 先查询现有记录，进行 LWW 合并算法：Last-Write-Wins 仅在传入的 updated_at 大于等于现有记录时进行 upsert
        let mut existing_opt: Option<(i64, i32)> = None;
        {
            let mut stmt = tx.prepare("SELECT updated_at, deleted FROM notes WHERE id = ?1")?;
            let mut rows = stmt.query(params![note.id])?;
            if let Some(row) = rows.next()? {
                existing_opt = Some((row.get(0)?, row.get(1)?));
            }
        }

        match existing_opt {
            Some((existing_updated_at, _)) => {
                // 只有当 incoming 时间戳大于现存时间戳时，才覆盖更新 (Last-Write-Wins)
                if note.updated_at > existing_updated_at {
                    tx.execute(
                        "UPDATE notes SET title = ?1, content = ?2, created_at = ?3, updated_at = ?4, deleted = ?5 WHERE id = ?6",
                        params![
                            note.title,
                            note.content,
                            note.created_at,
                            note.updated_at,
                            if note.deleted { 1 } else { 0 },
                            note.id
                        ],
                    )?;
                }
            }
            None => {
                // 如果不存在，则直接插入
                tx.execute(
                    "INSERT INTO notes (id, title, content, created_at, updated_at, deleted) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        note.id,
                        note.title,
                        note.content,
                        note.created_at,
                        note.updated_at,
                        if note.deleted { 1 } else { 0 }
                    ],
                )?;
            }
        }
    }

    tx.commit()?;

    // 重新拉取合并处理后的全部数据，反馈回客户端 (进行两端完全对等的数据合流)
    get_all_notes(pool)
}

pub fn update_note(pool: &DbPool, note: Note) -> Result<Note, rusqlite::Error> {
    let mut conn = pool.get().map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let tx = conn.transaction()?;

    let mut existing_opt: Option<(i64, i32)> = None;
    {
        let mut stmt = tx.prepare("SELECT updated_at, deleted FROM notes WHERE id = ?1")?;
        let mut rows = stmt.query(params![note.id])?;
        if let Some(row) = rows.next()? {
            existing_opt = Some((row.get(0)?, row.get(1)?));
        }
    }

    match existing_opt {
        Some((existing_updated_at, _)) => {
            if note.updated_at > existing_updated_at {
                tx.execute(
                    "UPDATE notes SET title = ?1, content = ?2, created_at = ?3, updated_at = ?4, deleted = ?5 WHERE id = ?6",
                    params![
                        note.title,
                        note.content,
                        note.created_at,
                        note.updated_at,
                        if note.deleted { 1 } else { 0 },
                        note.id
                    ],
                )?;
            }
        }
        None => {
            tx.execute(
                "INSERT INTO notes (id, title, content, created_at, updated_at, deleted) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    note.id,
                    note.title,
                    note.content,
                    note.created_at,
                    note.updated_at,
                    if note.deleted { 1 } else { 0 }
                ],
            )?;
        }
    }

    tx.commit()?;

    // 取出最新的以返回
    let conn2 = pool.get().map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let mut stmt = conn2.prepare("SELECT id, title, content, created_at, updated_at, deleted FROM notes WHERE id = ?1")?;
    let mut rows = stmt.query(params![note.id])?;
    if let Some(row) = rows.next()? {
        let deleted_val: i32 = row.get(5)?;
        Ok(Note {
            id: row.get(0)?,
            title: row.get(1)?,
            content: row.get(2)?,
            created_at: row.get(3)?,
            updated_at: row.get(4)?,
            deleted: deleted_val != 0,
        })
    } else {
        Ok(note)
    }
}

/// Create a consistent, standalone SQLite `.db` snapshot of the current database using `VACUUM INTO`.
pub fn create_db_snapshot<P: AsRef<Path>>(pool: &DbPool, dest_path: P) -> Result<(), String> {
    let dest = dest_path.as_ref();
    if dest.exists() {
        let _ = std::fs::remove_file(dest);
    }
    let dest_str = dest
        .to_str()
        .ok_or_else(|| "备份目标路径包含无效 UTF-8 字符".to_string())?;

    let conn = pool
        .get()
        .map_err(|e| format!("无法获取数据库连接: {}", e))?;
    conn.execute("VACUUM INTO ?1", params![dest_str])
        .map_err(|e| format!("生成 SQLite 快照失败: {}", e))?;
    Ok(())
}

/// Validate a SQLite `.db` header, read all notes read-only, and merge into the active DB via LWW.
pub fn merge_from_db_file<P: AsRef<Path>>(pool: &DbPool, src_path: P) -> Result<Vec<Note>, String> {
    use std::io::Read;
    let src = src_path.as_ref();

    let mut header = [0u8; 16];
    {
        let mut f = std::fs::File::open(src)
            .map_err(|e| format!("无法打开导入的数据库文件: {}", e))?;
        f.read_exact(&mut header)
            .map_err(|_| "导入的文件过短，不是有效的 SQLite 数据库".to_string())?;
    }
    if &header != b"SQLite format 3\0" {
        return Err("文件头校验失败，请确认导入的是有效的 SQLite .db 文件".to_string());
    }

    let import_conn = rusqlite::Connection::open_with_flags(
        src,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(|e| format!("只读打开导入数据库失败: {}", e))?;

    let mut stmt = import_conn
        .prepare("SELECT id, title, content, created_at, updated_at, deleted FROM notes")
        .map_err(|e| format!("导入数据库缺少兼容的 notes 表结构: {}", e))?;

    let rows = stmt
        .query_map([], |row| {
            let deleted_val: i32 = row.get(5).unwrap_or(0);
            Ok(Note {
                id: row.get(0)?,
                title: row.get(1).unwrap_or_default(),
                content: row.get(2).unwrap_or_default(),
                created_at: row.get(3).unwrap_or(0),
                updated_at: row.get(4).unwrap_or(0),
                deleted: deleted_val != 0,
            })
        })
        .map_err(|e| format!("读取导入数据库笔记失败: {}", e))?;

    let mut incoming_notes = Vec::new();
    for item in rows {
        if let Ok(note) = item {
            if !note.id.trim().is_empty() {
                incoming_notes.push(note);
            }
        }
    }
    drop(stmt);
    drop(import_conn);

    sync_notes(pool, incoming_notes).map_err(|e| format!("合并数据库记录失败: {}", e))
}

