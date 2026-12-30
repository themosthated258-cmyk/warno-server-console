import test from "node:test";
import assert from "node:assert/strict";
import worker from "./worker.mjs";

/**
 * 轻量内存模拟 D1，用于脱离网络验证 Worker 路由、鉴权、分片防污染、交叉印证与管理员吊销清除。
 */
function createMockD1() {
  const nodes = new Map();
  const observations = new Map(); // key: `${eugnet_id}|${node_id}`
  const regLimits = new Map();

  function exec(sql, params) {
    const s = sql.replace(/\s+/g, " ").trim();
    if (s.startsWith("SELECT 1")) return { results: [{ ok: 1 }] };
    if (s.startsWith("SELECT count FROM reg_rate_limits")) {
      const row = regLimits.get(params[0]);
      return { results: row ? [row] : [] };
    }
    if (s.startsWith("INSERT INTO nodes")) {
      const [node_id, token_hash, site_alias, client_version, created_at, sync_day] = params;
      nodes.set(node_id, {
        node_id,
        token_hash,
        site_alias,
        client_version,
        created_at,
        last_sync_at: 0,
        sync_day,
        sync_count_day: 0,
        revoked: 0,
        revoke_reason: "",
      });
      return { results: [] };
    }
    if (s.startsWith("INSERT INTO reg_rate_limits")) {
      const prev = regLimits.get(params[0]) || { count: 0, updated_at: 0 };
      regLimits.set(params[0], { count: prev.count + 1, updated_at: params[1] });
      return { results: [] };
    }
    if (s.startsWith("DELETE FROM reg_rate_limits")) {
      return { results: [] };
    }
    if (s.startsWith("SELECT node_id, site_alias, sync_day, sync_count_day, revoked FROM nodes")) {
      for (const n of nodes.values()) {
        if (n.token_hash === params[0]) return { results: [n] };
      }
      return { results: [] };
    }
    if (s.startsWith("INSERT INTO observations")) {
      const [eugnet_id, node_id, steam64, player_name, site_alias, last_seen_at, updated_at] =
        params;
      const k = `${eugnet_id}|${node_id}`;
      const prev = observations.get(k);
      observations.set(k, {
        eugnet_id,
        node_id,
        steam64: steam64 || prev?.steam64 || "",
        player_name: player_name || prev?.player_name || "",
        site_alias,
        last_seen_at: prev ? Math.max(prev.last_seen_at, last_seen_at) : last_seen_at,
        updated_at,
      });
      return { results: [] };
    }
    if (s.startsWith("UPDATE nodes SET site_alias")) {
      const [site_alias, client_ver, last_sync_at, sync_day, sync_count_day, node_id] = params;
      const n = nodes.get(node_id);
      if (n) {
        n.site_alias = site_alias;
        if (client_ver) n.client_version = client_ver;
        n.last_sync_at = last_sync_at;
        n.sync_day = sync_day;
        n.sync_count_day = sync_count_day;
      }
      return { results: [] };
    }
    if (s.startsWith("SELECT o.eugnet_id, o.node_id")) {
      const isEugnet = s.includes("WHERE o.eugnet_id = ?1");
      const val = params[0];
      const out = [];
      for (const obs of observations.values()) {
        const n = nodes.get(obs.node_id);
        if (!n || n.revoked !== 0) continue;
        if (isEugnet ? obs.eugnet_id === val : obs.steam64 === val) {
          out.push({ ...obs });
        }
      }
      out.sort((a, b) => b.last_seen_at - a.last_seen_at);
      return { results: out };
    }
    if (s.startsWith("UPDATE nodes SET revoked = 1")) {
      const n = nodes.get(params[1]);
      if (n) {
        n.revoked = 1;
        n.revoke_reason = params[0];
      }
      return { results: [] };
    }
    if (s.startsWith("DELETE FROM observations WHERE node_id")) {
      for (const [k, v] of observations.entries()) {
        if (v.node_id === params[0]) observations.delete(k);
      }
      return { results: [] };
    }
    throw new Error(`Unexpected SQL in mock D1: ${s}`);
  }

  return {
    prepare(sql) {
      let bound = [];
      return {
        bind(...args) {
          bound = args;
          return this;
        },
        async first() {
          const r = exec(sql, bound);
          return r.results[0] || null;
        },
        async all() {
          return exec(sql, bound);
        },
        _exec() {
          return exec(sql, bound);
        },
      };
    },
    async batch(stmts) {
      return stmts.map((st) => st._exec());
    },
  };
}

test("register, partitioned sync, cross-server corroboration, and admin revoke purge", async () => {
  const env = {
    DB: createMockD1(),
    ADMIN_SECRET: "test-secret-0123456789",
    RATE_SALT: "test-random-salt-9876543210",
  };
  const base = "https://warno-player-registry.example.workers.dev";

  // 1) Health check
  const hRes = await worker.fetch(new Request(`${base}/v1/health`), env);
  assert.equal(hRes.status, 200);
  const hBody = await hRes.json();
  assert.equal(hBody.ok, true);

  // 2) Two independent servers register
  const r1 = await (
    await worker.fetch(
      new Request(`${base}/v1/register`, {
        method: "POST",
        headers: { "X-Warno-Client": "warno-web/0.8.1-beta.1", "CF-Connecting-IP": "1.1.1.1" },
        body: JSON.stringify({ site_alias: "北方战区" }),
      }),
      env
    )
  ).json();
  assert.equal(r1.ok, true);
  assert.ok(r1.node_id.startsWith("nd_"));

  const r2 = await (
    await worker.fetch(
      new Request(`${base}/v1/register`, {
        method: "POST",
        headers: { "X-Warno-Client": "warno-web/0.8.1-beta.1", "CF-Connecting-IP": "2.2.2.2" },
        body: JSON.stringify({ site_alias: "南方战区" }),
      }),
      env
    )
  ).json();
  assert.equal(r2.ok, true);

  const now = Math.floor(Date.now() / 1000);
  // 3) Both servers report EugNet 9001 with matching Steam64 (extra IP/deck fields must be ignored)
  const s1 = await worker.fetch(
    new Request(`${base}/v1/sync`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${r1.node_token}`,
        "X-Warno-Client": "warno-web/0.8.1-beta.1",
      },
      body: JSON.stringify({
        site_alias: "北方战区",
        items: [
          {
            eugnet_id: "9001",
            steam64: "76561198000000001",
            name: "Alpha",
            last_seen_at: now - 60,
            ip: "10.0.0.99",
            deck: "SECRET_DECK_SHOULD_BE_DROPPED",
          },
        ],
      }),
    }),
    env
  );
  assert.equal(s1.status, 200);

  const s2 = await worker.fetch(
    new Request(`${base}/v1/sync`, {
      method: "POST",
      headers: { Authorization: `Bearer ${r2.node_token}` },
      body: JSON.stringify({
        site_alias: "南方战区",
        items: [
          {
            eugnet_id: "9001",
            steam64: "76561198000000001",
            name: "Alpha-Alt",
            last_seen_at: now - 10,
          },
        ],
      }),
    }),
    env
  );
  assert.equal(s2.status, 200);

  // 4) Lookup shows 2 servers corroboration, zero IP/deck fields
  const l1 = await (
    await worker.fetch(
      new Request(`${base}/v1/lookup?eugnet_id=9001`, {
        headers: { Authorization: `Bearer ${r1.node_token}` },
      }),
      env
    )
  ).json();
  assert.equal(l1.ok, true);
  assert.equal(l1.server_count, 2);
  assert.equal(l1.steam64_candidates[0].steam64, "76561198000000001");
  assert.equal(l1.steam64_candidates[0].servers_count, 2);
  assert.equal("ip" in l1.sightings[0], false);
  assert.equal("deck" in l1.sightings[0], false);

  // 5) Admin revoke r2 -> purges r2's data and blocks r2 future syncs
  const badAdmin = await worker.fetch(
    new Request(`${base}/v1/admin/revoke`, {
      method: "POST",
      headers: { "X-Admin-Secret": "wrong-secret" },
      body: JSON.stringify({ node_id: r2.node_id }),
    }),
    env
  );
  assert.equal(badAdmin.status, 403);

  const okAdmin = await worker.fetch(
    new Request(`${base}/v1/admin/revoke`, {
      method: "POST",
      headers: { "X-Admin-Secret": env.ADMIN_SECRET },
      body: JSON.stringify({ node_id: r2.node_id, reason: "spam" }),
    }),
    env
  );
  assert.equal(okAdmin.status, 200);

  const l2 = await (
    await worker.fetch(
      new Request(`${base}/v1/lookup?eugnet_id=9001`, {
        headers: { Authorization: `Bearer ${r1.node_token}` },
      }),
      env
    )
  ).json();
  assert.equal(l2.server_count, 1);

  const s2Blocked = await worker.fetch(
    new Request(`${base}/v1/sync`, {
      method: "POST",
      headers: { Authorization: `Bearer ${r2.node_token}` },
      body: JSON.stringify({ items: [{ eugnet_id: "9002", name: "X" }] }),
    }),
    env
  );
  assert.equal(s2Blocked.status, 403);
});
