# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

(A desktop window, not a website: a Tauri 2 shell (`crates/quantumengine`)
around a Vue 3 interface (`ui/`), rendered by the system WebKitGTK 4.1. Target
desktop: KDE Plasma 6 on Arch/CachyOS, Wayland or X11.)

## Users

People who own a JBL Quantum headset (verified on the **Quantum 810 Wireless**
and **Quantum 650 Wireless**, with reported support on the **350**, **400**,
**650X**, and **910P**) and game on Linux (Arch, CachyOS, Manjaro), many of
whom left Windows and the vendor's QuantumENGINE app behind.
The maintainer is one of them. They expect the headset's features to simply
work on Linux, without Windows or vendor software.

## Product Purpose

Control the headset from Linux: noise control (Off / ANC / TalkThru),
sidetone, lights and lighting effects, a PC-side equalizer, and device status
(battery, mic, game/chat dial, firmware). Success is never needing Windows for
this headset.

## Positioning

The only way to drive this headset on Linux, built on a protocol that was
reverse-engineered from the device, with every command checked on real
hardware. It is unofficial and not affiliated with JBL or Harman; nothing may
suggest otherwise.

## Operating Context

- A background service (`quantumengined`; `quantumengine --tray` still starts
  it) owns the dongle, the EQ, update checks and the tray icon. The window,
  the Plasma widget and `quantumenginectl` are all clients of it over D-Bus,
  and start it when it isn't running.
- Quick toggles (noise control, lights, EQ on/off) usually happen from the
  tray or the Plasma widget. The window is opened now and then for lighting,
  the EQ, update notices and device details, then closed.
- Typical scene: a gaming desk, often during or between game sessions.

## Capabilities and Constraints

- The headset can be absent (no dongle), inaccessible (udev rule missing),
  off/out of range, or ready. The background service can also be down.
- One write at a time: controls lock while a change is pending, until the
  headset confirms it.
- The headset cannot report its lighting; the app shows what it last applied.
  Up to three zones (logo, ring, notch depending on model); both earcups always
  match. Up to MAX_SLOTS colours per zone, 7 JBL effects, speed 0–100 and
  brightness 0–100 (solid colours only).
- The game/chat dial and mic boom are physical and read-only. On the Quantum
  650, charging state, microphone mute, automatic power-off, and optional
  software game/chat mixing are supported too.
- The EQ runs on the PC (PipeWire) and works with the headset off: on/off, one
  of 19 profiles, headset tuning Off / JBL stereo / JBL surround (810).
  Profiles were extracted by alessandromrc and tested by DefSteam; both are
  credited in the README and the profile source (not in the window).
- Updates: daily GitHub check, inline release notes preview, install via
  pacman with a password prompt.
- On the 810 over the dongle: spatial sound is PC-side (Virtual surround 7.1),
  and auto-off, charging state, and hardware volume aren't available — don't
  show controls a model doesn't support.
- Default window 1100×740 (landscape, two columns), minimum 360×520, resizable; two columns from 840px
  wide.

## Brand Commitments

- Name: QuantumEngine. App icon/logo: a white "Q" ring with a violet outline
  around Tux, on a transparent background
  (`crates/quantumengined/icon.png`, `packaging/assets/`).
- Voice: plain, precise, no hype (as in the README).
- Must not imitate JBL's branding or QuantumENGINE's interface.

## Evidence on Hand

Real device data shapes only (battery %, firmware strings, serial, paired host
name). No screenshots, testimonials or user counts exist; none may be invented.

## Product Principles

1. State first: the headset's real condition is readable at a glance before any
   control.
2. Truthful controls: never show a state the device has not confirmed, and say
   when something is remembered rather than read.
3. Linux-native: sits comfortably on a Plasma desktop beside the tray and
   widget; no vendor-app mimicry.
4. Gentle with the hardware: one write at a time, nothing fires on its own.
