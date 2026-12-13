# -*- coding: utf-8 -*-
"""WARNO 卡组解析、规则校验与实时编解码引擎（支持网页版可视化改卡组）。

严格校验游戏原生规则：
  1. 仅允许官方可玩师（playable=True 且 modded=0），防止把 Mod/战役师推崩客户端；
  2. 8 大类格子上限与逐格激活点（AP）消耗累加，总 AP 不超过师上限（通常 50 AP）；
  3. 单位必须属于该师可选卡池；
  4. 老练度（0 新兵 / 1 受训 / 2 老兵 / 3 精英）必须在该师 mult[xp] > 0 且算出数量 > 0；
  5. 若已导入 DivisionRules 扩展规则（max_cards / transports），同步校验单单位卡数上限与可选载具；
  6. 编码时动态计算 unitW 位宽，天然兼容未来游戏更新新增的高位单位 ID。
"""

import json
import os
import threading

import guardcore

CATEGORY_ORDER = (
    "Logistic", "Infantry", "Art", "Tanks", "Recons", "DCA", "Helis", "Planes"
)

CATEGORY_LABELS = {
    "Logistic": "后勤",
    "Infantry": "步兵",
    "Art": "火炮",
    "Tanks": "坦克",
    "Recons": "侦察",
    "DCA": "防空",
    "Helis": "直升机",
    "Planes": "飞机",
}

# 现代/游戏原生老练度 4 级（前端用 SVG 军衔杠渲染：横杠 / 下士 / 中士 / 上士）
VET_LABELS = {
    0: "新兵",
    1: "受训",
    2: "老兵",
    3: "精英",
}

COALITION_LABELS = {
    0: "北约",
    1: "华约",
}


def _load_json(path, default):
    try:
        with open(path, "r", encoding="utf-8") as f:
            return json.load(f)
    except Exception:
        return default


def calc_vet_qty(base_n, mult, xp):
    """按 WARNO 原生公式计算某老练度下的单卡单位数量。不可用返回 0。"""
    if base_n is None or not isinstance(mult, (list, tuple)):
        return 0
    if xp < 0 or xp >= len(mult):
        return 0
    m = float(mult[xp] or 0.0)
    if m <= 0.0:
        return 0
    return int(round(float(base_n) * m))


class DeckEngine(object):
    """线程安全、支持原子热重载的 WARNO 卡组规则引擎。"""

    def __init__(self, meta_dir=None):
        root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
        self.meta_dir = meta_dir or os.path.join(root, "meta")
        self._lock = threading.RLock()
        self.div_packs = {}      # str(div_id) -> dict
        self.div_meta = {}       # int(div_id) -> {"coal": int, "playable": bool}
        self.unit_names = {}     # int(uid) -> str
        self.unit_prices = {}    # int(uid) -> {"price": int, "cat": str}
        self.unit_desc = {}      # int(uid) -> descriptor str
        self.desc_to_uids = {}   # descriptor str -> [int(uid), ...]
        self.reload()

    def reload(self):
        with self._lock:
            self.div_packs = _load_json(os.path.join(self.meta_dir, "div_packs.json"), {}) or {}
            raw_dm = _load_json(os.path.join(self.meta_dir, "divisions_meta.json"), {}) or {}
            self.div_meta = {int(k): v for k, v in raw_dm.items() if str(k).isdigit()}
            raw_un = _load_json(os.path.join(self.meta_dir, "unit_names.json"), {}) or {}
            self.unit_names = {int(k): v for k, v in raw_un.items() if str(k).isdigit()}
            raw_up = _load_json(os.path.join(self.meta_dir, "unit_prices.json"), {}) or {}
            self.unit_prices = {int(k): v for k, v in raw_up.items() if str(k).isdigit()}
            raw_ud = _load_json(os.path.join(self.meta_dir, "unit_desc.json"), {}) or {}
            self.unit_desc = {int(k): v for k, v in raw_ud.items() if str(k).isdigit()}
            d2u = {}
            for uid, desc in self.unit_desc.items():
                d2u.setdefault(desc, []).append(uid)
            for lst in d2u.values():
                lst.sort()
            self.desc_to_uids = d2u

    def list_all_units(self):
        """列出全部单位精简信息（供卡组保安黑名单搜索）。"""
        with self._lock:
            out = []
            for uid, name in sorted(self.unit_names.items()):
                up = self.unit_prices.get(uid) or {}
                cat = up.get("cat") or ""
                out.append({
                    "id": uid,
                    "name": name,
                    "cat": cat,
                    "cat_label": CATEGORY_LABELS.get(cat, cat),
                    "price": up.get("price"),
                })
            return out

    def list_playable_divisions(self):
        """列出所有官方标准可玩师（用于实时改卡组时切换师）。"""
        with self._lock:
            out = []
            for div_id, dm in sorted(self.div_meta.items()):
                if not dm.get("playable"):
                    continue
                dp = self.div_packs.get(str(div_id)) or {}
                if not dp:
                    continue
                coal = dm.get("coal")
                out.append({
                    "id": div_id,
                    "name": dp.get("name") or ("Division #%d" % div_id),
                    "zh": dp.get("zh") or dp.get("name") or ("师 #%d" % div_id),
                    "country": dp.get("country") or "",
                    "coal": coal,
                    "coal_label": COALITION_LABELS.get(coal, "未知"),
                    "max_ap": int(dp.get("max") or 50),
                })
            return out

    def get_division_catalog(self, div_id):
        """返回某个师的完整规则与全部可选单位（含 8 大类格子 AP 与 4 级老练数量）。"""
        with self._lock:
            did = int(div_id)
            dp = self.div_packs.get(str(did))
            dm = self.div_meta.get(did) or {}
            if not dp:
                return None
            costs = dp.get("costs") or {}
            categories = []
            for cat in CATEGORY_ORDER:
                arr = list(costs.get(cat) or [])
                categories.append({
                    "key": cat,
                    "label": CATEGORY_LABELS.get(cat, cat),
                    "slot_costs": arr,
                    "max_slots": len(arr),
                })
            units = []
            for desc, pk in (dp.get("packs") or {}).items():
                uids = self.desc_to_uids.get(desc) or []
                if not uids:
                    continue
                base_n = pk.get("n")
                mult = pk.get("mult") or [1.0, 1.0, 1.0, 1.0]
                vet_counts = [calc_vet_qty(base_n, mult, xp) for xp in range(4)]
                for uid in uids:
                    up = self.unit_prices.get(uid) or {}
                    cat = up.get("cat") or ""
                    units.append({
                        "uid": uid,
                        "descriptor": desc,
                        "name": self.unit_names.get(uid) or desc,
                        "cat": cat,
                        "cat_label": CATEGORY_LABELS.get(cat, cat),
                        "price": up.get("price"),
                        "base_n": base_n,
                        "mult": mult,
                        "vet_counts": vet_counts,
                        "max_cards": pk.get("max_cards"),
                        "transports": pk.get("transports"),
                    })
            units.sort(key=lambda u: (
                CATEGORY_ORDER.index(u["cat"]) if u["cat"] in CATEGORY_ORDER else 99,
                u["price"] if u["price"] is not None else 9999,
                u["name"],
            ))
            coal = dm.get("coal")
            return {
                "id": did,
                "name": dp.get("name") or ("Division #%d" % did),
                "zh": dp.get("zh") or dp.get("name") or ("师 #%d" % did),
                "country": dp.get("country") or "",
                "coal": coal,
                "coal_label": COALITION_LABELS.get(coal, "未知"),
                "playable": bool(dm.get("playable")),
                "max_ap": int(dp.get("max") or 50),
                "categories": categories,
                "units": units,
            }

    def decode_deck(self, code, banned_ids=None):
        """解析卡组码并补齐全部游戏元数据（8 类格子、AP、老练度与数量、禁卡命中）。"""
        banned_set = set(banned_ids or ())
        try:
            parsed = guardcore.parse_deck(code)
        except Exception as e:
            return {"ok": False, "error": str(e)}

        with self._lock:
            did = parsed["division"]
            dp = self.div_packs.get(str(did)) or {}
            dm = self.div_meta.get(did) or {}
            packs = dp.get("packs") or {}
            costs = dp.get("costs") or {}
            max_ap = int(dp.get("max") or 50)

            cat_slots = {cat: 0 for cat in CATEGORY_ORDER}
            cat_ap = {cat: 0 for cat in CATEGORY_ORDER}
            cards_out = []
            hits = 0

            for idx, c in enumerate(parsed["cards"]):
                uid = c["uid"]
                tid = c["tid"]
                xp = c["xp"]
                desc = self.unit_desc.get(uid)
                up = self.unit_prices.get(uid) or {}
                cat = up.get("cat") or ""
                pk = packs.get(desc) if desc else None
                qty = calc_vet_qty(pk.get("n"), pk.get("mult"), xp) if pk else None

                slot_cost = 0
                if cat in cat_slots:
                    slot_idx = cat_slots[cat]
                    cat_slots[cat] += 1
                    arr = costs.get(cat) or []
                    if slot_idx < len(arr):
                        slot_cost = int(arr[slot_idx])
                        cat_ap[cat] += slot_cost

                t_up = self.unit_prices.get(tid) or {} if tid else {}
                hit_main = uid in banned_set
                hit_trans = bool(tid and tid in banned_set)
                if hit_main or hit_trans:
                    hits += 1

                cards_out.append({
                    "index": idx,
                    "uid": uid,
                    "descriptor": desc or "",
                    "name": self.unit_names.get(uid) or ("未知单位#%d" % uid),
                    "cat": cat,
                    "cat_label": CATEGORY_LABELS.get(cat, cat),
                    "price": up.get("price"),
                    "xp": xp,
                    "xp_label": VET_LABELS.get(xp, str(xp)),
                    "qty": qty,
                    "slot_cost": slot_cost,
                    "tid": tid,
                    "tname": self.unit_names.get(tid) if tid else "",
                    "tprice": t_up.get("price") if tid else None,
                    "hit": hit_main or hit_trans,
                    "hit_reason": "主单位被禁" if hit_main else ("捆绑载具被禁" if hit_trans else ""),
                })

            tail_data = (parsed.get("tail") or "").rstrip("0")
            coal = dm.get("coal")
            return {
                "ok": True,
                "code": code.strip(),
                "version": parsed["version"],
                "modded": parsed["modded"],
                "division": did,
                "div_name": dp.get("name") or ("Division #%d" % did),
                "div_zh": dp.get("zh") or dp.get("name") or ("师 #%d" % did),
                "country": dp.get("country") or "",
                "coal": coal,
                "coal_label": COALITION_LABELS.get(coal, "未知"),
                "playable": bool(dm.get("playable")) and not parsed["modded"],
                "complex_tail": tail_data not in ("", "00001"),
                "ap_used": sum(cat_ap.values()),
                "ap_max": max_ap,
                "cat_slots": cat_slots,
                "cat_ap": cat_ap,
                "hits": hits,
                "cards": cards_out,
            }

    def validate_and_encode(self, division, cards, version=3, modded=0, tail="000010"):
        """严格校验编辑后的卡组并编码为标准 WARNO v3 卡组码。"""
        errors = []
        try:
            did = int(division)
        except (TypeError, ValueError):
            return {"ok": False, "errors": ["师 ID 必须是整数"]}
        if modded:
            return {"ok": False, "errors": ["不支持编辑或推送 Mod 师卡组"]}
        if not isinstance(cards, list) or not cards:
            return {"ok": False, "errors": ["卡组不能为空，至少保留 1 张单位卡"]}

        with self._lock:
            dm = self.div_meta.get(did)
            dp = self.div_packs.get(str(did))
            if not dm or not dm.get("playable") or not dp:
                return {"ok": False, "errors": ["该师不是官方可玩师或缺少规则数据: #%d" % did]}

            packs = dp.get("packs") or {}
            costs = dp.get("costs") or {}
            max_ap = int(dp.get("max") or 50)

            cat_slots = {cat: 0 for cat in CATEGORY_ORDER}
            cat_ap = {cat: 0 for cat in CATEGORY_ORDER}
            per_desc_count = {}
            norm_cards = []
            max_id = 0

            for i, c in enumerate(cards):
                if not isinstance(c, dict):
                    errors.append("第 %d 张卡格式错误" % (i + 1))
                    continue
                try:
                    uid = int(c.get("uid"))
                    tid = int(c.get("tid") or 0)
                    xp = int(c.get("xp") or 0)
                except (TypeError, ValueError):
                    errors.append("第 %d 张卡 ID/老练度必须是整数" % (i + 1))
                    continue

                if uid <= 0 or uid not in self.unit_desc:
                    errors.append("第 %d 张卡存在未知单位 ID: %s" % (i + 1, uid))
                    continue
                if xp not in (0, 1, 2, 3):
                    errors.append("第 %d 张卡老练度越界（仅支持 0-3）: %s" % (i + 1, xp))
                    continue
                if tid < 0 or (tid > 0 and tid not in self.unit_names):
                    errors.append("第 %d 张卡载具 ID 无效: %s" % (i + 1, tid))
                    continue

                desc = self.unit_desc[uid]
                pk = packs.get(desc)
                if pk is None:
                    uname = self.unit_names.get(uid) or desc
                    errors.append("单位「%s」(#%d) 不属于该师的可选卡池" % (uname, uid))
                    continue

                qty = calc_vet_qty(pk.get("n"), pk.get("mult"), xp)
                if qty <= 0:
                    uname = self.unit_names.get(uid) or desc
                    errors.append("单位「%s」不支持老练度「%s」" % (uname, VET_LABELS.get(xp, xp)))
                    continue

                # 可选单单位最大卡数校验（由 DivisionRules 提取时填充）
                per_desc_count[desc] = per_desc_count.get(desc, 0) + 1
                max_cards = pk.get("max_cards")
                if isinstance(max_cards, int) and max_cards > 0 and per_desc_count[desc] > max_cards:
                    uname = self.unit_names.get(uid) or desc
                    errors.append("单位「%s」超出该师最多可带卡数（%d/%d）" % (
                        uname, per_desc_count[desc], max_cards))
                    continue

                # 可选载具白名单校验（若规则提供）
                allowed_t = pk.get("transports")
                if isinstance(allowed_t, list):
                    if tid not in allowed_t:
                        uname = self.unit_names.get(uid) or desc
                        errors.append("单位「%s」不能搭配载具 #%d" % (uname, tid))
                        continue

                cat = (self.unit_prices.get(uid) or {}).get("cat") or ""
                if cat in cat_slots:
                    arr = costs.get(cat) or []
                    slot_idx = cat_slots[cat]
                    if slot_idx >= len(arr):
                        errors.append("分类「%s」超出该师格子上限（最多 %d 格）" % (
                            CATEGORY_LABELS.get(cat, cat), len(arr)))
                        continue
                    cat_slots[cat] += 1
                    cat_ap[cat] += int(arr[slot_idx])

                max_id = max(max_id, uid, tid)
                norm_cards.append({"xp": xp, "uid": uid, "tid": tid})

            total_ap = sum(cat_ap.values())
            if total_ap > max_ap:
                errors.append("激活点超限：%d / %d AP" % (total_ap, max_ap))

            if errors:
                return {
                    "ok": False,
                    "errors": errors,
                    "ap_used": total_ap,
                    "ap_max": max_ap,
                    "cat_slots": cat_slots,
                    "cat_ap": cat_ap,
                }

            unit_w = max(11, max_id.bit_length())
            code = guardcore.serialize_deck({
                "version": int(version),
                "modded": 0,
                "division": did,
                "cards": norm_cards,
                "xpW": 2,
                "unitW": unit_w,
                "tail": tail,
            })
            return {
                "ok": True,
                "deck_code": code,
                "division": did,
                "ap_used": total_ap,
                "ap_max": max_ap,
                "cat_slots": cat_slots,
                "cat_ap": cat_ap,
                "card_count": len(norm_cards),
            }
