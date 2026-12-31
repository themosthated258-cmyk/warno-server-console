<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import {
  AlertTriangle,
  ArrowLeft,
  Check,
  ChevronDown,
  ChevronRight,
  ClipboardPaste,
  Copy,
  History,
  Lock,
  LockOpen,
  Plus,
  RefreshCw,
  RotateCcw,
  Search,
  Send,
  ShieldAlert,
  Trash2,
  Unlock,
  Wrench,
  X,
} from "lucide-vue-next";
import { api } from "../api";
import { useAppState } from "../composables/useAppState";
import type {
  DecodedDeck,
  DeckPinItem,
  DivisionCatalog,
  DivisionUnit,
  Player,
  PlayerDeckHistoryItem,
} from "../types";
import SteamAvatar from "./SteamAvatar.vue";
import UnitThumb from "./UnitThumb.vue";
import VetIcon from "./VetIcon.vue";

interface DraftCard {
  key: number;
  uid: number;
  tid: number;
  xp: 0 | 1 | 2 | 3;
}

const props = defineProps<{
  room: string;
  player: Player | null;
}>();

const emit = defineEmits<{
  (e: "close"): void;
}>();

const { state, rooms, divisions, can, toast, confirmDialog, askConfirm, textOnly, ensureAllUnits, allUnits, effectiveImageBaseUrl, handleImageError } = useAppState();

const CATEGORY_ORDER = ["Logistic", "Infantry", "Art", "Tanks", "Recons", "DCA", "Helis", "Planes"] as const;
const CATEGORY_LABELS: Record<string, string> = {
  Logistic: "后勤",
  Infantry: "步兵",
  Art: "火炮",
  Tanks: "坦克",
  Recons: "侦察",
  DCA: "防空",
  Helis: "直升机",
  Planes: "飞机",
};
const CATEGORY_DOTS: Record<string, string> = {
  Logistic: "#64748b",
  Infantry: "#16a34a",
  Art: "#d97706",
  Tanks: "#dc2626",
  Recons: "#0284c7",
  DCA: "#7c3aed",
  Helis: "#ea580c",
  Planes: "#2563eb",
};

const loading = ref(false);
const refreshing = ref(false);
const loadError = ref("");
const rawCode = ref("");
const decoded = ref<DecodedDeck | null>(null);
const catalog = ref<DivisionCatalog | null>(null);
const bannedSet = ref<Set<number>>(new Set());
const copied = ref(false);

const draftDivision = ref<number>(0);
const draftCards = ref<DraftCard[]>([]);
const dirty = ref(false);
const divImgFailed = ref(false);
let cardKeySeq = 1;

const selectedCardKey = ref<number | null>(null);
const replaceSearch = ref("");
const showReplaceList = ref(false);

const pickerCategory = ref<string | null>(null);
const pickerSlotCost = ref<number>(0);
const pickerSearch = ref("");
const pickerPendingUnit = ref<DivisionUnit | null>(null);
const pickerPendingXp = ref<0 | 1 | 2 | 3>(0);

const validating = ref(false);
const pushing = ref(false);
const previewCode = ref("");
const editErrors = ref<string[]>([]);

const showPasteModal = ref(false);
const pasteInput = ref("");
const pasteBusy = ref(false);
const pasteError = ref("");

const remoteDeckChangedNotice = ref(false);
const lastLoadedSig = ref("");
let pendingDeckSig = "";
const toolsMenuOpen = ref(false);
const pushMenuOpen = ref(false);
const toolsMenuRef = ref<HTMLElement | null>(null);
const pushMenuRef = ref<HTMLElement | null>(null);
const pushUnverifiedCode = ref("");
const showHistoryModal = ref(false);
const historyLoading = ref(false);
const historyItems = ref<PlayerDeckHistoryItem[]>([]);

const dataVersion = computed(() => state.value.data_version || "v1");
const canEdit = computed(() => can("deck_edit", props.room));
const canLockAlliance = computed(
  () => can("moderate", props.room) || can("deck_edit", props.room)
);
watch(
  () => [draftDivision.value, dataVersion.value, effectiveImageBaseUrl.value],
  () => {
    divImgFailed.value = false;
  }
);

function onDivImgError(ev: Event) {
  if (!handleImageError(ev)) {
    divImgFailed.value = true;
  }
}

const unitNameById = computed(() => {
  const m = new Map<number, { name: string; price: number | null }>();
  if (decoded.value?.cards) {
    for (const c of decoded.value.cards) {
      if (c.uid && c.name) m.set(c.uid, { name: c.name, price: c.price });
      if (c.tid && c.tname) m.set(c.tid, { name: c.tname, price: c.tprice });
    }
  }
  for (const u of allUnits.value) m.set(u.id, { name: u.name, price: u.price });
  if (catalog.value) {
    for (const u of catalog.value.units) m.set(u.uid, { name: u.name, price: u.price });
  }
  return m;
});

const bannedDraftCount = computed(
  () =>
    draftCards.value.filter(
      (c) => bannedSet.value.has(c.uid) || (c.tid > 0 && bannedSet.value.has(c.tid))
    ).length
);

function removeAllBannedCards() {
  const before = draftCards.value.length;
  draftCards.value = draftCards.value.filter(
    (c) => !bannedSet.value.has(c.uid) && !(c.tid > 0 && bannedSet.value.has(c.tid))
  );
  const removed = before - draftCards.value.length;
  if (removed > 0) {
    if (
      selectedCardKey.value != null &&
      !draftCards.value.some((c) => c.key === selectedCardKey.value)
    ) {
      selectedCardKey.value = null;
    }
    dirty.value = true;
    previewCode.value = "";
    editErrors.value = [];
    toast(`已一键移除 ${removed} 张命中本房禁限黑名单的卡片`, "success");
  }
}

const catalogUnitMap = computed(() => {
  const m = new Map<number, DivisionUnit>();
  for (const u of catalog.value?.units || []) m.set(u.uid, u);
  return m;
});

const categoryRuleMap = computed(() => {
  const m = new Map<string, { label: string; slot_costs: number[]; max_slots: number }>();
  for (const c of catalog.value?.categories || []) m.set(c.key, c);
  return m;
});

const gridData = computed(() => {
  const byCat: Record<string, Array<DraftCard & { unit?: DivisionUnit; slotCost: number; qty: number }>> =
    Object.fromEntries(CATEGORY_ORDER.map((c) => [c, []]));
  const catSlots: Record<string, number> = Object.fromEntries(CATEGORY_ORDER.map((c) => [c, 0]));
  const catAp: Record<string, number> = Object.fromEntries(CATEGORY_ORDER.map((c) => [c, 0]));
  const descCounts: Record<string, number> = {};

  for (const c of draftCards.value) {
    const u = catalogUnitMap.value.get(c.uid);
    const cat = u?.cat || "";
    if (u) descCounts[u.descriptor] = (descCounts[u.descriptor] || 0) + 1;
    let slotCost = 0;
    if (cat in catSlots) {
      const idx = catSlots[cat];
      catSlots[cat] += 1;
      const costs = categoryRuleMap.value.get(cat)?.slot_costs || [];
      if (idx < costs.length) {
        slotCost = costs[idx];
        catAp[cat] += slotCost;
      }
    }
    const qty = u ? u.vet_counts[c.xp] || 0 : 0;
    if (cat in byCat) {
      byCat[cat].push({ ...c, unit: u, slotCost, qty });
    }
  }
  const apUsed = Object.values(catAp).reduce((a, b) => a + b, 0);
  const apMax = catalog.value?.max_ap || decoded.value?.ap_max || 50;
  return { byCat, catSlots, catAp, descCounts, apUsed, apMax };
});

const apPct = computed(() =>
  Math.min(100, Math.round((gridData.value.apUsed / Math.max(1, gridData.value.apMax)) * 100))
);

function unitUsedCount(u: DivisionUnit): number {
  return gridData.value.descCounts[u.descriptor] || 0;
}

function isUnitAtCap(u: DivisionUnit, excludeDescriptor?: string): boolean {
  return Boolean(
    u.max_cards &&
      u.max_cards > 0 &&
      unitUsedCount(u) >= u.max_cards &&
      u.descriptor !== excludeDescriptor
  );
}

function isSlotOverAp(cost: number): boolean {
  return gridData.value.apUsed + cost > gridData.value.apMax;
}

const selectedCard = computed(() => {
  if (selectedCardKey.value == null) return null;
  const card = draftCards.value.find((c) => c.key === selectedCardKey.value);
  if (!card) return null;
  const unit = catalogUnitMap.value.get(card.uid);
  return { card, unit };
});

const sameCategoryUnits = computed(() => {
  const cat = selectedCard.value?.unit?.cat;
  if (!cat || !catalog.value) return [];
  const q = replaceSearch.value.trim().toLowerCase();
  const excludeDesc = selectedCard.value?.unit?.descriptor;
  return catalog.value.units
    .filter((u) => u.cat === cat && (!q || u.name.toLowerCase().includes(q) || String(u.uid).includes(q)))
    .sort((a, b) => Number(isUnitAtCap(a, excludeDesc)) - Number(isUnitAtCap(b, excludeDesc)));
});

const pickerUnits = computed(() => {
  if (!pickerCategory.value || !catalog.value) return [];
  const q = pickerSearch.value.trim().toLowerCase();
  return catalog.value.units
    .filter(
      (u) =>
        u.cat === pickerCategory.value &&
        (!q || u.name.toLowerCase().includes(q) || String(u.uid).includes(q))
    )
    .sort((a, b) => Number(isUnitAtCap(a)) - Number(isUnitAtCap(b)));
});

function emptySlotCosts(cat: string): number[] {
  const rule = categoryRuleMap.value.get(cat);
  if (!rule) return [];
  const used = gridData.value.catSlots[cat] || 0;
  return rule.slot_costs.slice(used);
}

// 按「数据版本:师 ID」缓存师单位池，打开/切换同师秒出，数据热更后自动失效
const divisionCatalogCache = new Map<string, DivisionCatalog>();

let loadDeckSeq = 0;
let lastLoadedTargetKey = "";

/** 依据最新 bannedSet 本地重算 decoded.hits 与每张卡的命中标记（保持原对象结构不重建 DOM） */
function refreshDecodedHitsFromBanned() {
  const dec = decoded.value;
  if (!dec) return;
  let hits = 0;
  for (const c of dec.cards) {
    const hitMain = bannedSet.value.has(c.uid);
    const hitTrans = c.tid > 0 && bannedSet.value.has(c.tid);
    const hit = hitMain || hitTrans;
    c.hit = hit;
    c.hit_reason = hitMain ? "主单位被禁" : hitTrans ? "捆绑载具被禁" : "";
    if (hit) hits += 1;
  }
  dec.hits = hits;
}

/** 结束推送/加载/锁定后，补拉忙碌期间被 watch 跳过的 deck_sig 变更 */
function flushPendingDeckSig() {
  const sig = pendingDeckSig;
  if (!sig) return;
  if (pushing.value || loading.value || refreshing.value || pinning.value) return;
  if (!props.player) {
    pendingDeckSig = "";
    return;
  }
  if (sig === lastLoadedSig.value) {
    pendingDeckSig = "";
    return;
  }
  pendingDeckSig = "";
  if (dirty.value) {
    remoteDeckChangedNotice.value = true;
    return;
  }
  void loadPlayerDeck({ retryOnEmpty: false, silent: true });
}

async function loadPlayerDeck(opts: { retryOnEmpty?: boolean; silent?: boolean } = {}) {
  if (!props.player) return;
  const seq = ++loadDeckSeq;
  const targetRoom = props.room;
  const targetPid = props.player.id;
  const targetKey = `${targetRoom}::${targetPid}`;
  const startSig = props.player.deck_sig || "";
  const isSilent =
    opts.silent === true ||
    (opts.silent !== false &&
      targetKey === lastLoadedTargetKey &&
      Boolean(decoded.value && catalog.value));
  loadError.value = "";
  if (isSilent) {
    refreshing.value = true;
  } else {
    loading.value = true;
    selectedCardKey.value = null;
    closeSlotPicker();
    editErrors.value = [];
    previewCode.value = "";
    dirty.value = false;
  }
  remoteDeckChangedNotice.value = false;
  // 全量单位表放后台静默预载，绝不阻塞首屏打开卡组
  void ensureAllUnits().catch(() => {});
  let succeeded = false;
  try {
    const deckRes = await api.getPlayerDeck(targetRoom, targetPid);
    if (seq !== loadDeckSeq || props.room !== targetRoom || props.player?.id !== targetPid) {
      return;
    }
    let guardObj = deckRes.guard ?? (await api.getGuard(targetRoom).catch(() => null));
    if (seq !== loadDeckSeq || props.room !== targetRoom || props.player?.id !== targetPid) {
      return;
    }
    const sameTarget = targetKey === lastLoadedTargetKey;
    const bannedIds: number[] = guardObj
      ? (guardObj.banned || []).map((b: any) => b.id)
      : sameTarget
        ? Array.from(bannedSet.value)
        : [];
    if (!guardObj) {
      toast(
        sameTarget
          ? "拉取本房禁限列表失败，已暂留上次禁卡标记"
          : "拉取本房禁限列表失败，当前暂无法显示禁卡标记，请稍后重试",
        "error"
      );
    }
    const nextCode = deckRes.deck_code || "";
    // 同一套卡组且页面已就绪：原地更新禁卡集合与指纹，零 DOM 重建、零闪烁
    if (
      isSilent &&
      nextCode &&
      nextCode === rawCode.value &&
      decoded.value &&
      catalog.value &&
      !dirty.value
    ) {
      bannedSet.value = new Set(bannedIds);
      refreshDecodedHitsFromBanned();
      lastLoadedSig.value = startSig;
      lastLoadedTargetKey = targetKey;
      remoteDeckChangedNotice.value = false;
      succeeded = true;
      return;
    }
    if (!nextCode) {
      bannedSet.value = new Set(bannedIds);
      rawCode.value = "";
      decoded.value = null;
      catalog.value = null;
      draftCards.value = [];
      dirty.value = false;
      lastLoadedSig.value = startSig;
      lastLoadedTargetKey = targetKey;
      remoteDeckChangedNotice.value = false;
      succeeded = true;
      // BUG-036：玩家刚进房/刚推送时日志可能只回显了空包，按 1.2s / 2.5s 最多静默重拉 2 次
      if (opts.retryOnEmpty !== false && props.player) {
        scheduleEmptyRetry();
      }
      return;
    }
    emptyRetryCount.value = 0;
    const dec =
      deckRes.deck && deckRes.deck.ok
        ? deckRes.deck
        : await api.decodeDeck(nextCode, bannedIds);
    if (seq !== loadDeckSeq || props.room !== targetRoom || props.player?.id !== targetPid) {
      return;
    }
    const cacheKey = `${dataVersion.value}:${dec.division}`;
    let nextCatalog: DivisionCatalog | null = null;
    if (deckRes.catalog && deckRes.catalog.id === dec.division) {
      divisionCatalogCache.set(cacheKey, deckRes.catalog);
      nextCatalog = deckRes.catalog;
    } else if (divisionCatalogCache.has(cacheKey)) {
      nextCatalog = divisionCatalogCache.get(cacheKey)!;
    } else {
      try {
        const catRes = await api.divisionCatalog(dec.division);
        if (seq !== loadDeckSeq || props.room !== targetRoom || props.player?.id !== targetPid) {
          return;
        }
        divisionCatalogCache.set(cacheKey, catRes.division);
        nextCatalog = catRes.division;
      } catch {
        nextCatalog = null;
      }
    }
    // 全部数据就绪后在同一同步帧原子切换，杜绝中间白屏与高度塌陷闪烁
    bannedSet.value = new Set(bannedIds);
    rawCode.value = nextCode;
    decoded.value = dec;
    catalog.value = nextCatalog;
    selectedCardKey.value = null;
    closeSlotPicker();
    syncDraftFromDecoded(dec);
    lastLoadedSig.value = startSig;
    lastLoadedTargetKey = targetKey;
    remoteDeckChangedNotice.value = false;
    succeeded = true;
  } catch (e: any) {
    if (seq === loadDeckSeq) {
      if (!isSilent) {
        loadError.value = e?.message || "读取玩家卡组失败";
      }
      toast(e?.message || "读取玩家卡组失败", "error");
    }
  } finally {
    if (seq === loadDeckSeq) {
      loading.value = false;
      refreshing.value = false;
      // 若在加载期间玩家刚好又切了卡组（deck_sig 已变），立即补拉一次，绝不漏刷
      const latestSig = props.player?.deck_sig || "";
      if (
        succeeded &&
        props.room === targetRoom &&
        props.player?.id === targetPid &&
        latestSig &&
        latestSig !== startSig &&
        latestSig !== lastLoadedSig.value &&
        !pushing.value &&
        !pinning.value
      ) {
        if (dirty.value) {
          remoteDeckChangedNotice.value = true;
        } else {
          if (pendingDeckSig === latestSig) pendingDeckSig = "";
          void loadPlayerDeck({ retryOnEmpty: false, silent: true });
        }
      }
      flushPendingDeckSig();
    }
  }
}

// ---- BUG-036：空卡组自恢复（最多 2 次：1200ms、2500ms） ----
const emptyRetryCount = ref(0);
let emptyRetryTimer: ReturnType<typeof setTimeout> | null = null;

function clearEmptyRetry() {
  if (emptyRetryTimer) {
    clearTimeout(emptyRetryTimer);
    emptyRetryTimer = null;
  }
}

function scheduleEmptyRetry() {
  if (emptyRetryCount.value >= 2 || emptyRetryTimer) return;
  const delay = emptyRetryCount.value === 0 ? 1200 : 2500;
  emptyRetryCount.value += 1;
  emptyRetryTimer = setTimeout(() => {
    emptyRetryTimer = null;
    // 只在仍是同一名玩家、没有报错且仍为空时重拉，避免覆盖用户已经编辑出的内容
    if (props.player && !rawCode.value && !loadError.value) {
      loadPlayerDeck({ retryOnEmpty: true });
    }
  }, delay);
}

function syncDraftFromDecoded(dec: DecodedDeck) {
  draftDivision.value = dec.division;
  draftCards.value = dec.cards.map((c) => ({
    key: cardKeySeq++,
    uid: c.uid,
    tid: c.tid || 0,
    xp: c.xp,
  }));
  dirty.value = false;
  previewCode.value = "";
  editErrors.value = [];
}

function resetDraft() {
  if (decoded.value) {
    syncDraftFromDecoded(decoded.value);
    selectedCardKey.value = null;
    closeSlotPicker();
    toast("已还原为玩家当前线上卡组", "info");
  }
}

async function onSwitchDivision(newDivId: number, selectEl?: HTMLSelectElement) {
  if (newDivId === draftDivision.value) return;
  if (
    draftCards.value.length > 0 &&
    !(await askConfirm({
      title: "切换师将清空当前卡槽",
      message: "确定切换到新师并加载该师全部格子与单位池吗？当前未推送的改动将被清空。",
      confirmText: "确认切换",
      danger: true,
    }))
  ) {
    if (selectEl) selectEl.value = String(draftDivision.value ?? "");
    return;
  }
  loading.value = true;
  selectedCardKey.value = null;
  closeSlotPicker();
  try {
    const cacheKey = `${dataVersion.value}:${newDivId}`;
    const cached = divisionCatalogCache.get(cacheKey);
    if (cached) {
      catalog.value = cached;
    } else {
      const res = await api.divisionCatalog(newDivId);
      divisionCatalogCache.set(cacheKey, res.division);
      catalog.value = res.division;
    }
    draftDivision.value = newDivId;
    draftCards.value = [];
    dirty.value = true;
    previewCode.value = "";
    editErrors.value = [];
  } catch (e: any) {
    if (selectEl) selectEl.value = String(draftDivision.value ?? "");
    toast(e?.message || "加载师规则失败", "error");
  } finally {
    loading.value = false;
  }
}

function openCardEditor(key: number) {
  if (!canEdit.value) return;
  selectedCardKey.value = key;
  showReplaceList.value = false;
  replaceSearch.value = "";
}

function openSlotPicker(cat: string, cost: number) {
  if (!canEdit.value || isSlotOverAp(cost)) return;
  pickerCategory.value = cat;
  pickerSlotCost.value = cost;
  pickerSearch.value = "";
  pickerPendingUnit.value = null;
}

function closeSlotPicker() {
  pickerCategory.value = null;
  pickerPendingUnit.value = null;
}

function requiresTransportChoice(u: DivisionUnit): boolean {
  return Array.isArray(u.transports) && u.transports.length > 1 && !u.transports.includes(0);
}

function transportTotalPrice(unitPrice: number | null | undefined, tid: number): number | null {
  const tPrice = unitNameById.value.get(tid)?.price;
  if (typeof unitPrice === "number" && typeof tPrice === "number") {
    return unitPrice + tPrice;
  }
  return null;
}

function setCardXp(xp: 0 | 1 | 2 | 3) {
  if (!selectedCard.value) return;
  selectedCard.value.card.xp = xp;
  dirty.value = true;
  previewCode.value = "";
}

function setCardTid(tid: number) {
  if (!selectedCard.value) return;
  selectedCard.value.card.tid = tid;
  dirty.value = true;
  previewCode.value = "";
}

function replaceSelectedUnit(u: DivisionUnit) {
  if (!selectedCard.value) return;
  if (isUnitAtCap(u, selectedCard.value.unit?.descriptor)) {
    toast(`「${u.name}」已达该师最大可带卡数 (${u.max_cards})`, "error");
    return;
  }
  const firstXp = ([0, 1, 2, 3] as const).find((x) => u.vet_counts[x] > 0);
  if (firstXp === undefined) return;
  let tid = 0;
  if (Array.isArray(u.transports) && u.transports.length > 0) {
    tid = u.transports.includes(0) ? 0 : u.transports[0];
  }
  selectedCard.value.card.uid = u.uid;
  selectedCard.value.card.xp = firstXp;
  selectedCard.value.card.tid = tid;
  dirty.value = true;
  previewCode.value = "";
  showReplaceList.value = false;
}

function deleteCardByKey(key: number) {
  draftCards.value = draftCards.value.filter((c) => c.key !== key);
  if (selectedCardKey.value === key) selectedCardKey.value = null;
  dirty.value = true;
  previewCode.value = "";
}

function deleteSelectedCard() {
  if (selectedCardKey.value == null) return;
  deleteCardByKey(selectedCardKey.value);
}

function validateUnitAddition(u: DivisionUnit): (0 | 1 | 2 | 3) | null {
  const firstValidXp = ([0, 1, 2, 3] as const).find((x) => u.vet_counts[x] > 0);
  if (firstValidXp === undefined) {
    toast(`「${u.name}」当前没有可用老练度`, "error");
    return null;
  }
  if (isUnitAtCap(u)) {
    toast(`「${u.name}」已达该师最大可带卡数 (${u.max_cards})`, "error");
    return null;
  }
  const rule = categoryRuleMap.value.get(u.cat);
  const usedSlots = gridData.value.catSlots[u.cat] || 0;
  if (rule && usedSlots >= rule.max_slots) {
    toast(`分类「${rule.label}」格子已满`, "error");
    return null;
  }
  const nextCost = rule?.slot_costs[usedSlots] ?? 0;
  if (gridData.value.apUsed + nextCost > gridData.value.apMax) {
    toast(`激活点不足（需要 +${nextCost} AP，上限 ${gridData.value.apMax}）`, "error");
    return null;
  }
  return firstValidXp;
}

function commitAddUnit(u: DivisionUnit, tid: number, xp: 0 | 1 | 2 | 3) {
  draftCards.value.push({
    key: cardKeySeq++,
    uid: u.uid,
    tid,
    xp,
  });
  dirty.value = true;
  previewCode.value = "";
  editErrors.value = [];
  closeSlotPicker();
}

function addUnitIntoSlot(u: DivisionUnit) {
  const firstValidXp = validateUnitAddition(u);
  if (firstValidXp === null) return;
  if (requiresTransportChoice(u)) {
    pickerPendingUnit.value = u;
    pickerPendingXp.value = firstValidXp;
    return;
  }
  let defaultTid = 0;
  if (Array.isArray(u.transports) && u.transports.length > 0) {
    defaultTid = u.transports.includes(0) ? 0 : u.transports[0];
  }
  commitAddUnit(u, defaultTid, firstValidXp);
}

function confirmPendingUnitWithTransport(tid: number) {
  const u = pickerPendingUnit.value;
  if (!u) return;
  const xp = pickerPendingXp.value;
  if ((u.vet_counts[xp] ?? 0) <= 0) {
    toast("请选择可用的老练度", "error");
    return;
  }
  commitAddUnit(u, tid, xp);
}

async function validateDraft(): Promise<string | null> {
  validating.value = true;
  editErrors.value = [];
  try {
    const res = await api.validateDeck({
      division: draftDivision.value,
      cards: draftCards.value.map((c) => ({ uid: c.uid, tid: c.tid, xp: c.xp })),
    });
    if (!res.ok || !res.deck_code) {
      editErrors.value = res.errors || ["卡组校验未通过"];
      return null;
    }
    previewCode.value = res.deck_code;
    return res.deck_code;
  } catch (e: any) {
    const details = e?.details;
    editErrors.value = details && Array.isArray(details.errors) ? details.errors : [e?.message || "校验失败"];
    return null;
  } finally {
    validating.value = false;
  }
}

async function pushCodeWithReceipt(code: string) {
  if (!props.player) return;
  pushing.value = true;
  pushUnverifiedCode.value = "";
  try {
    const res = await api.pushDeck(props.room, props.player.id, code);
    if (res.verified) {
      toast(`已推送并确认 ${props.player.name} 实时生效`, "success");
    } else {
      pushUnverifiedCode.value = code;
      toast(`指令已发出，但暂未收到游戏房新卡组回执，可点击一键重试`, "info");
    }
    await loadPlayerDeck();
  } catch (e: any) {
    pushUnverifiedCode.value = code;
    toast(e?.message || "推送卡组失败", "error");
  } finally {
    pushing.value = false;
    flushPendingDeckSig();
  }
}

const pinning = ref(false);

const activePlayerPins = computed(() => {
  if (!props.player) return [];
  const r = rooms.value.find((x) => x.id === props.room);
  return (r?.deck_pins || []).filter((p) => p.player_id === props.player?.id);
});

// 独立阵营锁：mode === 'alliance_only' 或任意锁带 lock_alliance != null
const activeAlliancePin = computed<DeckPinItem | null>(
  () =>
    activePlayerPins.value.find(
      (p) => p.mode === "alliance_only" || p.lock_alliance != null
    ) || null
);

const alliancePinCoalition = computed<0 | 1 | null>(() => {
  const pin = activeAlliancePin.value;
  if (!pin) return null;
  const coal = pin.mode === "alliance_only" ? pin.target_coalition : pin.lock_alliance;
  return coal === 0 || coal === 1 ? (coal as 0 | 1) : null;
});

const allianceLockLabel = computed(() => {
  if (!activeAlliancePin.value) return "锁阵营";
  return alliancePinCoalition.value === 0
    ? "已锁北约"
    : alliancePinCoalition.value === 1
      ? "已锁华约"
      : "已锁阵营";
});

function pinModeLabel(pin: DeckPinItem): string {
  if (pin.mode === "alliance_only") {
    const coal = pin.target_coalition;
    return coal === 0 || coal === 1
      ? `阵营锁定 · 仅锁${coal === 0 ? "北约" : "华约"}`
      : "阵营锁定";
  }
  return pin.mode === "any_division" ? "全锁定" : "按师锁定";
}

function currentAllianceForLock(): 0 | 1 {
  if (props.player?.coalition === 0 || props.player?.coalition === 1) {
    return props.player.coalition as 0 | 1;
  }
  if (catalog.value?.coal === 0 || catalog.value?.coal === 1) {
    return catalog.value.coal as 0 | 1;
  }
  if (decoded.value?.coal === 0 || decoded.value?.coal === 1) {
    return decoded.value.coal as 0 | 1;
  }
  return 0;
}

async function toggleAllianceLock() {
  if (!props.player || pinning.value) return;
  pinning.value = true;
  try {
    if (activeAlliancePin.value) {
      await api.removeDeckPin(props.room, props.player.id, undefined, "alliance_only");
      toast(`已解除 ${props.player.name} 的阵营锁`, "success");
    } else {
      const lock_alliance = currentAllianceForLock();
      await api.setDeckPin(props.room, {
        player_id: props.player.id,
        player_name: props.player.name,
        mode: "alliance_only",
        lock_alliance,
      });
      toast(
        `已锁定 ${props.player.name} 为${lock_alliance === 0 ? "北约" : "华约"}（防大厅切边，本局结束自动解锁）`,
        "success"
      );
    }
  } catch (e: any) {
    toast(e?.message || "切换阵营锁失败", "error");
  } finally {
    pinning.value = false;
    flushPendingDeckSig();
  }
}

async function validateAndPushWithPin(mode: "any_division" | "by_division") {
  if (!props.player) return;
  const code = await validateDraft();
  if (!code) {
    toast("卡组校验未通过，请先修正错误提示", "error");
    return;
  }
  pinning.value = true;
  try {
    // 与阵营锁完全解耦：不再传 lock_alliance
    const res = await api.setDeckPin(props.room, {
      player_id: props.player.id,
      player_name: props.player.name,
      deck_code: code,
      mode,
    });
    const modeText = mode === "any_division" ? "全锁定" : "按师锁定";
    if (res.conflict_alliance) {
      toast(
        `已开启${modeText}，但玩家当前在对方阵营，已暂停强推（切回原阵营后自动恢复）`,
        "info"
      );
    } else if (res.pushed) {
      toast(`已推送并开启${modeText}（本局打完自动解锁）`, "success");
    } else {
      toast(`已开启${modeText}（将在玩家大厅切卡时自动拦截生效）`, "success");
    }
    await loadPlayerDeck({ retryOnEmpty: false });
  } catch (e: any) {
    toast(e?.message || "设置强制卡组锁失败", "error");
  } finally {
    pinning.value = false;
    flushPendingDeckSig();
  }
}

async function unlockPlayerPin(
  divisionId?: number,
  mode?: "any_division" | "by_division" | "alliance_only"
) {
  if (!props.player) return;
  pinning.value = true;
  try {
    await api.removeDeckPin(props.room, props.player.id, divisionId, mode);
    toast(
      mode === "alliance_only"
        ? `已解除 ${props.player.name} 的阵营锁`
        : `已解除 ${props.player.name} 的强制卡组锁`,
      "success"
    );
  } catch (e: any) {
    toast(e?.message || "解除锁失败", "error");
  } finally {
    pinning.value = false;
    flushPendingDeckSig();
  }
}

async function validateAndPush() {
  if (!props.player) return;
  const code = await validateDraft();
  if (!code) {
    toast("卡组校验未通过，请先修正错误提示", "error");
    return;
  }
  await pushCodeWithReceipt(code);
}

async function openHistoryModal() {
  if (!props.player) return;
  showHistoryModal.value = true;
  historyLoading.value = true;
  try {
    const res = await api.statsPlayerDecks(props.player.id, 30);
    historyItems.value = res.items || [];
  } catch (e: any) {
    historyItems.value = [];
    toast(e?.message || "读取历史卡组失败", "error");
  } finally {
    historyLoading.value = false;
  }
}

async function loadHistoryDeckIntoDraft(item: PlayerDeckHistoryItem) {
  pasteInput.value = item.deck_code;
  showHistoryModal.value = false;
  await importPastedCode();
}

function formatHistoryTime(ts: number): string {
  if (!ts) return "—";
  const d = new Date(ts * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getMonth() + 1}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

async function copyCode(text: string) {
  try {
    await navigator.clipboard.writeText(text);
    copied.value = true;
    setTimeout(() => (copied.value = false), 1500);
  } catch {
    toast("复制失败", "error");
  }
}

function openPasteModal() {
  pasteInput.value = "";
  pasteError.value = "";
  showPasteModal.value = true;
}

async function importPastedCode() {
  const code = pasteInput.value.trim();
  if (!code) {
    pasteError.value = "请先粘贴 WARNO 卡组代码";
    return;
  }
  pasteBusy.value = true;
  pasteError.value = "";
  try {
    const dec = await api.decodeDeck(code, Array.from(bannedSet.value));
    if (!dec.ok) {
      pasteError.value = dec.error || "卡组代码解析失败";
      return;
    }
    if (!catalog.value || catalog.value.id !== dec.division) {
      const catRes = await api.divisionCatalog(dec.division);
      catalog.value = catRes.division;
    }
    // 保留 decoded 为玩家当前线上卡组，确保点击「还原」仍能回到线上版本
    draftDivision.value = dec.division;
    draftCards.value = dec.cards.map((c) => ({
      key: cardKeySeq++,
      uid: c.uid,
      tid: c.tid,
      xp: Math.min(3, Math.max(0, c.xp)) as 0 | 1 | 2 | 3,
    }));
    dirty.value = true;
    previewCode.value = code;
    editErrors.value = [];
    showPasteModal.value = false;
    toast(`已导入 ${dec.cards.length} 张卡片到 8 排草稿`, "success");
  } catch (e: any) {
    pasteError.value = e?.message || "解析卡组代码失败";
  } finally {
    pasteBusy.value = false;
  }
}

async function pushPastedCodeDirect() {
  if (!props.player) return;
  const code = pasteInput.value.trim();
  if (!code) {
    pasteError.value = "请先粘贴 WARNO 卡组代码";
    return;
  }
  pasteBusy.value = true;
  pasteError.value = "";
  try {
    const dec = await api.decodeDeck(code, Array.from(bannedSet.value));
    if (!dec.ok) {
      pasteError.value = dec.error || "卡组代码解析失败，拒绝推送";
      return;
    }
    if (
      dec.hits > 0 &&
      !(await askConfirm({
        title: "卡组命中禁限黑名单",
        message: `该卡组命中当前房卡组禁限黑名单 ${dec.hits} 处，仍要直接推送给玩家吗？`,
        confirmText: "仍要推送",
        danger: true,
      }))
    ) {
      return;
    }
    await api.pushDeck(props.room, props.player.id, code);
    showPasteModal.value = false;
    toast(`已校验并直接推送卡组给 ${props.player.name}`, "success");
    await loadPlayerDeck();
  } catch (e: any) {
    pasteError.value = e?.message || "直接推送卡组失败";
  } finally {
    pasteBusy.value = false;
  }
}

watch(
  [() => props.room, () => props.player?.id],
  () => {
    clearEmptyRetry();
    emptyRetryCount.value = 0;
    pendingDeckSig = "";
    if (props.player) loadPlayerDeck({ silent: false });
  },
  { immediate: true }
);

// 玩家大厅中途换卡组 / 换师：使用 getter 数组避免 SSE 新对象引用误触发重拉，静默无闪烁替换
watch(
  [() => props.player?.deck_sig, () => props.player?.division],
  ([nowSig, nowDiv], [beforeSig, beforeDiv]) => {
    if (!props.player) return;
    if (pushing.value || loading.value || refreshing.value || pinning.value) {
      if (nowSig && nowSig !== beforeSig) pendingDeckSig = nowSig;
      return;
    }
    // BUG-036：师号从空变成有值（真卡组到了），自动重拉一次
    if ((beforeDiv ?? null) === null && nowDiv != null && !rawCode.value) {
      clearEmptyRetry();
      emptyRetryCount.value = 0;
      loadPlayerDeck({ retryOnEmpty: false, silent: true });
      return;
    }
    if (!nowSig || nowSig === beforeSig) return;
    // 即使 beforeSig 原先为空，只要此时已有 rawCode 或 nowSig 与已加载的不同就应刷新
    if (!beforeSig && !rawCode.value && nowSig === lastLoadedSig.value) return;
    if (nowSig === lastLoadedSig.value) return;
    if (dirty.value) {
      remoteDeckChangedNotice.value = true;
    } else {
      remoteDeckChangedNotice.value = false;
      loadPlayerDeck({ retryOnEmpty: false, silent: true });
    }
  }
);

function closePasteModal() {
  if (pasteBusy.value) return;
  showPasteModal.value = false;
}

function onDocClick(e: MouseEvent) {
  const target = e.target as Node;
  if (toolsMenuOpen.value && toolsMenuRef.value && !toolsMenuRef.value.contains(target)) {
    toolsMenuOpen.value = false;
  }
  if (pushMenuOpen.value && pushMenuRef.value && !pushMenuRef.value.contains(target)) {
    pushMenuOpen.value = false;
  }
}

function onKeydown(e: KeyboardEvent) {
  if (e.key === "Escape") {
    if (toolsMenuOpen.value || pushMenuOpen.value) {
      toolsMenuOpen.value = false;
      pushMenuOpen.value = false;
      return;
    }
    if (confirmDialog.value) return;
  }
  if (e.key !== "Escape" || confirmDialog.value) return;
  if (showPasteModal.value) {
    closePasteModal();
  } else if (pickerPendingUnit.value) {
    pickerPendingUnit.value = null;
  } else if (pickerCategory.value) {
    closeSlotPicker();
  } else if (selectedCardKey.value !== null) {
    selectedCardKey.value = null;
  }
}

onMounted(() => {
  document.addEventListener("keydown", onKeydown);
  document.addEventListener("click", onDocClick);
});

onUnmounted(() => {
  document.removeEventListener("keydown", onKeydown);
  document.removeEventListener("click", onDocClick);
  clearEmptyRetry();
});
</script>

<template>
  <div v-if="player" class="space-y-5">
    <!-- WARYES 整页沉浸顶栏 -->
    <div class="surface-card rounded-2xl px-5 py-4 flex flex-wrap items-center justify-between gap-4">
      <div class="flex items-center gap-3.5 min-w-0 flex-wrap">
        <button
          type="button"
          class="surface-control inline-flex items-center gap-1.5 rounded-lg hover:bg-[var(--bg-hover)] px-3 py-1.5 text-xs font-semibold text-[var(--ink)] cursor-pointer transition"
          @click="emit('close')"
        >
          <ArrowLeft class="w-3.5 h-3.5" />返回大厅
        </button>

        <div class="h-6 w-px bg-[var(--border)] hidden sm:block" />

        <img
          v-if="!textOnly && draftDivision && !divImgFailed"
          :src="`${effectiveImageBaseUrl}/images/divisions/${draftDivision}.webp?v=${encodeURIComponent(dataVersion)}`"
          alt=""
          class="w-11 h-11 rounded-xl bg-[var(--bg-subtle)] object-contain shrink-0"
          @error="onDivImgError"
        />

        <div class="min-w-0 space-y-1">
          <div class="flex items-center gap-2 flex-wrap">
            <SteamAvatar :steam-id="player.steam_id" :name="player.name" :coalition="player.coalition" size="sm" />
            <h2 class="text-base font-semibold text-[var(--ink)]">{{ player.name }}</h2>
            <span class="font-mono text-xs text-[var(--ink-3)]">#{{ player.id }}</span>
            <span
              v-if="player.level != null"
              class="px-1.5 py-0.5 rounded bg-[var(--bg-subtle)] font-mono text-[11px] text-[var(--ink-2)] tabular-nums"
            >
              Lv.{{ player.level }}
            </span>
            <span
              v-if="catalog"
              class="px-2 py-0.5 rounded-md text-[11px] font-medium"
              :class="
                catalog.coal === 0
                  ? 'bg-[var(--nato-soft)] text-[var(--nato)]'
                  : 'bg-[var(--pact-soft)] text-[var(--pact)]'
              "
            >
              {{ catalog.coal_label }}
            </span>
            <span
              v-if="decoded && decoded.hits > 0"
              class="inline-flex items-center gap-1 px-2 py-0.5 rounded-md bg-[var(--pact)] text-[11px] font-semibold text-white"
            >
              <ShieldAlert class="w-3 h-3" />禁卡 ×{{ decoded.hits }}
            </span>
          </div>
          <div class="flex items-center gap-2 flex-wrap text-xs">
            <select
              v-if="canEdit && divisions.length"
              :value="draftDivision"
              class="surface-control rounded-lg px-2.5 py-1 text-xs text-[var(--ink)] focus:outline-none max-w-[320px]"
              @change="onSwitchDivision(Number(($event.target as HTMLSelectElement).value), $event.target as HTMLSelectElement)"
            >
              <option v-for="d in divisions" :key="d.id" :value="d.id">
                [{{ d.coal_label }}] {{ d.zh }} ({{ d.name }})
              </option>
            </select>
            <span v-else class="text-[var(--ink-2)]">{{ catalog?.zh || decoded?.div_zh || "未知师" }}</span>
            <span v-if="canEdit" class="text-xs text-[var(--ink-3)]">
              · 点击卡片调单卡，点击空槽从武器库添加
            </span>
          </div>
        </div>
      </div>

      <!-- AP 进度条 & 推送按钮 -->
      <div class="flex items-center gap-3 flex-wrap">
        <div class="flex items-center gap-2.5 px-3 py-1.5 rounded-xl bg-[var(--bg-subtle)]">
          <span class="text-xs font-mono text-[var(--ink-2)]">AP</span>
          <div class="w-24 h-2 rounded-full bg-[var(--bg-canvas)] overflow-hidden">
            <div
              class="h-full rounded-full transition-all"
              :class="gridData.apUsed > gridData.apMax ? 'bg-[var(--pact)]' : 'bg-[var(--cta-bg)]'"
              :style="{ width: `${apPct}%` }"
            />
          </div>
          <span
            class="font-mono text-sm font-bold tabular-nums"
            :class="gridData.apUsed > gridData.apMax ? 'text-[var(--pact)]' : 'text-[var(--ink)]'"
          >
            {{ gridData.apUsed }}/{{ gridData.apMax }}
          </span>
        </div>

        <!-- 工具下拉菜单 -->
        <div ref="toolsMenuRef" class="relative">
          <button
            type="button"
            class="surface-control inline-flex items-center gap-1.5 rounded-lg hover:bg-[var(--bg-hover)] px-3 py-2 text-xs font-medium text-[var(--ink)] cursor-pointer transition"
            aria-haspopup="menu"
            :aria-expanded="toolsMenuOpen"
            @click="toolsMenuOpen = !toolsMenuOpen; pushMenuOpen = false"
          >
            <Wrench class="w-3.5 h-3.5 text-[var(--ink-2)]" />
            <span>工具</span>
            <ChevronDown class="w-3.5 h-3.5 shrink-0 transition-transform duration-150" :class="toolsMenuOpen ? 'rotate-180' : ''" />
          </button>
          <div
            v-if="toolsMenuOpen"
            class="modal-panel surface-elevated absolute right-0 mt-2 z-50 w-52 overflow-hidden p-1.5 space-y-0.5"
            role="menu"
          >
            <button
              type="button"
              class="w-full flex items-center gap-2 rounded-lg px-2.5 py-2 text-left text-xs text-[var(--ink-2)] hover:bg-[var(--bg-hover)] hover:text-[var(--ink)] cursor-pointer transition"
              role="menuitem"
              @click="toolsMenuOpen = false; loadPlayerDeck()"
            >
              <RefreshCw class="w-3.5 h-3.5 shrink-0" />刷新卡组
            </button>
            <button
              v-if="rawCode"
              type="button"
              class="w-full flex items-center gap-2 rounded-lg px-2.5 py-2 text-left text-xs text-[var(--ink-2)] hover:bg-[var(--bg-hover)] hover:text-[var(--ink)] cursor-pointer transition"
              role="menuitem"
              @click="toolsMenuOpen = false; copyCode(previewCode || rawCode)"
            >
              <Check v-if="copied" class="w-3.5 h-3.5 shrink-0 text-[var(--ok)]" />
              <Copy v-else class="w-3.5 h-3.5 shrink-0" />
              {{ copied ? "已复制" : "复制卡组码" }}
            </button>
            <button
              type="button"
              class="w-full flex items-center gap-2 rounded-lg px-2.5 py-2 text-left text-xs text-[var(--ink-2)] hover:bg-[var(--bg-hover)] hover:text-[var(--ink)] cursor-pointer transition"
              role="menuitem"
              @click="toolsMenuOpen = false; openHistoryModal()"
            >
              <History class="w-3.5 h-3.5 shrink-0" />历史卡组
            </button>
            <template v-if="canEdit">
              <div class="my-1 h-px bg-[var(--border)]" />
              <button
                type="button"
                class="w-full flex items-center gap-2 rounded-lg px-2.5 py-2 text-left text-xs text-[var(--ink-2)] hover:bg-[var(--bg-hover)] hover:text-[var(--ink)] cursor-pointer transition"
                role="menuitem"
                @click="toolsMenuOpen = false; openPasteModal()"
              >
                <ClipboardPaste class="w-3.5 h-3.5 shrink-0" />粘贴卡组码
              </button>
              <button
                type="button"
                :disabled="validating || !draftCards.length"
                class="w-full flex items-center gap-2 rounded-lg px-2.5 py-2 text-left text-xs text-[var(--ink-2)] hover:bg-[var(--bg-hover)] hover:text-[var(--ink)] disabled:opacity-40 disabled:cursor-not-allowed cursor-pointer transition"
                role="menuitem"
                @click="toolsMenuOpen = false; validateDraft()"
              >
                <Check class="w-3.5 h-3.5 shrink-0" />{{ validating ? "校验中..." : "仅校验卡组" }}
              </button>
            </template>
          </div>
        </div>

        <!-- 独立锁阵营一键开关 -->
        <button
          v-if="canLockAlliance"
          type="button"
          :disabled="pinning"
          :title="
            activeAlliancePin
              ? '已锁定当前阵营，点击一键解锁（不影响卡组锁）'
              : '锁定当前阵营（防大厅切边，本局结束自动解锁）'
          "
          class="btn btn-sm disabled:opacity-40"
          :class="
            !activeAlliancePin
              ? 'btn-subtle'
              : alliancePinCoalition === 0
                ? 'btn-nato'
                : alliancePinCoalition === 1
                  ? 'btn-pact'
                  : 'btn-nato'
          "
          @click="toggleAllianceLock"
        >
          <Lock v-if="activeAlliancePin" class="w-3.5 h-3.5" />
          <LockOpen v-else class="w-3.5 h-3.5" />
          {{ allianceLockLabel }}
        </button>

        <template v-if="canEdit">
          <button
            v-if="bannedDraftCount > 0"
            type="button"
            class="inline-flex items-center gap-1.5 rounded-lg bg-[var(--pact-soft)] hover:bg-[var(--pact)] hover:text-white px-3 py-2 text-xs font-semibold text-[var(--pact)] cursor-pointer transition"
            @click="removeAllBannedCards"
          >
            <ShieldAlert class="w-3.5 h-3.5" />一键删禁卡 (×{{ bannedDraftCount }})
          </button>
          <button
            v-if="dirty && decoded"
            type="button"
            class="surface-control inline-flex items-center gap-1.5 rounded-lg hover:bg-[var(--bg-hover)] px-2.5 py-2 text-xs font-medium text-[var(--ink)] cursor-pointer transition"
            @click="resetDraft"
          >
            <RotateCcw class="w-3.5 h-3.5" />还原
          </button>

          <!-- 推送组合按钮：主按钮一次推送 + 箭头展开锁定方式 -->
          <div ref="pushMenuRef" class="relative inline-flex items-stretch">
            <button
              type="button"
              :disabled="validating || pushing || pinning || !draftCards.length"
              class="inline-flex items-center gap-1.5 rounded-l-lg bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] disabled:opacity-40 px-3.5 py-2 text-xs font-semibold text-[var(--cta-fg)] cursor-pointer transition"
              @click="validateAndPush"
            >
              <Send class="w-3.5 h-3.5" />
              {{ pushing ? "推送中..." : pinning ? "锁定中..." : "推送卡组" }}
            </button>
            <button
              type="button"
              :disabled="validating || pushing || pinning || !draftCards.length"
              class="inline-flex items-center justify-center rounded-r-lg bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] disabled:opacity-40 border-l border-black/15 px-2 py-2 text-[var(--cta-fg)] cursor-pointer transition"
              title="选择推送并锁定方式"
              aria-haspopup="menu"
              :aria-expanded="pushMenuOpen"
              @click="pushMenuOpen = !pushMenuOpen; toolsMenuOpen = false"
            >
              <ChevronDown
                class="w-3.5 h-3.5 transition-transform duration-150"
                :class="pushMenuOpen ? 'rotate-180' : ''"
              />
            </button>
            <div
              v-if="pushMenuOpen"
              class="modal-panel surface-elevated absolute right-0 top-full mt-2 z-50 w-80 overflow-hidden p-1.5 space-y-1"
              role="menu"
            >
              <button
                type="button"
                class="w-full flex items-start gap-2.5 rounded-xl px-3 py-2.5 text-left hover:bg-[var(--bg-hover)] cursor-pointer transition"
                role="menuitem"
                @click="pushMenuOpen = false; validateAndPushWithPin('any_division')"
              >
                <Lock class="w-4 h-4 shrink-0 mt-0.5 text-[var(--pact)]" />
                <span class="min-w-0">
                  <span class="block text-xs font-semibold text-[var(--ink)]">🔒 推并锁死这套</span>
                  <span class="block text-[11px] text-[var(--ink-2)] mt-0.5">
                    大厅内改任何师或卡组都立刻推回这套
                  </span>
                </span>
              </button>
              <button
                type="button"
                class="w-full flex items-start gap-2.5 rounded-xl px-3 py-2.5 text-left hover:bg-[var(--bg-hover)] cursor-pointer transition"
                role="menuitem"
                @click="pushMenuOpen = false; validateAndPushWithPin('by_division')"
              >
                <Lock class="w-4 h-4 shrink-0 mt-0.5 text-[var(--nato)]" />
                <span class="min-w-0">
                  <span class="block text-xs font-semibold text-[var(--ink)]">🎯 推并仅锁该师</span>
                  <span class="block text-[11px] text-[var(--ink-2)] mt-0.5">
                    允许换玩其他师，只要切回本师就立刻推回
                  </span>
                </span>
              </button>
            </div>
          </div>
        </template>
      </div>
    </div>

    <!-- 当前生效中的强制卡组锁状态横幅 -->
    <div
      v-if="activePlayerPins.length"
      class="rounded-2xl px-5 py-3 text-xs flex flex-wrap items-center justify-between gap-2"
      :class="
        activePlayerPins.some((p) => p.conflict_alliance)
          ? 'bg-[var(--pact-soft)] text-[var(--pact)]'
          : 'bg-[var(--nato-soft)] text-[var(--nato)]'
      "
    >
      <div class="flex flex-wrap items-center gap-2">
        <Lock class="w-4 h-4 shrink-0" />
        <span class="font-semibold">当前已生效锁状态：</span>
        <span
          v-for="pin in activePlayerPins"
          :key="`${pin.mode}-${pin.target_division}-${pin.target_coalition ?? ''}-${pin.created_at}`"
          class="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-md bg-[var(--bg-surface)] text-[var(--ink)] border border-[var(--border)]"
        >
          <span>{{ pinModeLabel(pin) }}</span>
          <span v-if="pin.mode !== 'alliance_only'" class="text-[var(--ink-2)]">
            · {{ pin.division_name }}
          </span>
          <span
            v-if="pin.mode !== 'alliance_only' && pin.lock_alliance != null"
            class="text-[10px] font-medium text-[var(--nato)]"
          >
            · 锁{{ pin.lock_alliance === 0 ? "北约" : "华约" }}
          </span>
          <span v-if="pin.conflict_alliance" class="text-[10px] font-semibold text-[var(--pact)]">
            · 跨阵营暂停中
          </span>
          <span v-if="pin.enforce_count > 0" class="font-mono text-[10px] text-[var(--ink-3)]">
            拦截×{{ pin.enforce_count }}
          </span>
          <button
            v-if="canLockAlliance"
            type="button"
            :disabled="pinning"
            class="ml-1 inline-flex items-center gap-0.5 text-[11px] font-semibold text-[var(--pact)] hover:underline cursor-pointer bg-transparent border-0 p-0"
            @click="
              unlockPlayerPin(
                pin.mode === 'by_division' ? pin.target_division : undefined,
                pin.mode
              )
            "
          >
            <Unlock class="w-3 h-3" />解锁
          </button>
        </span>
      </div>
      <span class="text-[11px] opacity-80">开局后自动静默，本局打完自动解锁</span>
    </div>

    <!-- 玩家换卡组实时提醒横幅（仅编辑中不覆盖草稿时显示） -->
    <div
      v-if="remoteDeckChangedNotice"
      class="rounded-2xl bg-[var(--warn-soft)] px-5 py-3 text-xs text-[var(--warn)] flex flex-wrap items-center justify-between gap-2"
    >
      <span>玩家刚刚在大厅更换了线上卡组，当前已保留你的未推送草稿。</span>
      <div class="flex items-center gap-2">
        <button
          type="button"
          class="surface-control rounded-lg px-3 py-1 text-xs font-medium text-[var(--ink)] cursor-pointer"
          @click="remoteDeckChangedNotice = false"
        >
          保留草稿
        </button>
        <button
          type="button"
          class="rounded-lg bg-[var(--cta-bg)] px-3 py-1 text-xs font-semibold text-[var(--cta-fg)] cursor-pointer"
          @click="loadPlayerDeck({ retryOnEmpty: false })"
        >
          同步最新卡组
        </button>
      </div>
    </div>

    <!-- 推送回执未确认提示 + 一键重试 -->
    <div
      v-if="pushUnverifiedCode && canEdit"
      class="rounded-2xl bg-[var(--warn-soft)] px-5 py-3 text-xs text-[var(--warn)] flex flex-wrap items-center justify-between gap-2"
    >
      <span>上次推送指令已发送，但游戏房暂未回显新卡组（可能玩家刚切卡或网络抖动）。</span>
      <div class="flex items-center gap-2">
        <button
          type="button"
          class="surface-control rounded-lg px-3 py-1 text-xs text-[var(--ink)] cursor-pointer"
          @click="pushUnverifiedCode = ''"
        >
          忽略
        </button>
        <button
          type="button"
          :disabled="pushing"
          class="rounded-lg bg-[var(--cta-bg)] px-3 py-1 text-xs font-semibold text-[var(--cta-fg)] cursor-pointer disabled:opacity-40"
          @click="pushCodeWithReceipt(pushUnverifiedCode)"
        >
          {{ pushing ? "重试中..." : "一键重试推送" }}
        </button>
      </div>
    </div>

    <!-- 校验错误横幅 -->
    <div
      v-if="editErrors.length"
      class="rounded-2xl bg-[var(--pact-soft)] px-5 py-3 text-xs text-[var(--pact)] flex items-start gap-2"
    >
      <AlertTriangle class="w-4 h-4 shrink-0 mt-0.5" />
      <div class="flex flex-wrap gap-x-4 gap-y-1 font-medium">
        <span v-for="(err, idx) in editErrors" :key="idx">• {{ err }}</span>
      </div>
    </div>

    <!-- WARYES 8 排全屏卡槽网格 -->
    <div class="surface-card rounded-2xl divide-y divide-[var(--border)] overflow-hidden">
      <div v-if="loading && !decoded && !catalog" class="py-24 text-center text-xs text-[var(--ink-3)] font-mono">
        正在加载师规则与卡组单位...
      </div>

      <div v-else-if="loadError" class="py-24 text-center space-y-3">
        <p class="text-sm font-semibold text-[var(--pact)]">读取玩家卡组失败</p>
        <p class="text-xs text-[var(--ink-2)]">{{ loadError }}</p>
        <div class="flex items-center justify-center gap-2">
          <button
            type="button"
            :disabled="loading"
            class="surface-control rounded-lg hover:bg-[var(--bg-hover)] px-4 py-2 text-xs font-medium text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer"
            @click="loadPlayerDeck()"
          >
            重新读取
          </button>
        </div>
      </div>

      <div v-else-if="!loadError && !rawCode && !draftCards.length && !catalog" class="py-24 text-center space-y-3">
        <p class="text-sm text-[var(--ink-2)]">该玩家当前尚未配置卡组。</p>
        <div class="flex items-center justify-center gap-2">
          <button
            type="button"
            :disabled="loading"
            class="surface-control rounded-lg hover:bg-[var(--bg-hover)] px-4 py-2 text-xs font-medium text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer"
            @click="loadPlayerDeck()"
          >
            重新读取
          </button>
          <button
            v-if="canEdit && divisions.length"
            type="button"
            class="rounded-lg bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] px-4 py-2 text-xs font-semibold text-[var(--cta-fg)] cursor-pointer"
            @click="onSwitchDivision(divisions[0].id)"
          >
            从官方师创建新卡组
          </button>
        </div>
      </div>

      <template v-else>
        <div
          v-for="cat in CATEGORY_ORDER"
          :key="cat"
          class="flex flex-col sm:flex-row gap-4 px-5 py-4 hover:bg-[var(--bg-hover)]/35 transition"
        >
          <!-- 左侧分类栏 -->
          <div class="sm:w-28 shrink-0 flex sm:flex-col items-center sm:items-start justify-between sm:justify-start gap-1 pt-1">
            <div class="flex items-center gap-2">
              <span class="w-2 h-2 rounded-full" :style="{ backgroundColor: CATEGORY_DOTS[cat] }" />
              <span class="text-xs font-semibold text-[var(--ink)]">{{ CATEGORY_LABELS[cat] }}</span>
            </div>
            <div class="font-mono text-xs text-[var(--ink-2)] tabular-nums">
              {{ gridData.catSlots[cat] || 0 }}/{{ categoryRuleMap.get(cat)?.max_slots ?? 0 }} 格
            </div>
            <div class="font-mono text-[11px] text-[var(--ink-3)] tabular-nums">
              {{ gridData.catAp[cat] || 0 }} AP
            </div>
          </div>

          <!-- 右侧横向卡槽 -->
          <div class="flex flex-wrap items-start gap-3 flex-1">
            <!-- 已填单位卡 -->
            <div
              v-for="card in gridData.byCat[cat]"
              :key="card.key"
              class="surface-card w-[176px] rounded-xl overflow-hidden transition flex flex-col"
              :class="[
                selectedCardKey === card.key
                  ? 'ring-2 ring-[var(--ink)]'
                  : bannedSet.has(card.uid) || (card.tid && bannedSet.has(card.tid))
                  ? 'ring-2 ring-[var(--pact)]'
                  : '',
                canEdit ? 'cursor-pointer hover:-translate-y-0.5' : '',
              ]"
              @click="openCardEditor(card.key)"
            >
              <div class="relative h-[86px] bg-zinc-900">
                <UnitThumb
                  :uid="card.uid"
                  :cat="cat"
                  :name="card.unit?.name"
                  :data-version="dataVersion"
                  :text-only="textOnly"
                  fill
                />
                <button
                  v-if="canEdit"
                  type="button"
                  class="absolute top-1.5 left-1.5 z-10 w-6 h-6 rounded-md bg-black/75 hover:bg-[var(--pact)] text-white/90 hover:text-white flex items-center justify-center transition cursor-pointer"
                  title="快捷删卡"
                  @click.stop="deleteCardByKey(card.key)"
                >
                  <X class="w-3.5 h-3.5" />
                </button>
                <span class="absolute top-1.5 right-1.5 rounded bg-black/75 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-white tabular-nums">
                  {{ card.unit?.price ?? "-" }}
                </span>
                <div class="absolute right-1.5 top-7 rounded bg-black/65 px-1 py-0.5">
                  <VetIcon :xp="card.xp" size="sm" />
                </div>
                <span class="absolute left-1.5 bottom-1.5 rounded bg-black/80 px-1.5 py-0.5 font-mono text-[11px] font-bold text-white tabular-nums">
                  ×{{ card.qty || "?" }}
                </span>
                <span
                  v-if="card.unit?.max_cards && (gridData.descCounts[card.unit.descriptor] || 0) >= card.unit.max_cards"
                  class="absolute right-1.5 bottom-1.5 rounded bg-[#52525b] px-1.5 py-0.5 text-[10px] font-semibold text-white"
                >
                  已满 {{ gridData.descCounts[card.unit.descriptor] }}/{{ card.unit.max_cards }}
                </span>
                <span
                  v-if="bannedSet.has(card.uid) || (card.tid && bannedSet.has(card.tid))"
                  class="absolute top-1.5 rounded bg-[var(--pact)] px-1.5 py-0.5 text-[10px] font-semibold text-white"
                  :class="canEdit ? 'left-9' : 'left-1.5'"
                >
                  禁卡
                </span>
              </div>

              <div class="px-2.5 py-2 flex items-center justify-between gap-1.5">
                <span class="text-xs font-medium text-[var(--ink)] truncate" :title="card.unit?.name">
                  {{ card.unit?.name || unitNameById.get(card.uid)?.name || `#${card.uid}` }}
                </span>
                <span class="font-mono text-[11px] text-[var(--ink-3)] shrink-0">{{ card.slotCost }}AP</span>
              </div>

              <div
                v-if="card.tid"
                class="border-t border-[var(--border)] bg-[var(--bg-subtle)] px-2.5 py-1 flex items-center justify-between gap-1 text-[11px]"
              >
                <div class="flex items-center gap-1.5 min-w-0">
                  <UnitThumb
                    v-if="!textOnly"
                    :uid="card.tid"
                    cat="Logistic"
                    :name="unitNameById.get(card.tid)?.name"
                    :data-version="dataVersion"
                    :text-only="textOnly"
                    compact
                    class="!w-9 !h-6 !rounded"
                  />
                  <span class="text-[var(--ink-2)] truncate">
                    + {{ unitNameById.get(card.tid)?.name || `#${card.tid}` }}
                  </span>
                </div>
                <span class="font-mono text-[var(--ink-2)] shrink-0">
                  {{ unitNameById.get(card.tid)?.price ?? "-" }}
                </span>
              </div>
            </div>

            <!-- 空槽（AP不足醒目灰显禁用） -->
            <button
              v-for="(cost, sidx) in emptySlotCosts(cat)"
              :key="`${cat}-empty-${sidx}`"
              type="button"
              :disabled="!canEdit || isSlotOverAp(cost)"
              class="w-[176px] h-[118px] rounded-xl border border-dashed flex flex-col items-center justify-center gap-1.5 transition"
              :class="
                !canEdit
                  ? 'border-[var(--border)] bg-[var(--bg-subtle)]/40 opacity-50 cursor-default'
                  : isSlotOverAp(cost)
                  ? 'border-transparent bg-[var(--bg-subtle)] opacity-45 cursor-not-allowed'
                  : 'border-[var(--border-strong)] bg-[var(--bg-subtle)]/50 hover:border-[var(--ink)] hover:bg-[var(--bg-hover)] cursor-pointer group'
              "
              @click="openSlotPicker(cat, cost)"
            >
              <span
                class="font-mono text-base font-semibold tabular-nums"
                :class="isSlotOverAp(cost) ? 'text-[var(--ink-3)]' : 'text-[var(--ink-2)] group-hover:text-[var(--ink)]'"
              >
                {{ cost }} AP
              </span>
              <span
                v-if="canEdit && isSlotOverAp(cost)"
                class="rounded bg-[#52525b] px-2 py-0.5 text-[11px] font-semibold text-white"
              >
                AP 不足
              </span>
              <span
                v-else
                class="text-xs text-[var(--ink-3)] group-hover:text-[var(--ink)] flex items-center gap-1"
              >
                <Plus v-if="canEdit" class="w-3.5 h-3.5" />
                {{ canEdit ? `添 ${CATEGORY_LABELS[cat]}` : "空槽" }}
              </span>
            </button>
          </div>
        </div>
      </template>
    </div>

    <!-- ========== 1. 单卡轻编辑弹窗（点哪张卡就改那张） ========== -->
    <div
      v-if="selectedCard && canEdit"
      class="modal-backdrop fixed inset-0 z-50 bg-black/55 flex items-center justify-center p-4"
      @click.self="selectedCardKey = null"
    >
      <div class="modal-panel surface-card w-full max-w-lg max-h-[88vh] rounded-2xl flex flex-col overflow-hidden">
        <div class="shrink-0 px-5 py-4 border-b border-[var(--border)] bg-[var(--bg-subtle)] flex items-center justify-between gap-3">
          <div class="flex items-center gap-3 min-w-0">
            <UnitThumb
              :uid="selectedCard.card.uid"
              :cat="selectedCard.unit?.cat"
              :name="selectedCard.unit?.name"
              :data-version="dataVersion"
              :text-only="textOnly"
              compact
            />
            <div class="min-w-0">
              <div class="text-sm font-semibold text-[var(--ink)] truncate">
                {{ selectedCard.unit?.name || `#${selectedCard.card.uid}` }}
              </div>
              <div class="text-xs text-[var(--ink-2)]">
                {{ CATEGORY_LABELS[selectedCard.unit?.cat || ""] || "" }} · {{ selectedCard.unit?.price ?? "-" }} 分
              </div>
            </div>
          </div>
          <button
            type="button"
            class="rounded-lg p-1 text-[var(--ink-2)] hover:text-[var(--ink)] hover:bg-[var(--bg-hover)] cursor-pointer"
            @click="selectedCardKey = null"
          >
            <X class="w-4 h-4" />
          </button>
        </div>

        <div class="flex-1 min-h-0 overflow-y-auto p-5 space-y-5">
          <div class="space-y-2">
            <div class="text-xs font-medium text-[var(--ink-2)]">老练度与数量</div>
            <div class="grid grid-cols-4 gap-2">
              <button
                v-for="xp in ([0, 1, 2, 3] as const)"
                :key="xp"
                type="button"
                :disabled="(selectedCard.unit?.vet_counts[xp] ?? 0) <= 0"
                class="flex flex-col items-center justify-center gap-1 rounded-xl py-2.5 text-xs font-mono transition cursor-pointer disabled:opacity-25 disabled:cursor-not-allowed"
                :class="
                  selectedCard.card.xp === xp
                    ? 'bg-[var(--accent-soft)] text-[var(--accent-text)] font-semibold ring-1 ring-[var(--accent)]/45'
                    : 'surface-control text-[var(--ink-2)] hover:text-[var(--ink)]'
                "
                @click="setCardXp(xp)"
              >
                <VetIcon :xp="xp" size="sm" />
                <span>×{{ selectedCard.unit?.vet_counts[xp] ?? 0 }}</span>
              </button>
            </div>
          </div>

          <div
            v-if="Array.isArray(selectedCard.unit?.transports) && (selectedCard.unit?.transports?.length || 0) > 0"
            class="space-y-2"
          >
            <div class="text-xs font-medium text-[var(--ink-2)]">搭配载具</div>
            <div class="grid grid-cols-1 sm:grid-cols-2 gap-2">
              <button
                v-for="tid in selectedCard.unit?.transports"
                :key="tid"
                type="button"
                class="btn-tactile flex items-center gap-2.5 rounded-xl p-2 text-left cursor-pointer"
                :class="
                  selectedCard.card.tid === tid
                    ? 'bg-[var(--accent-soft)] text-[var(--accent-text)] font-semibold ring-1 ring-[var(--accent)]/45'
                    : 'surface-control text-[var(--ink-2)] hover:bg-[var(--bg-hover)] hover:text-[var(--ink)]'
                "
                @click="setCardTid(tid)"
              >
                <UnitThumb
                  v-if="tid > 0"
                  :uid="tid"
                  cat="Logistic"
                  :name="unitNameById.get(tid)?.name"
                  :data-version="dataVersion"
                  :text-only="textOnly"
                  compact
                />
                <span
                  v-else
                  class="shrink-0 inline-flex items-center justify-center w-12 h-7 rounded-md bg-[var(--bg-subtle)] text-[10px] text-[var(--ink-2)]"
                >
                  徒步
                </span>
                <div class="min-w-0 flex-1">
                  <div class="text-xs truncate">
                    {{ tid === 0 ? "无载具（徒步/自带）" : unitNameById.get(tid)?.name || `#${tid}` }}
                  </div>
                  <div
                    v-if="tid > 0"
                    class="text-[11px] font-mono"
                    :class="selectedCard.card.tid === tid ? 'opacity-90' : 'text-[var(--ink-3)]'"
                  >
                    {{ unitNameById.get(tid)?.price ?? "-" }} 分
                  </div>
                </div>
              </button>
            </div>
          </div>

          <div class="space-y-2">
            <button
              type="button"
              class="surface-control w-full rounded-lg hover:bg-[var(--bg-hover)] px-3.5 py-2.5 text-xs text-[var(--ink)] text-left flex items-center justify-between cursor-pointer transition"
              @click="showReplaceList = !showReplaceList"
            >
              <span class="font-medium">替换为「{{ CATEGORY_LABELS[selectedCard.unit?.cat || ""] }}」其他单位</span>
              <span class="text-[var(--ink-2)]">{{ showReplaceList ? "收起" : "展开选择" }}</span>
            </button>

            <div v-if="showReplaceList" class="space-y-2">
              <div class="relative">
                <Search class="w-3.5 h-3.5 text-[var(--ink-3)] absolute left-3 top-1/2 -translate-y-1/2" />
                <input
                  v-model="replaceSearch"
                  type="text"
                  placeholder="搜同类别单位..."
                  class="surface-control w-full rounded-lg pl-9 pr-3 py-1.5 text-xs text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
                />
              </div>
              <div class="max-h-52 overflow-y-auto divide-y divide-[var(--border)] rounded-xl bg-[var(--bg-subtle)]/50">
                <button
                  v-for="u in sameCategoryUnits"
                  :key="u.uid"
                  type="button"
                  :disabled="isUnitAtCap(u, selectedCard.unit?.descriptor)"
                  class="w-full px-3 py-2.5 flex items-center justify-between gap-2 text-left text-xs transition"
                  :class="
                    isUnitAtCap(u, selectedCard.unit?.descriptor)
                      ? 'grayscale opacity-50 bg-[var(--bg-subtle)] cursor-not-allowed'
                      : 'hover:bg-[var(--bg-hover)] cursor-pointer'
                  "
                  @click="replaceSelectedUnit(u)"
                >
                  <div class="flex items-center gap-2 min-w-0">
                    <span class="text-[var(--ink)] font-medium truncate">{{ u.name }}</span>
                    <span
                      v-if="u.uid === selectedCard.card.uid"
                      class="rounded bg-[var(--bg-surface)] px-1.5 py-0.5 text-[10px] text-[var(--ink-2)] shrink-0"
                    >
                      当前
                    </span>
                  </div>
                  <div class="flex items-center gap-2 shrink-0">
                    <span
                      v-if="isUnitAtCap(u, selectedCard.unit?.descriptor)"
                      class="rounded bg-[#52525b] px-2 py-0.5 text-[11px] font-semibold text-white"
                    >
                      已达上限 {{ unitUsedCount(u) }}/{{ u.max_cards }}
                    </span>
                    <span class="font-mono text-xs text-[var(--ink-2)]">{{ u.price ?? "-" }}分</span>
                  </div>
                </button>
              </div>
            </div>
          </div>
        </div>

        <div class="shrink-0 px-5 py-3.5 border-t border-[var(--border)] bg-[var(--bg-subtle)] flex items-center justify-between">
          <button
            type="button"
            class="inline-flex items-center gap-1.5 rounded-lg bg-[var(--pact-soft)] hover:bg-[var(--pact)] hover:text-white px-3 py-1.5 text-xs font-medium text-[var(--pact)] cursor-pointer transition"
            @click="deleteSelectedCard"
          >
            <Trash2 class="w-3.5 h-3.5" />删除这张卡
          </button>
          <button
            type="button"
            class="rounded-lg bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] px-4 py-1.5 text-xs font-semibold text-[var(--cta-fg)] cursor-pointer transition"
            @click="selectedCardKey = null"
          >
            完成
          </button>
        </div>
      </div>
    </div>

    <!-- ========== 2. 武器库选卡弹窗（强制载具单位支持同弹窗一步选载具+老练度） ========== -->
    <div
      v-if="pickerCategory && canEdit"
      class="modal-backdrop fixed inset-0 z-50 bg-black/50 flex items-center justify-center p-4"
      @click.self="closeSlotPicker"
    >
      <div class="modal-panel surface-card w-full max-w-4xl max-h-[82vh] rounded-2xl flex flex-col overflow-hidden">
        <!-- 视图 B：强制捆绑载具单位 -> 选搭配载具 + 老练度 -->
        <template v-if="pickerPendingUnit">
          <div class="shrink-0 px-5 py-4 border-b border-[var(--border)] bg-[var(--bg-subtle)] flex flex-wrap items-center justify-between gap-3">
            <div class="flex items-center gap-3 min-w-0">
              <button
                type="button"
                class="btn-tactile surface-control inline-flex items-center gap-1 rounded-lg hover:bg-[var(--bg-hover)] px-2.5 py-1.5 text-xs font-medium text-[var(--ink)] cursor-pointer shrink-0"
                @click="pickerPendingUnit = null"
              >
                <ArrowLeft class="w-3.5 h-3.5" />重选单位
              </button>
              <UnitThumb
                :uid="pickerPendingUnit.uid"
                :cat="pickerPendingUnit.cat"
                :name="pickerPendingUnit.name"
                :data-version="dataVersion"
                :text-only="textOnly"
                compact
              />
              <div class="min-w-0">
                <div class="text-sm font-semibold text-[var(--ink)] truncate">
                  为「{{ pickerPendingUnit.name }}」选搭配载具
                </div>
                <div class="text-xs text-[var(--ink-2)] font-mono">
                  本体 {{ pickerPendingUnit.price ?? "-" }} 分 · 本槽消耗 {{ pickerSlotCost }} AP
                </div>
              </div>
            </div>
            <button
              type="button"
              class="rounded-lg p-1.5 text-[var(--ink-2)] hover:text-[var(--ink)] hover:bg-[var(--bg-hover)] cursor-pointer"
              @click="closeSlotPicker"
            >
              <X class="w-4 h-4" />
            </button>
          </div>

          <div class="flex-1 min-h-0 overflow-y-auto p-5 bg-[var(--bg-canvas)] space-y-5">
            <!-- 老练度选择 -->
            <div class="space-y-2">
              <div class="text-xs font-medium text-[var(--ink-2)]">1. 选择老练度与数量</div>
              <div class="grid grid-cols-4 gap-2 max-w-md">
                <button
                  v-for="xp in ([0, 1, 2, 3] as const)"
                  :key="xp"
                  type="button"
                  :disabled="(pickerPendingUnit.vet_counts[xp] ?? 0) <= 0"
                  class="btn-tactile flex flex-col items-center justify-center gap-1 rounded-xl py-2 text-xs font-mono cursor-pointer disabled:opacity-25 disabled:cursor-not-allowed"
                  :class="
                    pickerPendingXp === xp
                      ? 'bg-[var(--accent-soft)] text-[var(--accent-text)] font-semibold ring-1 ring-[var(--accent)]/45'
                      : 'surface-card text-[var(--ink-2)] hover:text-[var(--ink)]'
                  "
                  @click="pickerPendingXp = xp"
                >
                  <VetIcon :xp="xp" size="sm" />
                  <span>×{{ pickerPendingUnit.vet_counts[xp] ?? 0 }}</span>
                </button>
              </div>
            </div>

            <!-- 必选载具卡片网格 -->
            <div class="space-y-2">
              <div class="text-xs font-medium text-[var(--ink-2)]">
                2. 点击任意搭配载具直接入槽（共 {{ pickerPendingUnit.transports?.length || 0 }} 种可选）
              </div>
              <div class="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-3 items-start">
                <button
                  v-for="tid in pickerPendingUnit.transports || []"
                  :key="tid"
                  type="button"
                  class="btn-tactile surface-card hover:bg-[var(--bg-hover)] rounded-xl p-3 text-left flex items-center gap-3 cursor-pointer"
                  @click="confirmPendingUnitWithTransport(tid)"
                >
                  <UnitThumb
                    :uid="tid"
                    cat="Logistic"
                    :name="unitNameById.get(tid)?.name"
                    :data-version="dataVersion"
                    :text-only="textOnly"
                    compact
                  />
                  <div class="min-w-0 flex-1">
                    <div class="flex items-center gap-1.5 min-w-0">
                      <span class="text-xs font-semibold text-[var(--ink)] truncate">
                        {{ unitNameById.get(tid)?.name || `#${tid}` }}
                      </span>
                      <span
                        v-if="bannedSet.has(tid)"
                        class="shrink-0 rounded bg-[var(--pact)] px-1 py-0.5 text-[10px] font-semibold text-white"
                      >
                        禁卡
                      </span>
                    </div>
                    <div class="text-[11px] font-mono text-[var(--ink-2)] flex items-center gap-2 mt-1 tabular-nums">
                      <span>载具 {{ unitNameById.get(tid)?.price ?? "-" }}分</span>
                      <span class="text-[var(--ink-3)]">·</span>
                      <span class="text-[var(--accent-text)] font-semibold">
                        总 {{ transportTotalPrice(pickerPendingUnit.price, tid) ?? "-" }}分
                      </span>
                    </div>
                  </div>
                  <Plus class="w-4 h-4 text-[var(--accent)] shrink-0" />
                </button>
              </div>
            </div>
          </div>
        </template>

        <!-- 视图 A：常规本类单位列表 -->
        <template v-else>
          <div class="shrink-0 px-5 py-4 border-b border-[var(--border)] bg-[var(--bg-subtle)] flex flex-wrap items-center justify-between gap-3">
            <div class="text-sm font-semibold text-[var(--ink)] flex items-center gap-2">
              <span class="w-2 h-2 rounded-full" :style="{ backgroundColor: CATEGORY_DOTS[pickerCategory] }" />
              <span>添加到「{{ CATEGORY_LABELS[pickerCategory] }}」</span>
              <span class="font-mono text-xs text-[var(--ink-2)]">（本槽消耗 {{ pickerSlotCost }} AP）</span>
            </div>
            <div class="flex items-center gap-2">
              <div class="relative">
                <Search class="w-3.5 h-3.5 text-[var(--ink-3)] absolute left-3 top-1/2 -translate-y-1/2" />
                <input
                  v-model="pickerSearch"
                  type="text"
                  placeholder="搜本类单位..."
                  class="surface-control rounded-lg pl-9 pr-8 py-1.5 text-xs text-[var(--ink)] placeholder-[var(--ink-3)] w-48 focus:outline-none"
                />
                <button
                  v-if="pickerSearch"
                  type="button"
                  aria-label="清空单位搜索"
                  class="absolute right-2.5 top-1/2 -translate-y-1/2 text-[var(--ink-3)] hover:text-[var(--ink)] cursor-pointer"
                  @click="pickerSearch = ''"
                >
                  <X class="w-3.5 h-3.5" />
                </button>
              </div>
              <button
                type="button"
                class="rounded-lg p-1.5 text-[var(--ink-2)] hover:text-[var(--ink)] hover:bg-[var(--bg-hover)] cursor-pointer"
                @click="closeSlotPicker"
              >
                <X class="w-4 h-4" />
              </button>
            </div>
          </div>

          <div class="flex-1 min-h-0 overflow-y-auto p-4 bg-[var(--bg-canvas)]">
            <div class="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-3 items-start">
              <button
                v-for="u in pickerUnits"
                :key="u.uid"
                type="button"
                :disabled="isUnitAtCap(u)"
                class="btn-tactile flex items-center gap-3 rounded-xl p-2.5 text-left"
                :class="
                  isUnitAtCap(u)
                    ? 'grayscale opacity-50 bg-[var(--bg-subtle)] cursor-not-allowed'
                    : 'surface-card hover:bg-[var(--bg-hover)] cursor-pointer'
                "
                @click="addUnitIntoSlot(u)"
              >
                <UnitThumb
                  :uid="u.uid"
                  :cat="u.cat"
                  :name="u.name"
                  :data-version="dataVersion"
                  :text-only="textOnly"
                  compact
                />
                <div class="min-w-0 flex-1">
                  <div class="text-xs font-semibold text-[var(--ink)] truncate">{{ u.name }}</div>
                  <div class="text-[11px] text-[var(--ink-2)] flex items-center gap-2 mt-1 font-mono">
                    <span>{{ u.price ?? "-" }}分</span>
                    <span v-if="u.max_cards && !isUnitAtCap(u)" class="text-[var(--ink-3)]">
                      {{ unitUsedCount(u) }}/{{ u.max_cards }} 卡
                    </span>
                  </div>
                </div>
                <span
                  v-if="isUnitAtCap(u)"
                  class="rounded-md bg-[#52525b] px-2 py-0.5 text-[11px] font-semibold text-white shrink-0"
                >
                  已达上限 {{ unitUsedCount(u) }}/{{ u.max_cards }}
                </span>
                <span
                  v-else-if="requiresTransportChoice(u)"
                  class="inline-flex items-center gap-0.5 rounded-md bg-[var(--accent-soft)] px-2 py-0.5 text-[11px] font-medium text-[var(--accent-text)] shrink-0"
                >
                  选载具
                  <ChevronRight class="w-3 h-3" />
                </span>
                <Plus v-else class="w-4 h-4 text-[var(--ink-2)] shrink-0" />
              </button>
            </div>
          </div>
        </template>
      </div>
    </div>

    <!-- ========== 3. 粘贴卡组码弹窗 ========== -->
    <div
      v-if="showPasteModal && canEdit"
      class="modal-backdrop fixed inset-0 z-50 bg-black/50 flex items-center justify-center p-4"
      @click.self="closePasteModal"
    >
      <div class="modal-panel surface-card w-full max-w-lg rounded-2xl p-6 space-y-4">
        <div class="flex items-center justify-between">
          <h3 class="text-sm font-semibold text-[var(--ink)] flex items-center gap-2">
            <ClipboardPaste class="w-4 h-4 text-[var(--ink-2)]" />
            粘贴 WARNO 卡组代码
          </h3>
          <button
            type="button"
            :disabled="pasteBusy"
            class="rounded-lg p-1 text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer disabled:opacity-40"
            @click="closePasteModal"
          >
            <X class="w-4 h-4" />
          </button>
        </div>

        <textarea
          v-model="pasteInput"
          rows="4"
          placeholder="在此粘贴 Base64 卡组代码（例如 FhF...）"
          class="surface-control w-full rounded-xl p-3 font-mono text-xs text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
        />

        <div v-if="pasteError" class="rounded-lg bg-[var(--pact-soft)] px-3 py-2 text-xs text-[var(--pact)]">
          {{ pasteError }}
        </div>

        <div class="flex flex-wrap items-center justify-end gap-2">
          <button
            type="button"
            :disabled="pasteBusy"
            class="surface-control rounded-lg px-3.5 py-2 text-xs text-[var(--ink-2)] cursor-pointer disabled:opacity-40"
            @click="closePasteModal"
          >
            取消
          </button>
          <button
            type="button"
            :disabled="pasteBusy || !pasteInput.trim()"
            class="surface-control rounded-lg hover:bg-[var(--bg-hover)] disabled:opacity-40 px-3.5 py-2 text-xs font-medium text-[var(--ink)] cursor-pointer"
            @click="importPastedCode"
          >
            导入到 8 排草稿
          </button>
          <button
            type="button"
            :disabled="pasteBusy || !pasteInput.trim()"
            class="inline-flex items-center gap-1.5 rounded-lg bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] disabled:opacity-40 px-4 py-2 text-xs font-semibold text-[var(--cta-fg)] cursor-pointer"
            @click="pushPastedCodeDirect"
          >
            <Send class="w-3.5 h-3.5" />
            直接校验并推送给玩家
          </button>
        </div>
      </div>
    </div>

    <!-- ========== 4. 90 天历史卡组弹窗 ========== -->
    <div
      v-if="showHistoryModal"
      class="modal-backdrop fixed inset-0 z-50 bg-black/50 flex items-center justify-center p-4"
      @click.self="showHistoryModal = false"
    >
      <div class="modal-panel surface-card w-full max-w-2xl max-h-[80vh] rounded-2xl flex flex-col overflow-hidden">
        <div class="shrink-0 px-5 py-4 border-b border-[var(--border)] bg-[var(--bg-subtle)] flex items-center justify-between">
          <div class="text-sm font-semibold text-[var(--ink)] flex items-center gap-2">
            <History class="w-4 h-4 text-[var(--ink-2)]" />
            <span>{{ player.name }} 的 90 天历史卡组（{{ historyItems.length }}）</span>
          </div>
          <button
            type="button"
            class="rounded-lg p-1 text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer"
            @click="showHistoryModal = false"
          >
            <X class="w-4 h-4" />
          </button>
        </div>
        <div class="flex-1 min-h-0 overflow-y-auto p-4 space-y-2.5">
          <div v-if="historyLoading" class="py-10 text-center text-xs text-[var(--ink-3)]">正在加载历史卡组...</div>
          <div v-else-if="!historyItems.length" class="py-10 text-center text-xs text-[var(--ink-3)]">
            暂无 90 天历史卡组记录（玩家携带卡组进房后自动去重沉淀）
          </div>
          <div
            v-for="h in historyItems"
            :key="h.deck_code"
            class="surface-subtle rounded-xl p-3 flex flex-wrap items-center justify-between gap-2.5"
          >
            <div class="min-w-0 flex-1 space-y-1">
              <div class="flex items-center gap-2 flex-wrap text-xs">
                <span class="font-semibold text-[var(--ink)]">
                  {{ h.division_name || (h.division_id ? `师 #${h.division_id}` : "未知师") }}
                </span>
                <span class="font-mono text-[11px] text-[var(--ink-2)]">×{{ h.seen_count }} 次</span>
                <span class="text-[11px] text-[var(--ink-3)]">{{ formatHistoryTime(h.last_seen_at) }}</span>
                <span v-if="h.room_id" class="font-mono text-[11px] text-[var(--ink-3)]">{{ h.room_id }}</span>
              </div>
              <div class="font-mono text-[11px] text-[var(--ink-3)] truncate" :title="h.deck_code">
                {{ h.deck_code }}
              </div>
            </div>
            <div class="flex items-center gap-1.5 shrink-0">
              <button
                type="button"
                class="surface-control rounded-lg px-2.5 py-1.5 text-xs text-[var(--ink)] cursor-pointer hover:bg-[var(--bg-hover)]"
                @click="copyCode(h.deck_code)"
              >
                复制码
              </button>
              <button
                v-if="canEdit"
                type="button"
                class="rounded-lg bg-[var(--cta-bg)] px-2.5 py-1.5 text-xs font-semibold text-[var(--cta-fg)] cursor-pointer hover:bg-[var(--cta-hover)]"
                @click="loadHistoryDeckIntoDraft(h)"
              >
                导入查看
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>
