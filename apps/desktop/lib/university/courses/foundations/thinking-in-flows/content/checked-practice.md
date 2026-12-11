Repair a deliberate fault in an online practice copy. This optional lab needs a signed-in account and permission to create an online App. Keep the normalizer you built in First Run as your own project.

1. Use **Open practice App**, then select **Normalize Label practice** from its Flows list. This course has its own copy; it does not reuse the offline App or another course's practice copy.
2. Run the Simple Event. The input is two spaces, `cedar`, and two spaces. The faulty graph prints `cedar`, although the intended result is `CEDAR`.
3. Trace the data wire into Print Info's **Message**. It comes directly from Trim String, bypassing To Upper Case.
4. Disconnect that data wire. Connect To Upper Case's **Uppercase String** to Print Info's **Message**. Keep Trim String's **Trimmed String** connected to To Upper Case's **String**, and keep Simple Event connected to Print Info's execution input.
5. Run again. Expect `CEDAR` in the toast and run log. Save, wait for synchronization, then choose **Check my board**.

@NormalizerWiring

Compare connections rather than node positions. The check reads your saved online board and verifies the four node types, their connections, and the original spaced input. It does not evaluate arbitrary strings or prove a run succeeded.

Try `  birch  ` and an empty string after the first pass. Their expected outputs are `BIRCH` and an empty message. Restore `  cedar  ` before checking the saved board again. If a check fails after a repair, confirm you saved the course copy and did not add duplicate nodes.

@PracticeReference

The reference FlowScript shows the repaired graph. If you cannot open the online copy, skip this optional lab and complete **Normalize an inventory label** in your offline project.
