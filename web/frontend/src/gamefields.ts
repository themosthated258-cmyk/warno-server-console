export interface GameFieldSpec {
  var: string;
  label: string;
  kind: "text" | "int" | "enum";
  lo?: number;
  hi?: number;
  options?: Array<[number, string]>;
  hint: string;
  risky?: boolean;
  secret?: boolean;
  defaultVal: string | number;
}

export const GAME_FIELDS: GameFieldSpec[] = [
  { var: "ServerName", label: "服务器名称", kind: "text", hint: "游戏大厅显示的房间名称（禁止包含方括号 [ 或 ]；网页修改仅当前局生效，重启房间后恢复为 variables.ini 初始值）", defaultVal: "" },
  { var: "Password", label: "服务器密码", kind: "text", hint: "明文显示，留空代表取消房密（仅 RCON setsvar 生效）", defaultVal: "" },
  { var: "NbMaxPlayer", label: "最大玩家数", kind: "int", lo: 1, hi: 20, hint: "1 ~ 20 人", defaultVal: 20 },
  { var: "NbMinPlayer", label: "开局最小人数", kind: "int", lo: 1, hi: 20, hint: "不能高于最大玩家数", defaultVal: 2 },
  { var: "MaxTeamSize", label: "单队最大人数", kind: "int", lo: 1, hi: 20, hint: "实测高风险项，修改可能中断房间，请谨慎", risky: true, defaultVal: 10 },
  { var: "DeltaMaxTeamSize", label: "队伍人数差上限", kind: "int", lo: 0, hi: 20, hint: "实测高风险项，默认 10，请谨慎", risky: true, defaultVal: 10 },
  {
    var: "GameType",
    label: "阵营对抗模式",
    kind: "enum",
    options: [
      [0, "0 - NATO vs PACT"],
      [1, "1 - NATO vs NATO"],
      [2, "2 - PACT vs PACT"],
      [3, "3 - PACT vs NATO"],
    ],
    hint: "实测 0~3 全部有效",
    defaultVal: 0,
  },
  {
    var: "CombatRule",
    label: "游戏规则模式",
    kind: "enum",
    options: [
      [1, "1 - Destruction 摧毁"],
      [2, "2 - Conquest 征服"],
    ],
    hint: "常用 2（征服模式）",
    defaultVal: 2,
  },
  { var: "InitMoney", label: "初始资金", kind: "int", lo: 0, hi: 100000, hint: "默认 750", defaultVal: 750 },
  {
    var: "IncomeRate",
    label: "收入倍率",
    kind: "enum",
    options: [
      [0, "0 - 无收入 (x0 · +0分)"],
      [1, "1 - 极低 (x0.5 · +130分)"],
      [2, "2 - 低 (x0.75 · +195分)"],
      [3, "3 - 正常 (x1.0 · +260分)"],
      [4, "4 - 高 (x1.25 · +325分)"],
      [5, "5 - 极高 (x1.5 · +390分)"],
    ],
    hint: "原生征服基准 260×倍率/跳（60s；10人房 66s/跳、20人房 78s/跳）",
    defaultVal: 3,
  },
  { var: "Upkeep", label: "维护费百分比", kind: "int", lo: 0, hi: 100, hint: "默认 0（禁用维护费）", defaultVal: 0 },
  { var: "TimeLimit", label: "对局时长限制 (秒)", kind: "int", lo: 0, hi: 86400, hint: "0 表示无限制，默认 1200", defaultVal: 1200 },
  { var: "ScoreLimit", label: "胜利目标分数", kind: "int", lo: 0, hi: 100000, hint: "默认 2000", defaultVal: 2000 },
  { var: "WarmupCountdown", label: "开局倒计时 (秒)", kind: "int", lo: 10, hi: 600, hint: "至少 10 秒", defaultVal: 10 },
  { var: "LoadingTimeMax", label: "最大加载时间 (秒)", kind: "int", lo: 60, hi: 3600, hint: "至少 60 秒；低于 60 秒会被服务器直接拒绝（invalid value）并保持原值或默认 120 秒", defaultVal: 120 },
  { var: "DeploiementTimeMax", label: "部署阶段时间 (秒)", kind: "int", lo: 10, hi: 3600, hint: "至少 10 秒", defaultVal: 90 },
  { var: "DebriefingTimeMax", label: "结算阶段时间 (秒)", kind: "int", lo: 0, hi: 3600, hint: "结算最大停留时长", defaultVal: 60 },
  {
    var: "AllowObservers",
    label: "允许观战",
    kind: "enum",
    options: [
      [1, "1 - 允许"],
      [0, "0 - 禁止"],
    ],
    hint: "",
    defaultVal: 1,
  },
  { var: "ObserverDelay", label: "观战延迟 (秒)", kind: "int", lo: 0, hi: 3600, hint: "默认 120 秒", defaultVal: 120 },
  {
    var: "MapRotationType",
    label: "地图轮换模式",
    kind: "enum",
    options: [
      [0, "0 - 关闭轮换（固定当前图）"],
      [1, "1 - 按顺序轮换"],
      [2, "2 - 随机轮换"],
    ],
    hint: "实测 0~2 全部有效",
    defaultVal: 1,
  },
  {
    var: "InverseSpawnPoints",
    label: "交换出生点",
    kind: "enum",
    options: [
      [0, "0 - 地图默认阵营出生点"],
      [1, "1 - 永久固定反转"],
    ],
    hint: "0 = 地图默认阵营出生点；1 = 永久固定反转（不会每局自动轮换，且会跳过 MustRandomizeStartingPoints 随机出生点）",
    defaultVal: 0,
  },
  {
    var: "MustRandomizeStartingPoints",
    label: "每局随机出生点",
    kind: "enum",
    options: [
      [0, "0 - 关闭"],
      [1, "1 - 开启（每局随机）"],
    ],
    hint: "必须配合 InverseSpawnPoints = 0 生效；若 InverseSpawnPoints = 1，服务端会直接跳过每局随机出生点",
    defaultVal: 0,
  },
];
