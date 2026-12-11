Open **First message** in the **First Run** App from Welcome. Rename this Flow **Normalize Label**. Keep Arrival Notice unchanged so you have the original two-node pattern to compare with.

Your first change removes spaces around a label. If starting here, create a Simple Event → Print Info Flow with Message `Hello Flow-Like`, run it once, then use that Flow for the steps below.

1. Add **Trim String** (`string_trim`). Set its **String** (`string`) input to `  cedar  `, including the spaces.
2. Connect **Trimmed String** (`trimmed_string`) to Print Info's **Message** (`message`). This round-pin connection carries a value.
3. Keep Simple Event **Output** connected to Print Info **Input**. Run the event.

**Checkpoint:** the log contains `cedar`. The board now has three nodes and two wires: one execution connection from Simple Event to Print Info, and one data connection from Trim String to Message. Trim String has no execution pins: Print Info requests its output through the data wire.

Remove the execution wire into Print Info and run again. It should produce no Print Info message. Restore the wire and verify `cedar` again. Execution determines when the logger runs; data determines its message.

If the spaces remain, follow Message's incoming wire. It must come from **Trimmed String**, rather than a literal or another node. If no message appears, restore the execution connection and inspect the latest run.

Pins have types and directions. Studio rejects incompatible connections. A Generic pin can adapt to a connected concrete type; inspect the resolved type when a later wire is rejected. An unused pure node is not evidence that its calculation ran.

[Connections](https://docs.flow-like.com/studio/connecting/)
