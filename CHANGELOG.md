# Changelog

All notable changes to QuantumEngine are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project uses semantic versioning.

## [Unreleased]

## [0.6.0] - 2026-12-31

### Added
- **Saved lighting presets:** five starter presets (*Violet pulse*, *Ice wave*, *Warm amber*, *Soft white*, *Neon drift*) plus user-saved presets stored in `$XDG_CONFIG_HOME/quantumengine/lighting_presets.json`. Cards show miniature earcup zone previews matching the active model's zones, hover to preview live in Fig. 1, single-click to apply immediately when connected (or select as a draft when off), and support inline save, one-click update when editing a saved preset, rename, and delete with inline confirmation.
- **Notch light in Fig. 1:** headsets that list the `notch` zone (Quantum 910/910P/910X/One) now render the bottom earcup notch LED and animation in the figure, while 1- and 2-zone models leave it hidden.
- **In-app release notes preview:** the update banner now shows a collapsible **Release notes** section pulled from the GitHub release body (no extra network request).

### Changed
- The **Lights** callout on Fig. 1 now shows the active/draft preset name (e.g. `On · Ice wave`) when it matches a preset, falling back to the effect name for custom setups.

### Changed
- Gave the app icon a transparent background ([#17](https://github.com/sidmax7/QuantumEngine/pull/17), by [@Enadeag](https://github.com/Enadeag)).
- Added `concurrency` auto-cancellation and `paths-ignore` for `CHANGELOG.md` and `reverse engineer/**` in `.github/workflows/check.yml` to save Actions minutes.
- Removed the duplicate `quantum_engine_linux.png` from the repo root (identical to `quantum-linux/packaging/assets/logo.png`) and updated `quantum-linux/PRODUCT.md`.

### Fixed
- Drained stale queued `Event::Dial` notifications after re-reading the Quantum 650 dial position so rapid wheel spins don't trigger redundant `GET` round-trips.

## [0.5.6] - 2026-12-31

### Added
- **Opt-in `0x88` envelope `GET` probe helper:** a **Check 650-style reads** button in the Device tab (and `quantumenginectl unverified probe --envelope`) that sends read-only `GET` queries on `0x88` devices without changing any settings.
- **Quantum 650X Wireless (`0ecb:213b`) support:** unverified `0x88` models whose descriptor declares `0x88` without `0x68` automatically select the 650 envelope protocol once opted in under **Device → Use this headset**, while 810/910 variants stay on the 810 report protocol by default. Added `0ecb:213b` to `70-jbl-quantum.hwdb` for the Plasma mute-key fix and marked Quantum 650X as reported working in the README ([#9](https://github.com/sidmax7/QuantumEngine/issues/9)).
- **README credits** updated for all merged PR contributors and upstream 650 protocol references (`alessandromrc`, `DefSteam`, `jcv-dev`, `tonymark0`, `Enadeag`, `jblq-650-linux`, `Quantum650Control`, `MyJBxHeadsetControl`).

### Changed
- Updated **Quantum 910P (`0ecb:20a2`)** status from issue [#11](https://github.com/sidmax7/QuantumEngine/issues/11) (all reads, ANC, sidetone, lights, all 3 lighting zones, and EQ reported working).
- Marked **Quantum 400** lighting ([#4](https://github.com/sidmax7/QuantumEngine/issues/4)) and **Quantum 350** ([#14](https://github.com/sidmax7/QuantumEngine/issues/14)) confirmed working in `0.5.2`.

### Fixed
- **Quantum 650 game/chat dial showing centre (`8`) after power-on:** re-read the dial position when the headset announces it, matching the existing `MicMuted` workaround ([#15](https://github.com/sidmax7/QuantumEngine/issues/15) / [#16](https://github.com/sidmax7/QuantumEngine/pull/16), by [@Enadeag](https://github.com/Enadeag)).

## [0.5.2] - 2026-12-27

### Added
- **Quantum 650 Wireless (`0ecb:2125`, `0ecb:2126`) support:** `0x88`/`0x86` envelope protocol, charging state, microphone mute, automatic power-off timer, `70-jbl-quantum.hwdb` Plasma mute-repeat fix, and opt-in software game/chat mixing (`chatmix`) ([#13](https://github.com/sidmax7/QuantumEngine/pull/13), by [@tonymark0](https://github.com/tonymark0)).
- **Quantum 350 Wireless (`0ecb:206b`) support:** catalogued from issues [#5](https://github.com/sidmax7/QuantumEngine/issues/5) and [#8](https://github.com/sidmax7/QuantumEngine/issues/8), skipping absent reads and hiding absent ANC/lights controls ([#10](https://github.com/sidmax7/QuantumEngine/pull/10), by [@jcv-dev](https://github.com/jcv-dev)).
- **Third lighting zone (`Zone::Notch`, `0x02`)** for Quantum 910, 910P, 910X, and One across the protocol, daemon, CLI (`rgb notch` / `rgb all`), and Lights tab. Only sent by the GUI when the active model lists `notch`.
- **Descriptor feature-ID reporting** in `probe.rs`, flagging devices that declare `0x88` as likely envelope-protocol headsets without writing to them.

### Fixed
- **Quantum 400 (`0ecb:20ee`) live lighting:** updated wired lighting writes to match a Windows Wireshark capture from issue [#4](https://github.com/sidmax7/QuantumEngine/issues/4) (`Zone::Logo` only, no `0x4A` read or `0x4B 0x00` off step, followed by `0x4B 0x01` after the last frame).
- Handled optional `LightingDto.notch` in the UI store so existing `lighting.json` files stay backwards-compatible.

## [0.5.1] - 2026-11-14

### Fixed
- Sent RGB lighting colours directly as picked instead of applying the screen-to-LED conversion that shifted mixed colours (e.g. orange rendering as red, issue [#4](https://github.com/sidmax7/QuantumEngine/issues/4)).

## [0.5.0] - 2026-11-07

### Added
- Matched sound outputs by USB vendor/product ID in PipeWire instead of name.
- Output volume control (0–150% boost) in the app, Plasma widget, and CLI.

### Fixed
- Wired Quantum 400 fixes for output detection and lighting.

## [0.4.10] - 2026-11-01

### Fixed
- Sent and restored Quantum 400 lights the way JBL's app does.

## [0.4.9] - 2026-10-31

### Changed
- Improved device control interface detection for wired models.

## [0.4.8] - 2026-10-26

### Added
- Initial wired **Quantum 400** support (`0ecb:20ee`).

## [0.4.7] - 2026-10-21

### Fixed
- Sent animated lighting effects undimmed so they preserve their colour mix.

## [0.4.6] - 2026-10-21

### Added
- Colour wheel picker in the Lights editor.

### Fixed
- LED-accurate colours and corrected lighting speed direction (higher = faster).

## [0.4.5] - 2026-10-21

### Added
- Headset model catalogue (`jbl_quantum::models`) with per-feature support tracking and generated README hardware table.
- Real lighting speed control, zone-specific JBL effects (7 effects total), and up to 10 palette colours per zone.

## [0.4.4] - 2026-10-17

### Fixed
- Added D-Bus method timeouts and startup synchronization to prevent deadlocks and hanging clients.
- Prevented in-app update hangs from leftover background processes by logging `pacman` output to a file.

## [0.4.3] - 2026-10-17

### Changed
- Replaced `tauri-plugin-window-state` with custom window state management.

## [0.4.2] - 2026-10-16

### Added
- Safe read-only probing, opt-in access grant (udev rule), and per-feature write gating for unverified JBL Quantum models.

## [0.4.1] - 2026-10-16

### Added
- Drawn headset figure, EQ dock, pill tabs, updated Plasma widget layout, and colour setting ([#3](https://github.com/sidmax7/QuantumEngine/pull/3), by [@DefSteam](https://github.com/DefSteam)).
- Animated slide buttons.

## [0.4.0] - 2026-10-16

### Added
- Custom EQ profiles (import/edit/delete).
- Room-based virtual 7.1 surround sound over PipeWire (MIT KEMAR HRTF).
- Landscape window layout.

## [0.3.0] - 2026-10-16

### Added
- Virtual surround status, updated README files with EQ credits, and refreshed frontend dependencies.

## [0.2.1] - 2026-09-20

### Fixed
- Exit early when the D-Bus tray service is already running.

## [0.2.0] - 2026-09-18

### Added
- D-Bus IPC architecture with `quantumengined` background service, system tray icon, KDE Plasma widget, and device simulator.

## [0.1.0] - 2026-09-16

### Added
- Initial QuantumEngine release with rebrand, application icons, desktop entry, and Arch `PKGBUILD` packaging.

[Unreleased]: https://github.com/sidmax7/QuantumEngine/compare/v0.6.0...HEAD
[0.6.0]: https://github.com/sidmax7/QuantumEngine/compare/v0.5.6...v0.6.0
[0.5.6]: https://github.com/sidmax7/QuantumEngine/compare/v0.5.2...v0.5.6
[0.5.2]: https://github.com/sidmax7/QuantumEngine/compare/v0.5.1...v0.5.2
[0.5.1]: https://github.com/sidmax7/QuantumEngine/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/sidmax7/QuantumEngine/compare/v0.4.10...v0.5.0
[0.4.10]: https://github.com/sidmax7/QuantumEngine/compare/v0.4.9...v0.4.10
[0.4.9]: https://github.com/sidmax7/QuantumEngine/compare/v0.4.8...v0.4.9
[0.4.8]: https://github.com/sidmax7/QuantumEngine/compare/v0.4.7...v0.4.8
[0.4.7]: https://github.com/sidmax7/QuantumEngine/compare/v0.4.6...v0.4.7
[0.4.6]: https://github.com/sidmax7/QuantumEngine/compare/v0.4.5...v0.4.6
[0.4.5]: https://github.com/sidmax7/QuantumEngine/compare/v0.4.4...v0.4.5
[0.4.4]: https://github.com/sidmax7/QuantumEngine/compare/v0.4.3...v0.4.4
[0.4.3]: https://github.com/sidmax7/QuantumEngine/compare/v0.4.2...v0.4.3
[0.4.2]: https://github.com/sidmax7/QuantumEngine/compare/v0.4.1...v0.4.2
[0.4.1]: https://github.com/sidmax7/QuantumEngine/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/sidmax7/QuantumEngine/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/sidmax7/QuantumEngine/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/sidmax7/QuantumEngine/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/sidmax7/QuantumEngine/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/sidmax7/QuantumEngine/releases/tag/v0.1.0
