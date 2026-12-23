# -*- coding: utf-8 -*-
"""日志采集器的客户端。

**关键：必须复用 HTTP 连接。**
实测过：从中国大陆访问这台服务器，
    每次都重连 -> 382 ms
    复用连接   -> 155 ms（正好等于物理延迟，已经压到极限）
所以这里自己管一条 http.client 连接，断了才重连。
"""

import hashlib
import http.client
import json
import ssl
import threading
import time
from urllib.parse import urlparse, quote


class AgentError(RuntimeError):
    pass


class AgentClient(object):
    """和采集器说话。线程安全。"""

    def __init__(self, base_url, token, timeout=6.0, fingerprint=""):
        self.base_url = (base_url or "").rstrip("/")
        u = urlparse(self.base_url)
        self.secure = (u.scheme or "http").lower() == "https"
        self.host = u.hostname or "127.0.0.1"
        self.port = u.port or (443 if self.secure else 80)
        self.token = token or ""
        self.timeout = timeout
        # 证书指纹（SHA-256，形如 AB:CD:...）。只有 HTTPS 用得上。
        # 用指纹而不是 CA 体系：自签证书不用买域名、不用续期，
        # 而且**指纹对不上就拒绝连接** —— 中间人伪造不出同样的指纹。
        self.fingerprint = (fingerprint or "").strip()
        self.seen_fingerprint = ""
        self._conn = None
        self._lock = threading.RLock()
        self.last_latency = None

    # ---------- 连接管理 ----------
    @staticmethod
    def _fmt_fp(raw_hex):
        h = raw_hex.upper()
        return ":".join(h[i:i + 2] for i in range(0, len(h), 2))

    @staticmethod
    def _norm_fp(text):
        return "".join(c for c in (text or "").upper() if c in "0123456789ABCDEF")

    def _check_cert(self, sock):
        """核对证书指纹。对不上就拒绝连接。"""
        der = sock.getpeercert(binary_form=True)
        if not der:
            raise AgentError("拿不到服务器证书")
        self.seen_fingerprint = self._fmt_fp(hashlib.sha256(der).hexdigest())
        if not self.fingerprint:
            raise AgentError(
                "这是 HTTPS 连接，但配置里还没填证书指纹。\n\n"
                "服务器证书指纹是：\n%s\n\n"
                "请把它填到「添加服务器」的采集器指纹那一栏。" % self.seen_fingerprint)
        if self._norm_fp(self.fingerprint) != self._norm_fp(self.seen_fingerprint):
            raise AgentError(
                "证书指纹对不上，连接已拒绝！\n\n"
                "配置里写的是：%s\n服务器实际是：%s\n\n"
                "可能是配置写错了，也可能有人在中间拦截。"
                % (self.fingerprint, self.seen_fingerprint))

    def _conn_get(self):
        if self._conn is None:
            if self.secure:
                # 不用系统信任链（自签证书走不通），改成**自己核对指纹**。
                ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
                ctx.check_hostname = False
                ctx.verify_mode = ssl.CERT_NONE
                conn = http.client.HTTPSConnection(
                    self.host, self.port, timeout=self.timeout, context=ctx)
                conn.connect()
                self._check_cert(conn.sock)
                self._conn = conn
            else:
                self._conn = http.client.HTTPConnection(
                    self.host, self.port, timeout=self.timeout)
        return self._conn

    def close(self):
        with self._lock:
            if self._conn is not None:
                try:
                    self._conn.close()
                except Exception:
                    pass
                self._conn = None

    def _request(self, method, path, body=None):
        payload = None
        headers = {"X-Agent-Token": self.token, "Connection": "keep-alive"}
        if body is not None:
            payload = json.dumps(body, ensure_ascii=False).encode("utf-8")
            headers["Content-Type"] = "application/json; charset=utf-8"
        with self._lock:
            for attempt in (1, 2):
                conn = self._conn_get()
                t0 = time.time()
                try:
                    conn.request(method, path, body=payload, headers=headers)
                    resp = conn.getresponse()
                    raw = resp.read()
                    self.last_latency = time.time() - t0
                    if resp.status >= 400:
                        info = {}
                        try:
                            info = json.loads(raw.decode("utf-8"))
                            msg = info.get("error") or ("HTTP %d" % resp.status)
                        except Exception:
                            msg = "HTTP %d" % resp.status
                        err = AgentError(msg)
                        # BUG-042：保留状态码和结构化响应，网页端才能把
                        # 409（轮换池冲突/需要二次确认）原样转给浏览器。
                        err.status = resp.status
                        err.data = info if isinstance(info, dict) else {}
                        raise err
                    return json.loads(raw.decode("utf-8"))
                except AgentError:
                    raise
                except Exception as e:
                    # 连接可能已经废了，丢掉重来一次
                    self.close()
                    if attempt == 2:
                        raise AgentError("连不上采集器 %s:%d —— %s"
                                         % (self.host, self.port, e))
        return None

    def _get(self, path):
        return self._request("GET", path)

    def _post(self, path, body):
        return self._request("POST", path, body)

    # ---------- 读 ----------
    def health(self):
        return self._get("/health")

    def summary(self):
        """所有房间的轻量摘要（约 7 KB）。这是标签页列表要的那份。"""
        return self._get("/state").get("containers", {})

    def room(self, container, full=False):
        """单个房间的详情（含在线玩家）。"""
        p = "/state?container=" + quote(container)
        if full:
            p += "&full=1"
        return self._get(p)

    def debug(self, room):
        return self._get("/debug?container=" + quote(room))

    def deckguard(self):
        return self._get("/deckguard")

    def states(self, full=False):
        """BUG-038：一次请求取回本节点全部房间详情 + 保安配置。

        旧版采集器（< v0.2.2）没有这个接口，会返回 404，
        调用方捕获异常后自动退回逐房拉取。
        """
        p = "/states"
        if full:
            p += "?full=1"
        return self._get(p)

    def empty_restart(self):
        return self._get("/emptyrestart")

    def raw_log(self, container, lines=200):
        return self._get("/log?lines=%d&container=%s" % (int(lines), quote(container)))

    # ---------- 写（需要采集器开了 --allow-write）----------
    def ban(self, rooms, ids, hours):
        return self._post("/ban", {"rooms": list(rooms), "ids": list(ids),
                                   "hours": float(hours)})

    def unban(self, rooms, ids):
        return self._post("/unban", {"rooms": list(rooms), "ids": list(ids)})

    def ban_sync(self, rooms, add_ids=None, hours=24, remove_ids=None, merge_all=True, add_map=None):
        body = {
            "rooms": list(rooms),
            "add_ids": list(add_ids or []),
            "remove_ids": list(remove_ids or []),
            "hours": float(hours),
            "merge_all": bool(merge_all),
        }
        if isinstance(add_map, dict) and add_map:
            body["add_map"] = {str(k): int(v) for k, v in add_map.items()}
        return self._post("/ban-sync", body)

    def set_deckguard(self, room, enabled, banned):
        return self._post("/deckguard", {"container": room, "enabled": enabled,
                                        "banned": banned})

    def set_empty_restart(self, enabled):
        return self._post("/emptyrestart", {"enabled": enabled})

    def maps(self, room):
        """BUG-042：直接读服务器真实 maps.ini（旧采集器没有这个接口，会 404）。"""
        return self._get("/maps?container=" + quote(room))

    def set_maps(self, room, codes, expect=None, confirm_drop=False):
        """整份替换 maps.ini。

        expect: 前端打开页面时看到的轮换池。带上它，采集器会先和落盘文件比对，
                不一致就返回 409（防止用过期的池子覆盖别人的修改）。
        confirm_drop: 确认允许移除现有地图（用户二次确认后由网页端带上）。
        """
        body = {"room": room, "maps": list(codes)}
        if expect is not None:
            body["expect"] = list(expect or [])
        if confirm_drop:
            body["confirm_drop"] = True
        return self._post("/maps", body)

    def get_variables(self, room):
        """读取房间永久参数 variables.ini（只读）。"""
        return self._get("/variables?container=" + quote(room))

    def set_variables(self, room, entries, expected_sha256=None):
        """受控写入 variables.ini（需要采集器 --allow-write）。"""
        body = {"room": room, "entries": list(entries or [])}
        if expected_sha256:
            body["expected_sha256"] = str(expected_sha256)
        return self._post("/variables", body)

    def bans(self, room):
        """读一个房间的封禁名单。"""
        return self._post("/bans", {"room": room})

    def restart(self, rooms):
        return self._post("/restart", {"rooms": list(rooms)})

    def rcon(self, room, cmd):
        return self._post("/rcon", {"container": room, "command": cmd})
