On **Normalize Label**, run ` Birch ` and confirm `BIRCH` before changing the layout. Select only Trim String and To Upper Case, then choose **Collapse**. Name the resulting layer **Normalize text**. Leave Simple Event and Print Info outside it.

**Checkpoint:** the layer's outgoing value still reaches Print Info. Run ` Birch ` again and confirm `BIRCH`. Repeat the spaces-only case. Both results should match the pre-collapse results.

Open the layer. Its Start and Return nodes represent the boundary. If you add an input or change its type, inspect both the internal connections and every connection outside the layer. A label change alone does not supply a missing value.

If the logger goes blank after collapsing, inspect the layer's returned value and its wire to Message. Inside, follow Trimmed String into To Upper Case and Uppercase String toward Return. Restore the missing wire and repeat the same cases before continuing.

A function adds a callable interface when several places need the same logic. Convert to a function when reuse is needed, after confirming unique boundary pin names and a supported execution entry. The [layers reference](https://docs.flow-like.com/studio/layers/) covers conversion.

A named layer is not proof of an implemented feature. An empty layer called **Human Review** does not wait for approval or prevent sending. Verify its internal behavior before depending on it. This course's normalizer contains only the two transformations you just tested.
