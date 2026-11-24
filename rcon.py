# -*- coding: utf-8 -*-
"""WARNO RCON 客户端（Source RCON 协议）。

协议是从真实服务器上验证过的：
    包 = <长度:uint32 LE><ID:uint32 LE><类型:uint32 LE><内容 + \0\0>
    认证：发 type=3（带密码）→ 收 type=2
    命令：发 type=2（内容）→ 收 type=0（结果）

实测踩过的坑，都写在代码里了：
    1. 服务器对正确命令回 "Ok."，对未知命令回 "Unknown command"
    2. **"Ok." 只代表命令被服务器接受了，不代表值一定生效**
       （有的值会被静默拒绝或钳制，要看日志才知道）
    3. WARNO 只回一个包，**不发结束包** —— 傻等超时会白烧 CPU
    4. 每次操作开一条短连接就够：一个来回约 155ms，够快也够稳
"""

import select
import socket
import struct
import threading
import time

AUTH = 3
AUTH_RESPONSE = 2
EXEC = 2
RESPONSE = 0
NUL1 = bytes(1)  # 新镜像只认 1 个 NUL；老镜像也接受 1 个（2026-11-19 实测）


class RconError(Exception):
    pass


def _pack(pid, ptype, payload):
    data = payload.encode("utf-8") + NUL1
    return (struct.pack("<I", 8 + len(data)) + struct.pack("<I", pid)
            + struct.pack("<I", ptype) + data)


def _read_exact(sock, n):
    buf = b""
    while len(buf) < n:
        try:
            chunk = sock.recv(n - len(buf))
        except socket.timeout:
            raise RconError("读取超时")
        except OSError as e:
            raise RconError("连接中断: %s" % e)
        if not chunk:
            raise RconError("服务器关闭了连接")
        buf += chunk
    return buf


def _recv_packet(sock, timeout):
    try:
        ready = select.select([sock], [], [], timeout)[0]
    except OSError:
        return None
    if not ready:
        return None
    head = _read_exact(sock, 4)
    blen = struct.unpack("<I", head)[0]
    if blen < 8 or blen > (1 << 20):
        raise RconError("响应包长度异常: %d" % blen)
    body = _read_exact(sock, blen)
    return (struct.unpack("<I", body[:4])[0],
            struct.unpack("<I", body[4:8])[0],
            body[8:].rstrip(bytes(1)).decode("utf-8", "replace"))


class RconClient(object):
    """RCON 客户端。

    **keepalive 是延迟的关键。**
    实测（RTT 260ms 的跨境线路）：
        每次重连： 建连(1RTT) + 认证(1RTT) + 命令(1RTT) + 空等120ms = 945ms
        保持长连：                                命令(1RTT)         = 260ms
    也就是说，"慢"根本不是协议慢，是**每一步都在重新握手**。
    所以凡是要连着发多条命令的地方（轮询、批量），一律用 keepalive=True。
    """

    def __init__(self, host, port, password, timeout=2.0, trace=None,
                 keepalive=False):
        self.host = host
        self.port = int(port)
        self.password = password or ""
        self.timeout = timeout
        # trace(cmd, reply) —— 每发一条命令都回调一次。
        # 界面上用它把**原始指令**打进控制台：管理员能审查、也能学着用命令行。
        self.trace = trace
        self.keepalive = keepalive
        self._sock = None
        self._lock = threading.RLock()

    # ---------- 长连接的维护 ----------
    def close(self):
        with self._lock:
            if self._sock is not None:
                try:
                    self._sock.close()
                except OSError:
                    pass
                self._sock = None

    def _drain_stale(self, sock):
        """发命令之前，把连接上残留的东西**读掉**。

        为什么要做：服务器偶尔会自己往连接上推东西（心跳、或上一轮没收干净的
        尾巴）。如果不处理，它会被当成"下一条命令的回复"，读到错的数据。

        ⚠ 一开始我写的是"看到有数据就重连"，结果是**把好连接扔了** ——
          实测 13 轮里有 2 轮从 300ms 突增到 1600ms。读掉才对。

        全程零超时，纯本地操作，不产生任何网络流量。
        """
        for _ in range(16):
            try:
                if not select.select([sock], [], [], 0)[0]:
                    return True                       # 没东西了 = 干净
                if not sock.recv(65536):
                    return False                      # recv 空 = 对端关了
            except (OSError, ValueError):
                return False
        return True

    def _alive(self, sock):
        return self._drain_stale(sock)

    def _ensure(self):
        """拿到一条**已经认证过**的连接。没有、或者已经死了，就建一条。"""
        if self._sock is not None and self._alive(self._sock):
            return self._sock
        self.close()
        sock = self._connect()
        try:
            self._auth(sock)
        except Exception:
            try:
                sock.close()
            except OSError:
                pass
            raise
        self._sock = sock
        return sock

    # ---------- 底层 ----------
    def _connect(self):
        try:
            sock = socket.create_connection((self.host, self.port), timeout=self.timeout)
        except OSError as e:
            raise RconError("连不上 %s:%d —— %s" % (self.host, self.port, e))
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        return sock

    def _auth(self, sock):
        sock.sendall(_pack(1, AUTH, self.password))
        deadline = time.time() + self.timeout
        while time.time() < deadline:
            pkt = _recv_packet(sock, 0.8)
            if pkt is None:
                continue
            if pkt[1] == AUTH_RESPONSE:
                if pkt[0] == 0xFFFFFFFF:
                    raise RconError("密码错误")
                return
        raise RconError("认证超时（服务器没回应）")

    # ---------- 对外 ----------
    def command(self, cmd, timeout=None):
        """发一条命令，返回服务器回的文本。失败抛 RconError。"""
        if not self.keepalive:
            return self._command_once(cmd, timeout)
        # 长连接：断了就自动重连一次（服务器重启、网络抖动都能扛过去）
        with self._lock:
            for attempt in (1, 2):
                try:
                    return self._command_once(cmd, timeout, reuse=True)
                except RconError:
                    self.close()
                    if attempt == 2:
                        raise
        return ""

    def _command_once(self, cmd, timeout=None, reuse=False):
        # 超时压到 2 秒：RTT 才 300ms 左右，2 秒已经是 6 倍余量。
        # 之前 4 秒 —— 连接死掉时要干等 4 秒，实测出现过 4000ms 的尖刺。
        timeout = min(timeout or self.timeout, 2.0)
        sock = self._ensure() if reuse else self._connect()
        if not reuse:
            self._auth(sock)
        try:
            sock.sendall(_pack(9, EXEC, cmd))
            # 实测 WARNO 只回一个包、不发结束包。所以拿到第一个包之后
            # 飞快看一眼就够了 —— 傻等超时会白烧 CPU。
            pkt = _recv_packet(sock, timeout)
            if pkt is None:
                reply = ""
            else:
                parts = []
                # ⚠ 实测 WARNO **只回一个包**，不会发"结束包"。
                #   之前这里等 0.12 秒纯粹是白等 —— 一个来回 260ms 的线路上，
                #   这 120ms 占了整条命令耗时的 1/8。留 30ms 足够兜住分片。
                while pkt is not None:
                    if pkt[0] == 9 and pkt[1] == RESPONSE and pkt[2] != "":
                        parts.append(pkt[2])
                    pkt = _recv_packet(sock, 0.03)
                reply = "".join(parts)
            if self.trace:
                try:
                    self.trace(cmd, reply)
                except Exception:
                    pass
            return reply
        finally:
            if not reuse:
                try:
                    sock.close()
                except OSError:
                    pass

    # ---------- 常用动作 ----------
    def ping(self):
        """连通性测试。用 display_all_clients 而不是 version ——
        实测 version 根本不存在，只是服务器会回一句 Unknown command。"""
        return self.command("display_all_clients")

    def online_players(self):
        """读在线玩家，返回 [(id, 名字), ...]。"""
        return parse_client_list(self.command("display_all_clients"))

    def kick(self, pid):
        return self.command("kick %s" % pid)

    def ban(self, pid, hours):
        return self.command("ban %s %s" % (pid, hours))

    def unban(self, pid):
        return self.command("unban %s" % pid)

    def set_player(self, pid, key, value):
        return self.command("setpvar %s %s %s" % (pid, key, value))

    def set_server(self, key, value):
        return self.command("setsvar %s %s" % (key, value))


def parse_client_list(text):
    """把 display_all_clients 的返回拆成 [(id, 名字), ...]。

    实际返回长这样：
        Client List :
        1995290 #SOV_79_GVTD halalala23
        2443431 :) `No|One`
        空服务器则是： Server is empty !
    """
    out = []
    for line in (text or "").splitlines():
        line = line.strip()
        if not line:
            continue
        low = line.lower()
        if low.startswith("client list"):
            continue
        if low.startswith("server is empty"):
            return []
        bits = line.split(" ", 1)
        if bits[0].isdigit():
            out.append((bits[0], bits[1].strip() if len(bits) > 1 else ""))
    return out


def is_ok(reply):
    """服务器认了这条命令吗。实测：正确回 Ok.，未知命令回 Unknown command。"""
    r = (reply or "").strip().lower()
    return r.startswith("ok")
