Return to **Normalize Label** in First Run. It already trims text. Add **To Upper Case** between Trim String and Print Info's Message so the same Flow produces a clean uppercase label. Keep the event and logger's execution connection.

| Node | Configure or connect |
| --- | --- |
| Simple Event (`events_simple`) | Output → Print Info Input |
| Trim String (`string_trim`) | String = `  cedar  ` |
| To Upper Case (`string_to_upper`) | String ← Trimmed String |
| Print Info (`log_info`) | Message ← Uppercase String; On Screen? = false |

The execution path contains the event and logger. The two transformations are pure data dependencies. Do not add execution wires to them.

@NormalizerWiring

*Wiring diagram of the completed four-node Flow. The execution arrow starts Print Info; the data arrows supply its Message. This illustration does not represent a recorded run.*

Run the event: expect `CEDAR`. Then use these synthetic test cases. Enter each input into Trim String's String pin and inspect the matching run.

@NormalizerCases

| Input | Expected message |
| --- | --- |
| `  cedar  ` | `CEDAR` |
| ` Birch ` | `BIRCH` |
| `two words` | `TWO WORDS` |
| three spaces | an empty message |

An empty message is a valid result here. A production label form may reject it; **Control Flow** teaches that decision.

**Checkpoint:** all four cases match. Keep a row for each input, expected text, observed text and run time in your own notes. Use quotation marks in the notes to make an empty result or leftover spaces visible.

| Observed result for `  cedar  ` | Inspect first |
| --- | --- |
| `cedar` | Uppercase String must feed Message |
| `  CEDAR  ` | Trimmed String must feed To Upper Case |
| No Print Info log | Event → Print Info execution connection and log filter |

You can drag a pin into empty canvas to find compatible nodes. Confirm the selected node and pin against the table before running.
