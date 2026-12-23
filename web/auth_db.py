# -*- coding: utf-8 -*-
"""网页版认证、细粒度权限（RBAC）与操作/RCON 审计模块（纯 Python 标准库 + SQLite）。

设计要点：
  1. 密码使用 stdlib hashlib.scrypt 加随机盐哈希，恒定时间比对（hmac.compare_digest），
     代码中绝不硬编码任何真实明文密码。
  2. 会话令牌 32 字节随机值（secrets.token_urlsafe），库里只存 SHA-256 哈希，支持随时吊销。
  3. 登录防爆破：按「IP + 账号」滑动窗口限流，连续失败超限自动锁定冷却。
  4. 现代风角色体系：
     - superadmin（超级管理员）：由安装器或 init_admin.py 初始化（账号名由机主自定），拥有全部权限与账号管理权
     - admin（管理员）
     - moderator（协管员）
     - viewer（观察员）
  5. 8 项细粒度权限 + 房间级授权（["*"] 或指定房间列表）：
     view / moderate / ban / room_ops / guard / deck_edit / rcon / config_edit
  6. 全量操作审计（audit_logs）与 RCON 指令专表（rcon_history）：
     游戏房间密码（setsvar Password）按管理员要求保留明文便于核对，
     管理员登录密码与后台秘钥字段仍严格脱敏。
"""

import hashlib
import hmac
import json
import os
import re
import secrets
import sqlite3
import threading
import time
from collections import deque

# 现代风角色展示名
ROLE_LABELS = {
    "superadmin": "超级管理员",
    "admin": "管理员",
    "moderator": "协管员",
    "viewer": "观察员",
}

VALID_ROLES = tuple(ROLE_LABELS.keys())

# 8 项细粒度权限
ALL_PERMISSIONS = (
    "view",       # 查看面板、在线玩家、地图与卡组
    "moderate",   # 踢出、跳边、改名
    "ban",        # 封禁、解封、查看封禁名单
    "room_ops",   # 换图、改轮换池、改游戏设置（仅 RCON）、重启房间
    "guard",      # 开关卡组保安、增删黑名单
    "deck_edit",  # 实时卡组编辑并推送
    "rcon",       # 实时 RCON 控制台发指令
    "config_edit",  # 永久配置 variables.ini 读写
)

PERMISSION_LABELS = {
    "view": "只读看板与卡组查看",
    "moderate": "踢出 / 跳边 / 改名",
    "ban": "封禁 / 解封管理",
    "room_ops": "换图 / 设置 / 重启房间",
    "guard": "卡组保安黑名单",
    "deck_edit": "实时卡组编辑推送",
    "rcon": "RCON 控制台指令",
    "config_edit": "永久配置 (variables.ini)",
}

# 创建子账号时的默认权限模板（创建时仍可逐项勾选微调）
ROLE_DEFAULT_PERMS = {
    "superadmin": list(ALL_PERMISSIONS),
    "admin": ["view", "moderate", "ban", "room_ops", "guard", "deck_edit"],
    "moderator": ["view", "moderate", "guard"],
    "viewer": ["view"],
}

USERNAME_RE = re.compile(r"^[A-Za-z0-9_.-]{2,32}$")
ROOM_RE = re.compile(r"^(\*|[A-Za-z0-9_.-]{1,64})$")

# 密码脱敏正则：匹配 setsvar Password <任意非空内容>
_PW_CMD_RE = re.compile(r"(?i)^(\s*setsvar\s+password\s+)(.+)$")
_PW_KEYS = frozenset({"password", "pw", "passwd", "rcon_password", "token", "secret"})

# scrypt 参数（Python 3.13/3.14 标准库支持，单次约 30~60ms，兼顾安全与低内存）
_SCRYPT_N = 16384
_SCRYPT_R = 8
_SCRYPT_P = 1
_SCRYPT_DKLEN = 32


def hash_password(password):
    """生成 scrypt 密码哈希字符串。"""
    if not isinstance(password, str) or len(password) < 6:
        raise ValueError("密码长度不能少于 6 位")
    if len(password) > 128:
        raise ValueError("密码长度不能超过 128 位")
    salt = secrets.token_bytes(16)
    dk = hashlib.scrypt(
        password.encode("utf-8"),
        salt=salt,
        n=_SCRYPT_N,
        r=_SCRYPT_R,
        p=_SCRYPT_P,
        dklen=_SCRYPT_DKLEN,
    )
    return "scrypt$%d$%d$%d$%s$%s" % (
        _SCRYPT_N, _SCRYPT_R, _SCRYPT_P, salt.hex(), dk.hex()
    )


def verify_password(password, stored):
    """恒定时间校验明文密码是否匹配存储哈希。"""
    if not isinstance(password, str) or not isinstance(stored, str):
        return False
    parts = stored.split("$")
    if len(parts) != 6 or parts[0] != "scrypt":
        return False
    try:
        n, r, p = int(parts[1]), int(parts[2]), int(parts[3])
        salt = bytes.fromhex(parts[4])
        expected = bytes.fromhex(parts[5])
        actual = hashlib.scrypt(
            password.encode("utf-8"),
            salt=salt,
            n=n,
            r=r,
            p=p,
            dklen=len(expected),
        )
        return hmac.compare_digest(actual, expected)
    except Exception:
        return False


def hash_token(raw_token):
    return hashlib.sha256((raw_token or "").encode("utf-8")).hexdigest()


def _room_in_scope(room, allowed):
    """房间是否落在授权列表里。

    room 可以是裸容器名（warno-server1）或全局唯一 room_id（VPS1/warno-server1）。
    兼容旧授权：授权裸名时，两个节点上同名的房间都算在内；授权完整 room_id 时精确到节点。
    """
    rm = str(room or "")
    if rm in allowed:
        return True
    if "/" in rm:
        return rm.split("/", 1)[1] in allowed
    return False


def redact_command(cmd):
    """游戏房间密码（setsvar Password）保留明文便于核对。"""
    if not isinstance(cmd, str):
        return ""
    return cmd


def redact_detail(obj):
    """递归脱敏审计详情中的敏感字段。"""
    if isinstance(obj, dict):
        out = {}
        for k, v in obj.items():
            kl = str(k).lower()
            if kl in _PW_KEYS or "password" in kl:
                out[k] = "<redacted>" if v else ""
            elif kl == "command" and isinstance(v, str):
                out[k] = redact_command(v)
            else:
                out[k] = redact_detail(v)
        return out
    if isinstance(obj, list):
        return [redact_detail(x) for x in obj]
    return obj


def normalize_permissions(perms, role="viewer"):
    """校验并去重权限列表；superadmin 强制拥有全部权限。"""
    if role == "superadmin":
        return list(ALL_PERMISSIONS)
    if perms is None:
        perms = ROLE_DEFAULT_PERMS.get(role, ["view"])
    if not isinstance(perms, (list, tuple, set)):
        raise ValueError("permissions 必须是数组")
    valid_set = set(ALL_PERMISSIONS)
    out = []
    seen = set()
    for p in perms:
        if not isinstance(p, str) or p not in valid_set:
            raise ValueError("未知权限项: %r" % (p,))
        if p not in seen:
            seen.add(p)
            out.append(p)
    # 只要有任意操作权限，自动确保包含 view（否则连界面都看不到）
    if out and "view" not in seen:
        out.insert(0, "view")
    return out


def normalize_rooms(rooms, role="viewer"):
    """校验房间白名单；superadmin 强制全部房间 ['*']。"""
    if role == "superadmin":
        return ["*"]
    if rooms is None:
        return ["*"]
    if not isinstance(rooms, (list, tuple, set)):
        raise ValueError("allowed_rooms 必须是数组")
    out = []
    seen = set()
    for r in rooms:
        if not isinstance(r, str) or not ROOM_RE.match(r):
            raise ValueError("房间名格式非法: %r" % (r,))
        if r == "*":
            return ["*"]
        if r not in seen:
            seen.add(r)
            out.append(r)
    return out


class LoginRateLimiter(object):
    """滑动窗口登录防爆破限流器（内存级，线程安全）。"""

    def __init__(self, max_attempts=5, window_s=300.0, lock_s=300.0):
        self.max_attempts = int(max_attempts)
        self.window_s = float(window_s)
        self.lock_s = float(lock_s)
        self._lock = threading.Lock()
        self._fails = {}      # key -> deque[timestamps]
        self._locked_until = {}  # key -> epoch
        self._last_gc = 0.0

    def _gc_locked(self, now):
        if now - self._last_gc < 300.0 and len(self._fails) < 2048 and len(self._locked_until) < 2048:
            return
        self._last_gc = now
        cutoff = now - self.window_s
        for k in list(self._fails.keys()):
            dq = self._fails[k]
            while dq and dq[0] < cutoff:
                dq.popleft()
            if not dq:
                self._fails.pop(k, None)
        for k in list(self._locked_until.keys()):
            if self._locked_until[k] <= now:
                self._locked_until.pop(k, None)

    def _keys(self, ip, username):
        return ("ip:" + str(ip or ""), "user:" + str(username or "").lower())

    def check(self, ip, username, now=None):
        """检查是否被锁定。返回 (allowed: bool, retry_after_s: int)。"""
        now = time.time() if now is None else float(now)
        with self._lock:
            retry = 0
            for k in self._keys(ip, username):
                until = self._locked_until.get(k, 0.0)
                if until > now:
                    retry = max(retry, int(until - now) + 1)
            return (retry == 0), retry

    def record_failure(self, ip, username, now=None):
        now = time.time() if now is None else float(now)
        with self._lock:
            self._gc_locked(now)
            for k in self._keys(ip, username):
                dq = self._fails.setdefault(k, deque())
                cutoff = now - self.window_s
                while dq and dq[0] < cutoff:
                    dq.popleft()
                dq.append(now)
                if len(dq) >= self.max_attempts:
                    self._locked_until[k] = now + self.lock_s
                    dq.clear()

    def record_success(self, ip, username):
        with self._lock:
            self._gc_locked(time.time())
            for k in self._keys(ip, username):
                self._fails.pop(k, None)
                self._locked_until.pop(k, None)


class AuthDB(object):
    """SQLite 认证、权限与审计存储。线程安全。"""

    def __init__(self, db_path, session_ttl_s=7 * 86400):
        self.db_path = db_path
        self.session_ttl_s = int(session_ttl_s)
        self._lock = threading.RLock()
        self.limiter = LoginRateLimiter()
        self.cp_limiter = LoginRateLimiter()
        self._last_session_cleanup = 0.0
        parent = os.path.dirname(os.path.abspath(db_path))
        if parent and not os.path.isdir(parent):
            os.makedirs(parent, exist_ok=True)
        self._conn = sqlite3.connect(db_path, check_same_thread=False)
        self._conn.row_factory = sqlite3.Row
        with self._lock:
            self._conn.execute("PRAGMA journal_mode=WAL")
            self._conn.execute("PRAGMA foreign_keys=ON")
            self._init_schema()

    def close(self):
        with self._lock:
            try:
                self._conn.close()
            except Exception:
                pass

    def _init_schema(self):
        self._conn.executescript("""
            CREATE TABLE IF NOT EXISTS users (
                username TEXT PRIMARY KEY,
                display_name TEXT NOT NULL DEFAULT '',
                role TEXT NOT NULL,
                pw_hash TEXT NOT NULL,
                permissions TEXT NOT NULL DEFAULT '["view"]',
                allowed_rooms TEXT NOT NULL DEFAULT '["*"]',
                enabled INTEGER NOT NULL DEFAULT 1,
                created_at REAL NOT NULL,
                created_by TEXT NOT NULL DEFAULT 'system',
                updated_at REAL NOT NULL,
                last_login_at REAL
            );

            CREATE TABLE IF NOT EXISTS sessions (
                token_hash TEXT PRIMARY KEY,
                username TEXT NOT NULL,
                ip TEXT NOT NULL DEFAULT '',
                user_agent TEXT NOT NULL DEFAULT '',
                created_at REAL NOT NULL,
                expires_at REAL NOT NULL,
                last_seen_at REAL NOT NULL,
                revoked INTEGER NOT NULL DEFAULT 0,
                FOREIGN KEY (username) REFERENCES users(username) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_sessions_user ON sessions(username);

            CREATE TABLE IF NOT EXISTS audit_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                at REAL NOT NULL,
                username TEXT NOT NULL,
                role TEXT NOT NULL DEFAULT '',
                ip TEXT NOT NULL DEFAULT '',
                action TEXT NOT NULL,
                room TEXT NOT NULL DEFAULT '',
                target TEXT NOT NULL DEFAULT '',
                detail_json TEXT NOT NULL DEFAULT '{}',
                ok INTEGER NOT NULL DEFAULT 1,
                result TEXT NOT NULL DEFAULT ''
            );
            CREATE INDEX IF NOT EXISTS idx_audit_at ON audit_logs(at DESC);
            CREATE INDEX IF NOT EXISTS idx_audit_user ON audit_logs(username);

            CREATE TABLE IF NOT EXISTS rcon_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                at REAL NOT NULL,
                username TEXT NOT NULL,
                role TEXT NOT NULL DEFAULT '',
                ip TEXT NOT NULL DEFAULT '',
                room TEXT NOT NULL,
                source TEXT NOT NULL DEFAULT 'console',
                command TEXT NOT NULL,
                reply TEXT NOT NULL DEFAULT '',
                ok INTEGER NOT NULL DEFAULT 1
            );
            CREATE INDEX IF NOT EXISTS idx_rcon_at ON rcon_history(at DESC);
            CREATE INDEX IF NOT EXISTS idx_rcon_user ON rcon_history(username);
            CREATE INDEX IF NOT EXISTS idx_rcon_room ON rcon_history(room);

            CREATE TABLE IF NOT EXISTS player_profiles (
                player_id TEXT PRIMARY KEY,
                original_name TEXT NOT NULL DEFAULT '',
                last_name TEXT NOT NULL DEFAULT '',
                steam_id TEXT NOT NULL DEFAULT '',
                first_seen REAL NOT NULL,
                last_seen REAL NOT NULL
            );

            CREATE TABLE IF NOT EXISTS ban_records (
                player_id TEXT PRIMARY KEY,
                original_name TEXT NOT NULL DEFAULT '',
                last_name TEXT NOT NULL DEFAULT '',
                steam_id TEXT NOT NULL DEFAULT '',
                reason TEXT NOT NULL DEFAULT '',
                banned_by TEXT NOT NULL DEFAULT '',
                banned_at REAL NOT NULL,
                expires_at INTEGER NOT NULL DEFAULT 0,
                scope TEXT NOT NULL DEFAULT 'room',
                rooms_json TEXT NOT NULL DEFAULT '[]'
            );

            CREATE TABLE IF NOT EXISTS room_kv (
                room TEXT NOT NULL,
                key TEXT NOT NULL,
                value TEXT NOT NULL DEFAULT '',
                updated_at REAL NOT NULL,
                PRIMARY KEY (room, key)
            );

            CREATE TABLE IF NOT EXISTS config_snapshots (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                at REAL NOT NULL,
                scope TEXT NOT NULL,
                room TEXT NOT NULL DEFAULT '',
                label TEXT NOT NULL DEFAULT '',
                created_by TEXT NOT NULL DEFAULT '',
                auto INTEGER NOT NULL DEFAULT 1,
                payload_json TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_snapshots_scope_at ON config_snapshots(scope, at DESC);
        """)
        self._conn.commit()

    @staticmethod
    def _row_to_user(row):
        if row is None:
            return None
        role = row["role"]
        try:
            perms = json.loads(row["permissions"] or "[]")
        except Exception:
            perms = []
        try:
            rooms = json.loads(row["allowed_rooms"] or '["*"]')
        except Exception:
            rooms = []
        if role == "superadmin":
            perms = list(ALL_PERMISSIONS)
            rooms = ["*"]
        return {
            "username": row["username"],
            "display_name": row["display_name"] or row["username"],
            "role": role,
            "role_label": ROLE_LABELS.get(role, role),
            "permissions": perms,
            "allowed_rooms": rooms,
            "enabled": bool(row["enabled"]),
            "created_at": row["created_at"],
            "created_by": row["created_by"],
            "updated_at": row["updated_at"],
            "last_login_at": row["last_login_at"],
        }

    # ---------------- 账号管理 ----------------
    def create_user(self, username, password, role="viewer", display_name="",
                    permissions=None, allowed_rooms=None, created_by="system",
                    enabled=True):
        if not isinstance(username, str) or not USERNAME_RE.match(username):
            raise ValueError("用户名格式非法（仅支持 2-32 位字母/数字/._-）")
        if role not in VALID_ROLES:
            raise ValueError("未知角色: %s" % role)
        perms = normalize_permissions(permissions, role=role)
        rooms = normalize_rooms(allowed_rooms, role=role)
        pw_hash = hash_password(password)
        now = time.time()
        with self._lock:
            exists = self._conn.execute(
                "SELECT 1 FROM users WHERE username=?", (username,)
            ).fetchone()
            if exists:
                raise ValueError("用户名已存在: %s" % username)
            self._conn.execute(
                """INSERT INTO users
                   (username, display_name, role, pw_hash, permissions, allowed_rooms,
                    enabled, created_at, created_by, updated_at)
                   VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)""",
                (username, (display_name or username).strip()[:40], role, pw_hash,
                 json.dumps(perms, ensure_ascii=False),
                 json.dumps(rooms, ensure_ascii=False),
                 1 if enabled else 0, now, created_by, now),
            )
            self._conn.commit()
            return self.get_user(username)

    def ensure_user(self, username, password, role="superadmin", display_name=""):
        """幂等初始化账号（已存在则不覆盖密码）。返回 (user, created: bool)。"""
        with self._lock:
            existing = self.get_user(username)
            if existing is not None:
                return existing, False
            return self.create_user(
                username=username,
                password=password,
                role=role,
                display_name=display_name or username,
                created_by="bootstrap",
            ), True

    def get_user(self, username):
        with self._lock:
            row = self._conn.execute(
                "SELECT * FROM users WHERE username=?", (username,)
            ).fetchone()
            return self._row_to_user(row)

    def list_users(self):
        with self._lock:
            rows = self._conn.execute(
                "SELECT * FROM users ORDER BY (role='superadmin') DESC, created_at ASC"
            ).fetchall()
            return [self._row_to_user(r) for r in rows]

    def update_user(self, username, display_name=None, role=None,
                    permissions=None, allowed_rooms=None, enabled=None,
                    password=None):
        with self._lock:
            cur = self.get_user(username)
            if cur is None:
                raise KeyError("账号不存在: %s" % username)
            new_role = cur["role"] if role is None else role
            if new_role not in VALID_ROLES:
                raise ValueError("未知角色: %s" % new_role)
            new_name = cur["display_name"] if display_name is None else str(display_name).strip()[:40]
            new_perms = normalize_permissions(
                cur["permissions"] if permissions is None else permissions,
                role=new_role,
            )
            new_rooms = normalize_rooms(
                cur["allowed_rooms"] if allowed_rooms is None else allowed_rooms,
                role=new_role,
            )
            new_enabled = cur["enabled"] if enabled is None else bool(enabled)

            # 保护底线：不允许禁用或降级最后一个启用的超级管理员
            if cur["role"] == "superadmin" and cur["enabled"] and (new_role != "superadmin" or not new_enabled):
                active_sa = self._conn.execute(
                    "SELECT COUNT(*) FROM users WHERE role='superadmin' AND enabled=1"
                ).fetchone()[0]
                if active_sa <= 1:
                    raise ValueError("不能禁用或降级最后一个启用的超级管理员")

            now = time.time()
            if password is not None:
                pw_hash = hash_password(password)
                self._conn.execute(
                    """UPDATE users SET display_name=?, role=?, pw_hash=?,
                       permissions=?, allowed_rooms=?, enabled=?, updated_at=?
                       WHERE username=?""",
                    (new_name or username, new_role, pw_hash,
                     json.dumps(new_perms, ensure_ascii=False),
                     json.dumps(new_rooms, ensure_ascii=False),
                     1 if new_enabled else 0, now, username),
                )
            else:
                self._conn.execute(
                    """UPDATE users SET display_name=?, role=?,
                       permissions=?, allowed_rooms=?, enabled=?, updated_at=?
                       WHERE username=?""",
                    (new_name or username, new_role,
                     json.dumps(new_perms, ensure_ascii=False),
                     json.dumps(new_rooms, ensure_ascii=False),
                     1 if new_enabled else 0, now, username),
                )
            # 账号被禁用或改密码时，立刻吊销其所有现有会话
            if (not new_enabled) or (password is not None):
                self._conn.execute(
                    "UPDATE sessions SET revoked=1 WHERE username=?", (username,)
                )
            self._conn.commit()
            return self.get_user(username)

    def delete_user(self, username):
        with self._lock:
            cur = self.get_user(username)
            if cur is None:
                raise KeyError("账号不存在: %s" % username)
            if cur["role"] == "superadmin" and cur["enabled"]:
                sa_cnt = self._conn.execute(
                    "SELECT COUNT(*) FROM users WHERE role='superadmin' AND enabled=1"
                ).fetchone()[0]
                if sa_cnt <= 1:
                    raise ValueError("不能删除最后一个超级管理员")
            self._conn.execute("DELETE FROM sessions WHERE username=?", (username,))
            self._conn.execute("DELETE FROM users WHERE username=?", (username,))
            self._conn.commit()

    # ---------------- 登录与会话 ----------------
    def authenticate(self, username, password, ip="", user_agent="", now=None):
        """校验账号密码并签发会话。返回 dict: {ok, token, user, error, retry_after}。"""
        now = time.time() if now is None else float(now)
        username = str(username or "").strip()
        allowed, retry = self.limiter.check(ip, username, now=now)
        if not allowed:
            return {"ok": False, "error": "登录失败次数过多，请 %d 秒后再试" % retry,
                    "status": 429, "retry_after": retry}

        with self._lock:
            row = self._conn.execute(
                "SELECT * FROM users WHERE username=?", (username,)
            ).fetchone()
            if row is None or not verify_password(password, row["pw_hash"]):
                self.limiter.record_failure(ip, username, now=now)
                self.log_audit(username or "anonymous", "", ip, "login_failed",
                               ok=False, result="用户名或密码错误")
                return {"ok": False, "error": "用户名或密码错误", "status": 401}
            if not row["enabled"]:
                self.log_audit(username, row["role"], ip, "login_blocked",
                               ok=False, result="账号已停用")
                return {"ok": False, "error": "该账号已被停用，请联系超级管理员", "status": 403}

            self.limiter.record_success(ip, username)
            raw_token = secrets.token_urlsafe(32)
            th = hash_token(raw_token)
            exp = now + self.session_ttl_s
            self._conn.execute(
                """INSERT INTO sessions
                   (token_hash, username, ip, user_agent, created_at, expires_at, last_seen_at, revoked)
                   VALUES (?, ?, ?, ?, ?, ?, ?, 0)""",
                (th, username, str(ip or "")[:64], str(user_agent or "")[:200],
                 now, exp, now),
            )
            self._conn.execute(
                "UPDATE users SET last_login_at=? WHERE username=?", (now, username)
            )
            self._conn.commit()
            if now - self._last_session_cleanup >= 3600.0:
                self.cleanup_expired_sessions(now=now)
            user = self.get_user(username)
            self.log_audit(username, user["role"], ip, "login", ok=True, result="登录成功")
            return {"ok": True, "token": raw_token, "expires_at": exp, "user": user}

    def verify_session(self, raw_token, now=None, touch=True):
        """校验会话令牌，有效则返回最新 user dict（含最新权限），否则返回 None。"""
        if not raw_token or not isinstance(raw_token, str):
            return None
        now = time.time() if now is None else float(now)
        th = hash_token(raw_token)
        with self._lock:
            srow = self._conn.execute(
                "SELECT username, expires_at, last_seen_at, revoked FROM sessions WHERE token_hash=?",
                (th,),
            ).fetchone()
            if srow is None or srow["revoked"] or srow["expires_at"] <= now:
                return None
            user = self.get_user(srow["username"])
            if user is None or not user["enabled"]:
                return None
            # 节流写入 last_seen_at（每 60s 最多写一次，SSE 轮询传 touch=False 零写放大）
            if touch and (now - float(srow["last_seen_at"] or 0.0) >= 60.0):
                self._conn.execute(
                    "UPDATE sessions SET last_seen_at=? WHERE token_hash=?", (now, th)
                )
                self._conn.commit()
            return user

    def revoke_session(self, raw_token):
        if not raw_token:
            return
        th = hash_token(raw_token)
        with self._lock:
            self._conn.execute(
                "UPDATE sessions SET revoked=1 WHERE token_hash=?", (th,)
            )
            self._conn.commit()

    def revoke_user_sessions(self, username):
        with self._lock:
            self._conn.execute(
                "UPDATE sessions SET revoked=1 WHERE username=?", (username,)
            )
            self._conn.commit()

    def cleanup_expired_sessions(self, now=None):
        """清理已过期或吊销超过 24 小时的历史会话记录，防止长期运行表膨胀。"""
        now = time.time() if now is None else float(now)
        cutoff_revoked = now - 86400.0
        with self._lock:
            cur = self._conn.execute(
                "DELETE FROM sessions WHERE expires_at <= ? OR (revoked=1 AND last_seen_at <= ?)",
                (now, cutoff_revoked),
            )
            self._conn.commit()
            self._last_session_cleanup = now
            return int(cur.rowcount or 0)

    def change_own_password(self, username, old_password, new_password, keep_token=None):
        """已登录用户自助修改本人密码：核验旧密码，保留当前会话并吊销其他设备会话。

        返回被吊销的其他设备会话数量。
        """
        if not isinstance(old_password, str) or not old_password:
            raise PermissionError("请输入当前密码")
        if not isinstance(new_password, str) or not new_password:
            raise ValueError("请输入新密码")
        if new_password == old_password:
            raise ValueError("新密码不能与当前密码相同")
        with self._lock:
            row = self._conn.execute(
                "SELECT pw_hash, enabled FROM users WHERE username=?", (username,)
            ).fetchone()
            if row is None or not row["enabled"]:
                raise PermissionError("账号不存在或已停用")
            if not verify_password(old_password, row["pw_hash"]):
                raise PermissionError("当前密码不正确")
            new_hash = hash_password(new_password)
            now = time.time()
            self._conn.execute(
                "UPDATE users SET pw_hash=?, updated_at=? WHERE username=?",
                (new_hash, now, username),
            )
            if keep_token:
                cur = self._conn.execute(
                    "UPDATE sessions SET revoked=1 WHERE username=? AND revoked=0 AND token_hash<>?",
                    (username, hash_token(keep_token)),
                )
            else:
                cur = self._conn.execute(
                    "UPDATE sessions SET revoked=1 WHERE username=? AND revoked=0",
                    (username,),
                )
            revoked = int(cur.rowcount or 0)
            self._conn.commit()
            return revoked

    # ---------------- 权限判定 ----------------
    @staticmethod
    def can(user, perm, room=None):
        """核心鉴权函数：判断用户是否拥有指定权限（以及指定房间授权）。

        room 可以是裸容器名或 site/container；旧的裸名授权对两个节点的同名房间都生效。
        """
        if not user or not user.get("enabled"):
            return False
        if user.get("role") == "superadmin":
            return True
        if perm == "superadmin":
            return False
        if perm not in (user.get("permissions") or ()):
            return False
        if room is not None:
            allowed = user.get("allowed_rooms") or []
            if "*" not in allowed and not _room_in_scope(room, allowed):
                return False
        return True

    @staticmethod
    def room_allowed(user, room):
        if not user or not user.get("enabled"):
            return False
        if user.get("role") == "superadmin":
            return True
        allowed = user.get("allowed_rooms") or []
        return ("*" in allowed) or _room_in_scope(room, allowed)

    # ---------------- 审计与 RCON 历史 ----------------
    def log_audit(self, username, role, ip, action, room="", target="",
                  detail=None, ok=True, result=""):
        now = time.time()
        safe_detail = redact_detail(detail or {})
        with self._lock:
            self._conn.execute(
                """INSERT INTO audit_logs
                   (at, username, role, ip, action, room, target, detail_json, ok, result)
                   VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)""",
                (now, str(username or ""), str(role or ""), str(ip or "")[:64],
                 str(action or ""), str(room or ""), str(target or "")[:128],
                 json.dumps(safe_detail, ensure_ascii=False, separators=(",", ":")),
                 1 if ok else 0, str(result or "")[:500]),
            )
            self._conn.commit()

    def log_rcon(self, username, role, ip, room, command, reply="",
                 source="console", ok=True):
        """记录每一条 RCON 指令及其归属账号（自动脱敏密码）。"""
        now = time.time()
        safe_cmd = redact_command(str(command or ""))
        with self._lock:
            self._conn.execute(
                """INSERT INTO rcon_history
                   (at, username, role, ip, room, source, command, reply, ok)
                   VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)""",
                (now, str(username or ""), str(role or ""), str(ip or "")[:64],
                 str(room or ""), str(source or "console"),
                 safe_cmd[:500], str(reply or "")[:1000], 1 if ok else 0),
            )
            self._conn.commit()

    def query_audit(self, username=None, action=None, room=None, limit=100, offset=0):
        limit = max(1, min(int(limit or 100), 500))
        offset = max(0, int(offset or 0))
        clauses, params = [], []
        if username:
            clauses.append("username=?")
            params.append(username)
        if action:
            clauses.append("action=?")
            params.append(action)
        if room:
            clauses.append("room=?")
            params.append(room)
        where = ("WHERE " + " AND ".join(clauses)) if clauses else ""
        with self._lock:
            rows = self._conn.execute(
                "SELECT * FROM audit_logs %s ORDER BY id DESC LIMIT ? OFFSET ?" % where,
                params + [limit, offset],
            ).fetchall()
            out = []
            for r in rows:
                try:
                    det = json.loads(r["detail_json"] or "{}")
                except Exception:
                    det = {}
                out.append({
                    "id": r["id"],
                    "at": r["at"],
                    "username": r["username"],
                    "role": r["role"],
                    "role_label": ROLE_LABELS.get(r["role"], r["role"]),
                    "ip": r["ip"],
                    "action": r["action"],
                    "room": r["room"],
                    "target": r["target"],
                    "detail": det,
                    "ok": bool(r["ok"]),
                    "result": r["result"],
                })
            return out

    def query_rcon_history(self, username=None, room=None, source=None,
                           limit=100, offset=0):
        limit = max(1, min(int(limit or 100), 500))
        offset = max(0, int(offset or 0))
        clauses, params = [], []
        if username:
            clauses.append("username=?")
            params.append(username)
        if room:
            clauses.append("room=?")
            params.append(room)
        if source:
            clauses.append("source=?")
            params.append(source)
        where = ("WHERE " + " AND ".join(clauses)) if clauses else ""
        with self._lock:
            rows = self._conn.execute(
                "SELECT * FROM rcon_history %s ORDER BY id DESC LIMIT ? OFFSET ?" % where,
                params + [limit, offset],
            ).fetchall()
            return [{
                "id": r["id"],
                "at": r["at"],
                "username": r["username"],
                "role": r["role"],
                "role_label": ROLE_LABELS.get(r["role"], r["role"]),
                "ip": r["ip"],
                "room": r["room"],
                "source": r["source"],
                "command": r["command"],
                "reply": r["reply"],
                "ok": bool(r["ok"]),
            } for r in rows]

    # ---------------- 玩家档案 / 封禁备注 / 房间键值持久化 ----------------
    def observe_players(self, players):
        """批量记录在线玩家的原始名字与 SteamID（original_name 首次锁定，绝不覆盖）。"""
        if not players:
            return
        now = time.time()
        with self._lock:
            changed = False
            for p in players:
                if not isinstance(p, dict):
                    continue
                pid = str(p.get("id") or "").strip()
                if not pid:
                    continue
                name = str(p.get("name") or "").strip()
                orig = str(p.get("original_name") or name).strip()
                steam = str(p.get("steam_id") or p.get("steam64") or "").strip()
                if not name and not orig and not steam:
                    continue
                row = self._conn.execute(
                    "SELECT original_name, last_name, steam_id FROM player_profiles WHERE player_id=?",
                    (pid,),
                ).fetchone()
                if row is None:
                    self._conn.execute(
                        """INSERT INTO player_profiles
                           (player_id, original_name, last_name, steam_id, first_seen, last_seen)
                           VALUES (?, ?, ?, ?, ?, ?)""",
                        (pid, orig[:80], (name or orig)[:80], steam[:32], now, now),
                    )
                    changed = True
                else:
                    new_orig = row["original_name"] or orig
                    new_last = name or row["last_name"]
                    new_steam = steam or row["steam_id"]
                    if (new_orig != row["original_name"]
                            or new_last != row["last_name"]
                            or new_steam != row["steam_id"]):
                        self._conn.execute(
                            """UPDATE player_profiles
                               SET original_name=?, last_name=?, steam_id=?, last_seen=?
                               WHERE player_id=?""",
                            (new_orig[:80], new_last[:80], new_steam[:32], now, pid),
                        )
                        changed = True
            if changed:
                self._conn.commit()

    def get_player_profiles(self, player_ids=None):
        with self._lock:
            if player_ids is not None:
                ids = [str(i).strip() for i in player_ids if str(i).strip()]
                if not ids:
                    return {}
                placeholders = ",".join("?" for _ in ids)
                rows = self._conn.execute(
                    "SELECT * FROM player_profiles WHERE player_id IN (%s)" % placeholders,
                    ids,
                ).fetchall()
            else:
                rows = self._conn.execute("SELECT * FROM player_profiles").fetchall()
            return {
                r["player_id"]: {
                    "original_name": r["original_name"],
                    "last_name": r["last_name"],
                    "steam_id": r["steam_id"],
                    "first_seen": r["first_seen"],
                    "last_seen": r["last_seen"],
                }
                for r in rows
            }

    def record_ban(self, player_ids, reason="", banned_by="", expires_at=0,
                   rooms=None, scope="room", snapshots=None):
        """把封禁理由/操作人/原名/SteamID 记在网页账本里（绝不写游戏 ini）。"""
        ids = [str(i).strip() for i in (player_ids or []) if str(i).strip()]
        if not ids:
            return
        now = time.time()
        clean_reason = str(reason or "").strip()[:200]
        clean_by = str(banned_by or "").strip()[:64]
        clean_scope = "global" if scope == "global" else "room"
        rooms_list = [str(r) for r in (rooms or []) if str(r)]
        snaps = snapshots or {}
        with self._lock:
            profiles = self.get_player_profiles(ids)
            for pid in ids:
                prof = profiles.get(pid) or {}
                snap = snaps.get(pid) or {}
                orig = str(prof.get("original_name") or snap.get("original_name") or snap.get("name") or "")[:80]
                last = str(prof.get("last_name") or snap.get("name") or orig)[:80]
                steam = str(prof.get("steam_id") or snap.get("steam_id") or snap.get("steam64") or "")[:32]
                existing = self._conn.execute(
                    "SELECT rooms_json, reason, expires_at, scope FROM ban_records WHERE player_id=?",
                    (pid,),
                ).fetchone()
                merged_rooms = list(rooms_list)
                eff_reason = clean_reason
                eff_expires = int(expires_at or 0)
                eff_scope = clean_scope
                if existing is not None:
                    try:
                        prev_rooms = json.loads(existing["rooms_json"] or "[]")
                    except Exception:
                        prev_rooms = []
                    for r in prev_rooms:
                        if r not in merged_rooms:
                            merged_rooms.append(r)
                    if not eff_reason:
                        eff_reason = existing["reason"] or ""
                    prev_exp = int(existing["expires_at"] or 0)
                    if prev_exp > now and prev_exp > eff_expires:
                        eff_expires = prev_exp
                    if existing["scope"] == "global" or len(merged_rooms) > 1:
                        eff_scope = "global"
                self._conn.execute(
                    """INSERT INTO ban_records
                       (player_id, original_name, last_name, steam_id, reason,
                        banned_by, banned_at, expires_at, scope, rooms_json)
                       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                       ON CONFLICT(player_id) DO UPDATE SET
                         original_name=CASE WHEN excluded.original_name!='' THEN excluded.original_name ELSE ban_records.original_name END,
                         last_name=CASE WHEN excluded.last_name!='' THEN excluded.last_name ELSE ban_records.last_name END,
                         steam_id=CASE WHEN excluded.steam_id!='' THEN excluded.steam_id ELSE ban_records.steam_id END,
                         reason=excluded.reason,
                         banned_by=excluded.banned_by,
                         banned_at=excluded.banned_at,
                         expires_at=excluded.expires_at,
                         scope=excluded.scope,
                         rooms_json=excluded.rooms_json""",
                    (pid, orig, last, steam, eff_reason, clean_by, now,
                     eff_expires, eff_scope, json.dumps(merged_rooms, ensure_ascii=False)),
                )
            self._conn.commit()

    def remove_ban_records(self, player_ids, rooms=None):
        ids = [str(i).strip() for i in (player_ids or []) if str(i).strip()]
        if not ids:
            return
        rem_rooms = set(str(r) for r in (rooms or []) if str(r))
        with self._lock:
            for pid in ids:
                if not rem_rooms:
                    self._conn.execute("DELETE FROM ban_records WHERE player_id=?", (pid,))
                    continue
                row = self._conn.execute(
                    "SELECT rooms_json FROM ban_records WHERE player_id=?",
                    (pid,),
                ).fetchone()
                if row is None:
                    continue
                try:
                    cur_rooms = json.loads(row["rooms_json"] or "[]")
                except Exception:
                    cur_rooms = []
                left = [r for r in cur_rooms if r not in rem_rooms]
                if not left:
                    self._conn.execute("DELETE FROM ban_records WHERE player_id=?", (pid,))
                else:
                    self._conn.execute(
                        "UPDATE ban_records SET rooms_json=? WHERE player_id=?",
                        (json.dumps(left, ensure_ascii=False), pid),
                    )
            self._conn.commit()

    def get_ban_records(self, player_ids=None):
        with self._lock:
            if player_ids is not None:
                ids = [str(i).strip() for i in player_ids if str(i).strip()]
                if not ids:
                    return {}
                placeholders = ",".join("?" for _ in ids)
                rows = self._conn.execute(
                    "SELECT * FROM ban_records WHERE player_id IN (%s)" % placeholders,
                    ids,
                ).fetchall()
            else:
                rows = self._conn.execute("SELECT * FROM ban_records").fetchall()
            out = {}
            for r in rows:
                try:
                    rms = json.loads(r["rooms_json"] or "[]")
                except Exception:
                    rms = []
                out[r["player_id"]] = {
                    "original_name": r["original_name"],
                    "last_name": r["last_name"],
                    "steam_id": r["steam_id"],
                    "reason": r["reason"],
                    "banned_by": r["banned_by"],
                    "banned_at": r["banned_at"],
                    "expires_at": r["expires_at"],
                    "scope": r["scope"],
                    "rooms": rms,
                }
            return out

    def set_room_kv(self, room, key, value):
        rm = str(room or "").strip()
        k = str(key or "").strip()
        if not rm or not k:
            return
        v = "" if value is None else str(value).strip()
        with self._lock:
            if v:
                self._conn.execute(
                    """INSERT INTO room_kv (room, key, value, updated_at)
                       VALUES (?, ?, ?, ?)
                       ON CONFLICT(room, key) DO UPDATE SET
                         value=excluded.value, updated_at=excluded.updated_at""",
                    (rm, k, v, time.time()),
                )
            else:
                self._conn.execute(
                    "DELETE FROM room_kv WHERE room=? AND key=?",
                    (rm, k),
                )
            self._conn.commit()

    def get_all_room_kv(self, key):
        k = str(key or "").strip()
        if not k:
            return {}
        with self._lock:
            rows = self._conn.execute(
                "SELECT room, value FROM room_kv WHERE key=?",
                (k,),
            ).fetchall()
            return {r["room"]: r["value"] for r in rows if r["value"]}

    # ---------------- 配置快照与一键回滚（guard / rotation / users / variables） ----------------
    SNAPSHOT_SCOPES = frozenset({"guard", "rotation", "users", "variables"})

    @staticmethod
    def _summarize_snapshot(scope, payload):
        if not isinstance(payload, dict):
            return ""
        if scope == "guard":
            en = "已开启" if payload.get("enabled") else "已关闭"
            cnt = len(payload.get("banned") or [])
            return "保安%s · 黑名单 %d 项" % (en, cnt)
        if scope == "rotation":
            cnt = len(payload.get("maps") or [])
            return "轮换池 %d 张图" % cnt
        if scope == "users":
            us = payload.get("users") or []
            active = sum(1 for u in us if u.get("enabled", True))
            return "账号 %d 个（启用 %d）" % (len(us), active)
        if scope == "variables":
            entries = payload.get("entries") or []
            cnt = len(entries) if isinstance(entries, (list, dict)) else 0
            return "共 %d 项永久参数" % cnt
        return ""

    def save_snapshot(self, scope, payload, room="", label="", created_by="system",
                      auto=True, keep_max=30):
        sc = str(scope or "").strip().lower()
        if sc not in self.SNAPSHOT_SCOPES:
            raise ValueError("不支持的快照类型: %s" % scope)
        rm = "" if sc == "users" else str(room or "").strip()[:64]
        lbl = str(label or "").strip()[:80]
        by = str(created_by or "system").strip()[:64]
        now = time.time()
        raw = json.dumps(payload or {}, ensure_ascii=False, separators=(",", ":"))
        with self._lock:
            cur = self._conn.execute(
                """INSERT INTO config_snapshots
                   (at, scope, room, label, created_by, auto, payload_json)
                   VALUES (?, ?, ?, ?, ?, ?, ?)""",
                (now, sc, rm, lbl, by, 1 if auto else 0, raw),
            )
            snap_id = cur.lastrowid
            # 按 (scope, room) 裁剪超出上限的旧快照
            if keep_max and keep_max > 0:
                old_rows = self._conn.execute(
                    """SELECT id FROM config_snapshots
                       WHERE scope=? AND room=?
                       ORDER BY id DESC LIMIT -1 OFFSET ?""",
                    (sc, rm, int(keep_max)),
                ).fetchall()
                if old_rows:
                    self._conn.executemany(
                        "DELETE FROM config_snapshots WHERE id=?",
                        [(r["id"],) for r in old_rows],
                    )
            self._conn.commit()
            return self.get_snapshot(snap_id)

    def _row_to_snapshot(self, row):
        if row is None:
            return None
        try:
            payload = json.loads(row["payload_json"] or "{}")
        except Exception:
            payload = {}
        return {
            "id": row["id"],
            "at": row["at"],
            "scope": row["scope"],
            "room": row["room"],
            "label": row["label"],
            "created_by": row["created_by"],
            "auto": bool(row["auto"]),
            "summary": self._summarize_snapshot(row["scope"], payload),
            "payload": payload,
        }

    def get_snapshot(self, snap_id):
        with self._lock:
            row = self._conn.execute(
                "SELECT * FROM config_snapshots WHERE id=?", (int(snap_id),)
            ).fetchone()
            return self._row_to_snapshot(row)

    def list_snapshots(self, scope=None, room=None, limit=50):
        limit = max(1, min(int(limit or 50), 200))
        conds, args = [], []
        if scope:
            conds.append("scope=?")
            args.append(str(scope).strip().lower())
        if room:
            conds.append("room=?")
            args.append(str(room).strip())
        where = (" WHERE " + " AND ".join(conds)) if conds else ""
        sql = "SELECT * FROM config_snapshots%s ORDER BY id DESC LIMIT ?" % where
        args.append(limit)
        with self._lock:
            rows = self._conn.execute(sql, args).fetchall()
            return [self._row_to_snapshot(r) for r in rows]

    def export_users_snapshot(self):
        """导出账号 RBAC 配置快照（绝不包含密码哈希）。"""
        users = []
        for u in self.list_users():
            users.append({
                "username": u["username"],
                "display_name": u["display_name"],
                "role": u["role"],
                "permissions": list(u["permissions"]),
                "allowed_rooms": list(u["allowed_rooms"]),
                "enabled": bool(u["enabled"]),
            })
        return {"users": users}

    def apply_users_snapshot(self, users_list, actor_username=""):
        """安全回滚账号 RBAC 权限：保留密码哈希，保护操作者与至少一名超级管理员可用。"""
        if not isinstance(users_list, list) or not users_list:
            raise ValueError("快照中缺少合法的账号配置")
        snap_by_name = {}
        for item in users_list:
            if not isinstance(item, dict) or not item.get("username"):
                continue
            un = str(item["username"]).strip()
            role = item.get("role") or "viewer"
            if role not in VALID_ROLES:
                raise ValueError("快照包含未知角色: %s" % role)
            snap_by_name[un] = {
                "display_name": str(item.get("display_name") or un).strip()[:40],
                "role": role,
                "permissions": normalize_permissions(item.get("permissions"), role=role),
                "allowed_rooms": normalize_rooms(item.get("allowed_rooms"), role=role),
                "enabled": bool(item.get("enabled", True)),
            }
        if not snap_by_name:
            raise ValueError("快照中不包含任何有效账号条目")

        now = time.time()
        restored = 0
        disabled_extra = 0
        skipped_missing = []
        with self._lock:
            existing_rows = self._conn.execute("SELECT username, role, enabled FROM users").fetchall()
            existing_names = {r["username"] for r in existing_rows}

            # 保护底线：确保回滚后至少有一名启用中的超级管理员，且不误锁当前操作超管
            final_active_sa = 0
            for un in existing_names:
                if un == actor_username:
                    final_active_sa += 1
                    continue
                if un in snap_by_name and snap_by_name[un]["role"] == "superadmin" and snap_by_name[un]["enabled"]:
                    final_active_sa += 1
            if final_active_sa < 1:
                raise ValueError("回滚后将不存在任何启用的超级管理员，已拦截")

            for un, cfg in snap_by_name.items():
                if un not in existing_names:
                    skipped_missing.append(un)
                    continue
                if un == actor_username:
                    # 绝不降级或禁用正在执行回滚的当前超管
                    cfg = dict(cfg, role="superadmin", enabled=True,
                               permissions=list(ALL_PERMISSIONS), allowed_rooms=["*"])
                self._conn.execute(
                    """UPDATE users SET display_name=?, role=?, permissions=?,
                       allowed_rooms=?, enabled=?, updated_at=? WHERE username=?""",
                    (cfg["display_name"], cfg["role"],
                     json.dumps(cfg["permissions"], ensure_ascii=False),
                     json.dumps(cfg["allowed_rooms"], ensure_ascii=False),
                     1 if cfg["enabled"] else 0, now, un),
                )
                if not cfg["enabled"]:
                    self._conn.execute("UPDATE sessions SET revoked=1 WHERE username=?", (un,))
                restored += 1

            # 快照之后新建的账号：停用并吊销会话（不直接删，留审计痕迹且可再次恢复）
            for un in existing_names:
                if un not in snap_by_name and un != actor_username:
                    self._conn.execute(
                        "UPDATE users SET enabled=0, updated_at=? WHERE username=?", (now, un)
                    )
                    self._conn.execute("UPDATE sessions SET revoked=1 WHERE username=?", (un,))
                    disabled_extra += 1
            self._conn.commit()
        return {
            "restored": restored,
            "disabled_extra": disabled_extra,
            "skipped_missing": skipped_missing,
        }
