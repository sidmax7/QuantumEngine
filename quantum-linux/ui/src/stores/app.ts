// The window's state: what the service reports (pushed as events), the
// facts that never change, the lighting being edited, and which command is
// in flight. Components render from here and call the actions; none of them
// talk to the backend directly.

import { defineStore } from "pinia";
import { computed, ref, shallowRef } from "vue";
import { api, type Band, type Info } from "../api";
import type { LightingDto, LightingPresetDto, StateDto, ZoneDto } from "../bindings";

export type Section = "sound" | "lights" | "eq" | "device";
export type ZoneName = "logo" | "ring" | "notch";

/** Battery level at or below which it's shown as low. */
export const LOW_BATTERY = 15;

const EMPTY_STATE: StateDto = {
  service: "connecting",
  serviceError: "",
  serviceOutdated: false,
  headset: {
    link: "no_dongle",
    linkDetail: "",
    battery: 0,
    charging: false,
    anc: "",
    sidetone: "",
    micActive: false,
    canMuteMic: false,
    micMuted: false,
    autoOff: 0,
    autoOffChoices: [],
    dial: 8,
    lightsOn: false,
    deviceName: "",
    serial: "",
    firmware: [],
    busy: false,
    lastError: "",
  },
  eq: { enabled: false, profile: "", profiles: [], correction: "", status: "", custom: [], previewing: false },
  surround: { enabled: false, status: "" },
  chatMix: { available: false, enabled: false, status: "" },
  volume: { available: false, percent: 0 },
  update: { serviceVersion: "", available: "", notes: "", canInstall: false, status: "", busy: false, checks: true },
  unverified: { id: "", name: "", access: "", inUse: false, allowed: [], model: null },
  model: null,
};

const SECTIONS: Section[] = ["sound", "lights", "eq", "device"];

/** `?section=lights` opens another section first (used by the dev mock). */
function initialSection(): Section {
  const asked = new URLSearchParams(location.search).get("section");
  return SECTIONS.find((s) => s === asked) ?? "sound";
}

/** A custom EQ profile being made or changed. */
export interface EqEditor {
  /** The custom profile being edited, or null for a new one. */
  original: string | null;
  name: string;
  bands: Band[];
}

export interface Toast {
  id: number;
  message: string;
}

const DEFAULT_ZONE: ZoneDto = { brightness: 100, speed: 50, colours: ["#8a3cff"], effect: 0 };

function cloneLighting(l: LightingDto): LightingDto {
  const notch = l.notch ?? DEFAULT_ZONE;
  return {
    logo: { ...l.logo, colours: [...l.logo.colours] },
    ring: { ...l.ring, colours: [...l.ring.colours] },
    notch: { ...notch, colours: [...notch.colours] },
  };
}

function sameZone(a: ZoneDto, b: ZoneDto): boolean {
  return (
    a.brightness === b.brightness &&
    a.speed === b.speed &&
    a.effect === b.effect &&
    a.colours.length === b.colours.length &&
    a.colours.every((c, i) => c.toLowerCase() === b.colours[i]?.toLowerCase())
  );
}

function zoneOf(l: LightingDto, zone: ZoneName): ZoneDto {
  return zone === "notch" ? (l.notch ?? DEFAULT_ZONE) : l[zone];
}

function sameLighting(a: LightingDto, b: LightingDto, zones: ZoneName[]): boolean {
  return zones.every((z) => sameZone(zoneOf(a, z), zoneOf(b, z)));
}

export const useApp = defineStore("app", () => {
  const state = shallowRef<StateDto>(EMPTY_STATE);
  const info = shallowRef<Info>({ version: "", effects: [], maxColours: 10, eqFrequencies: [], eqMaxBands: 18 });
  const section = ref<Section>(initialSection());
  /** What's being changed right now, e.g. `anc:on`; one at a time. */
  const pending = ref<string | null>(null);
  const toasts = ref<Toast[]>([]);
  /** The lighting last applied from this window, and the one being edited. */
  const applied = shallowRef<LightingDto | null>(null);
  const draft = ref<LightingDto | null>(null);
  const presets = shallowRef<LightingPresetDto[]>([]);
  const lastSelectedPreset = ref<string | null>(null);
  /** The preset under the pointer, previewed live in Fig. 1 without changing the draft. */
  const lightingHover = shallowRef<LightingPresetDto | null>(null);
  const curves = ref<Record<string, number[]>>({});
  const editor = ref<EqEditor | null>(null);
  /** The profile under the pointer in the EQ list, drawn over the curve. */
  const eqHover = ref<string | null>(null);
  /** The band selected in the editor, on the curve and in the table. */
  const eqBand = ref<number | null>(null);
  /** Wide windows keep the EQ curve beside the headset; narrow ones put it in the EQ tab. */
  const wideQuery = window.matchMedia("(min-width: 840px)");
  const wide = ref(wideQuery.matches);
  wideQuery.addEventListener("change", () => (wide.value = wideQuery.matches));

  const headset = computed(() => state.value.headset);
  const serviceUp = computed(() => state.value.service === "up");
  const ready = computed(() => serviceUp.value && headset.value.link === "ready");
  /** Whether the EQ has JBL's own correction for this model; only the 810's is built in. */
  const tuned = computed(() => (state.value.model ?? state.value.unverified.model)?.eqTuning ?? true);
  /** A USB-wired model, such as the Quantum 400: no battery or noise control. */
  const wired = computed(() => (state.value.model ?? state.value.unverified.model)?.family === "Wired");
  /** Whether the catalogue marks a feature absent from the model's hardware. */
  function lacks(feature: string): boolean {
    const model = state.value.model ?? state.value.unverified.model;
    return model?.features.some((f) => f.id === feature && f.status === "absent") ?? false;
  }
  /** Some wireless models have no noise control (Quantum 350). */
  const hasNoiseControl = computed(() => !wired.value && !lacks("anc"));
  /** Some models have no lights at all: neither on/off nor effects. */
  const hasLights = computed(() => !lacks("lights") && !lacks("lighting"));
  /** The lighting zones this model has; defaults to Ring + Logo if unlisted. */
  const activeZones = computed<ZoneName[]>(() => {
    const m = state.value.model ?? state.value.unverified.model;
    const listed = m?.zones.filter((z): z is ZoneName => z === "logo" || z === "ring" || z === "notch") ?? [];
    return listed.length ? listed : ["ring", "logo"];
  });
  /** Headset controls take one change at a time. */
  const locked = computed(() => !ready.value || pending.value !== null || headset.value.busy);
  const lightingDirty = computed(() => {
    const a = applied.value;
    const d = draft.value;
    return !!a && !!d && !sameLighting(a, d, activeZones.value);
  });
  /** Preset matching the last-applied lighting, if any. */
  const appliedPreset = computed(() => {
    const a = applied.value;
    if (!a) return null;
    return presets.value.find((p) => sameLighting(p.lighting, a, activeZones.value)) ?? null;
  });
  /** Preset matching the current draft exactly, if any. */
  const draftPreset = computed(() => {
    const d = draft.value;
    if (!d) return null;
    return presets.value.find((p) => sameLighting(p.lighting, d, activeZones.value)) ?? null;
  });
  /** A user preset that was selected and then tweaked in the draft. */
  const modifiedUserPreset = computed(() => {
    const name = lastSelectedPreset.value;
    const d = draft.value;
    if (!name || !d) return null;
    const found = presets.value.find((p) => !p.builtin && p.name === name);
    if (!found) return null;
    return sameLighting(found.lighting, d, activeZones.value) ? null : found;
  });

  let toastId = 0;
  function toast(message: string) {
    const id = ++toastId;
    toasts.value = [...toasts.value.slice(-2), { id, message }];
    window.setTimeout(() => dismiss(id), 6000);
  }
  function dismiss(id: number) {
    toasts.value = toasts.value.filter((t) => t.id !== id);
  }

  /** Runs one change, marking it pending and reporting a failure. */
  async function run(key: string, call: () => Promise<unknown>) {
    if (pending.value) return;
    pending.value = key;
    try {
      await call();
    } catch (e) {
      toast(e instanceof Error ? e.message : String(e));
    } finally {
      pending.value = null;
    }
  }

  async function start() {
    info.value = await api.info();
    await api.onState((event) => {
      state.value = event.payload;
    });
    state.value = await api.state();
    const [lighting, loadedPresets] = await Promise.all([api.lighting(), api.lightingPresets()]);
    presets.value = loadedPresets;
    applied.value = lighting;
    draft.value = cloneLighting(lighting);
    lastSelectedPreset.value = loadedPresets.find((p) => sameLighting(p.lighting, lighting, activeZones.value))?.name ?? null;
    // Dev server only: `&probe` runs the unverified-model check, for screenshots.
    if (import.meta.env.DEV && new URLSearchParams(location.search).has("probe")) {
      void probeUnverified();
    }
    // Dev server only: `&editor` opens the EQ editor, for screenshots.
    if (import.meta.env.DEV && new URLSearchParams(location.search).has("editor")) {
      void openEditor(state.value.eq.profile, true);
    }
    // Dev server only: `&draft` starts with an unapplied edit, for screenshots.
    if (import.meta.env.DEV && new URLSearchParams(location.search).has("draft")) {
      draft.value.ring.colours = ["#ff4d6d", "#ffb347"];
    }
  }

  /** Drops cached curves, e.g. after a custom profile changed. */
  function forgetCurves() {
    curves.value = {};
  }

  /** Opens the editor on a copy of `from` (a new profile), or on `from`
   *  itself when it's one of the user's own and `edit` is set. */
  async function openEditor(from: string, edit: boolean) {
    try {
      const bands = await api.eqProfileBands(from);
      const own = state.value.eq.custom.includes(from);
      editor.value =
        edit && own
          ? { original: from, name: from, bands }
          : { original: null, name: from === "Flat" ? "My profile" : `${from} (mine)`, bands };
    } catch (e) {
      toast(e instanceof Error ? e.message : String(e));
    }
  }

  async function closeEditor() {
    editor.value = null;
    if (state.value.eq.previewing) {
      await api.endEqPreview().catch(() => {});
    }
  }

  function saveEditor() {
    const e = editor.value;
    if (!e) return;
    return run("eqedit:save", async () => {
      await api.saveEqProfile(e.original ?? "", e.name, e.bands);
      editor.value = null;
      forgetCurves();
    });
  }

  function deleteProfile(name: string) {
    return run("eqedit:delete", async () => {
      await api.deleteEqProfile(name);
      if (editor.value?.original === name) editor.value = null;
      forgetCurves();
    });
  }

  function importProfile() {
    return run("eqedit:import", async () => {
      const name = await api.importEqProfile();
      if (name) forgetCurves();
    });
  }

  async function curve(profile: string, correction: string): Promise<number[]> {
    const key = `${profile}|${correction}`;
    const known = curves.value[key];
    if (known) return known;
    const points = await api.eqResponse(profile, correction);
    curves.value = { ...curves.value, [key]: points };
    return points;
  }

  const setAnc = (mode: string) => run(`anc:${mode}`, () => api.setAnc(mode));
  const setSidetone = (level: string) => run(`sidetone:${level}`, () => api.setSidetone(level));
  const setMicMuted = (muted: boolean) => run(`mic:${muted}`, () => api.setMicMuted(muted));
  const setAutoOff = (minutes: number) => run(`autooff:${minutes}`, () => api.setAutoOff(minutes));
  const setLights = (on: boolean) => run(`lights:${on}`, () => api.setLights(on));
  const setEqEnabled = (on: boolean) => run(`eq:${on}`, () => api.setEqEnabled(on));
  const setEqProfile = (name: string) => run(`eqprofile:${name}`, () => api.setEqProfile(name));
  const setEqCorrection = (c: string) => run(`eqcorrection:${c}`, () => api.setEqCorrection(c));
  /** The latest compatibility report from an unverified model. */
  const probeText = ref("");
  const probeBaseText = ref("");
  const probeHasEnvelope = computed(() => probeBaseText.value.includes("likely the envelope protocol"));
  const probeUnverified = () =>
    run("unverified:probe", async () => {
      const report = await api.probeUnverified();
      probeBaseText.value = report;
      probeText.value = report;
    });
  const probeUnverifiedEnvelope = () =>
    run("unverified:probe-envelope", async () => {
      const report = await api.probeUnverifiedEnvelope();
      probeText.value = probeBaseText.value ? `${probeBaseText.value.trimEnd()}\n\n${report}` : report;
    });
  const setUnverified = (inUse: boolean, allowed: string[]) => run("unverified:set", () => api.setUnverified(inUse, allowed));
  const grantAccess = () => run("unverified:grant", () => api.grantUnverifiedAccess());
  const setSurround = (on: boolean) => run(`surround:${on}`, () => api.setSurround(on));
  const setChatMix = (on: boolean) => run(`chatmix:${on}`, () => api.setChatMix(on));
  /** The volume follows the slider live, so it neither takes the one-command lock nor shows a spinner. */
  async function setVolume(percent: number) {
    try {
      await api.setVolume(percent);
    } catch (e) {
      toast(e instanceof Error ? e.message : String(e));
    }
  }
  const checkForUpdates = () => run("update:check", () => api.checkForUpdates());
  const installUpdate = () => run("update:install", () => api.installUpdate());
  const restartService = () => run("service:restart", () => api.restartService());
  const setUpdateChecks = (on: boolean) => run(`update:checks:${on}`, () => api.setUpdateChecks(on));

  function applyLighting() {
    const d = draft.value;
    if (!d) return;
    const sent = cloneLighting(d);
    return run("lighting", async () => {
      await api.applyLighting(sent);
      applied.value = sent;
    });
  }

  function revertLighting() {
    if (!applied.value) return;
    draft.value = cloneLighting(applied.value);
    lastSelectedPreset.value = appliedPreset.value?.name ?? null;
  }

  function selectLightingPreset(preset: LightingPresetDto) {
    if (pending.value !== null || headset.value.busy) return;
    draft.value = cloneLighting(preset.lighting);
    lastSelectedPreset.value = preset.name;
    lightingHover.value = null;
    if (ready.value && lightingDirty.value) {
      return applyLighting();
    }
  }

  async function saveLightingPreset(original: string, name: string, lighting?: LightingDto): Promise<boolean> {
    const target = lighting ?? draft.value;
    if (!target) return false;
    try {
      const updated = await api.saveLightingPreset(original, name, cloneLighting(target));
      presets.value = updated;
      const saved = updated.find((p) => !p.builtin && p.name.toLowerCase() === name.trim().toLowerCase());
      if (saved && (!original || lastSelectedPreset.value === original)) {
        lastSelectedPreset.value = saved.name;
      }
      return true;
    } catch (e) {
      toast(e instanceof Error ? e.message : String(e));
      return false;
    }
  }

  async function deleteLightingPreset(name: string): Promise<boolean> {
    try {
      const updated = await api.deleteLightingPreset(name);
      presets.value = updated;
      if (lastSelectedPreset.value === name) {
        lastSelectedPreset.value = draftPreset.value?.name ?? null;
      }
      return true;
    } catch (e) {
      toast(e instanceof Error ? e.message : String(e));
      return false;
    }
  }

  return {
    state,
    info,
    section,
    pending,
    toasts,
    applied,
    draft,
    presets,
    activeZones,
    appliedPreset,
    draftPreset,
    modifiedUserPreset,
    lastSelectedPreset,
    lightingHover,
    headset,
    serviceUp,
    ready,
    wired,
    hasNoiseControl,
    hasLights,
    tuned,
    locked,
    lightingDirty,
    start,
    toast,
    dismiss,
    curve,
    editor,
    eqHover,
    eqBand,
    wide,
    openEditor,
    closeEditor,
    saveEditor,
    deleteProfile,
    importProfile,
    setAnc,
    setSidetone,
    setMicMuted,
    setAutoOff,
    setLights,
    setEqEnabled,
    setEqProfile,
    setEqCorrection,
    setSurround,
    setChatMix,
    setVolume,
    probeText,
    probeHasEnvelope,
    probeUnverified,
    probeUnverifiedEnvelope,
    setUnverified,
    grantAccess,
    checkForUpdates,
    installUpdate,
    setUpdateChecks,
    restartService,
    applyLighting,
    revertLighting,
    selectLightingPreset,
    saveLightingPreset,
    deleteLightingPreset,
  };
});
