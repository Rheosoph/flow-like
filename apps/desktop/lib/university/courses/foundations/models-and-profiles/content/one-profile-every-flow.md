Configure a model only when your next task needs one, such as **Building with FlowPilot** or **Extract Typed Data with AI**. The first-run and label-normalizer projects work without one.

Open the active Profile menu in the sidebar and note which Profile is selected. Create a practice Profile or use one you already reserve for experiments. Use Desktop for this course; a hosted model needs its provider setup, while a local model needs supported hardware and disk space.

1. Open **Explore Models**.
2. Pick a model whose configured capabilities include text input and text output.
3. Select **Add to Profile**. For a local model, also download its files and wait for completion before using it.
4. Open FlowPilot's model picker and select the assigned model through the Profile provider.
5. Send: `Reply with the single word cedar. Do not use tools or modify anything.`

@AddingModelToProfile

*Model-card reference showing separate Download and Add to Profile actions. The pictured model name and download size are examples; choose a current compatible model from your catalog.*

**Check:** a response arrives from the selected model. Record the model name and whether it followed the one-word instruction. A different response is useful evidence about instruction following, not proof that profile assignment failed.

If the picker cannot find it, check membership in the active Profile. If it is listed but cannot load, check download completion for local inference or provider authentication for hosted inference. Changing Profiles does not repair either prerequisite automatically.

Downloading places files on this device. Adding to Profile makes the model available to compatible features. Signing in on another device can restore Profile settings without downloading the model weights there.

[Model setup](https://docs.flow-like.com/start/models/)
