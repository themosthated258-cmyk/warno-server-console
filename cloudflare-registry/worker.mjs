/**
 * WARNO 公益社区玩家速查库 Cloudflare Worker
 *
 * 隐私与安全红线：
 * 1. 仅接收并存储 5 项公开字段：eugnet_id / steam64 / player_name / site_alias / last_seen_at；
 *    绝不存储玩家 IP、绝不存储卡组码、绝不存储服主私有房间名或管理凭据。
 * 2. 零硬编码共享密钥：每台分发版首次启用时通过 /v1/register 领取独立随机 node_id + node_token，
 *    服务端仅存 token 的 SHA-256 哈希。
 * 3. 按 (eugnet_id, node_id) 分片隔离，任何节点无法篡改其他节点记录；查询返回多服交叉印证。
 * 4. 支持 ADMIN_SECRET（Cloudflare Secret Binding）常数时间鉴权，一键吊销恶意节点并清除其脏数据。
 */

const MAX_BODY_BYTES = 64 * 1024;
const MAX_BATCH_ITEMS = 50;
const MAX_DAILY_NODE_ITEMS = 2000;
const MAX_DAILY_REG_PER_IP = 8;
const MAX_LOOKUPS_RESULTS = 20;
const VERSION = "1.0.0";

const EUGNET_RE = /^\d{1,20}$/;
const STEAM64_RE = /^7656\d{13}$/;

function jsonResp(status, data, extraHeaders = {}) {
  return new Response(JSON.stringify(data), {
    status,
    headers: {
      "Content-Type": "application/json; charset=utf-8",
      "Cache-Control": "no-store",
      "X-Registry-Version": VERSION,
      ...extraHeaders,
    },
  });
}

function randomHex(bytes) {
  const arr = new Uint8Array(bytes);
  crypto.getRandomValues(arr);
  return Array.from(arr, (b) => b.toString(16).padStart(2, "0")).join("");
}

async function sha256Hex(input) {
  const data = new TextEncoder().encode(input);
  const digest = await crypto.subtle.digest("SHA-256", data);
  return Array.from(new Uint8Array(digest), (b) =>
    b.toString(16).padStart(2, "0")
  ).join("");
}

/** 常数时间字符串比较（基于 SHA-256 哈希 + 逐字节异或，避免时间侧信道） */
async function timingSafeEqualStr(a, b) {
  if (typeof a !== "string" || typeof b !== "string" || !a || !b) {
    return false;
  }
  const enc = new TextEncoder();
  const [ha, hb] = await Promise.all([
    crypto.subtle.digest("SHA-256", enc.encode(a)),
    crypto.subtle.digest("SHA-256", enc.encode(b)),
  ]);
  const ua = new Uint8Array(ha);
  const ub = new Uint8Array(hb);
  let diff = 0;
  for (let i = 0; i < ua.length; i += 1) {
    diff |= ua[i] ^ ub[i];
  }
  return diff === 0;
}

/** 带严格上限读取 JSON 请求体（防超大包打爆 Worker 内存） */
async function readBoundedJson(request, maxBytes = MAX_BODY_BYTES) {
  const cl = Number(request.headers.get("content-length") || "0");
  if (Number.isFinite(cl) && cl > maxBytes) {
    return { error: "请求体过大", status: 413 };
  }
  const reader = request.body?.getReader();
  if (!reader) {
    return { data: {} };
  }
  const chunks = [];
  let total = 0;
  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    total += value.byteLength;
    if (total > maxBytes) {
      await reader.cancel().catch(() => {});
      return { error: "请求体超过上限", status: 413 };
    }
    chunks.push(value);
  }
  const merged = new Uint8Array(total);
  let offset = 0;
  for (const c of chunks) {
    merged.set(c, offset);
    offset += c.byteLength;
  }
  if (total === 0) return { data: {} };
  try {
    const parsed = JSON.parse(new TextDecoder().decode(merged));
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return { error: "请求体必须是 JSON 对象", status: 400 };
    }
    return { data: parsed };
  } catch {
    return { error: "JSON 解析失败", status: 400 };
  }
}

function sanitizeText(raw, maxLen) {
  if (typeof raw !== "string") return "";
  return raw
    .replace(/[\u0000-\u001f\u007f]/g, "")
    .trim()
    .slice(0, maxLen);
}

function utcDayStr(nowSec) {
  return new Date(nowSec * 1000).toISOString().slice(0, 10);
}

function defaultAlias(nodeId) {
  const suffix = String(nodeId || "").replace(/^nd_/, "").slice(0, 4) || "0000";
  return `服主#${suffix}`;
}

async function authenticateNode(request, env) {
  const auth = request.headers.get("authorization") || "";
  const m = auth.match(/^Bearer\s+([A-Za-z0-9_-]{20,128})$/);
  if (!m) {
    return { error: "缺少有效的节点凭据", status: 401 };
  }
  const tokenHash = await sha256Hex(m[1]);
  const node = await env.DB.prepare(
    "SELECT node_id, site_alias, sync_day, sync_count_day, revoked FROM nodes WHERE token_hash = ?1"
  )
    .bind(tokenHash)
    .first();
  if (!node) {
    return { error: "节点凭据无效", status: 401 };
  }
  if (Number(node.revoked) !== 0) {
    return { error: "该节点已被社区管理员吊销", status: 403 };
  }
  return { node };
}

async function handleHealth(env) {
  const nowSec = Math.floor(Date.now() / 1000);
  try {
    await env.DB.prepare("SELECT 1 AS ok").first();
    return jsonResp(200, {
      ok: true,
      service: "warno-player-registry",
      version: VERSION,
      time: nowSec,
    });
  } catch (err) {
    console.error(JSON.stringify({ event: "health_d1_error", error: String(err) }));
    return jsonResp(503, { ok: false, error: "database unavailable" });
  }
}

async function handleRegister(request, env) {
  const clientHeader = sanitizeText(request.headers.get("x-warno-client") || "", 64);
  if (!clientHeader || !clientHeader.startsWith("warno-web/")) {
    return jsonResp(400, { ok: false, error: "缺少有效的 X-Warno-Client 客户端标识" });
  }
  const parsed = await readBoundedJson(request, 8 * 1024);
  if (parsed.error) return jsonResp(parsed.status, { ok: false, error: parsed.error });

  const nowSec = Math.floor(Date.now() / 1000);
  const day = utcDayStr(nowSec);
  if (!env.RATE_SALT) {
    return jsonResp(503, { ok: false, error: "服务端限流盐未配置" });
  }
  const rawIp =
    request.headers.get("cf-connecting-ip") ||
    request.headers.get("x-forwarded-for")?.split(",")[0]?.trim() ||
    "unknown";
  // 仅用于当天的强随机盐单向哈希限流桶，不保存任何原始 IP，1 天后自动清理
  const ipDayHash = await sha256Hex(`reg:${day}:${rawIp}:${env.RATE_SALT}`);
  const existingRate = await env.DB.prepare(
    "SELECT count FROM reg_rate_limits WHERE ip_day_hash = ?1"
  )
    .bind(ipDayHash)
    .first();
  if (existingRate && Number(existingRate.count) >= MAX_DAILY_REG_PER_IP) {
    return jsonResp(429, { ok: false, error: "今日注册过于频繁，请明天再试" });
  }

  const nodeId = `nd_${randomHex(8)}`;
  const nodeToken = `wt_${randomHex(24)}`;
  const tokenHash = await sha256Hex(nodeToken);
  const siteAlias = sanitizeText(parsed.data.site_alias, 48) || defaultAlias(nodeId);

  await env.DB.batch([
    env.DB.prepare(
      `INSERT INTO nodes (node_id, token_hash, site_alias, client_version, created_at, last_sync_at, sync_day, sync_count_day, revoked)
       VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, 0, 0)`
    ).bind(nodeId, tokenHash, siteAlias, clientHeader, nowSec, day),
    env.DB.prepare(
      `INSERT INTO reg_rate_limits (ip_day_hash, count, updated_at)
       VALUES (?1, 1, ?2)
       ON CONFLICT(ip_day_hash) DO UPDATE SET count = count + 1, updated_at = excluded.updated_at`
    ).bind(ipDayHash, nowSec),
    env.DB.prepare("DELETE FROM reg_rate_limits WHERE updated_at < ?1").bind(
      nowSec - 86400
    ),
  ]);

  return jsonResp(201, {
    ok: true,
    node_id: nodeId,
    node_token: nodeToken,
    site_alias: siteAlias,
  });
}

async function handleSync(request, env) {
  const auth = await authenticateNode(request, env);
  if (auth.error) return jsonResp(auth.status, { ok: false, error: auth.error });

  const parsed = await readBoundedJson(request, MAX_BODY_BYTES);
  if (parsed.error) return jsonResp(parsed.status, { ok: false, error: parsed.error });

  const items = Array.isArray(parsed.data.items) ? parsed.data.items : null;
  if (!items) {
    return jsonResp(400, { ok: false, error: "items 必须是数组" });
  }
  if (items.length === 0) {
    return jsonResp(200, { ok: true, accepted: 0, skipped: 0 });
  }
  if (items.length > MAX_BATCH_ITEMS) {
    return jsonResp(400, {
      ok: false,
      error: `单次同步最多 ${MAX_BATCH_ITEMS} 条`,
    });
  }

  const nowSec = Math.floor(Date.now() / 1000);
  const day = utcDayStr(nowSec);
  const usedToday = auth.node.sync_day === day ? Number(auth.node.sync_count_day) : 0;
  if (usedToday + items.length > MAX_DAILY_NODE_ITEMS) {
    return jsonResp(429, {
      ok: false,
      error: "今日节点同步额度已满，将于次日 UTC 0 点自动重置",
    });
  }

  const nodeId = String(auth.node.node_id);
  const reqAlias =
    sanitizeText(parsed.data.site_alias, 48) ||
    sanitizeText(auth.node.site_alias, 48) ||
    defaultAlias(nodeId);
  const clientVer = sanitizeText(request.headers.get("x-warno-client") || "", 64);

  const stmts = [];
  let accepted = 0;
  let skipped = 0;
  const minSeen = nowSec - 90 * 86400;
  const maxSeen = nowSec + 300;

  for (const raw of items) {
    if (!raw || typeof raw !== "object") {
      skipped += 1;
      continue;
    }
    const eugnetId = sanitizeText(String(raw.eugnet_id ?? ""), 20);
    if (!EUGNET_RE.test(eugnetId)) {
      skipped += 1;
      continue;
    }
    const steamRaw = sanitizeText(String(raw.steam64 ?? ""), 20);
    const steam64 = STEAM64_RE.test(steamRaw) ? steamRaw : "";
    const playerName = sanitizeText(String(raw.name ?? ""), 64);
    let seenAt = Number(raw.last_seen_at);
    if (!Number.isFinite(seenAt) || seenAt <= 0) seenAt = nowSec;
    seenAt = Math.floor(Math.min(maxSeen, Math.max(minSeen, seenAt)));

    // 严格仅写入 5 项公开字段，丢弃任何 IP/卡组等多余属性
    stmts.push(
      env.DB.prepare(
        `INSERT INTO observations (eugnet_id, node_id, steam64, player_name, site_alias, last_seen_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(eugnet_id, node_id) DO UPDATE SET
           steam64 = CASE WHEN excluded.steam64 != '' THEN excluded.steam64 ELSE observations.steam64 END,
           player_name = CASE WHEN excluded.player_name != '' THEN excluded.player_name ELSE observations.player_name END,
           site_alias = excluded.site_alias,
           last_seen_at = MAX(observations.last_seen_at, excluded.last_seen_at),
           updated_at = excluded.updated_at`
      ).bind(eugnetId, nodeId, steam64, playerName, reqAlias, seenAt, nowSec)
    );
    accepted += 1;
  }

  stmts.push(
    env.DB.prepare(
      `UPDATE nodes
       SET site_alias = ?1,
           client_version = CASE WHEN ?2 != '' THEN ?2 ELSE client_version END,
           last_sync_at = ?3,
           sync_day = ?4,
           sync_count_day = ?5
       WHERE node_id = ?6`
    ).bind(reqAlias, clientVer, nowSec, day, usedToday + accepted, nodeId)
  );

  await env.DB.batch(stmts);
  return jsonResp(200, {
    ok: true,
    accepted,
    skipped,
    site_alias: reqAlias,
  });
}

async function handleLookup(request, env, url) {
  const auth = await authenticateNode(request, env);
  if (auth.error) return jsonResp(auth.status, { ok: false, error: auth.error });

  const eugnetId = sanitizeText(url.searchParams.get("eugnet_id") || "", 20);
  const steam64 = sanitizeText(url.searchParams.get("steam64") || "", 20);

  if (!eugnetId && !steam64) {
    return jsonResp(400, { ok: false, error: "请提供 eugnet_id 或 steam64" });
  }
  if (eugnetId && !EUGNET_RE.test(eugnetId)) {
    return jsonResp(400, { ok: false, error: "eugnet_id 格式不合法" });
  }
  if (steam64 && !STEAM64_RE.test(steam64)) {
    return jsonResp(400, { ok: false, error: "steam64 格式不合法" });
  }

  const sql = eugnetId
    ? `SELECT o.eugnet_id, o.node_id, o.steam64, o.player_name, o.site_alias, o.last_seen_at
       FROM observations o
       INNER JOIN nodes n ON n.node_id = o.node_id AND n.revoked = 0
       WHERE o.eugnet_id = ?1
       ORDER BY o.last_seen_at DESC
       LIMIT 100`
    : `SELECT o.eugnet_id, o.node_id, o.steam64, o.player_name, o.site_alias, o.last_seen_at
       FROM observations o
       INNER JOIN nodes n ON n.node_id = o.node_id AND n.revoked = 0
       WHERE o.steam64 = ?1
       ORDER BY o.last_seen_at DESC
       LIMIT 100`;
  const bindVal = eugnetId || steam64;
  const { results = [] } = await env.DB.prepare(sql).bind(bindVal).all();

  const distinctNodes = new Set();
  const steamMap = new Map();
  const eugnetMap = new Map();
  const aliasSet = new Set();
  const sightings = [];

  for (const row of results) {
    distinctNodes.add(row.node_id);
    if (row.player_name) aliasSet.add(row.player_name);
    if (row.steam64) {
      const prev = steamMap.get(row.steam64) || {
        steam64: row.steam64,
        servers_count: 0,
        last_seen_at: 0,
      };
      prev.servers_count += 1;
      prev.last_seen_at = Math.max(prev.last_seen_at, Number(row.last_seen_at || 0));
      steamMap.set(row.steam64, prev);
    }
    if (row.eugnet_id) {
      const prev = eugnetMap.get(row.eugnet_id) || {
        eugnet_id: row.eugnet_id,
        servers_count: 0,
        last_seen_at: 0,
      };
      prev.servers_count += 1;
      prev.last_seen_at = Math.max(prev.last_seen_at, Number(row.last_seen_at || 0));
      eugnetMap.set(row.eugnet_id, prev);
    }
    if (sightings.length < MAX_LOOKUPS_RESULTS) {
      sightings.push({
        eugnet_id: row.eugnet_id,
        steam64: row.steam64 || "",
        name: row.player_name || "",
        site_alias: row.site_alias || defaultAlias(row.node_id),
        last_seen_at: Number(row.last_seen_at || 0),
      });
    }
  }

  const steam64_candidates = Array.from(steamMap.values()).sort(
    (a, b) => b.servers_count - a.servers_count || b.last_seen_at - a.last_seen_at
  );
  const eugnet_candidates = Array.from(eugnetMap.values()).sort(
    (a, b) => b.servers_count - a.servers_count || b.last_seen_at - a.last_seen_at
  );

  return jsonResp(200, {
    ok: true,
    found: results.length > 0,
    query: { eugnet_id: eugnetId || null, steam64: steam64 || null },
    server_count: distinctNodes.size,
    steam64_candidates,
    eugnet_candidates,
    aliases: Array.from(aliasSet).slice(0, 20),
    sightings,
  });
}

async function handleAdminRevoke(request, env) {
  if (!env.ADMIN_SECRET) {
    return jsonResp(503, { ok: false, error: "管理员密钥未配置" });
  }
  const provided = request.headers.get("x-admin-secret") || "";
  if (!(await timingSafeEqualStr(provided, String(env.ADMIN_SECRET)))) {
    return jsonResp(403, { ok: false, error: "管理员鉴权失败" });
  }
  const parsed = await readBoundedJson(request, 8 * 1024);
  if (parsed.error) return jsonResp(parsed.status, { ok: false, error: parsed.error });

  const nodeId = sanitizeText(String(parsed.data.node_id || ""), 40);
  if (!nodeId) {
    return jsonResp(400, { ok: false, error: "缺少 node_id" });
  }
  const reason = sanitizeText(String(parsed.data.reason || "admin_revoked"), 120);
  const purge = parsed.data.purge !== false;

  const stmts = [
    env.DB.prepare("UPDATE nodes SET revoked = 1, revoke_reason = ?1 WHERE node_id = ?2").bind(
      reason,
      nodeId
    ),
  ];
  if (purge) {
    stmts.push(env.DB.prepare("DELETE FROM observations WHERE node_id = ?1").bind(nodeId));
  }
  await env.DB.batch(stmts);
  return jsonResp(200, { ok: true, node_id: nodeId, revoked: true, purged: purge });
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    const path = url.pathname;
    const method = request.method.toUpperCase();

    try {
      if (method === "GET" && (path === "/v1/health" || path === "/health")) {
        return await handleHealth(env);
      }
      if (method === "POST" && path === "/v1/register") {
        return await handleRegister(request, env);
      }
      if (method === "POST" && path === "/v1/sync") {
        return await handleSync(request, env);
      }
      if (method === "GET" && path === "/v1/lookup") {
        return await handleLookup(request, env, url);
      }
      if (method === "POST" && path === "/v1/admin/revoke") {
        return await handleAdminRevoke(request, env);
      }
      return jsonResp(404, { ok: false, error: "not found" });
    } catch (err) {
      console.error(
        JSON.stringify({
          event: "unhandled_worker_error",
          method,
          path,
          error: String(err),
        })
      );
      return jsonResp(500, { ok: false, error: "internal error" });
    }
  },
};
