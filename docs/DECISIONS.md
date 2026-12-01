# Architecture Decision Records

Format: context → decision → consequences. Reverse-chronological additions; never edit a
decided ADR, supersede it.

---

## ADR-001 — Tauri v2 over Electron / WinUI / raw Win32

**Context.** The product's entire thesis is that device software should not be a heavy
resident. Shipping the hub as a 300MB Electron app with its own updater would recreate
the disease. WinUI/.NET is off-stack for this team; raw Win32 makes UI iteration too
expensive.

**Decision.** Tauri v2: Rust binary + system webview, React/TS/Vite frontend.

**Consequences.** Small installer and memory footprint; the UI layer is the team's home
turf; the Rust side doubles as the core's process host. Cost: Tauri's Windows webview
(WebView2) is an Edge dependency — acceptable, it ships with Windows 11.

---

## ADR-002 — Rust core, not Node/Bun native HID bindings

**Context.** The core must (a) speak raw HID feature/output reports, (b) optionally run
as a tray resident or service with near-zero footprint, (c) never require a JS runtime
to be resident. `node-hid` exists but drags a runtime into residency.

**Decision.** Core in Rust. Candidate crates to verify in P0: `hidapi` (transport),
`windows-rs` (device notifications), `ddc-hi` (DDC/CI), `serde`/`schemars` (modules),
`specta`/Tauri IPC for typed TS bindings.

**Consequences.** Two-language repo (Rust core, TS everywhere else) — mitigated by
generated TS bindings and by keeping all tooling/scripts in Bun+TS. The team's Rust
surface is small and isolated to transport + engine.

---

## ADR-003 — Delegate lighting to OpenRGB; delegate LampArray to Windows

**Context.** OpenRGB has already crowdsourced lighting protocols for on the order of a
thousand devices under GPLv2, and exposes an SDK server protocol for third-party
control. Windows Dynamic Lighting handles HID LampArray devices at the OS level.
Re-implementing either is years of duplicated reverse engineering with zero
differentiation.

**Decision.** Switchboard never implements lighting protocols. It ships an OpenRGB SDK
*client* bridge (talks to a local OpenRGB server over its network protocol — no GPL
code linkage) and leaves LampArray devices to Windows Settings.

**Consequences.** Lighting users need OpenRGB installed — an acceptable dependency on
the best tool in class. Switchboard's scope stays sharply "settings + monitors +
contributor funnel," which is the unclaimed gap.

---

## ADR-004 — Declarative JSON modules, not code plugins

**Context.** OpenRGB's contribution unit is C++ controller code: high contribution bar,
requires trusting contributed code. libratbag and Vial demonstrate data-driven device
definitions. The AI-assisted capture workflow can only ever emit *data* safely.

**Decision.** Device support is a schema-validated JSON file interpreted by the engine.
No scripting in v0; protocols the format can't express are spec feedback
([MODULES.md](MODULES.md)).

**Consequences.** Low contribution bar, machine-verifiable PRs (schema + capture
replay), no arbitrary-code risk. Cost: genuinely gnarly protocols (encryption, complex
handshakes) may be inexpressible — those devices wait for a deliberate spec revision
rather than an escape hatch.

---

## ADR-005 — MIT license now; revisit before external contributions arrive

**Context.** A public repo with no license is proprietary by default, which contradicts
the project's premise. MIT is the team default and frictionless. However: for a project
whose value concentrates in a crowdsourced registry, copyleft (GPL, like OpenRGB) is a
defensible strategy against proprietary strip-mining of the module registry.

**Decision.** MIT today. **Hard checkpoint:** re-decide (MIT vs GPL vs split licensing —
permissive engine, copyleft registry) before merging the first external module
contribution, because relicensing gets harder with every outside contributor.

**Consequences.** Zero friction now; a dated obligation on the roadmap (tracked in
PLAN.md P5).

---

## ADR-006 — Windows-first, userspace-only

**Context.** Linux already has libratbag; macOS is a different HID sandbox regime; the
gap is Windows. Kernel drivers would grant access to devices Windows claims exclusively,
at the cost of signing, security surface, and trust — the opposite of this project's
posture.

**Decision.** Windows is the only v1 target; all device access is userspace (hidapi /
WebView-adjacent APIs). Devices unreachable from userspace are documented out of scope.
Keep the core portable (hidapi is cross-platform) but spend no v1 effort on other OSes.

**Consequences.** Some devices (notably system keyboard boot interfaces) may be
partially or fully unreachable — P0 must verify reachability against real hardware
early, so scope claims stay honest.

---

## ADR-007 — P0 crate verification

**`hidapi` (`2.6.7`).** `hidapi`'s `Cargo.toml` defines `default = ["linux-static-hidraw", "illumos-static-libusb"]` alongside an opt-in `windows-native` feature (pure Rust over `windows-sys 0.61`). We chose the default C backend (`hidapi = "2.6.7"`, keeping default features and NOT enabling `windows-native`): on Windows, `build.rs` statically compiles upstream `etc/hidapi/windows/hid.c` via `cc` and links `setupapi` (MSVC is already required for Tauri v2), preserves Linux/macOS cross-platform builds without backend feature panics in `build.rs`, keeps `get_input_report` available, and avoids two `windows-native` 2.6.7 quirks visible in `src/windows_native/mod.rs` (`write()` returning `Ok(0)` on synchronous completion and `get_feature_report` not padding to `FeatureReportByteLength`). Status: **verified on hardware 2026-12-01**: enumeration of 20 collections, descriptors and feature reads on every collection, and HID++ output/input round trips with a reversible write on a Logitech LIGHTSPEED mouse ([REACHABILITY.md](REACHABILITY.md)).

**`ddc-hi` (`0.4.1`).** From the reference sources (`ddc-hi 0.4.1`, `ddc 0.2.2`, `ddc-winapi 0.2.2`), `ddc-hi`'s default features enable two Windows backends: `ddc-winapi` and `nvapi`. `ddc-winapi` enumerates monitors with `EnumDisplayMonitors` and `GetPhysicalMonitorsFromHMONITOR` and performs DDC/CI VCP read/write/capabilities/timing calls through Win32's low-level monitor configuration API (`GetVCPFeatureAndVCPFeatureReply`, `SetVCPFeature`, `CapabilitiesRequestAndCapabilitiesReply`, `SaveCurrentSettings`, `GetTimingReport`) via the legacy `winapi 0.3` crate; it does not support EDID or DDC table commands. `nvapi` talks I2C directly through NVIDIA's driver (`ddc-i2c` + `nvapi 0.1`) and does expose EDID and tables on NVIDIA GPUs. Both `ddc-hi` and `ddc-winapi` are passively maintained, and `ddc-hi` is not added to `Cargo.toml` in P0 (deferred to P2). Status: **Win32 path verified 2026-12-01, crate verified in P2**: a direct `dxva2` probe read VCP 0x10/0x12/0x60/0xD6 from an LG UltraGear and a Dell S2715H (the Dell does not return its capabilities string, so P2 must not depend on it). If `ddc-winapi`'s `winapi 0.3` bindings get in the way in P2, the replacement is the same handful of `dxva2` calls through `windows-rs`.

**`windows-rs`.** Deferred for P0 (not added as a direct dependency). P0.2–P0.5 are fully served by `hidapi` without direct Win32 calls. `windows-rs` (or `windows-sys`) will only be introduced when Switchboard needs Windows APIs `hidapi` does not cover — specifically USB/HID hotplug notifications (`WM_DEVICECHANGE` / `CM_Register_Notification`), global hotkeys for the P2 opt-in tray resident, or a direct replacement for `ddc-winapi`'s legacy `winapi 0.3` bindings in P2. Status: **deferred, confirmed by P0**: nothing in P0.2-P0.5 needed a direct Win32 call.

---

## ADR-008 — Direct Win32 FFI for DDC/CI and EDID instead of `ddc-hi`

**Context.** P2 monitor control needs two things on Windows: DDC/CI VCP read/write/capabilities calls (`dxva2`) and human-readable monitor names plus stable monitor IDs derived from EDID (`user32` + `advapi32`), because Windows reports monitors such as the LG UltraGear merely as `"Generic PnP Monitor"`. `ddc-hi` (`0.4.1`) defaults to `ddc-winapi` plus `nvapi`: `ddc-winapi` does not expose EDID, both crates are passively maintained, and pulling in `ddc-hi` drags legacy `winapi 0.3` and `nvapi` into a binary whose core thesis is minimal footprint. The required Win32 surface is only ten functions (`EnumDisplayMonitors`, `GetMonitorInfoW`, `EnumDisplayDevicesW`, `GetNumberOfPhysicalMonitorsFromHMONITOR`, `GetPhysicalMonitorsFromHMONITOR`, `DestroyPhysicalMonitors`, `GetVCPFeatureAndVCPFeatureReply`, `SetVCPFeature`, `GetCapabilitiesStringLength`, `CapabilitiesRequestAndCapabilitiesReply`, plus `RegGetValueW` for the `EDID` registry blob).

**Decision.** Do not add `ddc-hi` (or `winapi` / `windows-sys` for DDC/CI). Call Win32 directly from `switchboard-core::ddc` using hand-written `unsafe extern "system"` declarations linked against `dxva2`, `user32`, and `advapi32`, gated behind `#[cfg(windows)]`. Parse the 128-byte EDID base block in pure Rust (discarding serial strings from tag `0xFF`), release physical monitor handles through an RAII `DestroyPhysicalMonitors` guard, and return `CoreError::Unsupported` from the public DDC functions on non-Windows targets so the workspace still compiles and runs unit tests everywhere.

**Consequences.** Zero new crate dependencies and zero `winapi 0.3` / `nvapi` bloat in `switchboard-core`; EDID names and stable `<pnp><product_code>-<instance>` IDs work across all GPUs (not just NVIDIA). Cost: we own ~11 FFI function declarations and four `#[repr(C)]` struct definitions (`Rect`, `MonitorInfoExW`, `DisplayDeviceW`, `PhysicalMonitor`), all locked against Windows SDK layouts with unit-tested struct sizes.

---

## ADR-009 — Licence checkpoint resolved: MIT for engine and registry

**Context.** ADR-005 set a hard checkpoint: re-decide MIT, GPL or split licensing before
the first external module contribution is merged (PLAN P5.1). No external module PR exists
yet, so the checkpoint is still ahead of that merge.

**Decision.** The owner chose MIT (2026-12-01). One licence covers the whole repository:
the engine, the app, `modules/`, `captures/` and `schema/`. There is no split licence.

**Consequences.** ADR-005's checkpoint is closed. Contributors license their work under
MIT, and the pull request template says so. Changing the licence later needs every
contributor's agreement, so a future change would be decided as a new ADR before it is
made.
