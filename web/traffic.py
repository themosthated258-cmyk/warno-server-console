# -*- coding: utf-8 -*-
"""出站流量计量模块（守护 VPS1 每月 1 TB 流量额度）。

统计服务端发给浏览器的所有响应体字节数：
  - 总出站字节与请求数（本次启动至今）
  - 按自然日（UTC+8）聚合的日出站字节（最近 30 天）
  - 按类别聚合（api / sse / static / images）
  - 按账号聚合（每位管理员消耗了多少 KB/MB）
"""

import threading
import time
from datetime import datetime, timedelta, timezone

_TZ_CN = timezone(timedelta(hours=8))


def _day_key(ts=None):
    dt = datetime.fromtimestamp(time.time() if ts is None else ts, tz=_TZ_CN)
    return dt.strftime("%Y-%m-%d")


class TrafficMeter(object):
    """线程安全的轻量出站流量计数器。"""

    def __init__(self, monthly_budget_gb=1024.0):
        self.monthly_budget_bytes = int(monthly_budget_gb * 1024 * 1024 * 1024)
        self.started_at = time.time()
        self._lock = threading.Lock()
        self._total_bytes = 0
        self._total_requests = 0
        self._by_category = {"api": 0, "sse": 0, "static": 0, "images": 0}
        self._by_user = {}   # username -> {"bytes": int, "requests": int}
        self._by_day = {}    # YYYY-MM-DD -> int

    def record(self, nbytes, category="api", username="anonymous", now=None):
        n = max(0, int(nbytes or 0))
        cat = category if category in self._by_category else "api"
        user = str(username or "anonymous")
        day = _day_key(now)
        with self._lock:
            self._total_bytes += n
            self._total_requests += 1
            self._by_category[cat] += n
            u = self._by_user.setdefault(user, {"bytes": 0, "requests": 0})
            u["bytes"] += n
            u["requests"] += 1
            self._by_day[day] = self._by_day.get(day, 0) + n
            # 最多保留最近 31 天，防止长跑后字典无限增长
            if len(self._by_day) > 31:
                for old_day in sorted(self._by_day)[:-31]:
                    self._by_day.pop(old_day, None)

    def snapshot(self, now=None):
        day = _day_key(now)
        with self._lock:
            today_bytes = self._by_day.get(day, 0)
            month_prefix = day[:7]  # YYYY-MM
            month_bytes = sum(v for k, v in self._by_day.items() if k.startswith(month_prefix))
            return {
                "started_at": self.started_at,
                "uptime_s": int(max(0.0, (time.time() if now is None else now) - self.started_at)),
                "total_bytes": self._total_bytes,
                "total_mb": round(self._total_bytes / (1024 * 1024), 3),
                "total_requests": self._total_requests,
                "today_bytes": today_bytes,
                "today_mb": round(today_bytes / (1024 * 1024), 3),
                "month_bytes": month_bytes,
                "month_mb": round(month_bytes / (1024 * 1024), 3),
                "budget_gb": round(self.monthly_budget_bytes / (1024 ** 3), 1),
                "month_pct": round((month_bytes * 100.0) / max(1, self.monthly_budget_bytes), 4),
                "by_category": dict(self._by_category),
                "by_user": {k: dict(v) for k, v in self._by_user.items()},
                "by_day": dict(sorted(self._by_day.items())),
            }
