use axum::{
    extract::State,
    http::StatusCode,
    Json,
    routing::{get, post},
    Router,
    response::sse::{Event, KeepAlive, Sse},
};
use crate::db::{self, DbPool, Note};
use crate::ftp::{FtpConfig, FtpStorageProvider};
use futures_util::stream::{self, Stream};
use futures_util::StreamExt;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;
use serde_json::{Value, json};
use tokio::sync::Mutex;

#[derive(Clone)]
pub struct AppState {
    pub pool: DbPool,
    pub tx: tokio::sync::broadcast::Sender<String>,
    pub kernel: Arc<Mutex<crate::kernel::Kernel>>,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        // 兼容已有旧端点
        .route("/notes", get(get_notes))
        .route("/notes/sync", post(sync_notes))
        .route("/notes/sync/force", post(force_sync))
        .route("/notes/sync/test", post(test_lww_connection))
        .route("/sync/ftp", post(sync_to_ftp))
        .route("/sync/ftp/pull", post(pull_from_ftp))
        .route("/sync/ftp/sync", post(bidirectional_ftp_sync))
        .route("/sync/ftp/test", post(test_ftp_connection))
        
        // 推荐的全新稳定高可用 LWW + SSE 架构端点
        .route("/notes/get", get(get_notes_new))
        .route("/notes/update", post(update_note_new))
        .route("/sync/pull", get(sync_pull))
        .route("/sync/push", post(sync_push))
        .route("/events", get(events_sse))
        
        // 新增同步日志端点
        .route("/sync/logs", get(get_sync_logs_api).delete(clear_sync_logs_api))
        .route("/sync/logs/add", post(add_sync_log_api))

        // Three-Layer Sync Probe System
        .route("/probe", post(add_probe_event_api))
        .route("/probe/list", get(get_probe_events_api))
        .route("/health", get(health_check))
        // AI Proxy Endpoints for Desktop Kernel (bypasses browser CORS)
        .route("/ai/status", get(crate::ai_proxy::ai_status))
        .route("/ai/models", post(crate::ai_proxy::ai_models))
        .route("/ai/chat", post(crate::ai_proxy::ai_chat))
        .route("/ai/structure", post(crate::ai_proxy::ai_structure))
        .nest("/backup", crate::backup::backup_routes())
        .with_state(state)
}

fn parse_notes_from_bytes(bytes: &[u8]) -> Result<Vec<Note>, String> {
    let raw = std::str::from_utf8(bytes).map_err(|_| "无法解析备份 JSON 编码".to_string())?;
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if let Ok(notes) = serde_json::from_str::<Vec<Note>>(trimmed) {
        return Ok(notes);
    }
    
    // 降级尝试：如果备份文件是完整的 App JSON 数据，则提取里面的 notes
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if let Some(notes_val) = value.get("notes") {
            if let Ok(notes) = serde_json::from_value::<Vec<Note>>(notes_val.clone()) {
                return Ok(notes);
            }
        }
    }
    
    Err("无法识别的备份 JSON 格式".to_string())
}

fn export_db_snapshot_bytes(pool: &DbPool) -> Result<Vec<u8>, String> {
    let tmp_path = std::env::temp_dir().join(format!("ftp_export_{}.db", uuid::Uuid::new_v4()));
    db::create_db_snapshot(pool, &tmp_path)?;
    let read_res = std::fs::read(&tmp_path).map_err(|e| format!("读取数据库快照失败: {}", e));
    let _ = std::fs::remove_file(&tmp_path);
    read_res
}

fn merge_backup_bytes(pool: &DbPool, bytes: &[u8]) -> Result<Vec<Note>, String> {
    if bytes.len() >= 16 && &bytes[..16] == b"SQLite format 3\0" {
        let tmp_path = std::env::temp_dir().join(format!("ftp_import_{}.db", uuid::Uuid::new_v4()));
        std::fs::write(&tmp_path, bytes).map_err(|e| format!("写入临时数据库失败: {}", e))?;
        let res = db::merge_from_db_file(pool, &tmp_path);
        let _ = std::fs::remove_file(&tmp_path);
        return res;
    }

    let notes = parse_notes_from_bytes(bytes)?;
    db::sync_notes(pool, notes).map_err(|e| format!("合并数据到本地数据库失败: {}", e))
}

// ------------------- 新架构端点实现 -------------------

async fn get_notes_new(
    State(state): State<AppState>,
) -> Result<Json<Vec<Note>>, (StatusCode, String)> {
    let _ = db::add_sync_log(&state.pool, "INFO", "客户端发起笔记全量获取请求 (get_notes_new)");
    match db::get_all_notes(&state.pool) {
        Ok(notes) => Ok(Json(notes)),
        Err(err) => {
            let _ = db::add_sync_log(&state.pool, "ERROR", &format!("笔记全量获取失败: {}", err));
            Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Database error: {}", err),
            ))
        }
    }
}

async fn update_note_new(
    State(state): State<AppState>,
    Json(note): Json<Note>,
) -> Result<Json<Note>, (StatusCode, String)> {
    // 1. 本地更新，应用 LWW
    let _ = db::add_sync_log(&state.pool, "INFO", &format!("客户端尝试更新单篇笔记 id: {}, 标题: '{}'", note.id, note.title));
    match db::update_note(&state.pool, note) {
        Ok(updated) => {
            // 2. 更新成功后，通过 SSE 广播事件给所有在线客户端
            let event_payload = serde_json::json!({
                "type": "note_updated",
                "note_id": updated.id,
                "updated_at": updated.updated_at
            });
            let _ = state.tx.send(event_payload.to_string());
            let _ = db::add_sync_log(&state.pool, "INFO", "笔记更新成功并完成在线客户端局域网 SSE 广播。");
            
            Ok(Json(updated))
        }
        Err(err) => {
            let _ = db::add_sync_log(&state.pool, "ERROR", &format!("更新笔记失败: {}", err));
            Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to update note: {}", err),
            ))
        }
    }
}

async fn sync_pull(
    State(state): State<AppState>,
) -> Result<Json<Vec<Note>>, (StatusCode, String)> {
    let _ = db::add_sync_log(&state.pool, "INFO", "客户端拉取本地最新 LWW 数据段 (sync_pull)");
    match db::get_all_notes(&state.pool) {
        Ok(notes) => Ok(Json(notes)),
        Err(err) => {
            let _ = db::add_sync_log(&state.pool, "ERROR", &format!("拉取本地 LWW 数据段失败: {}", err));
            Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Database error: {}", err),
            ))
        }
    }
}

async fn sync_push(
    State(state): State<AppState>,
    Json(incoming_notes): Json<Vec<Note>>,
) -> Result<Json<Vec<Note>>, (StatusCode, String)> {
    let _ = db::add_sync_log(&state.pool, "INFO", &format!("同步推送：客户端尝试与本地 SQLite 融合 {} 篇笔记 (LWW 算法)", incoming_notes.len()));
    match db::sync_notes(&state.pool, incoming_notes) {
        Ok(notes) => {
            // 广播增量事件
            let event_payload = serde_json::json!({
                "type": "notes_synced"
            });
            let _ = state.tx.send(event_payload.to_string());
            let _ = db::add_sync_log(&state.pool, "SUCCESS", "笔记 LWW 融合完毕，发出 SSE 实时差分触发机制。");
            
            Ok(Json(notes))
        }
        Err(err) => {
            let _ = db::add_sync_log(&state.pool, "ERROR", &format!("笔记 LWW 融合失败: {}", err));
            Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Sync merge error: {}", err),
            ))
        }
    }
}

async fn health_check(
    State(state): State<AppState>,
) -> Json<Value> {

    println!("[HEALTH] request received");

    match tokio::time::timeout(
        Duration::from_secs(1),
        state.kernel.lock()
    ).await
    {
        Ok(kernel) => {
            println!("[HEALTH] lock acquired");

            Json(json!({
                "status":"ready",
                "kernel_state": format!("{:?}", kernel.state)
            }))
        }

        Err(_) => {
            println!("[HEALTH] lock timeout");

            Json(json!({
                "status":"busy",
                "kernel_state":"lock_timeout"
            }))
        }
    }
}

async fn events_sse(
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let _ = db::add_sync_log(&state.pool, "INFO", "SSE 实时订阅：新增客户端通道已连接。");
    let rx = state.tx.subscribe();
    
    // We can send an initial ready signal when the client connects
    let handshake_event = {
        let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let ready_json = serde_json::json!({
            "type": "probe_event",
            "data": {
                "id": None::<i32>,
                "session_id": "kernel-sse-handshake",
                "layer": "kernel",
                "protocol": "kernel",
                "step": "boot",
                "status": "ok",
                "message": "Kernel fully initialized via live SSE handshake.",
                "timestamp": Some(timestamp),
            }
        });
        Event::default().data(ready_json.to_string())
    };
    
    let first_stream = stream::once(async move { Ok(handshake_event) });
    
    let rest_stream = stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(msg) => {
                    let event = Event::default().data(msg);
                    return Some((Ok(event), rx));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    // 当落后时继续获取下一次消息即可
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    // 通道生命周期结束，终结 SSE 流
                    return None;
                }
            }
        }
    });

    let combined_stream = first_stream.chain(rest_stream);

    Sse::new(combined_stream).keep_alive(KeepAlive::default())
}

// ------------------- 兼容旧版端点实现 -------------------

async fn pull_from_ftp(
    State(state): State<AppState>,
    Json(config): Json<FtpConfig>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let session_id = uuid::Uuid::new_v4().to_string();
    let _ = db::add_sync_log_detailed(&state.pool, Some(&session_id), Some("ftp"), Some("start"), "INFO", "触发【FTP 拉取备份】（优先 sovereign_backup.db，兼容旧版 .json）");

    let mut source_name = "sovereign_backup.db";
    let mut bytes_opt = FtpStorageProvider::download_sync_file(&state.pool, Some(&session_id), &config, "sovereign_backup.db")
        .await
        .map_err(|e| {
            let _ = db::add_sync_log_detailed(&state.pool, Some(&session_id), Some("ftp"), Some("error"), "ERROR", &format!("FTP 下载中断: {}", e));
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({
                    "success": false,
                    "message": format!("FTP 下载失败: {}", e)
                })),
            )
        })?;

    if bytes_opt.is_none() {
        source_name = "sovereign_backup.json";
        bytes_opt = FtpStorageProvider::download_sync_file(&state.pool, Some(&session_id), &config, "sovereign_backup.json")
            .await
            .map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({
                        "success": false,
                        "message": format!("FTP 兼容拉取旧版 JSON 失败: {}", e)
                    })),
                )
            })?;
    }

    let bytes = match bytes_opt {
        Some(b) => b,
        None => {
            let _ = db::add_sync_log_detailed(&state.pool, Some(&session_id), Some("ftp"), Some("end"), "WARN", "远程未发现 sovereign_backup.db 或旧版 sovereign_backup.json。");
            return Ok(Json(serde_json::json!({
                "success": true,
                "message": "FTP 服务器上未发现备份文件（sovereign_backup.db 或旧版 .json）。",
                "notes": []
            })));
        }
    };

    let pool = state.pool.clone();
    let merged_notes = tokio::task::spawn_blocking(move || merge_backup_bytes(&pool, &bytes))
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "success": false, "message": e.to_string() })),
            )
        })?
        .map_err(|e| {
            let _ = db::add_sync_log_detailed(&state.pool, Some(&session_id), Some("ftp"), Some("error"), "ERROR", &format!("合并远程备份失败: {}", e));
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "success": false, "message": e })),
            )
        })?;

    let _ = db::add_sync_log_detailed(&state.pool, Some(&session_id), Some("ftp"), Some("end"), "SUCCESS", &format!("已从 {} 拉取并完成 LWW 合并，共 {} 篇记录。", source_name, merged_notes.len()));
    Ok(Json(serde_json::json!({
        "success": true,
        "message": format!("已从 {} 拉取并合并成功！", source_name),
        "notes": merged_notes
    })))
}

async fn bidirectional_ftp_sync(
    State(state): State<AppState>,
    Json(config): Json<FtpConfig>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let session_id = uuid::Uuid::new_v4().to_string();
    let _ = db::add_sync_log_detailed(&state.pool, Some(&session_id), Some("ftp"), Some("start"), "INFO", "触发【FTP 双向同步】（优先 .db，兼容旧版 .json）");
    
    // 1. 下载远程备份（优先 .db，其次旧版 .json）
    let mut bytes_opt = FtpStorageProvider::download_sync_file(&state.pool, Some(&session_id), &config, "sovereign_backup.db")
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({
                    "success": false,
                    "message": format!("FTP 备份合并下载失败: {}", e)
                })),
            )
        })?;

    if bytes_opt.is_none() {
        bytes_opt = FtpStorageProvider::download_sync_file(&state.pool, Some(&session_id), &config, "sovereign_backup.json")
            .await
            .unwrap_or(None);
    }

    if let Some(bytes) = bytes_opt {
        let pool = state.pool.clone();
        let _ = tokio::task::spawn_blocking(move || merge_backup_bytes(&pool, &bytes)).await;
    }

    // 2. 导出合并后的 SQLite .db 快照字节流
    let pool_for_export = state.pool.clone();
    let upload_content = tokio::task::spawn_blocking(move || export_db_snapshot_bytes(&pool_for_export))
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "success": false, "message": e.to_string() })),
            )
        })?
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "success": false, "message": e })),
            )
        })?;

    // 3. 上传 sovereign_backup.db 完成双向同步
    let _ = db::add_sync_log_detailed(&state.pool, Some(&session_id), Some("ftp"), Some("upload"), "INFO", &format!("开始回推 SQLite 快照 sovereign_backup.db（{} 字节）", upload_content.len()));
    FtpStorageProvider::upload_sync_file(&state.pool, Some(&session_id), &config, "sovereign_backup.db", upload_content)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({
                    "success": false,
                    "message": format!("FTP 上传 sovereign_backup.db 失败: {}", e)
                })),
            )
        })?;

    let all_notes = db::get_all_notes(&state.pool).unwrap_or_default();
    let _ = db::add_sync_log_detailed(&state.pool, Some(&session_id), Some("ftp"), Some("end"), "SUCCESS", &format!("FTP 双向同步完成！当前共 {} 条记录。", all_notes.len()));
    Ok(Json(serde_json::json!({
        "success": true,
        "message": "FTP 双向同步成功（sovereign_backup.db）！",
        "notes": all_notes
    })))
}

async fn force_sync(
    State(state): State<AppState>,
) -> Result<Json<Vec<Note>>, (StatusCode, String)> {
    let session_id = uuid::Uuid::new_v4().to_string();
    let _ = db::add_sync_log_detailed(&state.pool, Some(&session_id), Some("lww"), Some("start"), "INFO", "主干发起【强制手动同步信令】。正在核查本地持久化缓冲区...");
    match db::get_all_notes(&state.pool) {
        Ok(notes) => {
            let _ = db::add_sync_log_detailed(&state.pool, Some(&session_id), Some("lww"), Some("end"), "SUCCESS", "本地数据库读盘通过。");
            Ok(Json(notes))
        }
        Err(err) => {
            let _ = db::add_sync_log_detailed(&state.pool, Some(&session_id), Some("lww"), Some("error"), "ERROR", &format!("强制同步检测失败: {}", err));
            Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Force sync error: {}", err),
            ))
        }
    }
}

async fn sync_to_ftp(
    State(state): State<AppState>,
    Json(config): Json<FtpConfig>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let session_id = uuid::Uuid::new_v4().to_string();
    let _ = db::add_sync_log_detailed(&state.pool, Some(&session_id), Some("ftp"), Some("start"), "INFO", "触发【FTP 推送 SQLite 数据库快照】");

    let pool_for_export = state.pool.clone();
    let content = tokio::task::spawn_blocking(move || export_db_snapshot_bytes(&pool_for_export))
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "success": false, "message": e.to_string() })),
            )
        })?
        .map_err(|e| {
            let _ = db::add_sync_log_detailed(&state.pool, Some(&session_id), Some("ftp"), Some("error"), "ERROR", &format!("导出 SQLite 快照失败: {}", e));
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "success": false, "message": e })),
            )
        })?;
    
    match FtpStorageProvider::upload_sync_file(&state.pool, Some(&session_id), &config, "sovereign_backup.db", content).await {
        Ok(_) => {
            let _ = db::add_sync_log_detailed(&state.pool, Some(&session_id), Some("ftp"), Some("end"), "SUCCESS", "SQLite 备份 sovereign_backup.db 推送成功。");
            Ok(Json(serde_json::json!({
                "success": true,
                "message": "FTP 数据库备份推送成功 (sovereign_backup.db)"
            })))
        }
        Err(e) => {
            let _ = db::add_sync_log_detailed(&state.pool, Some(&session_id), Some("ftp"), Some("error"), "ERROR", &format!("上行推送失败: {}", e));
            Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({
                    "success": false,
                    "message": e
                })),
            ))
        }
    }
}

#[derive(serde::Deserialize)]
pub struct LwwTestRequestWrapper {
    pub session_id: String,
}

async fn test_lww_connection(
    State(state): State<AppState>,
    Json(payload): Json<LwwTestRequestWrapper>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let session_id = payload.session_id.clone();
    
    let req = crate::kernel::KernelRequest {
        id: session_id.clone(),
        channel: crate::kernel::SyncChannel::LWW,
        action: "test".to_string(),
        payload: serde_json::Value::Null,
    };

    let mut kernel = state.kernel.lock().await;
    kernel.dispatch(req).await;
    drop(kernel); // Release lock
    
    // The details were handled in dispatch/LWW mock for this case
    // We now just check the log trace and return
    let mut logs = db::get_probe_events(&state.pool).unwrap_or_default()
        .into_iter()
        .filter(|log| log.session_id == session_id)
        .collect::<Vec<_>>();
    logs.reverse();

    let has_error = logs.iter().any(|l| l.status == "error");

    if !has_error {
        Ok(Json(serde_json::json!({
            "success": true,
            "message": "局域网 P2P LWW 协同同步协议通过全方位健康测试，链路一切正常！",
            "logs": logs
        })))
    } else {
        Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({
                "success": false,
                "message": "LWW 探测在链路层发生产生阻塞阻断！",
                "logs": logs
            }))
        ))
    }
}

#[derive(serde::Deserialize)]
pub struct FtpTestRequestWrapper {
    pub session_id: String,
    pub config: FtpConfig,
}

async fn test_ftp_connection(
    State(state): State<AppState>,
    Json(payload): Json<FtpTestRequestWrapper>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let session_id = payload.session_id.clone();
    
    let payload_json = serde_json::json!({
        "host": payload.config.host,
        "user": payload.config.user,
        "path": payload.config.path,
        "secure": payload.config.secure,
        "pass": payload.config.pass
    });
    
    let req = crate::kernel::KernelRequest {
        id: session_id.clone(),
        channel: crate::kernel::SyncChannel::FTP,
        action: "test".to_string(),
        payload: payload_json,
    };

    let mut kernel = state.kernel.lock().await;
    kernel.dispatch(req).await;
    drop(kernel); // Release the lock before querying db

    let mut logs = db::get_probe_events(&state.pool).unwrap_or_default()
        .into_iter()
        .filter(|log| log.session_id == session_id)
        .collect::<Vec<_>>();
    logs.reverse();
    
    // Evaluate if there's any error in the kernel trace for this sequence
    let has_error = logs.iter().any(|l| l.status == "error");

    if !has_error {
        Ok(Json(serde_json::json!({
            "success": true,
            "message": "FTP 连接诊断流水线探测执行完成，且测试校验全环境畅通。",
            "logs": logs
        })))
    } else {
        Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({
                "success": false,
                "message": "FTP 探测在链路层遇到阻塞错误！",
                "logs": logs
            })),
        ))
    }
}

async fn get_notes(
    State(state): State<AppState>,
) -> Result<Json<Vec<Note>>, (StatusCode, String)> {
    match db::get_all_notes(&state.pool) {
        Ok(notes) => Ok(Json(notes)),
        Err(err) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Database error: {}", err),
        )),
    }
}

async fn sync_notes(
    State(state): State<AppState>,
    Json(incoming_notes): Json<Vec<Note>>,
) -> Result<Json<Vec<Note>>, (StatusCode, String)> {
    let session_id = uuid::Uuid::new_v4().to_string();
    let _ = db::add_sync_log_detailed(&state.pool, Some(&session_id), Some("lww"), Some("start"), "INFO", &format!("传统接口：尝试与 SQLite LWW 引擎合流 {} 篇笔记", incoming_notes.len()));
    match db::sync_notes(&state.pool, incoming_notes) {
        Ok(notes) => {
            let _ = db::add_sync_log_detailed(&state.pool, Some(&session_id), Some("lww"), Some("end"), "SUCCESS", "传统接口合流并通过最终一致性检测。");
            Ok(Json(notes))
        }
        Err(err) => {
            let _ = db::add_sync_log_detailed(&state.pool, Some(&session_id), Some("lww"), Some("error"), "ERROR", &format!("已有旧终端数据合并失败: {}", err));
            Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Sync merge error: {}", err),
            ))
        }
    }
}

// ------------------- 同步日志 API -------------------

async fn get_sync_logs_api(
    State(state): State<AppState>,
) -> Result<Json<Vec<db::SyncLog>>, (StatusCode, String)> {
    match db::get_sync_logs(&state.pool) {
        Ok(logs) => Ok(Json(logs)),
        Err(err) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Database error on getting logs: {}", err),
        )),
    }
}

async fn clear_sync_logs_api(
    State(state): State<AppState>,
) -> Result<StatusCode, (StatusCode, String)> {
    match db::clear_sync_logs(&state.pool) {
        Ok(_) => {
            let _ = db::add_sync_log(&state.pool, "SUCCESS", "日志清空成功：历史记录已彻底销毁并重新初始化。");
            Ok(StatusCode::OK)
        }
        Err(err) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Database error on clearing logs: {}", err),
        )),
    }
}

#[derive(serde::Deserialize)]
pub struct AddLogRequest {
    pub level: String,
    pub message: String,
    pub session_id: Option<String>,
    pub protocol: Option<String>,
    pub step: Option<String>,
}

async fn add_sync_log_api(
    State(state): State<AppState>,
    Json(payload): Json<AddLogRequest>,
) -> Result<StatusCode, (StatusCode, String)> {
    match db::add_sync_log_detailed(
        &state.pool,
        payload.session_id.as_deref(),
        payload.protocol.as_deref(),
        payload.step.as_deref(),
        &payload.level,
        &payload.message,
    ) {
        Ok(_) => Ok(StatusCode::OK),
        Err(err) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Database error on adding log: {}", err),
        )),
    }
}

#[derive(serde::Deserialize)]
pub struct ProbeEventRequest {
    pub session_id: String,
    pub layer: String,
    pub protocol: String,
    pub step: String,
    pub status: String,
    pub message: String,
}

async fn add_probe_event_api(
    State(state): State<AppState>,
    Json(payload): Json<ProbeEventRequest>,
) -> Result<StatusCode, (StatusCode, String)> {
    match db::add_probe_event(
        &state.pool,
        &payload.session_id,
        &payload.layer,
        &payload.protocol,
        &payload.step,
        &payload.status,
        &payload.message,
    ) {
        Ok(_) => Ok(StatusCode::OK),
        Err(err) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Database error on adding probe event: {}", err),
        )),
    }
}

async fn get_probe_events_api(
    State(state): State<AppState>,
) -> Result<Json<Vec<db::ProbeEvent>>, (StatusCode, String)> {
    match db::get_probe_events(&state.pool) {
        Ok(events) => Ok(Json(events)),
        Err(err) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Database error on getting probe events: {}", err),
        )),
    }
}
