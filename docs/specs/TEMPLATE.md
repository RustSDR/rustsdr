# Spec: <name>

- **Spec author:** <who read the reference>. The same person may implement it.
- **Sources:** <list every document/observation; add each to KNOWLEDGE.md § Provenance>

## Implementation status
Written by the implementer, not the spec author. Refresh it when the code changes. Record only what the code and its tests show; add no facts from outside sources.
- **Implemented in:** <crate/plugin paths>
- **Done / partial / not implemented:** <by section number>
- **Tests:** <test names that cover it>
- **Deviations from this spec:** <what the code does differently and why; or "none known">
- **`shortcut:` limits in the code:** <one line per `shortcut:` comment in the implementing crate; or "none">

## Behaviour
Plain language plus tables of constants and formats. Describe *what* the signal or format is. Code ported from an AGPL-compatible project is fine: list it in THIRD_PARTY.md.

## Test vectors
Inputs and expected outputs captured from black-box runs (files go in `testdata/`).

## Open questions
When the implementation settles one, keep the question and append **Resolved:** with the test name or code path.
