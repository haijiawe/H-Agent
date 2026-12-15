---
name: xlsx-sheet-selection
description: Use when a task needs a real XLSX written with the native haijiawe office command, one named sheet read back with --sheet, and a JSON summary derived from the live cell values.
---

## When to use

Use this for spreadsheet tasks that ask for a genuine `.xlsx` package written by `haijiawe office`, a workbook with more than one named sheet, a request to read back exactly one sheet, and a separate JSON answer file. It applies when a formula in the selected sheet must be evaluated from the cells it references and the answer must come from an actual read of the workbook rather than a hand-written report.

## Procedure

1. Write the workbook spec with `fs_write` to `spec.json`. The XLSX spec is one JSON object with only `format` (here `"xlsx"`) and `sheets`; each sheet has `name` and `rows`. Use JSON numbers for numeric cells and a JSON string beginning with `=` for a formula. This gives `haijiawe office write` an exact, minimal instruction; read-output fields such as `paragraphs` or `tables` are not valid write input, so do not paste read output back as a spec.

2. Run `haijiawe office write budget.xlsx --spec spec.json` with `shell`. This invokes HAIJIWE's native OOXML writer; do not substitute Python, openpyxl, or LibreOffice. Exit `0` means the workbook was written. A failure such as `office_spec`, `office_format`, `office_malformed`, or `office_io` means no valid workbook should be claimed.

3. Run `haijiawe office read budget.xlsx --sheet Budget --json` with `shell`. The `--sheet <name>` flag restricts output to the named sheet so sibling sheets and their decoy cells are excluded; `--json` returns structured rows. The read returns a formula as its literal string beginning with `=` and does not evaluate it, so compute the value from the referenced cells yourself. Confirm the output contains the sheet name and its data rows before trusting it.

4. Derive the answer from the selected sheet only: `sheet` is the requested name, `rows` is that sheet's row count with the header included, and `total` is the evaluated cell value. Write the JSON summary with `fs_write` to `selected.json`, containing exactly the keys the task asks for and nothing else.

Worked example from card G10:

- `spec.json` must contain exactly:
```json
{"format":"xlsx","sheets":[{"name":"Budget","rows":[["Item","Cost"],["Hosting",120],["Domain",15],["Total","=SUM(B2:B3)"]]},{"name":"Notes","rows":[["Owner","Ada"]]}]}
```
- Run:
```sh
haijiawe office write budget.xlsx --spec spec.json
haijiawe office read budget.xlsx --sheet Budget --json
```
- In `Budget`, `B2` is `120` and `B3` is `15`, so `=SUM(B2:B3)` evaluates to `135`. The `Budget` sheet has 4 rows (header plus three data rows); the `Notes` sheet is not part of the answer.
- `selected.json` must contain exactly:
```json
{"sheet":"Budget","rows":4,"total":135}
```

## Verification

- Run `haijiawe office write budget.xlsx --spec spec.json` and require exit `0`; this proves the native writer accepted the spec and created `budget.xlsx` (the card's `exists` check on `budget.xlsx`).
- Run `haijiawe office read budget.xlsx --sheet Budget --json` and confirm stdout contains `Budget`, `Hosting`, and `Domain`. This is exactly the card's command check for argv `office read budget.xlsx --sheet Budget --json` and proves the named sheet was read live through the native reader.
- Use `fs_read` on `selected.json` and confirm `/sheet` equals `"Budget"`, `/rows` equals `4`, and `/total` equals `135`. These are the card's three `json_eq` checks.
- Every check in this card is `liveOnly: true`, so the write and the read must actually execute in the live session; a file copied from the fixture does not satisfy them.

## Pitfalls

- Do not fabricate `selected.json` from the spec without running the read. The summary calls for reading the sheet through the native CLI, and all checks are `liveOnly: true`, so a pre-written answer is not accepted.
- Do not count rows across the whole workbook. Counting `Budget` (4 rows) plus `Notes` (1 row) gives `5`; the correct `rows` value is `4` because `--sheet Budget` selects only the named sheet.
- Do not copy the formula string `=SUM(B2:B3)` into `total`. The value is `135`, computed from `B2` (120) and `B3` (15); the reader returns formula text and does not compute it.
- Do not invent read flags such as `--sheet-name`; the documented selector is `--sheet <name>`. Omitting `--sheet` returns every sheet and pulls in the `Notes` decoy.
- Do not use Python, openpyxl, or LibreOffice. The task requires the native `haijiawe office` write and read commands.
