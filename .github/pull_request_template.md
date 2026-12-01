## What changes

<!-- The problem, the fix, and the evidence for each claim. -->

## Device module checklist

Delete this section if the PR adds or changes no file under `modules/` or `captures/`.

- [ ] Device: name, VID:PID, usage page and usage of the interface the module matches
- [ ] Module validates against `schema/module.v0.json` (`cargo test -p switchboard-core --test modules`)
- [ ] A capture from the real device is committed under `captures/`, and
      `sbprobe module replay <module> <capture>` prints `REPLAY PASS` (paste the line)
- [ ] Every capability was written on the real device through the module, read back, and
      restored to its original value (paste the `sbprobe module write` output)
- [ ] No serial numbers, device paths, user names or other personal data in the module or
      the capture
- [ ] Writes stay inside the ranges the device reported; nothing was guessed

## Licence

By opening this PR you agree that your contribution is licensed under the MIT licence of
this repository (ADR-005).
