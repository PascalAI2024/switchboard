# HID Reachability Matrix (P0.3)

## Purpose

Establish the honest-scope boundary for Switchboard on Windows ([ADR-006](DECISIONS.md), [PLAN.md](../PLAN.md) P0.3): for each real test device on hand (including at least one keyboard and one mouse), record which HID top-level collections can be opened from unprivileged userspace, whether their report descriptors and Feature reports can be read, and which Output reports are declared.

Windows intentionally claims exclusive read/write ownership over system keyboard (`0x0001:0x0006`) and mouse (`0x0001:0x0002`) top-level collections to prevent keylogging. A refusal to open those collections is an expected, valid result to document here — not a bug in `switchboard-core` or `hidapi`. Vendor configuration interfaces typically live on separate vendor-defined collections (`0xFF00`–`0xFFFF`).

## Method

- **Host:** Windows 11, standard unprivileged userspace process (no admin elevation, no kernel filter driver).
- **Tool:** `sbprobe reach` (optionally scoped with `--vid <hex> --pid <hex>`, or `--json` for raw output).
- **Safety:** `sbprobe reach` is strictly read-only. It opens each collection, reads and parses the HID report descriptor, and calls `get_feature_report` once per declared Feature report ID. It never sends Output or `SET_FEATURE` reports.
- **Privacy:** Never record serial numbers in this table or in committed evidence.

## Matrix

| Device | VID:PID | Interface | Usage page:usage | Opens | Descriptor | Feature reads | Output reports declared | Notes |
|---|---|---|---|---|---|---|---|---|
| | | | | | | | | |
