# -*- coding: utf-8 -*-
"""21 项游戏设置的规格。

来源：界面截图 + 服务器上的 variables.ini + 实测验证（2026-09-20 在 10 号房跑过一轮）。
凡是「实测」标注的，都是我去日志里逐条对过账的。

⚠ 改设置有破坏性：实测改错会让房间强制中断、玩家游戏崩溃、房间需要手动重置。
   所以这里的 min/max 必须严格校验，一次只改一项。
"""

TEXT, INT, ENUM = "text", "int", "enum"

FIELDS = [
    dict(var="ServerName", label="服务器名称", kind=TEXT,
         hint="游戏大厅显示的服务器名"),
    dict(var="Password", label="服务器密码", kind=TEXT, secret=True,
         hint="留空表示不设置密码"),
    dict(var="NbMaxPlayer", label="最大玩家数", kind=INT, lo=1, hi=20,
         hint="最大 20"),
    dict(var="NbMinPlayer", label="开局最小人数", kind=INT, lo=1, hi=20,
         hint="不能高于最大玩家数"),
    dict(var="MaxTeamSize", label="单队最大人数", kind=INT, lo=1, hi=20,
         hint="每队最大玩家数（实测这项改动曾导致房间中断，谨慎改）", risky=True),
    dict(var="DeltaMaxTeamSize", label="队伍人数差上限", kind=INT, lo=0, hi=20,
         hint="默认 10（实测同上，谨慎改）", risky=True),
    dict(var="GameType", label="阵营设置", kind=ENUM, options=[
        (0, "NATO vs PACT"), (1, "NATO vs NATO"),
        (2, "PACT vs PACT"), (3, "PACT vs NATO")],
         hint="实测 0~3 全部有效"),
    dict(var="CombatRule", label="游戏模式", kind=ENUM, options=[
        (1, "Destruction 摧毁"), (2, "Conquest 征服")],
         hint="实测 1、2 有效；服务器是 2，游戏里显示的就是“征服”"),
    dict(var="InitMoney", label="初始资金", kind=INT, lo=0, hi=100000,
         hint="默认 750"),
    dict(var="IncomeRate", label="收入倍率", kind=ENUM, options=[
        (0, "None 无"), (1, "Very low 极低"), (2, "Low 低"),
        (3, "Normal 正常"), (4, "High 高"), (5, "Very high 极高")],
         hint="实测 0~5 全部有效；2 = Low，游戏里显示 X0.75"),
    dict(var="Upkeep", label="维护费百分比", kind=INT, lo=0, hi=100,
         hint="默认 0，禁用维护费"),
    dict(var="TimeLimit", label="时间限制", kind=INT, lo=0, hi=86400,
         hint="0 表示无限，默认 1200（秒）"),
    dict(var="ScoreLimit", label="胜利分数", kind=INT, lo=0, hi=100000,
         hint="默认 2000"),
    dict(var="WarmupCountdown", label="开局倒计时", kind=INT, lo=10, hi=600,
         hint="至少 10（秒）"),
    dict(var="LoadingTimeMax", label="最大加载时间", kind=INT, lo=60, hi=3600,
         hint="至少 60（秒）。实测 70 有效；写 30 会被服务器钳到 120"),
    dict(var="DeploiementTimeMax", label="部署阶段时间", kind=INT, lo=10, hi=3600,
         hint="至少 10（秒）"),
    dict(var="DebriefingTimeMax", label="结算阶段时间", kind=INT, lo=0, hi=3600,
         hint="结算最大时长（秒）"),
    dict(var="AllowObservers", label="允许观察者", kind=ENUM, options=[
        (1, "允许"), (0, "禁止")], hint=""),
    dict(var="ObserverDelay", label="观察者延迟", kind=INT, lo=0, hi=3600,
         hint="默认 120（秒）"),
    dict(var="MapRotationType", label="地图轮换", kind=ENUM, options=[
        (0, "关闭轮换，使用 Map"), (1, "按顺序轮换"), (2, "随机轮换")],
         hint="实测 0~2 全部有效"),
    dict(var="InverseSpawnPoints", label="交换出生点", kind=ENUM, options=[
        (0, "不交换"), (1, "交换")], hint=""),
]

BY_VAR = {f["var"]: f for f in FIELDS}

# 各个下拉框的「值 -> 显示文字」，方便别处查
ENUM_LABEL = {f["var"]: dict(f.get("options") or []) for f in FIELDS if f["kind"] == ENUM}


def coerce(field, value):
    """把界面上的值转成要发出去的命令参数，顺便校验。返回 (文本, 错误)。"""
    kind = field["kind"]
    if kind == TEXT:
        v = str(value)
        if "\n" in v or "\r" in v:
            return None, "不能包含换行"
        if field["var"] == "ServerName" and not v.strip():
            return None, "服务器名称不能为空"
        return v, ""
    if kind == INT:
        try:
            n = int(str(value).strip())
        except (TypeError, ValueError):
            return None, "必须是整数"
        if n < field["lo"] or n > field["hi"]:
            return None, "必须在 %d ~ %d 之间" % (field["lo"], field["hi"])
        return str(n), ""
    if kind == ENUM:
        try:
            n = int(value)
        except (TypeError, ValueError):
            return None, "必须是数字"
        if n not in ENUM_LABEL.get(field["var"], {}):
            return None, "不是有效选项"
        return str(n), ""
    return None, "未知控件类型"
