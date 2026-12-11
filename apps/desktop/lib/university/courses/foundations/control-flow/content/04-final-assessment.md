Adapt Inspect labels to use `["BOX-A", "BOX-B"]`, then an empty array. Record the item count and final `DONE` message for each run.

Repeat Check label once with a failing assertion and once with a passing assertion. Keep this table in your own notes and fill the last column from actual runs:

| Case | Expected | Observed / run time |
| --- | --- | --- |
| Branch true / false | SEND only / HOLD only | |
| Two labels | BOX-A, BOX-B, DONE | |
| Empty labels | DONE only | |
| Assert false | REJECTED, no ACCEPTED | |
| Assert true | ACCEPTED, no REJECTED | |

**Done when:** each observed result matches. Keep failures and the result after repair in your notes; there is no evidence-file upload. A completed iteration with a failed item still needs investigation.

These manual checks establish the practice board's behavior. They do not prove unrelated external actions or concurrent workflows are safe.
