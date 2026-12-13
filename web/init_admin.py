# -*- coding: utf-8 -*-
"""初始化或重置 WARNO 网页版超级管理员账号（密码绝不写进源码或 Git）。

用法：
  python web/init_admin.py --db data/warno_web.db
  （按提示依次为默认两位超级管理员 2779304136 / 273200529 设置口令）

  或指定单个账号：
  python web/init_admin.py --db data/warno_web.db --user 2779304136 --name 主管理员 --reset
"""

import argparse
import getpass
import os
import sys

_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if _ROOT not in sys.path:
    sys.path.insert(0, _ROOT)

from web.auth_db import AuthDB

DEFAULT_SUPERADMINS = (
    ("2779304136", "主管理员"),
    ("273200529", "合伙人"),
)


def _prompt_password(username):
    while True:
        p1 = getpass.getpass("请为超级管理员 %s 输入密码（至少 6 位）: " % username)
        p2 = getpass.getpass("请再次输入确认: ")
        if p1 != p2:
            print("两次输入不一致，请重试。")
            continue
        if len(p1) < 6:
            print("密码长度不能少于 6 位，请重试。")
            continue
        return p1


def main(argv=None):
    ap = argparse.ArgumentParser(description="初始化 WARNO 网页版超级管理员账号")
    ap.add_argument("--db", default=os.path.join(_ROOT, "data", "warno_web.db"),
                    help="SQLite 数据库路径（默认 data/warno_web.db）")
    ap.add_argument("--user", default="", help="只初始化/重置指定用户名")
    ap.add_argument("--name", default="", help="显示名称")
    ap.add_argument("--reset", action="store_true", help="账号已存在时重置密码")
    args = ap.parse_args(argv)

    db = AuthDB(args.db)
    try:
        targets = [(args.user, args.name or args.user)] if args.user else list(DEFAULT_SUPERADMINS)
        for uname, dname in targets:
            existing = db.get_user(uname)
            if existing and not args.reset:
                print("[跳过] 超级管理员 %s 已存在（如需改密请加 --reset）" % uname)
                continue
            pw = _prompt_password(uname)
            if existing:
                db.update_user(uname, password=pw, role="superadmin", enabled=True)
                print("[完成] 已重置超级管理员 %s 的密码并吊销旧会话" % uname)
            else:
                db.create_user(uname, pw, role="superadmin", display_name=dname, created_by="init_admin")
                print("[完成] 已创建超级管理员 %s（%s）" % (uname, dname))
    finally:
        db.close()


if __name__ == "__main__":
    main()
