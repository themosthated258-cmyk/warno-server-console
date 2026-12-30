-- WARNO 公益社区玩家速查库 D1 表结构（仅 5 项公开字段，零 IP、零卡组码、按节点分片防污染）

CREATE TABLE IF NOT EXISTS nodes (
  node_id TEXT PRIMARY KEY,
  token_hash TEXT NOT NULL UNIQUE,
  site_alias TEXT NOT NULL DEFAULT '',
  client_version TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL,
  last_sync_at INTEGER NOT NULL DEFAULT 0,
  sync_day TEXT NOT NULL DEFAULT '',
  sync_count_day INTEGER NOT NULL DEFAULT 0,
  revoked INTEGER NOT NULL DEFAULT 0,
  revoke_reason TEXT NOT NULL DEFAULT ''
);

CREATE TABLE IF NOT EXISTS observations (
  eugnet_id TEXT NOT NULL,
  node_id TEXT NOT NULL,
  steam64 TEXT NOT NULL DEFAULT '',
  player_name TEXT NOT NULL DEFAULT '',
  site_alias TEXT NOT NULL DEFAULT '',
  last_seen_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  PRIMARY KEY (eugnet_id, node_id)
);

CREATE INDEX IF NOT EXISTS idx_obs_steam64 ON observations (steam64) WHERE steam64 != '';
CREATE INDEX IF NOT EXISTS idx_obs_node ON observations (node_id);
CREATE INDEX IF NOT EXISTS idx_obs_seen ON observations (last_seen_at DESC);

CREATE TABLE IF NOT EXISTS reg_rate_limits (
  ip_day_hash TEXT PRIMARY KEY,
  count INTEGER NOT NULL DEFAULT 0,
  updated_at INTEGER NOT NULL
);
