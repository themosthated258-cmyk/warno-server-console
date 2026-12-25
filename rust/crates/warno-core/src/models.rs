//! RBAC 权限模型与跨服务共享 JSON 契约结构体（对齐 Python/Vue 前端）。

use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::LazyLock;

use crate::{CoreError, CoreResult};

pub const VALID_ROLES: &[&str] = &["superadmin", "admin", "moderator", "viewer"];

pub const ALL_PERMISSIONS: &[&str] = &[
    "view",
    "moderate",
    "ban",
    "room_ops",
    "guard",
    "deck_edit",
    "rcon",
    "config_edit",
];

static USERNAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.-]{2,32}$").expect("valid username regex"));
static ROOM_SCOPE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\*|[A-Za-z0-9_.-]{1,64})$").expect("valid room scope regex"));

pub fn is_valid_username(username: &str) -> bool {
    USERNAME_RE.is_match(username)
}

pub fn role_label(role: &str) -> &'static str {
    match role {
        "superadmin" => "超级管理员",
        "admin" => "管理员",
        "moderator" => "协管员",
        "viewer" => "观察员",
        _ => "未知角色",
    }
}

pub fn permission_label(perm: &str) -> &'static str {
    match perm {
        "view" => "只读看板与卡组查看",
        "moderate" => "踢出 / 跳边 / 改名",
        "ban" => "封禁 / 解封管理",
        "room_ops" => "换图 / 设置 / 重启房间",
        "guard" => "卡组保安黑名单",
        "deck_edit" => "实时卡组编辑推送",
        "rcon" => "RCON 控制台指令",
        "config_edit" => "永久配置 (variables.ini)",
        _ => "未知权限",
    }
}

pub fn role_default_perms(role: &str) -> Vec<String> {
    let slice: &[&str] = match role {
        "superadmin" => ALL_PERMISSIONS,
        "admin" => &["view", "moderate", "ban", "room_ops", "guard", "deck_edit"],
        "moderator" => &["view", "moderate", "guard"],
        _ => &["view"],
    };
    slice.iter().map(|s| (*s).to_string()).collect()
}

/// 校验并去重权限列表；`superadmin` 强制拥有全部权限。
pub fn normalize_permissions(perms: Option<&[String]>, role: &str) -> CoreResult<Vec<String>> {
    if role == "superadmin" {
        return Ok(ALL_PERMISSIONS.iter().map(|s| (*s).to_string()).collect());
    }
    let default_vec;
    let source: &[String] = match perms {
        Some(list) => list,
        None => {
            default_vec = role_default_perms(role);
            &default_vec
        }
    };
    let valid: HashSet<&str> = ALL_PERMISSIONS.iter().copied().collect();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for p in source {
        if !valid.contains(p.as_str()) {
            return Err(CoreError::Validation(format!("未知权限项: {p:?}")));
        }
        if seen.insert(p.clone()) {
            out.push(p.clone());
        }
    }
    if !out.is_empty() && !seen.contains("view") {
        out.insert(0, "view".to_string());
    }
    Ok(out)
}

/// 校验房间白名单；`superadmin` 或含 `*` 强制返回 `["*"]`。
pub fn normalize_rooms(rooms: Option<&[String]>, role: &str) -> CoreResult<Vec<String>> {
    if role == "superadmin" {
        return Ok(vec!["*".to_string()]);
    }
    let Some(list) = rooms else {
        return Ok(vec!["*".to_string()]);
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for r in list {
        if !ROOM_SCOPE_RE.is_match(r) {
            return Err(CoreError::Validation(format!("房间名格式非法: {r:?}")));
        }
        if r == "*" {
            return Ok(vec!["*".to_string()]);
        }
        if seen.insert(r.clone()) {
            out.push(r.clone());
        }
    }
    Ok(out)
}

/// 判断房间（裸容器名或 `site/container`）是否落在授权列表中。
pub fn room_in_scope(room: &str, allowed: &[String]) -> bool {
    if allowed.iter().any(|a| a == "*" || a == room) {
        return true;
    }
    if let Some((_, bare)) = room.split_once('/') {
        return allowed.iter().any(|a| a == bare);
    }
    false
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BannedUnit {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct GuardEntry {
    pub enabled: bool,
    #[serde(default)]
    pub banned: Vec<BannedUnit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentErrorPayload {
    pub ok: bool,
    pub error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VariableEntryDto {
    pub key: String,
    pub value: String,
    #[serde(default)]
    pub quoted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VariablesGetResponse {
    pub ok: bool,
    pub exists: bool,
    #[serde(default)]
    pub entries: Vec<VariableEntryDto>,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub writable: bool,
    #[serde(default)]
    pub path: String,
    pub mtime: Option<f64>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VariableInputEntry {
    pub key: String,
    #[serde(default)]
    pub value: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VariablesSetRequest {
    #[serde(default)]
    pub room: Option<String>,
    #[serde(default)]
    pub container: Option<String>,
    #[serde(default)]
    pub entries: Vec<VariableInputEntry>,
    #[serde(default)]
    pub expected_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MapsGetResponse {
    pub ok: bool,
    #[serde(default)]
    pub maps: Vec<String>,
    #[serde(default)]
    pub maps_file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MapsSetRequest {
    pub room: String,
    #[serde(default)]
    pub maps: Vec<String>,
    #[serde(default)]
    pub expect: Option<Vec<String>>,
    #[serde(default)]
    pub confirm_drop: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RconExecRequest {
    pub container: String,
    pub command: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RconExecResponse {
    pub ok: bool,
    pub action: String,
    pub container: String,
    pub command: String,
    pub reply: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BanSyncRequest {
    pub rooms: Vec<String>,
    #[serde(default)]
    pub add_ids: Vec<String>,
    #[serde(default)]
    pub remove_ids: Vec<String>,
    #[serde(default = "default_ban_hours")]
    pub hours: f64,
    #[serde(default = "default_true")]
    pub merge_all: bool,
    #[serde(default)]
    pub add_map: IndexMap<String, i64>,
}

const fn default_ban_hours() -> f64 {
    24.0
}

const fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rbac_normalization_and_scope() {
        let sa = normalize_permissions(Some(&["view".into()]), "superadmin").unwrap();
        assert_eq!(sa.len(), ALL_PERMISSIONS.len());
        assert!(sa.contains(&"config_edit".to_string()));

        let op = normalize_permissions(Some(&["ban".into(), "ban".into()]), "admin").unwrap();
        assert_eq!(op, vec!["view".to_string(), "ban".to_string()]);

        assert!(normalize_permissions(Some(&["hack".into()]), "viewer").is_err());

        let rooms = normalize_rooms(Some(&["warno-server1".into()]), "admin").unwrap();
        assert!(room_in_scope("warno-server1", &rooms));
        assert!(room_in_scope("vps1/warno-server1", &rooms));
        assert!(!room_in_scope("vps1/warno-server2", &rooms));
        assert!(room_in_scope("vps1/warno-server2", &["*".to_string()]));
    }
}
