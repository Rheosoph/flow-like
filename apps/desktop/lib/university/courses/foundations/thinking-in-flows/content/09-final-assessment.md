A warehouse needs `  crate b  ` printed as `CRATE B`. Use the **Normalize Label** Flow you built in First Run. Change its input to the new label, then try an input containing only spaces.

**Acceptance checks:** the first input logs `CRATE B`; the second logs an empty message. Opening Normalize text should reveal Trim String feeding To Upper Case. Close and reopen the Flow, rerun the label case, and check that its wiring and result persist.

Keep the two inputs, expected/observed results and matching run times in your own notes. Add the before/after result from the repaired bypass in the previous lesson. If any row fails, fix the first incorrect connection and rerun that case plus one previously passing case.

This self-check records the practice you performed; there is no evidence-file upload. The questions use new failures to check your reasoning. Keep First Run for **Control Flow** and **Apps For Builders**, where you will decide how the tool handles a label and expose it outside Studio.
