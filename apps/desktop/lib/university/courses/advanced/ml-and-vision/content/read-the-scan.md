Read two known invoice identifiers with the Desktop operating system's OCR engine. This gives you a repeatable text-quality check without choosing an ONNX export first. The optional ONNX extension below explains the separate detection and recognition contracts.

## Prepare the local run

Use Flow-Like Desktop with **Read Text (OCR)** available under Automation/Computer/Vision. macOS uses Apple Vision; Windows uses Windows OCR; Linux needs Tesseract installed on `PATH` with the language data you select. Environment setup is outside the timed class. This node runs locally, so choose local execution.

Create two synthetic invoice images with `INV-1001` and `INV-1002` in your own editor. Store them in app Storage and complete the label sheet:

@VisionLabels

1. Add **Simple Event → Start Automation Session → Read Image → Read Text (OCR)**. Give Read Image the typed Path of the first image in Storage; connect its Image output to the OCR node's Image input.
2. Connect the active automation Session to Read Text (OCR). Set **Language Correction** to false for invoice codes and **Min Confidence** to `0` while inspecting results. Leave Languages empty to use the engine's default, or select an installed language.
3. Connect OCR's **Text** to Print Info. Inspect **Lines** for the recognized text and pixel boxes. Because an image is connected, this reads that file instead of capturing your display.
4. Close the automation session after the read and on handled failure paths. Compare the exact identifier with `INV-1001` in your label sheet.
5. Repeat for `INV-1002`, then blur a copy in your image editor and run that file. Keep the original label unchanged. Record the observed identifier and whether it needs review.

If the engine or language is unavailable, the prerequisite is unresolved. Record its error and repair that setup before evaluating accuracy. An empty Text output is not a successful invoice extraction. Engines differ in confidence reporting, so compare the actual characters rather than treating a confidence threshold as proof.

## Optional: inspect an ONNX OCR pipeline

The ONNX nodes have a narrower contract than their model-family names suggest. **Text Detection** builds RGB floats in `[1, 3, size, size]`, scaled to `0..1`, and reads the first output as a score map. **Text Recognition** builds grayscale floats in `[1, 1, height, width]`, also scaled to `0..1`; width follows the crop's aspect ratio. It decodes the first output as CTC scores with blank class `0` and uses Charset for classes starting at `1`. Its preprocessing is internal, so a model requiring another normalization or decoder needs a different integration.

Only proceed with exports whose documented input, output and character ordering match those requirements. A model download link alone does not establish compatibility. Use **Model Info** to compare the exported tensor contract before executing it.

```text
Image + detection model → Text Detection → Regions
Image + Regions         → Crop Text Regions → Crops
one crop + recognition model + Charset → Text Recognition → Text
```

Select one crop at a time with **Get Element** and check its Success output before recognition, or iterate the crops. Crop Text Regions returns an array; Text Recognition accepts one image. Inspect each crop when characters are missing.

A line recognizer cannot be assumed to read a full page. Field extraction comes after transcription: first establish what the image actually says, then parse the invoice identifier and check its allowed form.

Completion: both clean identifiers match. A degraded input is either correct or visibly routed to review. Preserve errors instead of rewriting expected labels. The [document-processing guide](https://docs.flow-like.com/topics/document-processing/overview/) covers a complete pipeline.
