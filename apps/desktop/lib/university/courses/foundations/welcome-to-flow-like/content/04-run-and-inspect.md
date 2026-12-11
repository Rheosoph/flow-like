Open **First message** inside **First Run**. Add two nodes: an entry that starts execution and a logger that makes its result visible.

1. Right-click the empty canvas and add **Simple Event** (`events_simple`).
2. Add **Print Info** (`log_info`).
3. Connect Simple Event's **Output** (`exec_out`) to Print Info's **Input** (`exec_in`). These diamond pins carry execution.
4. Set Print Info's **Message** (`message`) to `Hello Flow-Like` and **On Screen?** (`toast`) to `true`.
5. Start the run from the Simple Event's play control.

@FirstRunWiring

*Wiring diagram, not an app screenshot. The arrow connects the two execution pins. Message is a value configured on Print Info.*

**Expected:** an information toast says `Hello Flow-Like`. Open **Runs**, select this run, and find the same message attributed to Print Info. If the toast disappears, the log is still your result.

Change Message to `Second run`, run again, and open the new run. Compare:

| Run | Message in Print Info | Expected log |
| --- | --- | --- |
| First | `Hello Flow-Like` | `Hello Flow-Like` |
| Second | `Second run` | `Second run` |

**Checkpoint:** you can point to two different runs and their respective messages. A green run alone does not establish which text it printed.

If no message appears, check the execution wire, then the selected run and its Info-level log filter. If the old message appears, confirm you edited Print Info in First message and opened the new run. Keep this Flow: the next course adds transformations to it.

[Runs and logs](https://docs.flow-like.com/studio/logging/)
