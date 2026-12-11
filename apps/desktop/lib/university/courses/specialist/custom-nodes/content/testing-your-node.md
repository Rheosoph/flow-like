Run the supplied tests. They check serialized identity, every option combination, empty/default inputs, changed and the activated execution pin. Inspect a failure before editing an expectation.

## Add one regression case

Add an input with a trailing newline and mixed case. Specify the exact output and changed flag first. Run the test, then build again.

For example, with trimming and lowercasing enabled, `  Crate B\n` should become `crate b` and report a change. Then run the already normalized `crate b` with the same options: the output should remain `crate b` and the changed flag should be false. The second case catches implementations that mark every execution as a change. Use the input/output field names already present in the supplied test file.

A mock host can prove the logic you exercised. It does not reproduce every capability check, resource limit or packaging constraint. Keep these checks separate:

1. **Unit test:** output values, defaults and execution branch.
2. **Component build:** valid artifact from the reviewed source.
3. **Local runtime:** package appears, wires correctly and executes in a real board.
4. **Saved board:** save, close and reopen the scratch board; run the same input again.

For an update, test a board saved with the prior node contract. Creating only a fresh board cannot reveal broken stored pin names. Compare capability changes and app package-version settings before rolling out an update.

Record the SDK/template version with your evidence. SDK behavior such as success()/finish() is a contract you should verify against that version rather than copy from an old lesson.
