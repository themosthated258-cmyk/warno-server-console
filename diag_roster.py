# -*- coding: utf-8 -*-
"""名单诊断：只读。连真实采集器拉 3 轮，记录每个有动静的房间"采集器给了什么、程序算出了什么"。
不打印任何密码/token。结果写到 tests 目录下的 _名单诊断.txt。"""
import io, os, sys, time, traceback, re
ROOT = os.path.dirname(os.path.abspath(__file__))
os.chdir(ROOT); sys.path.insert(0, ROOT)
out = io.StringIO()
def say(*a):
    s = " ".join(str(x) for x in a); print(s, flush=True); out.write(s + "\n")
say("名单诊断开始", time.strftime("%Y-%m-%d %H:%M:%S"))
try:
    import backend as B
    c = B.Controller(start_threads=False)
    say("站点:", [(s["id"], s.get("name")) for s in c.site_list], "当前站点:", c.site_id)
    for sid in [s["id"] for s in c.site_list]:
        c.site_id = sid
        s = c.site(sid)
        agent = c._agent_for(sid)
        say("\n==========", sid, s.get("name"))
        try:
            t0 = time.time(); summ = agent.summary(); say("摘要耗时 %.2fs，房间数 %d" % (time.time() - t0, len(summ)))
        except Exception as e:
            say("摘要失败:", repr(e)); continue
        for rnd in range(3):
            try:
                t0 = time.time(); c.poll_once(); say("-- 第 %d 轮 poll_once 耗时 %.2fs" % (rnd + 1, time.time() - t0))
            except Exception:
                say("poll_once 抛异常:\n" + traceback.format_exc())
            time.sleep(1)
        alerts = c.cache[sid].get("alerts") or []
        say("告警(最近 8 条):", [a.get("text") if isinstance(a, dict) else a for a in alerts[-8:]])
        for name, meta in sorted(summ.items()):
            rk = B.room_key_of(name)
            busy = (meta.get("online_count") or meta.get("players_count"))
            players = [p for p in c.cache[sid]["players"].values() if p.get("room") == rk]
            online = [p for p in players if p.get("online")]
            if not busy and not online and "Hanover 8" not in (meta.get("server_name") or ""):
                continue
            say("\n  房间", rk, name, "|", (meta.get("server_name") or "")[:40])
            say("    摘要 online_count=%s players_count(日志)=%s 来源=%s log_ok=%s 阶段=%s" % (
                meta.get("online_count"), meta.get("players_count"), meta.get("online_source"),
                meta.get("log_ok"), meta.get("game_phase_label")))
            try:
                st = c._room_agent_for(sid, rk, name).room(name)
                say("    房间状态 online_source=%s rcon_at=%s (距今 %s 秒) roster_mismatches=%s" % (
                    st.get("online_source"), st.get("rcon_at"),
                    int(time.time() - float(st.get("rcon_at") or 0)) if st.get("rcon_at") else "-",
                    st.get("roster_mismatches")))
                say("    采集器在线名单:", [(p.get("id"), p.get("name")) for p in st.get("online_players", [])])
            except Exception as e:
                say("    房间状态失败:", repr(e))
            try:
                lines = c._room_agent_for(sid, rk + "#log", name).raw_log(name, lines=400).get("lines", [])
                ev = [l for l in lines if re.search(r"Client added in session|Disconnecting client|display_all_clients", l.get("line", ""))]
                say("    最近 400 行里 进/出/点名 共 %d 条（最后 12 条）:" % len(ev))
                for l in ev[-12:]:
                    say("      %s  %s" % (time.strftime("%H:%M:%S", time.localtime(float(l.get("at") or 0))), l.get("line", "")[:110]))
            except Exception as e:
                say("    日志失败:", repr(e))
            say("    程序算出的在线:", [(p.get("id"), p.get("name"), "join_at=%s" % p.get("join_at"), "leave_at=%s" % p.get("leave_at")) for p in online])
            say("    程序记录但判为离线(最近 5 个):", [(p.get("id"), p.get("name"), p.get("join_at"), p.get("leave_at")) for p in players if not p.get("online")][-5:])
    c.stop()
except Exception:
    say("诊断脚本本身出错:\n" + traceback.format_exc())
path = os.path.join(ROOT, "tests", "_名单诊断.txt")
open(path, "w", encoding="utf-8").write(out.getvalue())
say("\n诊断完成，结果已保存。可以关掉这个窗口了。")
