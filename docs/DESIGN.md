# Design direction

Switchboard replaces vendor control panels that are loud, heavy and branded. Its UI is the
opposite: a quiet instrument panel that looks like part of Windows, opens fast, shows the
device's real state and gets out of the way. This file binds every UI change; change it here
first if a screen needs something it does not cover.

## Character

- **Utility, not showroom.** No hero art, no product renders, no gradients, no glow.
- **Rows, not cards.** Lists with hairline dividers and aligned columns. No boxed tiles, no
  stat cards, no drop shadows on content.
- **Honest state.** Every control shows where its value came from: read from the device,
  set by us this session, or unknown (many devices are write-only). Unknown is a normal state,
  shown as an em dash with a short reason, never as an error.

## Layout

- Window opens at 1000x700, minimum 720x480.
- Left rail (240 px): two sections, **Monitors** and **Devices**, each a plain list of
  device names with a one-line secondary text (connection or VID:PID). Selected row has an
  accent bar on the left edge.
- Right pane: the selected device. Header row with name, secondary details in monospace
  (VID:PID, interface, module id), then one row per capability: label on the left (160 px
  column), control on the right, provenance text under the control in the muted color.
- An "All monitors" pseudo-device at the top of Monitors when two or more are present.

## Controls from capabilities (no per-device UI code)

| Capability shape | Control |
|---|---|
| Range (min, max, step) | Slider plus a numeric field; writes on release and on Enter |
| Enum (few values, <= 6) | Segmented control |
| Enum (many values) | Select |
| Toggle | Switch |
| Read-only value | Text |
| Unknown current value | Control enabled, value shown as "—", provenance "device does not report this" |

A write in flight shows a small spinner beside the control. A failed write reverts the
control to the last known value and shows the error inline under it, in the danger color,
until the next successful write.

## Type

- UI: `"Segoe UI Variable", "Segoe UI", system-ui, sans-serif`, 14 px base, 1.45 line height.
  Section labels 12 px uppercase with 0.06em tracking in the muted color.
- Data (hex ids, byte values, paths): `"Cascadia Mono", Consolas, ui-monospace, monospace`, 13 px.

## Color

Follow the OS theme via `prefers-color-scheme`. Tokens (CSS custom properties):

| Token | Light | Dark |
|---|---|---|
| `--bg` | `#f7f7f8` | `#1b1c1f` |
| `--surface` | `#ffffff` | `#232428` |
| `--text` | `#1c1d21` | `#e8e8ea` |
| `--muted` | `#6b6e76` | `#9a9da5` |
| `--line` | `#e3e4e8` | `#33353a` |
| `--accent` | `#2f6fdf` | `#6c9cf0` |
| `--danger` | `#c4352b` | `#f0766c` |

One accent only. No other hues except the danger color.

## Motion

State transitions of 120 ms ease-out (hover, selection, spinner fade). Nothing else moves.

## Keep

The P0 device list (grouped VID:PID rows, hex usage pages) stays available as a "Raw HID"
diagnostic view behind a link at the bottom of the left rail.
