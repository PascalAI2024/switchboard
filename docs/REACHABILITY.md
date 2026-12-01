# HID Reachability Matrix (P0.3)

## Purpose

Establish the honest-scope boundary for Switchboard on Windows ([ADR-006](DECISIONS.md), [PLAN.md](../PLAN.md) P0.3): for each real test device on hand (including at least one keyboard and one mouse), record which HID top-level collections can be opened from unprivileged userspace, whether their report descriptors and Feature reports can be read, and which Output reports are declared.

Windows claims exclusive read/write ownership of system keyboard (`0x0001:0x0006`) and mouse
(`0x0001:0x0002`) top-level collections. hidapi's Windows backend then retries the open with no
read/write access (`etc/hidapi/windows/hid.c`, `open_device(path, FALSE)`), so those collections
"open" but only for descriptor and feature-report calls: input reads and output writes stay
with the OS. That limited open is the expected result, not a bug. Vendor configuration
interfaces live on vendor-defined pages (`0xFF00`-`0xFFFF`) and open with full access.

## Method

- **Host:** Windows 11, standard unprivileged userspace process (no admin elevation, no kernel filter driver).
- **Tool:** `sbprobe reach` (optionally scoped with `--vid <hex> --pid <hex>`, or `--json` for raw output).
- **Safety:** `sbprobe reach` is strictly read-only. It opens each collection, reads and parses the HID report descriptor, and calls `get_feature_report` once per declared Feature report ID. It never sends Output or `SET_FEATURE` reports.
- **Privacy:** Never record serial numbers in this table or in committed evidence.

## Matrix

Run 2026-12-01 on the owner's Windows 11 PC, unprivileged, Logitech G HUB running. Raw output is
kept out of the repo (it carries device paths); the commands above reproduce it.

| Device | VID:PID | Interface | Usage page:usage | Opens | Descriptor | Feature reads | Output reports declared | Notes |
|---|---|---|---|---|---|---|---|---|
| Logitech LIGHTSPEED receiver + paired mouse | 046D:C547 | 0 | 0x0001:0x0002 (mouse) | ok* | ok | none declared | none | OS owns input |
| | | 1 | 0x0001:0x0006 (keyboard) | ok* | ok | none declared | 0x01 (LEDs) | OS owns input/output |
| | | 1 | 0x000C:0x0001, 0x0001:0x0080 | ok | ok | none declared | none | consumer / system control |
| | | 2 | 0xFF00:0x0001 (HID++ short) | ok | ok | none declared | 0x10 | |
| | | 2 | 0xFF00:0x0002 (HID++ long) | ok | ok | none declared | 0x11 | **Writable, proven**: HID++ 2.0 request/reply works; mouse at index 1 (HID++ 4.2, 32 features incl. 0x2201 DPI, 0x8060 report rate, 0x8100 onboard profiles). Report rate written 1 ms -> 2 ms and restored (P0.5) |
| CX 2.4G Wireless Receiver | 3554:FA09 | 0 | 0x0001:0x0006 (keyboard) | ok* | ok | none declared | 0x00 | OS owns input/output |
| | | 1 | 0x0001:0x0002 / 0x0006 / 0x0080, 0x000C:0x0001 | ok* / ok | ok | none declared | none | mouse, keyboard, system, consumer |
| | | 1 | 0xFF02:0x0002 | ok | ok | none declared | 0x13 | vendor config candidate; output not exercised (protocol unknown) |
| | | 1 | 0xFF04:0x0002 | ok | ok | 0x06: ok (9 bytes) | none | readable vendor state; P3 capture target |
| MSI MYSTIC LIGHT (motherboard RGB) | 1462:7D75 | 0 | 0x0001:0x0000 | ok | ok | 0x52, 0x53: ok (185 B); 0x80-0x82, 0xA0-0xA2: ok (242 B) | 0x01, 0x02, 0xD0, 0xFA, 0xFC | lighting: delegated to OpenRGB (ADR-003) |
| Generic USB Audio (board audio) | 0DB0:422D | 7 | 0xFFC0:0x0001 | ok | ok | none declared | 0x06 | out of scope |
| Logitech G HUB virtual keyboard | 046D:C232 | - | 0x0001:0x0006 | ok* | ok | none declared | 0x00 | software device, not hardware |
| Microsoft HID VHF (software) | 046D:4099 | - | 0x0059:0x0001 | ok | ok | 0x01 ok; 0x02-0x06 error | none | virtual HID framework device |
| Saitek virtual mouse/keyboard/hotkeys | 06A3:5021/5041/5081 | - | 0x0001:0x0002 / 0x0006, 0x000C:0x0001 | ok* | ok | none declared | none | software devices from an installed driver |

\* hidapi returned a handle, which for these keyboard and mouse usages is the no-access
fallback described above. That is inferred from Windows' rule and hidapi's code: hidapi does not
say which open succeeded, so `sbprobe` cannot report it.

### Findings

- Every collection enumerates and returns its report descriptor from unprivileged userspace.
- Keyboard and mouse collections are reachable only through the no-access handle, which is
  enough for descriptors and feature reports but not for input or output. Devices whose
  settings live on those collections alone are out of scope (ADR-006).
- Both wireless receivers expose separate vendor-defined collections, which is where their
  settings protocols live. Logitech's (HID++) is proven writable end to end. The CX receiver's
  `0xFF02`/`0xFF04` pages open with full access and answer feature reads; its protocol is the
  first P3 capture candidate.
- Concurrent access works: G HUB kept running while we exchanged HID++ messages on the same
  collection. Replies are matched on our software id (0x0B) and other traffic is skipped.
