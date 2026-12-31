<script setup lang="ts">
// Visual lighting presets: starter presets shipped with the app plus the
// user's own saved setups. Clicking a preset loads it straight into the draft
// so Fig. 1 previews it live before anything is written to the headset.

import { computed, nextTick, onBeforeUnmount, ref } from "vue";
import { Check, Pencil, Plus, Trash2, X } from "lucide-vue-next";
import { useApp } from "../stores/app";
import type { LightingDto, LightingPresetDto, ZoneDto } from "../bindings";

const app = useApp();

const userPresets = computed(() => app.presets.filter((p) => !p.builtin));
const builtinPresets = computed(() => app.presets.filter((p) => p.builtin));
const hasRing = computed(() => app.activeZones.includes("ring"));
const hasLogo = computed(() => app.activeZones.includes("logo"));
const hasNotch = computed(() => app.activeZones.includes("notch"));

const savingNew = ref(false);
const newName = ref("");
const newInput = ref<HTMLInputElement | null>(null);
const busy = ref(false);
const applying = computed(() => app.pending === "lighting");
const controlsBusy = computed(() => app.pending !== null || app.headset.busy);

const renaming = ref<string | null>(null);
const renameValue = ref("");
const renameInput = ref<HTMLInputElement | null>(null);

const deleting = ref<string | null>(null);

const reading = computed(() => {
  if (app.draftPreset) {
    return app.lightingDirty ? `Draft · ${app.draftPreset.name}` : app.draftPreset.name;
  }
  if (app.modifiedUserPreset) return `${app.modifiedUserPreset.name} (edited)`;
  return app.lightingDirty ? "Custom draft" : "Custom";
});

function effectName(id: number): string {
  return app.info.effects.find((e) => e.id === id)?.label ?? "Custom";
}

function primaryZone(l: LightingDto): ZoneDto {
  return hasRing.value ? l.ring : l.logo;
}

function metaText(l: LightingDto): string {
  const z = primaryZone(l);
  const label = effectName(z.effect);
  if (z.effect === 1 && z.colours.length === 1 && z.brightness < 100) {
    return `${label} · ${z.brightness}%`;
  }
  const n = z.colours.length;
  return n > 1 ? `${label} · ${n} colours` : label;
}

function ringBackground(zone: ZoneDto): string {
  const c = zone.colours;
  if (c.length <= 1) return c[0] ?? "#8a3cff";
  return `conic-gradient(${[...c, c[0]].join(", ")})`;
}

function capsuleBackground(zone: ZoneDto): string {
  const c = zone.colours;
  if (c.length <= 1) return c[0] ?? "#8a3cff";
  return `linear-gradient(90deg, ${c.join(", ")})`;
}

function cardState(p: LightingPresetDto): "applied" | "draft" | "pending" | "idle" {
  if (applying.value && app.lastSelectedPreset === p.name) return "pending";
  if (app.draftPreset?.name === p.name && app.lightingDirty) return "draft";
  if (app.appliedPreset?.name === p.name) return "applied";
  return "idle";
}

function cardTitle(p: LightingPresetDto): string {
  const s = cardState(p);
  if (s === "pending") return `Applying ${p.name}…`;
  if (s === "applied") return `${p.name} (applied)`;
  return app.ready ? `Hover to preview, click to apply ${p.name}` : `Hover to preview, click to select ${p.name}`;
}

function onHover(p: LightingPresetDto) {
  if (renaming.value || deleting.value) return;
  app.lightingHover = p;
}

function clearHover() {
  app.lightingHover = null;
}

function isSelected(p: LightingPresetDto): boolean {
  return app.draftPreset?.name === p.name;
}

async function openSaveNew() {
  renaming.value = null;
  deleting.value = null;
  const base = app.draftPreset?.name ?? app.modifiedUserPreset?.name;
  newName.value = base && !app.presets.some((p) => !p.builtin && p.name === `${base} copy`) ? `${base} copy` : "";
  savingNew.value = true;
  await nextTick();
  newInput.value?.focus();
  newInput.value?.select();
}

function cancelSaveNew() {
  savingNew.value = false;
  newName.value = "";
}

async function confirmSaveNew() {
  const trimmed = newName.value.trim();
  if (!trimmed || busy.value) return;
  busy.value = true;
  const ok = await app.saveLightingPreset("", trimmed);
  busy.value = false;
  if (ok) {
    savingNew.value = false;
    newName.value = "";
  }
}

async function updateCurrent() {
  const target = app.modifiedUserPreset;
  if (!target || busy.value) return;
  busy.value = true;
  await app.saveLightingPreset(target.name, target.name);
  busy.value = false;
}

async function startRename(p: LightingPresetDto) {
  savingNew.value = false;
  deleting.value = null;
  renaming.value = p.name;
  renameValue.value = p.name;
  await nextTick();
  renameInput.value?.focus();
  renameInput.value?.select();
}

function cancelRename() {
  renaming.value = null;
  renameValue.value = "";
}

async function confirmRename(p: LightingPresetDto) {
  const trimmed = renameValue.value.trim();
  if (!trimmed || busy.value) return;
  if (trimmed === p.name) {
    cancelRename();
    return;
  }
  busy.value = true;
  const ok = await app.saveLightingPreset(p.name, trimmed, p.lighting);
  busy.value = false;
  if (ok) cancelRename();
}

function askDelete(p: LightingPresetDto) {
  savingNew.value = false;
  renaming.value = null;
  deleting.value = p.name;
}

async function confirmDelete(p: LightingPresetDto) {
  if (busy.value) return;
  busy.value = true;
  await app.deleteLightingPreset(p.name);
  busy.value = false;
  deleting.value = null;
}

function select(p: LightingPresetDto) {
  deleting.value = null;
  void app.selectLightingPreset(p);
}

onBeforeUnmount(clearHover);
</script>

<template>
  <section class="presets" aria-label="Lighting presets">
    <div class="head">
      <h3>Presets</h3>
      <span class="reading">{{ reading }}</span>
    </div>

    <p class="hint">
      {{
        app.ready
          ? "Hover a preset to preview it in the figure. Click to apply it to the headset."
          : "Hover a preset to preview it in the figure. Switch the headset on to apply."
      }}
    </p>

    <div class="toolbar">
      <button
        v-if="app.modifiedUserPreset && !savingNew"
        type="button"
        class="small-action update"
        :disabled="busy || !app.draft"
        @click="updateCurrent"
      >
        <Check :size="13" :stroke-width="2" />
        Update “{{ app.modifiedUserPreset.name }}”
      </button>
      <button
        v-if="!savingNew"
        type="button"
        class="small-action"
        :disabled="busy || !app.draft"
        @click="openSaveNew"
      >
        <Plus :size="14" :stroke-width="1.75" />
        {{ app.modifiedUserPreset ? "Save as new" : "Save current" }}
      </button>
    </div>

    <form v-if="savingNew && app.draft" class="save-bar" @submit.prevent="confirmSaveNew">
      <span class="badge" :class="{ 'logo-only': !hasRing }" aria-hidden="true">
        <span
          v-if="hasRing"
          class="badge-ring"
          :style="{ background: ringBackground(app.draft.ring) }"
        />
        <span
          v-if="hasLogo"
          class="badge-logo"
          :style="{ background: capsuleBackground(app.draft.logo) }"
        />
        <span
          v-if="hasNotch && app.draft.notch"
          class="badge-notch"
          :style="{ background: app.draft.notch.colours[0] }"
        />
      </span>
      <input
        ref="newInput"
        v-model="newName"
        type="text"
        maxlength="40"
        placeholder="Preset name"
        aria-label="New preset name"
        spellcheck="false"
        @keydown.escape="cancelSaveNew"
      />
      <button type="submit" class="small-action save-submit" :disabled="!newName.trim() || busy">
        Save
      </button>
      <button type="button" class="icon-btn" aria-label="Cancel saving preset" @click="cancelSaveNew">
        <X :size="14" :stroke-width="1.75" />
      </button>
    </form>

    <div v-if="userPresets.length" class="group">
      <h4>Yours</h4>
      <div class="grid" role="radiogroup" aria-label="Your lighting presets" @mouseleave="clearHover">
        <div
          v-for="p in userPresets"
          :key="p.name"
          class="card-wrap"
          :class="[cardState(p), { selected: isSelected(p) }]"
        >
          <template v-if="renaming === p.name">
            <form class="inline-rename" @submit.prevent="confirmRename(p)">
              <input
                ref="renameInput"
                v-model="renameValue"
                type="text"
                maxlength="40"
                aria-label="Rename preset"
                spellcheck="false"
                @keydown.escape="cancelRename"
              />
              <button type="submit" class="icon-btn" aria-label="Save name" :disabled="!renameValue.trim() || busy">
                <Check :size="13" :stroke-width="2" />
              </button>
              <button type="button" class="icon-btn" aria-label="Cancel rename" @click="cancelRename">
                <X :size="13" :stroke-width="1.75" />
              </button>
            </form>
          </template>

          <template v-else-if="deleting === p.name">
            <div class="inline-delete">
              <span class="del-label">Delete “{{ p.name }}”?</span>
              <button type="button" class="link-button danger" :disabled="busy" @click="confirmDelete(p)">Delete</button>
              <button type="button" class="link-button" @click="deleting = null">Keep</button>
            </div>
          </template>

          <template v-else>
            <button
              type="button"
              role="radio"
              class="card"
              :aria-checked="isSelected(p)"
              :disabled="controlsBusy"
              :title="cardTitle(p)"
              @mouseenter="onHover(p)"
              @focus="onHover(p)"
              @blur="clearHover"
              @click="select(p)"
            >
              <span class="badge" :class="{ 'logo-only': !hasRing }" aria-hidden="true">
                <span
                  v-if="hasRing"
                  class="badge-ring"
                  :style="{ background: ringBackground(p.lighting.ring) }"
                />
                <span
                  v-if="hasLogo"
                  class="badge-logo"
                  :style="{ background: capsuleBackground(p.lighting.logo) }"
                />
                <span
                  v-if="hasNotch && p.lighting.notch"
                  class="badge-notch"
                  :style="{ background: p.lighting.notch.colours[0] }"
                />
              </span>
              <span class="text">
                <span class="name">{{ p.name }}</span>
                <span class="meta">{{ metaText(p.lighting) }}</span>
              </span>
              <span v-if="cardState(p) !== 'idle'" class="state-dot" :class="cardState(p)" aria-hidden="true" />
            </button>
            <div class="card-actions">
              <button
                type="button"
                class="icon-btn"
                :aria-label="`Rename ${p.name}`"
                title="Rename"
                @click.stop="startRename(p)"
              >
                <Pencil :size="12" :stroke-width="1.75" />
              </button>
              <button
                type="button"
                class="icon-btn danger-hover"
                :aria-label="`Delete ${p.name}`"
                title="Delete"
                @click.stop="askDelete(p)"
              >
                <Trash2 :size="12" :stroke-width="1.75" />
              </button>
            </div>
          </template>
        </div>
      </div>
    </div>

    <div class="group">
      <h4>Starters</h4>
      <div class="grid" role="radiogroup" aria-label="Starter lighting presets" @mouseleave="clearHover">
        <div
          v-for="p in builtinPresets"
          :key="p.name"
          class="card-wrap"
          :class="[cardState(p), { selected: isSelected(p) }]"
        >
          <button
            type="button"
            role="radio"
            class="card"
            :aria-checked="isSelected(p)"
            :disabled="controlsBusy"
            :title="cardTitle(p)"
            @mouseenter="onHover(p)"
            @focus="onHover(p)"
            @blur="clearHover"
            @click="select(p)"
          >
            <span class="badge" :class="{ 'logo-only': !hasRing }" aria-hidden="true">
              <span
                v-if="hasRing"
                class="badge-ring"
                :style="{ background: ringBackground(p.lighting.ring) }"
              />
              <span
                v-if="hasLogo"
                class="badge-logo"
                :style="{ background: capsuleBackground(p.lighting.logo) }"
              />
              <span
                v-if="hasNotch && p.lighting.notch"
                class="badge-notch"
                :style="{ background: p.lighting.notch.colours[0] }"
              />
            </span>
            <span class="text">
              <span class="name">{{ p.name }}</span>
              <span class="meta">{{ metaText(p.lighting) }}</span>
            </span>
            <span v-if="cardState(p) !== 'idle'" class="state-dot" :class="cardState(p)" aria-hidden="true" />
          </button>
        </div>
      </div>
    </div>
  </section>
</template>

<style scoped>
.presets {
  display: flex;
  flex-direction: column;
  gap: 12px;
  margin-top: 22px;
  padding-top: 18px;
  border-top: 1px solid var(--line);
}

.head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 12px;
}

h3 {
  margin: 0;
  font-size: 14px;
  font-weight: 600;
}

.reading {
  font-size: 13px;
  color: var(--ink-2);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.hint {
  margin: -6px 0 0;
  font-size: 12px;
  color: var(--ink-3);
  text-wrap: pretty;
}

.toolbar {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  margin-top: -2px;
}

.toolbar:empty {
  display: none;
}

.small-action {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  height: 28px;
  padding: 0 10px;
  border: 1px solid var(--line-strong);
  border-radius: var(--radius-sm);
  background: transparent;
  color: var(--ink-2);
  font-size: 12px;
  font-weight: 500;
  transition:
    border-color 160ms,
    background 160ms,
    color 160ms;
}

.small-action:hover:not(:disabled) {
  border-color: var(--ink-3);
  background: var(--film-raised);
  color: var(--ink);
}

.small-action.update {
  border-color: var(--violet);
  color: var(--ink);
}

.small-action.update:hover:not(:disabled) {
  background: var(--violet-soft);
}

.small-action.save-submit {
  border-color: var(--ink-2);
  color: var(--ink);
}

.small-action:disabled {
  opacity: 0.4;
}

.save-bar {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 8px 10px;
  border: 1px solid var(--line-strong);
  border-radius: var(--radius-sm);
  background: var(--film);
}

.save-bar input,
.inline-rename input {
  flex: 1;
  min-width: 0;
  height: 28px;
  padding: 0 8px;
  border: 1px solid var(--line-strong);
  border-radius: var(--radius-sm);
  background: var(--ground);
  font-size: 13px;
}

.save-bar input:hover,
.inline-rename input:hover {
  border-color: var(--ink-3);
}

.group {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

h4 {
  margin: 0;
  font-size: 12px;
  font-weight: 500;
  color: var(--ink-3);
}

.grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(170px, 1fr));
  gap: 8px;
}

.card-wrap {
  position: relative;
  display: flex;
  align-items: center;
  min-width: 0;
  border: 1px solid var(--line);
  border-radius: var(--radius-sm);
  background: var(--film);
  transition:
    border-color 160ms var(--ease-out),
    background 160ms var(--ease-out);
}

.card-wrap:hover {
  border-color: var(--line-strong);
  background: var(--film-raised);
}

.card-wrap.applied {
  border-color: var(--ink-2);
}

.card-wrap.draft,
.card-wrap.pending {
  border-style: dashed;
  border-color: var(--violet);
  background: var(--violet-soft);
}

.card {
  display: flex;
  flex: 1;
  align-items: center;
  gap: 10px;
  min-width: 0;
  padding: 8px 10px;
  border: 0;
  border-radius: var(--radius-sm);
  background: transparent;
  text-align: left;
}

.card:focus-visible {
  outline-offset: -1px;
}

/* Earcup-inspired miniature swatch: the only colour outside Fig. 1 and the zone pickers. */
.badge {
  position: relative;
  display: grid;
  place-items: center;
  flex: none;
  width: 28px;
  height: 28px;
  border-radius: 50%;
  background: var(--ground);
  box-shadow: inset 0 0 0 1px rgb(255 255 255 / 0.08);
}

.badge-ring {
  position: absolute;
  inset: 0;
  border-radius: 50%;
  padding: 3px;
  -webkit-mask:
    linear-gradient(#000 0 0) content-box,
    linear-gradient(#000 0 0);
  -webkit-mask-composite: xor;
  mask-composite: exclude;
}

.badge-logo {
  position: relative;
  width: 11px;
  height: 4px;
  border-radius: 2px;
  box-shadow: 0 0 0 1px rgb(0 0 0 / 0.35);
}

.badge.logo-only .badge-logo {
  width: 18px;
  height: 8px;
  border-radius: 4px;
}

.badge-notch {
  position: absolute;
  bottom: -1px;
  width: 7px;
  height: 3px;
  border-radius: 2px;
  box-shadow: 0 0 0 1px var(--ground);
}

.text {
  display: flex;
  flex-direction: column;
  flex: 1;
  min-width: 0;
  gap: 1px;
}

.name {
  font-size: 13px;
  font-weight: 500;
  color: var(--ink);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.card-wrap.selected .name {
  font-weight: 600;
}

.meta {
  font-size: 11.5px;
  color: var(--ink-3);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.state-dot {
  flex: none;
  width: 6px;
  height: 6px;
  border-radius: 50%;
}

.state-dot.applied {
  background: var(--ink);
}

.state-dot.draft {
  background: var(--violet);
}

.state-dot.pending {
  background: var(--violet);
  animation: preset-pulse 900ms ease-in-out infinite alternate;
}

@keyframes preset-pulse {
  from {
    opacity: 0.35;
  }
  to {
    opacity: 1;
  }
}

.card-actions {
  position: absolute;
  top: 50%;
  right: 6px;
  display: flex;
  gap: 2px;
  padding: 2px;
  border: 1px solid var(--line);
  border-radius: 5px;
  background: var(--film-raised);
  transform: translateY(-50%);
  opacity: 0;
  pointer-events: none;
  transition: opacity 120ms;
}

.card-wrap:hover .card-actions,
.card-wrap:focus-within .card-actions {
  opacity: 1;
  pointer-events: auto;
}

.icon-btn {
  display: inline-grid;
  place-items: center;
  flex: none;
  width: 22px;
  height: 22px;
  padding: 0;
  border: 0;
  border-radius: 4px;
  background: transparent;
  color: var(--ink-3);
  transition:
    background 120ms,
    color 120ms;
}

.icon-btn:hover:not(:disabled) {
  background: var(--line);
  color: var(--ink);
}

.icon-btn.danger-hover:hover:not(:disabled) {
  color: var(--alert);
}

.icon-btn:disabled {
  opacity: 0.4;
}

.inline-rename,
.inline-delete {
  display: flex;
  flex: 1;
  align-items: center;
  gap: 5px;
  min-width: 0;
  padding: 8px;
}

.del-label {
  flex: 1;
  min-width: 0;
  font-size: 12px;
  color: var(--ink-2);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.danger {
  color: var(--alert);
  text-decoration-color: currentColor;
  font-size: 12px;
}

.inline-delete .link-button {
  font-size: 12px;
}
</style>
