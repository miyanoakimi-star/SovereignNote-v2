use crate::db::Note;
use axum::{
    extract::{Multipart, Path, State},
    http::{header, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Read;
use std::path::{Path as FsPath, PathBuf};

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct BackupConfig {
    pub retention: RetentionConfig,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct RetentionConfig {
    pub max_auto_per_day: usize,
    pub max_auto_total: usize,
}

impl Default for BackupConfig {
    fn default() -> Self {
        Self {
            retention: RetentionConfig {
                max_auto_per_day: 1,
                max_auto_total: 5,
            },
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct BackupItem {
    pub file_name: String,
    pub created_at: i64,
    pub r#type: String,
    pub format: String,
}

pub fn backup_routes() -> Router<crate::api::AppState> {
    Router::new()
        .route("/list", get(list_backups))
        .route("/export-db", get(export_db_snapshot))
        .route("/manual", post(create_manual_backup))
        .route("/auto/run", post(create_auto_backup))
        .route("/import", post(import_backup))
        .route("/download/:id", get(download_backup))
}

fn get_backups_dir() -> PathBuf {
    let dir = PathBuf::from("backups");
    if !dir.exists() {
        let _ = fs::create_dir_all(&dir);
    }
    dir
}

fn is_safe_backup_filename(name: &str) -> bool {
    if name.is_empty() || name.len() > 180 {
        return false;
    }
    if name.contains('/') || name.contains('\\') || name.contains("..") || name.contains('\0') {
        return false;
    }
    let lower = name.to_lowercase();
    lower.ends_with(".db") || lower.ends_with(".sqlite") || lower.ends_with(".zip") || lower.ends_with(".json")
}

fn file_modified_secs(path: &FsPath) -> i64 {
    fs::metadata(path)
        .ok()
        .and_then(|md| md.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

async fn list_backups() -> Result<Json<Vec<BackupItem>>, (StatusCode, String)> {
    let dir = get_backups_dir();
    let mut backups = Vec::new();

    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_lowercase())
                .unwrap_or_default();

            if ext == "db" || ext == "zip" || ext == "json" {
                let file_name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                let r#type = if file_name.contains("auto") { "auto" } else { "manual" };
                let created_at = file_modified_secs(&path);

                backups.push(BackupItem {
                    file_name,
                    created_at,
                    r#type: r#type.to_string(),
                    format: ext,
                });
            }
        }
    }

    backups.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(Json(backups))
}

fn create_backup_db(pool: crate::db::DbPool, backup_type: &str) -> Result<String, String> {
    let dir = get_backups_dir();
    let now = Local::now();
    let timestamp_str = now.format("%Y-%m-%d_%H%M%S").to_string();
    let filename = format!("backup_{}_{}.db", backup_type, timestamp_str);
    let filepath = dir.join(&filename);

    crate::db::create_db_snapshot(&pool, &filepath)?;

    if backup_type == "auto" {
        let _ = cleanup_auto_backups(&dir);
    }

    Ok(filename)
}

fn cleanup_auto_backups(dir: &PathBuf) -> Result<(), String> {
    let mut auto_backups = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_lowercase())
                .unwrap_or_default();
            if ext == "db" || ext == "zip" {
                let file_name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                if file_name.contains("auto") {
                    auto_backups.push((file_modified_secs(&path), path));
                }
            }
        }
    }

    auto_backups.sort_by_key(|k| k.0);

    let max_total = BackupConfig::default().retention.max_auto_total;
    if auto_backups.len() > max_total {
        let to_remove = auto_backups.len() - max_total;
        for (_, path) in auto_backups.into_iter().take(to_remove) {
            let _ = fs::remove_file(path);
        }
    }

    Ok(())
}

async fn export_db_snapshot(State(state): State<crate::api::AppState>) -> impl IntoResponse {
    let pool = state.pool.clone();
    let date_str = Local::now().format("%Y-%m-%d").to_string();
    let download_name = format!("sovereign_backup_{}.db", date_str);

    let result = tokio::task::spawn_blocking(move || {
        let tmp_name = format!("export_tmp_{}.db", uuid::Uuid::new_v4());
        let tmp_path = std::env::temp_dir().join(tmp_name);
        crate::db::create_db_snapshot(&pool, &tmp_path)?;
        let bytes = fs::read(&tmp_path).map_err(|e| format!("读取数据库快照失败: {}", e));
        let _ = fs::remove_file(&tmp_path);
        bytes
    })
    .await;

    match result {
        Ok(Ok(bytes)) => {
            let headers = [
                (header::CONTENT_TYPE, "application/octet-stream".to_string()),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{}\"", download_name),
                ),
            ];
            (headers, bytes).into_response()
        }
        Ok(Err(err)) => (StatusCode::INTERNAL_SERVER_ERROR, err).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    }
}

async fn create_manual_backup(
    State(state): State<crate::api::AppState>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let pool = state.pool.clone();
    let filename = tokio::task::spawn_blocking(move || create_backup_db(pool, "manual"))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

    Ok(Json(serde_json::json!({
        "file": filename,
        "format": "db",
        "status": "ok"
    })))
}

async fn create_auto_backup(
    State(state): State<crate::api::AppState>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let dir = get_backups_dir();
    let now = Local::now();
    let today_prefix = format!("backup_auto_{}", now.format("%Y-%m-%d"));

    let mut already_backed_up_today = false;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let file_name = entry.file_name().to_string_lossy().to_string();
            if file_name.starts_with(&today_prefix) {
                already_backed_up_today = true;
                break;
            }
        }
    }

    if already_backed_up_today {
        return Ok(Json(serde_json::json!({
            "status": "skipped",
            "reason": "Already backed up today"
        })));
    }

    let pool = state.pool.clone();
    let filename = tokio::task::spawn_blocking(move || create_backup_db(pool, "auto"))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

    Ok(Json(serde_json::json!({
        "file": filename,
        "format": "db",
        "status": "ok"
    })))
}

async fn download_backup(Path(id): Path<String>) -> impl IntoResponse {
    if !is_safe_backup_filename(&id) {
        return (StatusCode::BAD_REQUEST, "无效的备份文件名".to_string()).into_response();
    }

    let dir = get_backups_dir();
    let filepath = dir.join(&id);
    if !filepath.exists() || !filepath.is_file() {
        return (StatusCode::NOT_FOUND, "Backup not found".to_string()).into_response();
    }

    let file_content = match fs::read(&filepath) {
        Ok(c) => c,
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to read backup".to_string(),
            )
                .into_response()
        }
    };

    let lower = id.to_lowercase();
    let mime = if lower.ends_with(".db") || lower.ends_with(".sqlite") {
        "application/octet-stream"
    } else if lower.ends_with(".json") {
        "application/json; charset=utf-8"
    } else {
        "application/zip"
    };

    let headers = [
        (header::CONTENT_TYPE, mime.to_string()),
        (
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", id),
        ),
    ];

    (headers, file_content).into_response()
}

fn parse_notes_json_flexible(raw: &str) -> Result<Vec<Note>, String> {
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Err("备份 JSON 内容为空".to_string());
    }
    if let Ok(notes) = serde_json::from_str::<Vec<Note>>(trimmed) {
        return Ok(notes);
    }
    let val: serde_json::Value =
        serde_json::from_str(trimmed).map_err(|e| format!("JSON 格式解析失败: {}", e))?;
    if let Some(arr) = val.get("notes").and_then(|v| v.as_array()) {
        let mut parsed = Vec::new();
        for item in arr {
            if let Ok(note) = serde_json::from_value::<Note>(item.clone()) {
                parsed.push(note);
            }
        }
        return Ok(parsed);
    }
    Err("未在 JSON 备份中找到有效的 notes 列表".to_string())
}

async fn import_backup(
    State(state): State<crate::api::AppState>,
    mut multipart: Multipart,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let mut file_data = Vec::new();

    while let Some(field) = multipart.next_field().await.map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "success": false, "error": e.to_string() })),
        )
    })? {
        if field.name() == Some("file") {
            let bytes = field.bytes().await.map_err(|e| {
                (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({ "success": false, "error": e.to_string() })),
                )
            })?;
            file_data = bytes.to_vec();
            break;
        }
    }

    if file_data.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "success": false, "error": "未收到有效的备份文件" })),
        ));
    }

    let pool = state.pool.clone();
    let count = tokio::task::spawn_blocking(move || -> Result<usize, String> {
        // 1. SQLite .db format (magic header)
        if file_data.len() >= 16 && &file_data[..16] == b"SQLite format 3\0" {
            let tmp_path = std::env::temp_dir().join(format!("import_tmp_{}.db", uuid::Uuid::new_v4()));
            fs::write(&tmp_path, &file_data)
                .map_err(|e| format!("写入临时数据库文件失败: {}", e))?;
            let merge_res = crate::db::merge_from_db_file(&pool, &tmp_path);
            let _ = fs::remove_file(&tmp_path);
            let merged = merge_res?;
            return Ok(merged.len());
        }

        // 2. Legacy ZIP format (magic header PK\x03\x04)
        if file_data.len() >= 4 && &file_data[..4] == b"PK\x03\x04" {
            let cursor = std::io::Cursor::new(file_data);
            let mut zip =
                zip::ZipArchive::new(cursor).map_err(|e| format!("打开 ZIP 备份失败: {}", e))?;
            let mut notes_file = zip
                .by_name("notes.json")
                .map_err(|_| "ZIP 备份中未找到 notes.json".to_string())?;
            let mut notes_content = String::new();
            notes_file
                .read_to_string(&mut notes_content)
                .map_err(|e| format!("读取 ZIP 内 notes.json 失败: {}", e))?;
            let notes = parse_notes_json_flexible(&notes_content)?;
            let merged =
                crate::db::sync_notes(&pool, notes).map_err(|e| format!("合并备份失败: {}", e))?;
            return Ok(merged.len());
        }

        // 3. Legacy JSON format
        let raw_text = String::from_utf8(file_data)
            .map_err(|_| "无法识别该备份格式，请上传 SQLite .db、.json 或 .zip 备份文件".to_string())?;
        let notes = parse_notes_json_flexible(&raw_text)?;
        let merged =
            crate::db::sync_notes(&pool, notes).map_err(|e| format!("合并备份失败: {}", e))?;
        Ok(merged.len())
    })
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "success": false, "error": e.to_string() })),
        )
    })?
    .map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "success": false, "error": e })),
        )
    })?;

    Ok(Json(serde_json::json!({
        "success": true,
        "status": "ok",
        "count": count,
        "message": format!("备份导入并合并成功（当前共 {} 条记录）", count)
    })))
}
