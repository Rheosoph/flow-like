A variable stores typed state for one invocation. Use it when multiple nodes need a value or the value changes while the run executes.

In **First Run**, create a separate Flow named **Label state** with Simple Event → Print Info. Leave Normalize Label's working transformation in place. This experiment compares a variable's default with a value assigned during execution.

1. In the variables panel create **Label**, type **String**, shape **Single**, default `draft`.
2. Drag Label onto the canvas twice: choose **Set** for one node and **Get** for the other.
3. Set the setter's value to `ready`. Wire execution from Simple Event through **Set Label** into Print Info.
4. Replace Print Info's Message connection with the value output of **Get Label**. Run.

| Execution path | Expected message |
| --- | --- |
| Simple Event → Set Label → Print Info | `ready` |
| Simple Event → Print Info, bypassing Set Label | `draft` |

Run both paths. Each new run starts with its own variable state, so the second path does not inherit `ready`. Restore the setter afterward. If both runs print `draft`, inspect the execution connection into Set Label. If both print `ready`, check that the variable default is still `draft` and that you opened the latest run.

**Checkpoint:** Label state demonstrates both values. Return to **Normalize Label** for the next lesson; its Message should still be connected to Trim String.

Keep Label internal. **Exposed** lets a compatible caller supply a variable; **Runtime Configured** loads it from the runner's configuration. For a credential, combine **Secret** and **Runtime Configured**, entering the real value in Runtime Variables. This exercise needs no credential.

[Variables and their settings](https://docs.flow-like.com/studio/variables/)
