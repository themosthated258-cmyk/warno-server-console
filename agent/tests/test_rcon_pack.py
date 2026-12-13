"""Ruling-NUL 回归：RCON 包尾只能是 1 个 NUL。

控制器裁决（基线对齐）：2026-11-12 起线上镜像只认 1-NUL 包尾，实测 2-NUL 会被
直接关连接；老镜像同样接受 1-NUL。所以 _rcon_pack 统一发单 NUL，这里把包尾字节、
长度字段和 pack→recv 往返都钉死，防止以后有人"顺手补一个 NUL"再踩一次。
"""

import os
import socket
import struct
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import warno_agent as A


class TestRconPack(unittest.TestCase):

    def test_single_nul_terminator(self):
        body = A._rcon_pack(1, A.RCON_AUTH, 'secret')[12:]
        self.assertEqual(body, b'secret\x00')
        self.assertFalse(body.endswith(b'\x00\x00'))

    def test_empty_payload_single_nul(self):
        pkt = A._rcon_pack(2, A.RCON_EXEC, '')
        self.assertEqual(pkt[12:], b'\x00')
        self.assertEqual(struct.unpack('<I', pkt[:4])[0], 9)

    def test_length_field_counts_one_nul(self):
        for payload in ('listplayers', '你好', 'a' * 300):
            with self.subTest(payload=payload[:12]):
                pkt = A._rcon_pack(7, A.RCON_EXEC, payload)
                size, pid, ptype = struct.unpack('<III', pkt[:12])
                raw = payload.encode('utf-8')
                self.assertEqual(size, 8 + len(raw) + 1)
                self.assertEqual(len(pkt), 4 + size)
                self.assertEqual((pid, ptype), (7, A.RCON_EXEC))
                self.assertEqual(pkt[12:], raw + b'\x00')

    def test_pack_recv_roundtrip(self):
        a, b = socket.socketpair()
        try:
            a.sendall(A._rcon_pack(9, A.RCON_EXEC, 'display_all_clients'))
            self.assertEqual(A._rcon_recv(b, 3.0),
                             (9, A.RCON_EXEC, 'display_all_clients'))
        finally:
            a.close()
            b.close()


if __name__ == '__main__':
    unittest.main()