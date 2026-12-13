<script setup lang="ts">
import { computed, ref, watch } from "vue";
import {
  AlertTriangle,
  Check,
  Copy,
  Plus,
  RotateCcw,
  Search,
  Send,
  ShieldAlert,
  Trash2,
  X,
} from "lucide-vue-next";
import { api } from "../api";
import { useAppState } from "../composables/useAppState";
import type { DecodedDeck, DivisionCatalog, DivisionUnit, Player } from "../types";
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

const { state, divisions, can, toast, textOnly, ensureAllUnits, allUnits } = useAppState();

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

const loading = ref(false);
const rawCode = ref("");
const decoded = ref<DecodedDeck | null>(null);
const catalog = ref<DivisionCatalog | null>(null);
const bannedSet = ref<Set<number>>(new Set());
const copied = ref(false);

// 当前编辑草稿（看/改统一在 8 排卡槽网格上）
const draftDivision = ref<number>(0);
const draftCards = ref<DraftCard[]>([]);
const dirty = ref(false);
let cardKeySeq = 1;

// 单卡轻面板 & 空槽单分类添加面板
const selectedCardKey = ref<number | null>(null);
const replaceSearch = ref("");
const showReplaceList = ref(false);

const pickerCategory = ref<string | null>(null);
const pickerSlotCost = ref<number>(0);
const pickerSearch = ref("");

const validating = ref(false);
const pushing = ref(false);
const previewCode = ref("");
const editErrors = ref<string[]>([]);

const dataVersion = computed(() => state.value.data_version || "v1");
const canEdit = computed(() => can("deck_edit", props.room));

const unitNameById = computed(() => {
  const m = new Map<number, { name: string; price: number | null }>();
  for (const u of allUnits.value) m.set(u.id, { name: u.name, price: u.price });
  if (catalog.value) {
    for (const u of catalog.value.units) m.set(u.uid, { name: u.name, price: u.price });
  }
  return m;
});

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

// 按 8 大类聚合当前草稿卡，并计算每张卡的槽位 AP 消耗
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
  return catalog.value.units.filter(
    (u) => u.cat === cat && (!q || u.name.toLowerCase().includes(q) || String(u.uid).includes(q))
  );
});

const pickerUnits = computed(() => {
  if (!pickerCategory.value || !catalog.value) return [];
  const q = pickerSearch.value.trim().toLowerCase();
  return catalog.value.units.filter(
    (u) =>
      u.cat === pickerCategory.value &&
      (!q || u.name.toLowerCase().includes(q) || String(u.uid).includes(q))
  );
});

function emptySlotCosts(cat: string): number[] {
  const rule = categoryRuleMap.value.get(cat);
  if (!rule) return [];
  const used = gridData.value.catSlots[cat] || 0;
  return rule.slot_costs.slice(used);
}

async function loadPlayerDeck() {
  if (!props.player) return;
  loading.value = true;
  selectedCardKey.value = null;
  pickerCategory.value = null;
  editErrors.value = [];
  previewCode.value = "";
  dirty.value = false;
  try {
    await ensureAllUnits().catch(() => {});
    const [deckRes, guardRes] = await Promise.all([
      api.getPlayerDeck(props.room, props.player.id),
      api.getGuard(props.room).catch(() => ({ enabled: false, banned: [] })),
    ]);
    const bannedIds = (guardRes.banned || []).map((b: any) => b.id);
    bannedSet.value = new Set(bannedIds);
    rawCode.value = deckRes.deck_code || "";
    if (!rawCode.value) {
      decoded.value = null;
      catalog.value = null;
      draftCards.value = [];
      return;
    }
    const dec = await api.decodeDeck(rawCode.value, bannedIds);
    decoded.value = dec;
    draftDivision.value = dec.division;
    try {
      const catRes = await api.divisionCatalog(dec.division);
      catalog.value = catRes.division;
    } catch {
      catalog.value = null;
    }
    syncDraftFromDecoded(dec);
  } catch (e: any) {
    toast(e?.message || "读取玩家卡组失败", "error");
  } finally {
    loading.value = false;
  }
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
    pickerCategory.value = null;
    toast("已还原为玩家当前线上卡组", "info");
  }
}

async function onSwitchDivision(newDivId: number) {
  if (newDivId === draftDivision.value) return;
  if (
    draftCards.value.length > 0 &&
    !confirm("切换师将清空当前卡槽，确定切换到新师并加载该师全部格子与单位池吗？")
  ) {
    return;
  }
  loading.value = true;
  selectedCardKey.value = null;
  pickerCategory.value = null;
  try {
    const res = await api.divisionCatalog(newDivId);
    catalog.value = res.division;
    draftDivision.value = newDivId;
    draftCards.value = [];
    dirty.value = true;
    previewCode.value = "";
    editErrors.value = [];
  } catch (e: any) {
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
  if (!canEdit.value) return;
  pickerCategory.value = cat;
  pickerSlotCost.value = cost;
  pickerSearch.value = "";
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
  const curCards = gridData.value.descCounts[u.descriptor] || 0;
  const isSameDesc = selectedCard.value.unit?.descriptor === u.descriptor;
  if (u.max_cards && !isSameDesc && curCards >= u.max_cards) {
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

function deleteSelectedCard() {
  if (selectedCardKey.value == null) return;
  draftCards.value = draftCards.value.filter((c) => c.key !== selectedCardKey.value);
  selectedCardKey.value = null;
  dirty.value = true;
  previewCode.value = "";
}

function addUnitIntoSlot(u: DivisionUnit) {
  const firstValidXp = ([0, 1, 2, 3] as const).find((x) => u.vet_counts[x] > 0);
  if (firstValidXp === undefined) {
    toast(`「${u.name}」当前没有可用老练度`, "error");
    return;
  }
  const curCards = gridData.value.descCounts[u.descriptor] || 0;
  if (u.max_cards && curCards >= u.max_cards) {
    toast(`「${u.name}」已达该师最大可带卡数 (${u.max_cards})`, "error");
    return;
  }
  const rule = categoryRuleMap.value.get(u.cat);
  const usedSlots = gridData.value.catSlots[u.cat] || 0;
  if (rule && usedSlots >= rule.max_slots) {
    toast(`分类「${rule.label}」格子已满`, "error");
    return;
  }
  const nextCost = rule?.slot_costs[usedSlots] ?? 0;
  if (gridData.value.apUsed + nextCost > gridData.value.apMax) {
    toast(`激活点不足（需要 +${nextCost} AP，上限 ${gridData.value.apMax}）`, "error");
    return;
  }
  let defaultTid = 0;
  if (Array.isArray(u.transports) && u.transports.length > 0) {
    defaultTid = u.transports.includes(0) ? 0 : u.transports[0];
  }
  draftCards.value.push({
    key: cardKeySeq++,
    uid: u.uid,
    tid: defaultTid,
    xp: firstValidXp,
  });
  dirty.value = true;
  previewCode.value = "";
  editErrors.value = [];
  pickerCategory.value = null;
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

async function validateAndPush() {
  if (!props.player) return;
  const code = await validateDraft();
  if (!code) {
    toast("卡组校验未通过，请先修正红字错误", "error");
    return;
  }
  pushing.value = true;
  try {
    await api.pushDeck(props.room, props.player.id, code);
    toast(`已将修改后的卡组实时推送给 ${props.player.name}`, "success");
    await loadPlayerDeck();
  } catch (e: any) {
    toast(e?.message || "推送卡组失败", "error");
  } finally {
    pushing.value = false;
  }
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

watch(
  () => [props.room, props.player?.id],
  () => {
    if (props.player) loadPlayerDeck();
  },
  { immediate: true }
);
</script>

<template>
  <div
    v-if="player"
    class="fixed inset-0 z-40 bg-black/80 flex items-center justify-center p-2 sm:p-4"
    @click.self="emit('close')"
  >
    <div class="relative w-full max-w-[1340px] max-h-[94vh] rounded border border-[#2f323b] bg-[#111215] shadow-2xl flex flex-col overflow-hidden">
      <!-- 顶栏：师徽、玩家、换师、AP 计量 -->
      <div class="px-4 py-3 border-b border-[#24262c] bg-[#15161a] flex flex-wrap items-center justify-between gap-3">
        <div class="flex items-center gap-3 min-w-0">
          <img
            v-if="!textOnly && draftDivision"
            :src="`/images/divisions/${draftDivision}.webp?v=${encodeURIComponent(dataVersion)}`"
            alt=""
            class="w-11 h-11 rounded-sm border border-[#2c2f37] bg-[#0d0e10] object-contain shrink-0"
            @error="($event.target as HTMLImageElement).style.display = 'none'"
          />
          <div class="min-w-0 space-y-0.5">
            <div class="flex items-center gap-2 flex-wrap">
              <h2 class="text-sm font-semibold text-[#eceef2]">{{ player.name }}</h2>
              <span class="font-mono text-[11px] text-[#6d727d]">#{{ player.id }}</span>
              <span
                v-if="catalog"
                class="px-1.5 py-0.5 rounded-sm text-[10px] font-medium border"
                :class="
                  catalog.coal === 0
                    ? 'bg-[#121a24] border-[#4a80b5]/50 text-[#7da9d4]'
                    : 'bg-[#211415] border-[#bf5049]/50 text-[#d67a74]'
                "
              >
                {{ catalog.coal_label }}
              </span>
              <span
                v-if="decoded && decoded.hits > 0"
                class="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-sm bg-[#bf5049] text-[10px] font-semibold text-white"
              >
                <ShieldAlert class="w-3 h-3" />禁卡×{{ decoded.hits }}
              </span>
            </div>
            <div class="flex items-center gap-2 flex-wrap text-xs">
              <select
                v-if="canEdit && divisions.length"
                :value="draftDivision"
                class="rounded-sm border border-[#2c2f37] bg-[#0d0e10] px-2 py-0.5 text-xs text-[#eceef2] focus:border-[#c8a55a] focus:outline-none max-w-[300px]"
                @change="onSwitchDivision(Number(($event.target as HTMLSelectElement).value))"
              >
                <option v-for="d in divisions" :key="d.id" :value="d.id">
                  [{{ d.coal_label }}] {{ d.zh }} ({{ d.name }})
                </option>
              </select>
              <span v-else class="text-[#b5bac4]">{{ catalog?.zh || decoded?.div_zh || "未知师" }}</span>
              <span v-if="canEdit" class="text-[11px] text-[#6d727d]">
                · 点击任意卡片改单卡，点击空槽加同类别单位
              </span>
            </div>
          </div>
        </div>

        <div class="flex items-center gap-2.5">
          <div class="px-3 py-1 rounded-sm border border-[#2c2f37] bg-[#0d0e10] font-mono text-xs tabular-nums">
            <span class="text-[#8e939e] mr-1.5">AP</span>
            <span
              class="font-bold"
              :class="gridData.apUsed > gridData.apMax ? 'text-[#bf5049]' : 'text-[#c8a55a]'"
            >
              {{ gridData.apUsed }}
            </span>
            <span class="text-[#5b606b]"> / {{ gridData.apMax }}</span>
          </div>

          <button
            v-if="rawCode"
            type="button"
            class="inline-flex items-center gap-1 rounded-sm border border-[#2a2d35] bg-[#191b20] hover:border-[#3a3d46] px-2.5 py-1.5 text-xs text-[#cfd3dc] cursor-pointer"
            @click="copyCode(previewCode || rawCode)"
          >
            <Check v-if="copied" class="w-3.5 h-3.5 text-[#63a375]" />
            <Copy v-else class="w-3.5 h-3.5" />
            {{ copied ? "已复制" : "复制代码" }}
          </button>

          <button
            type="button"
            class="rounded-sm border border-[#2a2d35] bg-[#191b20] hover:border-[#bf5049]/60 p-1.5 text-[#9ea4af] hover:text-[#eceef2] cursor-pointer"
            @click="emit('close')"
          >
            <X class="w-4 h-4" />
          </button>
        </div>
      </div>

      <!-- 校验错误横幅 -->
      <div
        v-if="editErrors.length"
        class="px-4 py-2.5 border-b border-[#4f2624] bg-[#1d1314] text-xs text-[#f0b4b0] flex items-start gap-2"
      >
        <AlertTriangle class="w-4 h-4 text-[#bf5049] shrink-0 mt-0.5" />
        <div class="flex flex-wrap gap-x-4 gap-y-0.5">
          <span v-for="(err, idx) in editErrors" :key="idx">• {{ err }}</span>
        </div>
      </div>

      <!-- 主画布：WARNO / WARYES 原生 8 排卡槽网格 -->
      <div class="flex-1 overflow-y-auto divide-y divide-[#1d1f25]">
        <div v-if="loading" class="py-20 text-center text-xs text-[#8e939e] font-mono">
          LOADING DIVISION RULES &amp; DECK CARDS...
        </div>

        <div v-else-if="!draftCards.length && !catalog" class="py-20 text-center space-y-3">
          <p class="text-sm text-[#8e939e]">该玩家当前尚未配置卡组。</p>
          <button
            v-if="canEdit && divisions.length"
            type="button"
            class="rounded bg-[#c8a55a] hover:bg-[#d6b56c] px-4 py-2 text-xs font-semibold text-[#14110b] cursor-pointer"
            @click="onSwitchDivision(divisions[0].id)"
          >
            从官方师创建新卡组
          </button>
        </div>

        <template v-else>
          <div
            v-for="cat in CATEGORY_ORDER"
            :key="cat"
            class="flex flex-col sm:flex-row gap-3 px-4 py-3 hover:bg-[#131418]/70 transition"
          >
            <!-- 左侧分类栏 -->
            <div class="sm:w-20 shrink-0 flex sm:flex-col items-center sm:items-start justify-between sm:justify-start gap-1 pt-0.5">
              <div class="text-xs font-semibold text-[#cfd3dc] tracking-wide">{{ CATEGORY_LABELS[cat] }}</div>
              <div class="font-mono text-[11px] text-[#6d727d] tabular-nums">
                {{ gridData.catSlots[cat] || 0 }}/{{ categoryRuleMap.get(cat)?.max_slots ?? 0 }} 格
              </div>
              <div class="font-mono text-[10px] text-[#c8a55a] tabular-nums">
                {{ gridData.catAp[cat] || 0 }} AP
              </div>
            </div>

            <!-- 右侧横向卡槽 -->
            <div class="flex flex-wrap items-start gap-2.5 flex-1">
              <!-- 已填单位卡 -->
              <div
                v-for="card in gridData.byCat[cat]"
                :key="card.key"
                class="w-[166px] rounded-sm border overflow-hidden transition flex flex-col"
                :class="[
                  selectedCardKey === card.key
                    ? 'border-[#c8a55a] ring-1 ring-[#c8a55a] bg-[#1a1914]'
                    : bannedSet.has(card.uid) || (card.tid && bannedSet.has(card.tid))
                    ? 'border-[#bf5049] bg-[#1c1314]'
                    : 'border-[#2a2d35] bg-[#16181c]',
                  canEdit ? 'cursor-pointer hover:border-[#c8a55a]/80' : '',
                ]"
                @click="openCardEditor(card.key)"
              >
                <!-- 媒体区 -->
                <div class="relative h-[84px] bg-[#0b0c0e]">
                  <UnitThumb
                    :uid="card.uid"
                    :cat="cat"
                    :name="card.unit?.name"
                    :data-version="dataVersion"
                    :text-only="textOnly"
                    fill
                  />
                  <span class="absolute top-1 right-1 rounded-sm bg-black/80 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-[#e4c47a] tabular-nums">
                    {{ card.unit?.price ?? "-" }}
                  </span>
                  <div class="absolute right-1 top-6 rounded-sm bg-black/70 px-1 py-0.5">
                    <VetIcon :xp="card.xp" size="sm" />
                  </div>
                  <span class="absolute left-1 bottom-1 rounded-sm bg-black/85 border border-white/10 px-1.5 py-0.5 font-mono text-[11px] font-bold text-white tabular-nums">
                    ×{{ card.qty || "?" }}
                  </span>
                  <span
                    v-if="bannedSet.has(card.uid) || (card.tid && bannedSet.has(card.tid))"
                    class="absolute left-1 top-1 rounded-sm bg-[#bf5049] px-1 py-0.5 text-[9px] font-semibold text-white"
                  >
                    禁卡
                  </span>
                </div>

                <!-- 单位名与占用 AP -->
                <div class="px-2 py-1.5 flex items-center justify-between gap-1">
                  <span class="text-[11px] font-medium text-[#eceef2] truncate" :title="card.unit?.name">
                    {{ card.unit?.name || unitNameById.get(card.uid)?.name || `#${card.uid}` }}
                  </span>
                  <span class="font-mono text-[10px] text-[#6d727d] shrink-0">{{ card.slotCost }}AP</span>
                </div>

                <!-- 载具附着条 -->
                <div
                  v-if="card.tid"
                  class="border-t border-[#24272f] bg-[#111216] px-2 py-1 flex items-center justify-between gap-1 text-[10px]"
                >
                  <span class="text-[#8e939e] truncate">
                    + {{ unitNameById.get(card.tid)?.name || `#${card.tid}` }}
                  </span>
                  <span class="font-mono text-[#c8a55a] shrink-0">
                    {{ unitNameById.get(card.tid)?.price ?? "-" }}
                  </span>
                </div>
              </div>

              <!-- 空槽（带对应格激活点） -->
              <button
                v-for="(cost, sidx) in emptySlotCosts(cat)"
                :key="`${cat}-empty-${sidx}`"
                type="button"
                :disabled="!canEdit"
                class="w-[166px] h-[116px] rounded-sm border border-dashed border-[#292c34] bg-[#0f1013] flex flex-col items-center justify-center gap-1 transition"
                :class="
                  canEdit
                    ? 'hover:border-[#c8a55a]/70 hover:bg-[#171612] cursor-pointer group'
                    : 'opacity-50 cursor-default'
                "
                @click="openSlotPicker(cat, cost)"
              >
                <span class="font-mono text-base font-bold text-[#4d525e] group-hover:text-[#c8a55a] tabular-nums">
                  {{ cost }} AP
                </span>
                <span class="text-[10px] text-[#4d525e] group-hover:text-[#cfd3dc] flex items-center gap-0.5">
                  <Plus v-if="canEdit" class="w-3 h-3" />
                  {{ canEdit ? `添 ${CATEGORY_LABELS[cat]}` : "空槽" }}
                </span>
              </button>
            </div>
          </div>
        </template>
      </div>

      <!-- ========== 单卡轻编辑面板（点哪张卡就改那张） ========== -->
      <div
        v-if="selectedCard && canEdit"
        class="fixed inset-0 z-50 bg-black/65 flex items-center justify-center p-4"
        @click.self="selectedCardKey = null"
      >
        <div class="w-full max-w-md rounded border border-[#363944] bg-[#16181d] shadow-2xl overflow-hidden">
          <div class="px-4 py-3 border-b border-[#26282e] bg-[#121317] flex items-center justify-between gap-2">
            <div class="flex items-center gap-2.5 min-w-0">
              <UnitThumb
                :uid="selectedCard.card.uid"
                :cat="selectedCard.unit?.cat"
                :name="selectedCard.unit?.name"
                :data-version="dataVersion"
                :text-only="textOnly"
                compact
              />
              <div class="min-w-0">
                <div class="text-xs font-semibold text-[#eceef2] truncate">
                  {{ selectedCard.unit?.name || `#${selectedCard.card.uid}` }}
                </div>
                <div class="text-[11px] text-[#8e939e]">
                  {{ CATEGORY_LABELS[selectedCard.unit?.cat || ""] || "" }} · {{ selectedCard.unit?.price ?? "-" }} 分
                </div>
              </div>
            </div>
            <button
              type="button"
              class="text-[#8e939e] hover:text-[#eceef2] p-1 cursor-pointer"
              @click="selectedCardKey = null"
            >
              <X class="w-4 h-4" />
            </button>
          </div>

          <div class="p-4 space-y-4">
            <!-- 1. 调老练度（WARYES 军衔杠） -->
            <div class="space-y-1.5">
              <div class="text-xs font-medium text-[#b5bac4]">老练度与数量</div>
              <div class="grid grid-cols-4 gap-1.5">
                <button
                  v-for="xp in ([0, 1, 2, 3] as const)"
                  :key="xp"
                  type="button"
                  :disabled="(selectedCard.unit?.vet_counts[xp] ?? 0) <= 0"
                  class="flex flex-col items-center justify-center gap-1 rounded-sm border py-2 text-xs font-mono transition cursor-pointer disabled:opacity-25 disabled:cursor-not-allowed"
                  :class="
                    selectedCard.card.xp === xp
                      ? 'border-[#c8a55a] bg-[#211d14] text-[#f0d592]'
                      : 'border-[#2a2d35] bg-[#101114] text-[#9ea4af] hover:border-[#424652]'
                  "
                  @click="setCardXp(xp)"
                >
                  <VetIcon :xp="xp" size="sm" />
                  <span>×{{ selectedCard.unit?.vet_counts[xp] ?? 0 }}</span>
                </button>
              </div>
            </div>

            <!-- 2. 换载具 -->
            <div
              v-if="Array.isArray(selectedCard.unit?.transports) && (selectedCard.unit?.transports?.length || 0) > 0"
              class="space-y-1.5"
            >
              <div class="text-xs font-medium text-[#b5bac4]">搭配载具</div>
              <select
                :value="selectedCard.card.tid"
                class="w-full rounded-sm border border-[#2a2d35] bg-[#0f1013] px-3 py-2 text-xs text-[#eceef2] focus:border-[#c8a55a] focus:outline-none"
                @change="setCardTid(Number(($event.target as HTMLSelectElement).value))"
              >
                <option
                  v-for="tid in selectedCard.unit?.transports"
                  :key="tid"
                  :value="tid"
                >
                  {{
                    tid === 0
                      ? "无载具（徒步/自带）"
                      : `${unitNameById.get(tid)?.name || `#${tid}`} (${unitNameById.get(tid)?.price ?? "-"} 分)`
                  }}
                </option>
              </select>
            </div>

            <!-- 3. 原位替换成同分类其他单位 -->
            <div class="space-y-2">
              <button
                type="button"
                class="w-full rounded-sm border border-[#2a2d35] bg-[#111215] hover:border-[#c8a55a]/60 px-3 py-2 text-xs text-[#cfd3dc] text-left flex items-center justify-between cursor-pointer"
                @click="showReplaceList = !showReplaceList"
              >
                <span>替换为「{{ CATEGORY_LABELS[selectedCard.unit?.cat || ""] }}」其他单位</span>
                <span class="text-[#c8a55a]">{{ showReplaceList ? "收起" : "展开选择" }}</span>
              </button>

              <div v-if="showReplaceList" class="space-y-2">
                <div class="relative">
                  <Search class="w-3.5 h-3.5 text-[#5b606b] absolute left-2.5 top-1/2 -translate-y-1/2" />
                  <input
                    v-model="replaceSearch"
                    type="text"
                    placeholder="搜同类别单位..."
                    class="w-full rounded-sm border border-[#2a2d35] bg-[#0f1013] pl-8 pr-3 py-1.5 text-xs text-[#eceef2]"
                  />
                </div>
                <div class="max-h-48 overflow-y-auto divide-y divide-[#22242a] border border-[#26282e] rounded-sm bg-[#101114]">
                  <button
                    v-for="u in sameCategoryUnits"
                    :key="u.uid"
                    type="button"
                    class="w-full px-2.5 py-2 flex items-center justify-between gap-2 hover:bg-[#191b20] text-left text-xs cursor-pointer"
                    @click="replaceSelectedUnit(u)"
                  >
                    <span class="text-[#eceef2] truncate">{{ u.name }}</span>
                    <span class="font-mono text-[11px] text-[#c8a55a] shrink-0">{{ u.price ?? "-" }}分</span>
                  </button>
                </div>
              </div>
            </div>
          </div>

          <div class="px-4 py-3 border-t border-[#26282e] bg-[#121317] flex items-center justify-between">
            <button
              type="button"
              class="inline-flex items-center gap-1 rounded-sm border border-[#4f2624] bg-[#211313] hover:bg-[#bf5049] hover:text-white px-3 py-1.5 text-xs text-[#e08984] cursor-pointer transition"
              @click="deleteSelectedCard"
            >
              <Trash2 class="w-3.5 h-3.5" />删除这张卡
            </button>
            <button
              type="button"
              class="rounded-sm bg-[#c8a55a] hover:bg-[#d6b56c] px-4 py-1.5 text-xs font-semibold text-[#14110b] cursor-pointer"
              @click="selectedCardKey = null"
            >
              完成
            </button>
          </div>
        </div>
      </div>

      <!-- ========== 空槽单分类选卡面板（点空槽只看本类） ========== -->
      <div
        v-if="pickerCategory && canEdit"
        class="fixed inset-0 z-50 bg-black/65 flex items-center justify-center p-4"
        @click.self="pickerCategory = null"
      >
        <div class="w-full max-w-2xl max-h-[82vh] rounded border border-[#363944] bg-[#16181d] shadow-2xl flex flex-col overflow-hidden">
          <div class="px-4 py-3 border-b border-[#26282e] bg-[#121317] flex flex-wrap items-center justify-between gap-2">
            <div class="text-xs font-semibold text-[#eceef2]">
              添加到「{{ CATEGORY_LABELS[pickerCategory] }}」
              <span class="ml-1.5 font-mono text-[#c8a55a]">（本槽消耗 {{ pickerSlotCost }} AP）</span>
            </div>
            <div class="flex items-center gap-2">
              <div class="relative">
                <Search class="w-3.5 h-3.5 text-[#5b606b] absolute left-2.5 top-1/2 -translate-y-1/2" />
                <input
                  v-model="pickerSearch"
                  type="text"
                  placeholder="搜本类单位..."
                  class="rounded-sm border border-[#2a2d35] bg-[#0f1013] pl-8 pr-3 py-1 text-xs text-[#eceef2] w-44"
                />
              </div>
              <button
                type="button"
                class="text-[#8e939e] hover:text-[#eceef2] p-1 cursor-pointer"
                @click="pickerCategory = null"
              >
                <X class="w-4 h-4" />
              </button>
            </div>
          </div>

          <div class="flex-1 overflow-y-auto p-3 grid grid-cols-1 sm:grid-cols-2 gap-2">
            <button
              v-for="u in pickerUnits"
              :key="u.uid"
              type="button"
              class="flex items-center gap-2.5 rounded-sm border border-[#26282e] bg-[#111215] hover:border-[#c8a55a] p-2 text-left transition cursor-pointer"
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
                <div class="text-xs font-medium text-[#eceef2] truncate">{{ u.name }}</div>
                <div class="text-[11px] text-[#8e939e] flex items-center gap-2 mt-0.5 font-mono">
                  <span class="text-[#c8a55a]">{{ u.price ?? "-" }}分</span>
                  <span v-if="u.max_cards">
                    {{ gridData.descCounts[u.descriptor] || 0 }}/{{ u.max_cards }}卡
                  </span>
                </div>
              </div>
              <Plus class="w-4 h-4 text-[#c8a55a] shrink-0" />
            </button>
          </div>
        </div>
      </div>

      <!-- 底部操作条 -->
      <div
        v-if="canEdit"
        class="px-4 py-3 border-t border-[#24262c] bg-[#15161a] flex flex-wrap items-center justify-between gap-3"
      >
        <div class="text-xs text-[#8e939e] flex items-center gap-2">
          <span
            class="px-2 py-0.5 rounded-sm text-[11px] font-mono"
            :class="dirty ? 'bg-[#241f14] text-[#c8a55a]' : 'bg-[#191b20] text-[#6d727d]'"
          >
            {{ dirty ? "已修改草稿" : "未修改" }}
          </span>
          <span class="font-mono text-[11px] truncate max-w-md">
            {{ previewCode ? `已生成：${previewCode}` : `共 ${draftCards.length} 张单位卡` }}
          </span>
        </div>

        <div class="flex items-center gap-2">
          <button
            v-if="dirty && decoded"
            type="button"
            class="inline-flex items-center gap-1 rounded-sm border border-[#2a2d35] bg-[#191b20] hover:border-[#424652] px-3 py-1.5 text-xs text-[#cfd3dc] cursor-pointer"
            @click="resetDraft"
          >
            <RotateCcw class="w-3.5 h-3.5" />还原
          </button>
          <button
            type="button"
            :disabled="validating || !draftCards.length"
            class="rounded-sm border border-[#2a2d35] bg-[#191b20] hover:border-[#424652] disabled:opacity-40 px-3.5 py-1.5 text-xs text-[#eceef2] cursor-pointer"
            @click="validateDraft"
          >
            {{ validating ? "校验中..." : "仅校验生成" }}
          </button>
          <button
            type="button"
            :disabled="validating || pushing || !draftCards.length"
            class="inline-flex items-center gap-1.5 rounded-sm bg-[#c8a55a] hover:bg-[#d6b56c] disabled:opacity-40 px-4 py-1.5 text-xs font-semibold text-[#14110b] cursor-pointer"
            @click="validateAndPush"
          >
            <Send class="w-3.5 h-3.5" />
            {{ pushing ? "推送中..." : "校验并实时推送给玩家" }}
          </button>
        </div>
      </div>
    </div>
  </div>
</template>
