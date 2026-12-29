# ADR-0007 - Coverage ledger size and staging

Date: 2026-12-08. Status: accepted.

- The V21 raw inventory (`coverage/raw/V21.inventory.json`, ~10 MB, 26,448 members from 13 assemblies) is regenerable with `Worker.Inspect` on any machine with V21 and is **not committed** (git-ignored).
- The ledger `V21.json` (~6.5 MB text, member ids only, no Siemens doc text) is committed. The Siemens-binary guard's 5 MB limit is raised to 32 MB for `coverage/**/*.json` only; those files are still scanned for PE headers.
- While classification is in progress (AC-080, M1) the seeded ledger lives in `coverage/wip/V21.json`, which `tia-coverage check` does not scan. It moves to `coverage/V21.json` once `check` passes; from then on the check is enforced on every verify run. This is recorded in STATUS.json (AC-080 in_progress), not hidden.
