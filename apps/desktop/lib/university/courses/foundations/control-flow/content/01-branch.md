Keep the **First Run** App from Thinking in Flows. Its normalizer changes a label; this course adds decisions about what should happen next. Start with fixed conditions so each branch has an unambiguous expected result.

Create a separate practice Flow named **Dispatch decision** inside First Run.

1. Add Simple Event (`events_simple`), Branch (`control_branch`), and two Print Info (`log_info`) nodes.
2. Connect Simple Event **Output** (`exec_out`) to Branch **Input** (`exec_in`).
3. Connect Branch **True** (`true`) to the first logger's Input. Set its Message to `SEND`.
4. Connect Branch **False** (`false`) to the other logger's Input. Set its Message to `HOLD`.
5. Set Branch **Condition** (`condition`) to true and run; then set it to false and run again.

@DecisionWiring

*Wiring diagram of the two execution paths. The selected path is determined by Condition; the diagram is not a recorded run.*

**Expected:** the true run logs only `SEND`; the false run logs only `HOLD`. Keep On Screen? false and inspect the run logs. The two labels stand in for actions; this practice board never sends anything.

If both messages appear, inspect whether one logger leads into the other or another entry starts it. Each logger should be reached only from its own Branch output. If neither appears, inspect Simple Event → Branch Input first.

When replacing a literal with a computed Boolean, wire that value to Condition and repeat both cases. A named approval layer or a favorable model response cannot implement this decision by itself.
