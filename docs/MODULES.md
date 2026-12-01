# Device modules — specification v0

A module is **one JSON file describing one device's settings protocol**. The Rust engine
(`switchboard_core::module`) interprets it directly; contributors ship declarative data,
never code ([ADR-004](DECISIONS.md)).

The normative JSON Schema (Draft 2020-12) lives at
[`schema/module.v0.json`](../schema/module.v0.json). CI validates every file under
`modules/**/*.json` against that schema, loads it with `module::load`, and replays every
matching capture under `captures/*.json`.

## Design rules

1. **Capability-oriented.** A module declares settings using a small capability vocabulary
   (`range`, `enum`, `toggle`, under canonical names like `dpi`, `polling_rate`,
   `profile_slot`, `battery`). The UI renders controls from capabilities with zero
   per-device UI code.
2. **Byte templates, not scripts.** Reports are declared as hex byte templates with typed
   placeholders and optional named checksums. No expressions, no branches, no loops in v0 —
   a protocol v0 cannot express is spec feedback for v1, not a reason to embed a scripting
   language.
3. **Identity is revision-aware.** `match` requires `vendor_id` and `product_id` and accepts
   optional `usage_page`, `usage`, `interface`, and `release_number`, because vendors expose
   multiple HID collections per device and silently revise controllers under one product name.
4. **Evidence travels with the module.** A module PR includes a serial-stripped, path-stripped
   capture under `captures/` so CI can replay-check that the module reproduces real hardware
   traffic byte for byte.

## Reference module (Logitech LIGHTSPEED HID++ 2.0)

```json
{
  "$schema": "https://raw.githubusercontent.com/PascalAI2024/switchboard/main/schema/module.v0.json",
  "schema_version": 0,
  "id": "logitech-lightspeed-hidpp-mouse",
  "name": "Logitech LIGHTSPEED mouse (HID++ 2.0, via receiver)",
  "match": {
    "vendor_id": "0x046D",
    "product_id": "0xC547",
    "usage_page": "0xFF00",
    "usage": "0x0002"
  },
  "transport": {
    "send": "output",
    "receive": "input",
    "report_length": 20,
    "timeout_ms": 1000,
    "error": "11 {device_index:u8} FF"
  },
  "constants": {
    "device_index": 1
  },
  "session": [
    {
      "id": "dpi_feature",
      "send": "11 {device_index:u8} 00 0B 22 01",
      "expect": "11 {device_index:u8} 00 0B",
      "capture": { "offset": 4, "type": "u8" }
    },
    {
      "id": "rate_feature",
      "send": "11 {device_index:u8} 00 0B 80 60",
      "expect": "11 {device_index:u8} 00 0B",
      "capture": { "offset": 4, "type": "u8" }
    }
  ],
  "capabilities": {
    "dpi": {
      "kind": "range",
      "min": 100,
      "max": 25600,
      "step": 50,
      "unit": "DPI",
      "read": {
        "send": "11 {device_index:u8} {dpi_feature:u8} 2B 00",
        "expect": "11 {device_index:u8} {dpi_feature:u8} 2B",
        "parse": { "offset": 5, "type": "u16be" }
      },
      "write": {
        "send": "11 {device_index:u8} {dpi_feature:u8} 3B 00 {value:u16be}",
        "expect": "11 {device_index:u8} {dpi_feature:u8} 3B"
      }
    },
    "polling_rate": {
      "kind": "enum",
      "unit": "Hz",
      "values": [
        { "value": 1000, "wire": 1 },
        { "value": 500, "wire": 2 },
        { "value": 250, "wire": 4 },
        { "value": 125, "wire": 8 }
      ],
      "read": {
        "send": "11 {device_index:u8} {rate_feature:u8} 1B",
        "expect": "11 {device_index:u8} {rate_feature:u8} 1B",
        "parse": { "offset": 4, "type": "u8", "map": "wire" }
      },
      "write": {
        "send": "11 {device_index:u8} {rate_feature:u8} 2B {value:wire:u8}",
        "expect": "11 {device_index:u8} {rate_feature:u8} 2B"
      }
    }
  },
  "quirks": {
    "settle_ms": 20
  },
  "provenance": {
    "captured_with": "sbprobe hidpp --trace (independent hand-written client)",
    "capture": "captures/logitech-lightspeed-hidpp-mouse.json",
    "verified": "replay"
  }
}
```

## Field reference

### Top-level fields

- `$schema` (optional string): schema URI for editor tooling.
- `schema_version` (required integer, `0` for v0): checked first by `module::load`. Any value
  greater than the engine's `SUPPORTED_SCHEMA_VERSION` is rejected immediately.
- `id` (required lowercase kebab-case string): unique module identifier across the registry.
- `name` (required string): display name.
- `match` (required object): `vendor_id` and `product_id` (`"0xXXXX"`), plus optional
  `usage_page`, `usage`, `interface` (integer), and `release_number` (`"0xXXXX"`).
- `transport` (required object):
  - `send`: `"output"` or `"feature"`.
  - `receive`: `"input"` or `"feature"`.
  - `report_length`: integer `1..=4096`. Every rendered `send` template is zero-padded to
    `report_length` bytes (templates longer than `report_length` are a load-time error).
  - `timeout_ms`: optional integer (default `1000`).
  - `error`: optional `expect`-style prefix template (referencing `constants` only). Any
    received frame matching this prefix terminates the exchange with a device error.
- `constants` (optional map of `name -> integer`): fixed protocol constants. In v0, receiver
  slot indices (e.g. `"device_index": 1`) are fixed constants; dynamic receiver slot
  discovery is deferred to a future revision.
- `session` (optional array): ordered initialization steps executed once before the first
  capability `read` or `write`. Each step may declare `expect` and `capture: { offset, type }`
  to bind `step.id` as a variable for subsequent session steps and all capabilities.
- `capabilities` (required non-empty map): declarative capability definitions.
- `quirks` (optional object): `settle_ms` enforces a minimum delay between consecutive writes.
- `provenance` (optional object): `captured_with`, optional `capture` path, and `verified`
  (`"replay"`, `"on-device"`, or `"unverified"`).

### Templates and types

Templates are whitespace-separated tokens:

- **Hex literals**: two hex digits (`00`..`FF`, case-insensitive).
- **Wildcards**: `??` matches any single byte. Valid in `expect` and `transport.error` only;
  rejected at load time in `send` templates.
- **Placeholders**: `{name:type}` or `{value:wire:type}`.
  - Supported `type`s: `u8`, `u16be`, `u16le`, `u32be`, `u32le`.
  - Variable names resolve from `constants`, earlier `session` captures, and (in capability
    `write` templates only) `value`. Unknown names are rejected at load time, never at runtime.
  - `{value:wire:type}` is valid on `enum` and `toggle` capabilities and encodes the mapped
    wire integer instead of the logical value.

### Matching replies (`expect` and `error`)

`expect` is a byte prefix (with optional `??` wildcards). When waiting for a reply, the engine
reads frames until the deadline:

1. If `transport.error` is configured and matches the frame prefix, the engine returns a
   device error immediately.
2. If `expect` matches the frame prefix, the frame is accepted.
3. Otherwise the frame is skipped (allowing coexistence with vendor software such as G HUB or
   asynchronous device notifications on the same HID handle) until `timeout_ms` expires.

### Capability kinds

Every capability must declare at least `read` or `write`:

- **`range`**: `min`, `max`, optional `step` (default `1`), optional `unit` and `label`.
  Writes validate `min <= value <= max` and `(value - min) % step == 0` before sending.
- **`enum`**: non-empty `values` array of `{ "value": <int>, "wire"?: <int>, "label"?: <str> }`.
  If `wire` is omitted it defaults to `value`. Writes validate membership in `values` before
  sending. On `read`, `"map": "wire"` translates the wire integer back to `value`.
- **`toggle`**: distinct `on` and `off` wire integers. Logical values are `1` (on) and `0`
  (off); writes reject any other integer before sending. On `read`, `"map": "wire"` translates
  `on -> 1` and `off -> 0`.

A capability that omits `read` has an **unknown current value**: `Engine::read` returns
`Ok(None)` without performing any I/O. Callers and UI layers treat `None` as a first-class
state, never an error.

### Checksums

Any `send` operation (in `session`, `read`, or `write`) may attach an optional `checksum`:

```json
"checksum": { "algo": "crc16_ccitt", "range": [0, 18], "at": 18 }
```

Checksums are computed over the half-open slice `buf[range[0]..range[1]]` of the rendered,
zero-padded report buffer and written in place at `at` (`[at, at + 1]` big-endian for 16-bit
algorithms).

| `algo` | Width | Definition | Check vector (`"123456789"`) |
|---|---|---|---|
| `sum8` | 1 byte | Wrapping sum modulo 256 | `0xDD` |
| `xor8` | 1 byte | Bitwise XOR fold | `0x31` |
| `crc8` | 1 byte | CRC-8/SMBUS (poly `0x07`, init `0x00`, refin `false`, refout `false`, xorout `0x00`) | `0xF4` |
| `crc16_ccitt` | 2 bytes (BE) | CRC-16/CCITT-FALSE (poly `0x1021`, init `0xFFFF`, refin `false`, refout `false`, xorout `0x0000`) | `0x29B1` |

## Capture format v0 and replay verification

Capture files live under `captures/` and store payload-only exchanges with **no serial numbers
and no platform device paths**:

```json
{
  "schema_version": 0,
  "device": {
    "vendor_id": "0x046D",
    "product_id": "0xC547",
    "usage_page": "0xFF00",
    "usage": "0x0002"
  },
  "steps": [
    {
      "action": "session",
      "frames": [
        { "dir": "out", "data": "11 01 00 0B 22 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00" },
        { "dir": "in",  "data": "11 01 00 0B 07 00 02 00 00 00 00 00 00 00 00 00 00 00 00 00" }
      ]
    },
    {
      "action": "read dpi",
      "frames": [
        { "dir": "out", "data": "11 01 07 2B 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00" },
        { "dir": "in",  "data": "11 01 07 2B 00 03 20 00 00 00 00 00 00 00 00 00 00 00 00 00" }
      ]
    },
    {
      "action": "write dpi=1600",
      "frames": [
        { "dir": "out", "data": "11 01 07 3B 00 06 40 00 00 00 00 00 00 00 00 00 00 00 00 00" },
        { "dir": "in",  "data": "11 01 07 3B 00 06 40 00 00 00 00 00 00 00 00 00 00 00 00 00" }
      ]
    }
  ]
}
```

Supported step `action` labels:

- `"session"` — executes `Engine::run_session` and compares every outgoing frame byte for byte.
- `"read <cap>"` — executes `Engine::read(cap)` and compares outgoing frames byte for byte.
- `"write <cap>=<value>"` — executes `Engine::write(cap, value)` and compares outgoing frames.
- `"probe"` (or `"probe ..."`) — non-capability discovery traffic (e.g. `get_dpi_list`) recorded
  for trace completeness by `sbprobe hidpp --trace`; skipped during module replay.

During replay (`switchboard_core::module::replay::check` / `sbprobe module replay`), captured
`in` frames are served to the engine in order (including any interleaved vendor traffic, which
the engine's `expect` matcher must skip) and every byte sent by the engine is compared against
the captured `out` frames. Any byte difference is reported as
`{ step, frame, offset, expected, actual }`.

## Registry layout

```
modules/
  <vendor-slug>/
    <device-slug>.json
captures/                # payload-only evidence, serials and paths stripped
schema/module.v0.json    # JSON Schema Draft 2020-12; CI validates every module against it
```

## Resolved P1 design decisions

The five open questions from the P0 draft are settled for v0:

1. **Checksums / CRCs — fixed named vocabulary.** Each `send` accepts an optional
   `checksum: { algo, range: [start, end), at }` with four built-in algorithms (`sum8`,
   `xor8`, `crc8`, `crc16_ccitt`). This covers the overwhelming majority of USB HID vendor
   protocols without introducing expressions or scripts; new algorithms can be added in a
   minor schema bump if real captures in P3 demand them.
2. **Handshakes — module-level ordered `session` array.** Protocols like Logitech HID++ 2.0
   resolve dynamic runtime handles (feature indices) once per session and reuse them across
   every capability. A top-level `session` list with `capture` bindings models that cleanly
   and runs once before the first `read`/`write`, rather than duplicating handshake steps per
   capability.
3. **Reading current state — `None` is first-class.** Capabilities that omit `read` return
   `Ok(None)` from `Engine::read` without touching the device. Write-only hardware settings
   are valid in v0, and the UI displays an unknown/write-only state rather than failing.
4. **Keymaps — deferred to v1.** Full key remapping involves multi-packet transfers, key
   matrix coordinates, layer tables, and device-specific keycode maps that do not fit v0's
   single-report scalar templates. Deferring keymaps keeps v0 small, verifiable, and focused
   on scalar settings (`range`, `enum`, `toggle`) until real P3 captures inform the v1
   bulk/table design.
5. **Versioning — explicit `schema_version` integer.** Every module carries both `$schema`
   (for editors and JSON Schema validators) and an integer `schema_version` (currently `0`).
   `module::load` checks `schema_version <= SUPPORTED_SCHEMA_VERSION` and refuses newer
   versions cleanly with `UnsupportedSchemaVersion`. Future breaking revisions will increment
   `schema_version` alongside a new `schema/module.vN.json` file.
