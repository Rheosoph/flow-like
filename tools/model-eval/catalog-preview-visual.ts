import type { CatalogPreviewEntry } from "./catalog-preview-types";

// Keep the video samples out of live catalog updates until hosted video is available.
export const MUSE_VIDEO_PREVIEW: CatalogPreviewEntry = {
	bit_ids: ["or3d479519c784d1cedfe1a4"],
	model_id: "meta/muse-video-2",
	media: [
		{
			url: "https://model-assets.openrouter.ai/model-examples/meta/muse-video-2-20261216/3628c93c-b86c-4af9-b3b5-3e3093c82a9c/original-0.mp4",
			kind: "video",
			source_url: "https://openrouter.ai/meta/muse-video-2",
			description:
				"The camera moves slowly toward a shop window as snow falls at dusk.",
			scope: "output",
		},
		{
			url: "https://model-assets.openrouter.ai/model-examples/meta/muse-video-2-20261216/65e55138-8c70-49ca-ad0d-1066c8751d2d/original-0.mp4",
			kind: "video",
			source_url: "https://openrouter.ai/meta/muse-video-2",
			description:
				"OpenRouter’s edit of the same shot swaps snow for autumn leaves and rain.",
			scope: "output",
		},
	],
};

// Samples for local Bits show the underlying checkpoint. Each entry describes its quantization.
export const VISUAL_MODEL_PREVIEWS: CatalogPreviewEntry[] = [
	{
		bit_ids: ["h61ab1j77xgn4jmcrzhpp66d"],
		model_id: "google/gemini-nano-banana-3",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/google/gemini-nano-banana-3-20261208/7c0ad9c8-2093-4bc8-93c5-3be1a3c7a556/original-0.jpg",
				kind: "image",
				source_url:
					"https://openrouter.ai/google/gemini-nano-banana-3?output_modalities=image",
				description:
					"Morning sunlight catches the fur of a tabby cat asleep on a windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/google/gemini-nano-banana-3-20261208/df022d45-ce1c-451c-acd6-19dcadf8a482/original-0.jpg",
				kind: "image",
				source_url:
					"https://openrouter.ai/google/gemini-nano-banana-3?output_modalities=image",
				description:
					"Mist hangs between mossy trees in a rainforest after a shower.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["mmf1vxl2b3y463p18gmwginz"],
		model_id: "meta/muse-image-2",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/meta/muse-image-2-20261216/0f03fcb6-40bc-4407-856d-1b9d9eac1e8d/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/meta/muse-image-2",
				description:
					"A shop window glows on a snowy evening, with a bicycle parked outside.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/meta/muse-image-2-20261216/f6c5eeea-a5e7-4d59-99ce-97c298ecabdc/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/meta/muse-image-2",
				description:
					"OpenRouter’s editing demo shows the same shop in spring. This Bit creates images from text only.",
				scope: "output",
			},
		],
	},
	// Public output samples verified on 2026-11-16.
	{
		bit_ids: ["ord72b8343cb9e9c99bb1262"],
		model_id: "black-forest-labs/flux-3-image",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux-3-image-20261001/bab10114-feb0-49da-bb01-e7f659474293/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux-3-image",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux-3-image-20261001/ac9eb811-32f2-40ec-8090-cfef3ba7a5a9/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux-3-image",
				description:
					"OpenRouter image-editing example: the storefront transformed into a snowy winter night.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux-3-image-20261001/b778d425-b7e7-4968-b828-cc940a5aa144/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux-3-image",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux-3-image-20261001/0c487348-7cbd-4276-8bd2-d5be387a64ad/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux-3-image",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["orca4d1a6dec7a2e70f9e563"],
		model_id: "black-forest-labs/flux-3-image-klein",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux-3-image-klein-20261015/8ac73847-c4e0-473e-8a6a-905e2df55b61/original-0.jpg",
				kind: "image",
				source_url:
					"https://openrouter.ai/black-forest-labs/flux-3-image-klein",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux-3-image-klein-20261015/583338c6-bc98-4566-a23a-026a09474648/original-0.jpg",
				kind: "image",
				source_url:
					"https://openrouter.ai/black-forest-labs/flux-3-image-klein",
				description:
					"OpenRouter image-editing example: a bicycle repainted mint green and flowers changed to yellow sunflowers.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux-3-image-klein-20261015/a192ca8e-8869-467a-8426-8e5615b55cdc/original-0.jpg",
				kind: "image",
				source_url:
					"https://openrouter.ai/black-forest-labs/flux-3-image-klein",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux-3-image-klein-20261015/da871e59-f296-4399-bfbe-fa5edf9ec0c3/original-0.jpg",
				kind: "image",
				source_url:
					"https://openrouter.ai/black-forest-labs/flux-3-image-klein",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["orf836c7a15c9f1da271cc39"],
		model_id: "black-forest-labs/flux.2-flex",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux.2-flex/c795ffed-e7c5-4f07-94d6-d0d25402efb3/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux.2-flex",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux.2-flex/1febf8a8-3a75-4c4e-9eb9-ae85138cef5b/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux.2-flex",
				description:
					"OpenRouter image-editing example: the storefront transformed into a snowy winter night.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux.2-flex/3578ab2e-52e4-4ef4-8169-83a631b60662/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux.2-flex",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux.2-flex/e375d3ef-4c97-42d5-ac0a-1dac6488262e/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux.2-flex",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["orabd2cfe9e66375067633e7"],
		model_id: "black-forest-labs/flux.2-klein-4b",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux.2-klein-4b/b43a291e-f1a6-436e-9434-c61af7e31d7d/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux.2-klein-4b",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux.2-klein-4b/37da2d09-d9d2-4dbe-b34a-fc8932031648/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux.2-klein-4b",
				description:
					"OpenRouter image-editing example: the storefront transformed into a snowy winter night.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux.2-klein-4b/587bb5c1-0f8c-4f79-9e79-2c079c167a90/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux.2-klein-4b",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux.2-klein-4b/b60d64c1-2d05-4a17-b7d2-a5f053a06845/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux.2-klein-4b",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["or62df423bf2386fbbffa0b0"],
		model_id: "black-forest-labs/flux.2-max",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux.2-max/63bf8e56-ac94-41c9-8f33-dde05adbed5e/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux.2-max",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux.2-max/79debe3d-3985-472c-b3a8-b420a9b50899/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux.2-max",
				description:
					"OpenRouter image-editing example: the storefront transformed into a snowy winter night.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux.2-max/d0b26cca-2d2f-4978-968d-04ee85a0c045/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux.2-max",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux.2-max/77890fd0-1468-411b-864e-00e3b179f0be/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux.2-max",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["or040598c229c7aa7bb611c0"],
		model_id: "black-forest-labs/flux.2-pro",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux.2-pro/b97f6462-2311-44ca-b2fc-16fb10fc3bba/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux.2-pro",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux.2-pro/a54e25d9-e669-4a5f-b509-1a4b1b372c17/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux.2-pro",
				description:
					"OpenRouter image-editing example: the storefront transformed into a snowy winter night.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux.2-pro/255e5e44-922c-4bef-bc16-2c0fb0b0a009/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux.2-pro",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux.2-pro/393a19bb-b348-4fea-9135-c92fa6854772/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux.2-pro",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["or9f8a18f58c7c90f5c1410c"],
		model_id: "bytedance-seed/seedream-4.5",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/bytedance-seed/seedream-4.5-20251203/d8cd2dd8-a6da-4b88-8033-4d530482f983/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/bytedance-seed/seedream-4.5",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/bytedance-seed/seedream-4.5-20251203/1ca9b254-7374-4428-86a2-2b55a8c67a1b/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/bytedance-seed/seedream-4.5",
				description:
					"OpenRouter image-editing example: the storefront transformed into a snowy winter night.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/bytedance-seed/seedream-4.5-20251203/da00bd7e-1240-40b3-ba24-2df885184a5d/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/bytedance-seed/seedream-4.5",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/bytedance-seed/seedream-4.5-20251203/9341a603-414e-4b6e-80af-59214a569617/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/bytedance-seed/seedream-4.5",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["ord4e10969d1bc2182ccbdde"],
		model_id: "bytedance-seed/seedream-5-0-flash",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/bytedance-seed/seedream-5-0-flash-20261001/10526fef-1032-404f-811c-52b157e84130/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/bytedance-seed/seedream-5-0-flash",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/bytedance-seed/seedream-5-0-flash-20261001/fd035ef4-f0fb-45fe-a271-e43be5c3fa10/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/bytedance-seed/seedream-5-0-flash",
				description:
					"OpenRouter image-editing example: the storefront transformed into a snowy winter night.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/bytedance-seed/seedream-5-0-flash-20261001/c95475d5-852e-4b33-9cff-1e7b980f0c43/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/bytedance-seed/seedream-5-0-flash",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/bytedance-seed/seedream-5-0-flash-20261001/fae3dc3c-7d72-4690-a032-70c56eb4fe54/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/bytedance-seed/seedream-5-0-flash",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["ore61036ffce373e5a5655ee"],
		model_id: "bytedance-seed/seedream-5-0-lite",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/bytedance-seed/seedream-5-0-lite-20260812/4932e160-2d76-4d40-88eb-a82527b2b897/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/bytedance-seed/seedream-5-0-lite",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/bytedance-seed/seedream-5-0-lite-20260812/0d9262a6-05e8-4cb0-b79f-ab5f9a7e4830/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/bytedance-seed/seedream-5-0-lite",
				description:
					"OpenRouter image-editing example: the storefront transformed into a snowy winter night.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/bytedance-seed/seedream-5-0-lite-20260812/15f6038a-080e-4913-aee5-589affb10a4d/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/bytedance-seed/seedream-5-0-lite",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/bytedance-seed/seedream-5-0-lite-20260812/b5b91495-4fda-4b96-8b78-a31efca86bb7/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/bytedance-seed/seedream-5-0-lite",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["ora07952123a9cecfac66c7a"],
		model_id: "bytedance-seed/seedream-5-0-pro",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/bytedance-seed/seedream-5-0-pro-20260812/36b966fb-e1ff-434a-8539-f969948daf22/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/bytedance-seed/seedream-5-0-pro",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/bytedance-seed/seedream-5-0-pro-20260812/9320a67c-2de7-40f0-a2b4-579b84260c27/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/bytedance-seed/seedream-5-0-pro",
				description:
					"OpenRouter image-editing example: the storefront transformed into a snowy winter night.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/bytedance-seed/seedream-5-0-pro-20260812/06aabba7-53d5-4f19-bef1-c22e4ab25a86/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/bytedance-seed/seedream-5-0-pro",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/bytedance-seed/seedream-5-0-pro-20260812/477809f0-717c-4847-a02d-bf58249d369e/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/bytedance-seed/seedream-5-0-pro",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["or5c3d6a816a985a7871acf4"],
		model_id: "krea/krea-2-large",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/krea/krea-2-large-20260720/3f77a785-77b6-4ccf-82ba-6eb758919cd0/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/krea/krea-2-large",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/krea/krea-2-large-20260720/bd9d1a1e-1c74-4f60-a638-905d0ee87876/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/krea/krea-2-large",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/krea/krea-2-large-20260720/ecf4c69e-0418-4ac0-8369-4ec59957c04d/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/krea/krea-2-large",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/krea/krea-2-large-20260720/a15edd3b-8be0-4e4f-995b-9895a1eaf23f/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/krea/krea-2-large",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["ord433c9e349d04a792b2d0f"],
		model_id: "krea/krea-2-medium",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/krea/krea-2-medium-20260720/8cf5c9f9-49ba-49ba-9c2f-42eddd5550c9/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/krea/krea-2-medium",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/krea/krea-2-medium-20260720/f396f226-8314-414f-8ae1-1b4a99a9db8f/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/krea/krea-2-medium",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/krea/krea-2-medium-20260720/c3cd6c7f-78b7-45f3-8253-2a1c9a3c7823/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/krea/krea-2-medium",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/krea/krea-2-medium-20260720/9e6d0a9c-64ea-41be-b53a-43ddc881cdb9/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/krea/krea-2-medium",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["or18d56b103ce19122194c2a"],
		model_id: "krea/krea-2-medium-turbo",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/krea/krea-2-medium-turbo-20260720/0db8c119-6f5b-439b-8c59-6ca9344dbec4/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/krea/krea-2-medium-turbo",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/krea/krea-2-medium-turbo-20260720/3a927f43-bfca-432e-9461-a79ef0644dca/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/krea/krea-2-medium-turbo",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/krea/krea-2-medium-turbo-20260720/1297ac46-0e84-46a9-8016-802a32820186/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/krea/krea-2-medium-turbo",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/krea/krea-2-medium-turbo-20260720/1a1f9b4b-a1d7-418f-845e-64216e91399c/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/krea/krea-2-medium-turbo",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["orcbd75cce388ee049cd285b"],
		model_id: "qwen/qwen-image-2.1-pro",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/qwen/qwen-image-2.1-pro-20261016/8b186b19-c9d1-4de0-9e67-30887351959b/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/qwen/qwen-image-2.1-pro",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/qwen/qwen-image-2.1-pro-20261016/6c35c9c2-98e3-4327-be98-e33aea218742/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/qwen/qwen-image-2.1-pro",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/qwen/qwen-image-2.1-pro-20261016/e9922d5c-c428-4754-bae1-21e8cce08988/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/qwen/qwen-image-2.1-pro",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/qwen/qwen-image-2.1-pro-20261016/929d3a23-d5a1-4420-a9df-0707d357af75/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/qwen/qwen-image-2.1-pro",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["ord92abce6c8be7762d98042"],
		model_id: "qwen/qwen-image-2.1-turbo",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/qwen/qwen-image-2.1-turbo-20261016/13d3bb0a-fe0a-481b-967b-2e8c221d2eb6/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/qwen/qwen-image-2.1-turbo",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/qwen/qwen-image-2.1-turbo-20261016/56305fc3-fec4-47c5-b2d3-a403866f7913/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/qwen/qwen-image-2.1-turbo",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/qwen/qwen-image-2.1-turbo-20261016/1f7554ce-96e8-4d94-8de9-4a2a20e62c41/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/qwen/qwen-image-2.1-turbo",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/qwen/qwen-image-2.1-turbo-20261016/eacbff8b-2a36-4031-8dba-5a297e816a78/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/qwen/qwen-image-2.1-turbo",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["or2481947cf775e697ade8d0"],
		model_id: "qwen/qwen-image-3",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/qwen/qwen-image-3-20260805/42f88ff9-8745-4a0f-95c5-249815de8a72/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/qwen/qwen-image-3",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/qwen/qwen-image-3-20260805/23313daf-f3f6-4b3b-b2a4-28c604c65094/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/qwen/qwen-image-3",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/qwen/qwen-image-3-20260805/3b768479-176a-4c7f-99c8-28dcfdd7c1f3/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/qwen/qwen-image-3",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/qwen/qwen-image-3-20260805/40ee8bd7-7ae7-47b0-87f4-9de4568f80e1/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/qwen/qwen-image-3",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["orc0bb3a5c36ea00b2754952"],
		model_id: "qwen/qwen-image-3-pro",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/qwen/qwen-image-3-pro-20260805/35a61846-824d-49b7-aa38-f6b8104fd32f/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/qwen/qwen-image-3-pro",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/qwen/qwen-image-3-pro-20260805/9db5294c-d389-402c-8df4-b6e4c004efc6/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/qwen/qwen-image-3-pro",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/qwen/qwen-image-3-pro-20260805/6aa321e3-381d-4665-b268-ab3eceb9b9de/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/qwen/qwen-image-3-pro",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/qwen/qwen-image-3-pro-20260805/d793cad1-c16d-40a4-b60e-ac724a1b5fb3/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/qwen/qwen-image-3-pro",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["or58289c22c3acc421c3236c"],
		model_id: "recraft/recraft-v3",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v3-20260413/17641e90-eb13-4e23-8116-4ca88c29c999/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v3",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v3-20260413/a13838a1-80f3-46fc-a2ee-a6e681ce43a0/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v3",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v3-20260413/f3331a19-2d19-4bad-bbd5-dcb11d8f5965/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v3",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v3-20260413/33063563-a722-4b9e-a8c0-332c1d31ad0c/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v3",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["or339aaa080500951530a423"],
		model_id: "recraft/recraft-v4",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4-20260413/0d71313b-ed2b-4ed5-854e-78481f1edd2f/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4-20260413/be9d96ad-6125-4f06-b872-4c2be19756b6/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4-20260413/729d562b-9b1d-4df5-8057-a343d7c1a91c/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4-20260413/fcd328b7-f223-459f-88ee-b4a7dd8a7c64/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["or21c3c2bbeb3a3a20d37738"],
		model_id: "recraft/recraft-v4-pro",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4-pro-20260413/943e4831-ca4c-4411-9315-45ac22b34c76/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4-pro",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4-pro-20260413/3f0b2f68-760c-49e2-8ef0-6f139219aa55/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4-pro",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4-pro-20260413/f4e86c4c-1332-41e4-a048-534dedb54ae5/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4-pro",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4-pro-20260413/0d10fccb-381f-4edf-a940-4e904e1af5b5/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4-pro",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["orb533e8a03eab636d53eddb"],
		model_id: "recraft/recraft-v4.1",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4.1-20260514/74ec986c-7432-4daf-ab8d-1a5f797a7ceb/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4.1",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4.1-20260514/bcec061d-b91f-4317-b08c-08d88810f401/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4.1",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4.1-20260514/4cca54e0-5f85-43ce-9327-b2adb79c636d/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4.1",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4.1-20260514/2a810d05-06bc-4754-960f-77ff838bdacf/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4.1",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["or7acc96751c7531502d87ce"],
		model_id: "recraft/recraft-v4.1-flash",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4.1-flash-20260923/7d7accd9-1884-43d6-8714-67ea28c0275c/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4.1-flash",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4.1-flash-20260923/2eb58108-2a3c-4626-8154-c4243af37dfd/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4.1-flash",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4.1-flash-20260923/f9bcdc6d-c0c1-4ec4-83a8-8949487ab57c/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4.1-flash",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4.1-flash-20260923/7ed973bc-8214-4026-94f5-261df97ce3a0/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4.1-flash",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["orf4d3ac44edffc574e5cb70"],
		model_id: "recraft/recraft-v4.1-pro",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4.1-pro-20260514/ec07a3b9-6e94-4158-a430-1185131ee5a5/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4.1-pro",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4.1-pro-20260514/ff02d78c-47f5-42ed-b041-683ede965503/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4.1-pro",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4.1-pro-20260514/3ff49c90-54ad-4fbc-8e35-5f04c8c4e0ec/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4.1-pro",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4.1-pro-20260514/52326cf4-2419-4180-ab24-e144785010c6/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4.1-pro",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["or006774d8b29ba0a02fffb2"],
		model_id: "recraft/recraft-v4.1-utility",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4.1-utility-20260514/c240aac9-94a6-4e5a-b625-59fda519e288/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4.1-utility",
				description:
					"OpenRouter text-to-image example: a pastel sticker badge with generated lettering.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4.1-utility-20260514/f9735359-1894-4b17-a170-70a5a41cd210/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4.1-utility",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4.1-utility-20260514/36422ab3-f155-494b-acdd-d485f085d7f8/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4.1-utility",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4.1-utility-20260514/9245095c-ebb0-4aa9-a97a-811bbf969979/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4.1-utility",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["or55033582a4ee9437b9d98a"],
		model_id: "recraft/recraft-v4.1-utility-pro",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4.1-utility-pro-20260514/720f4e7b-5a2e-4e93-ab59-42c5c090a3b2/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4.1-utility-pro",
				description:
					"OpenRouter text-to-image example: a pastel sticker badge with generated lettering.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4.1-utility-pro-20260514/a767640d-09a6-49bd-90db-f9685bf2e8c3/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4.1-utility-pro",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4.1-utility-pro-20260514/f5163890-863b-4526-9a1e-e587269f0b96/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4.1-utility-pro",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/recraft/recraft-v4.1-utility-pro-20260514/fc5bbb1a-1865-44e4-90cc-506b4af320c6/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/recraft/recraft-v4.1-utility-pro",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["or05423a4645ff6e261f3555"],
		model_id: "sourceful/riverflow-v2-fast",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/sourceful/riverflow-v2-fast-20260130/3aabd03a-4c07-44c3-b7c7-66f44306b8ed/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/sourceful/riverflow-v2-fast",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/sourceful/riverflow-v2-fast-20260130/bc8d6f04-6f8b-44e2-a660-2de585f13d53/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/sourceful/riverflow-v2-fast",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/sourceful/riverflow-v2-fast-20260130/5c14a6e4-a15c-47e1-b02a-579adb43ad22/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/sourceful/riverflow-v2-fast",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/sourceful/riverflow-v2-fast-20260130/5ac4f080-a7f5-4800-b7ae-cf9a74255c2d/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/sourceful/riverflow-v2-fast",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["ord5018b05b146b967b91978"],
		model_id: "sourceful/riverflow-v2-pro",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/sourceful/riverflow-v2-pro-20260130/ede66e11-50b4-4cba-a7ff-7ba7cca6ea37/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/sourceful/riverflow-v2-pro",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/sourceful/riverflow-v2-pro-20260130/83276793-6984-434f-a7dd-c850b092057d/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/sourceful/riverflow-v2-pro",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/sourceful/riverflow-v2-pro-20260130/39bb787d-eea1-4d35-ba4f-90d0ecb38c0e/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/sourceful/riverflow-v2-pro",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/sourceful/riverflow-v2-pro-20260130/f3539e74-ae32-4696-904e-d5017765493d/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/sourceful/riverflow-v2-pro",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["orc08df32b94bf2d68b9d515"],
		model_id: "sourceful/riverflow-v2.5-fast",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/sourceful/riverflow-v2.5-fast-20260605/9de35138-4f05-4895-9caf-7017aac98c13/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/sourceful/riverflow-v2.5-fast",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/sourceful/riverflow-v2.5-fast-20260605/ba8aefb0-01ea-4b96-be9d-5d9807c60ee6/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/sourceful/riverflow-v2.5-fast",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/sourceful/riverflow-v2.5-fast-20260605/3345d0a8-c39a-4f80-8b01-9efa2a015de6/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/sourceful/riverflow-v2.5-fast",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/sourceful/riverflow-v2.5-fast-20260605/a0a012e9-1e64-4835-a776-54fa970cdac8/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/sourceful/riverflow-v2.5-fast",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["orec317da2a43d21c0e97f68"],
		model_id: "sourceful/riverflow-v2.5-pro",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/sourceful/riverflow-v2.5-pro-20260605/3208af56-cc2d-411c-8534-4bee15de749e/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/sourceful/riverflow-v2.5-pro",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/sourceful/riverflow-v2.5-pro-20260605/24f6094d-5c95-40a5-9c67-9001a490eabe/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/sourceful/riverflow-v2.5-pro",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/sourceful/riverflow-v2.5-pro-20260605/2337fe9a-3f0f-43a7-9194-c619950e1bc4/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/sourceful/riverflow-v2.5-pro",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/sourceful/riverflow-v2.5-pro-20260605/2328968d-3602-4402-a304-e21b0288cbdd/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/sourceful/riverflow-v2.5-pro",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["or2f647dfcb52073ee6145a3"],
		model_id: "sourceful/riverflow-v2.6-pro",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/sourceful/riverflow-v2.6-pro-20261029/59b220ad-b085-4064-af62-a846496ddd60/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/sourceful/riverflow-v2.6-pro",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/sourceful/riverflow-v2.6-pro-20261029/7781ee67-5309-4658-b80e-8565763c1468/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/sourceful/riverflow-v2.6-pro",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/sourceful/riverflow-v2.6-pro-20261029/fc5e9583-205e-4356-9723-c720b48058ab/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/sourceful/riverflow-v2.6-pro",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/sourceful/riverflow-v2.6-pro-20261029/d639e586-ed1f-4fba-b890-984d932eae33/original-0.webp",
				kind: "image",
				source_url: "https://openrouter.ai/sourceful/riverflow-v2.6-pro",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["orf4cfd3075019c7fe266000"],
		model_id: "x-ai/grok-imagine-image-2.0",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/x-ai/grok-imagine-image-2.0-20260811/f092cc2c-9cf2-4b44-8463-80a5574f4871/original-0.png",
				kind: "image",
				source_url: "https://openrouter.ai/x-ai/grok-imagine-image-2.0",
				description:
					"OpenRouter text-to-image example: a warmly lit storefront at dusk with a handwritten neon sign.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/x-ai/grok-imagine-image-2.0-20260811/dc729b04-efbd-4e2a-99fc-52e4a964422d/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/x-ai/grok-imagine-image-2.0",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/x-ai/grok-imagine-image-2.0-20260811/7b6c0b00-43bf-41bb-81f3-75a9f8c2ad7d/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/x-ai/grok-imagine-image-2.0",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain.",
				scope: "output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/x-ai/grok-imagine-image-2.0-20260811/d85db6af-3395-48d3-8d75-7cbd1d68a61e/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/x-ai/grok-imagine-image-2.0",
				description:
					"OpenRouter portrait-generation example: a studio headshot with soft lighting.",
				scope: "output",
			},
		],
	},
	{
		bit_ids: ["q14jopgjh5qdgh8bwbixwu4t"],
		model_id: "flux2-klein-4b-q4-k-m",
		media: [
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux.2-klein-4b/b43a291e-f1a6-436e-9434-c61af7e31d7d/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux.2-klein-4b",
				description:
					"OpenRouter example from FLUX.2 Klein 4B: a warmly lit storefront. Local Q4_K_M output can differ.",
				scope: "base_model_output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux.2-klein-4b/37da2d09-d9d2-4dbe-b34a-fc8932031648/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux.2-klein-4b",
				description:
					"OpenRouter image-editing example: the storefront transformed into a snowy winter night. This is a base-model example; local Q4_K_M output can differ.",
				scope: "base_model_output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux.2-klein-4b/587bb5c1-0f8c-4f79-9e79-2c079c167a90/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux.2-klein-4b",
				description:
					"OpenRouter animal-generation example: a tabby cat sleeping on a sunlit windowsill. This is a base-model example; local Q4_K_M output can differ.",
				scope: "base_model_output",
			},
			{
				url: "https://model-assets.openrouter.ai/model-examples/black-forest-labs/flux.2-klein-4b/b60d64c1-2d05-4a17-b7d2-a5f053a06845/original-0.jpg",
				kind: "image",
				source_url: "https://openrouter.ai/black-forest-labs/flux.2-klein-4b",
				description:
					"OpenRouter landscape-generation example: a misty rainforest after rain. This is a base-model example; local Q4_K_M output can differ.",
				scope: "base_model_output",
			},
		],
	},
	{
		bit_ids: ["e124s20euoicy0juhjmh4yom"],
		model_id: "qwen-image-2.1-q4-k-m",
		media: [
			{
				url: "https://qianwen-res.oss-accelerate.aliyuncs.com/Qwen-Image/image2.1/images/example-43.png",
				kind: "image",
				source_url: "https://huggingface.co/Qwen/Qwen-Image-2.1",
				description:
					"Official Qwen Image 2.1 typography demonstration: a generated scientific infographic. Local Q4_K_M output can differ.",
				scope: "base_model_output",
			},
			{
				url: "https://qianwen-res.oss-accelerate.aliyuncs.com/Qwen-Image/image2.1/images/example-04.png",
				kind: "image",
				source_url: "https://huggingface.co/Qwen/Qwen-Image-2.1",
				description:
					"Official Qwen Image 2.1 transparent mascot illustration. Local Q4_K_M output can differ.",
				scope: "base_model_output",
			},
			{
				url: "https://qianwen-res.oss-accelerate.aliyuncs.com/Qwen-Image/image2.1/images/example-05.png",
				kind: "image",
				source_url: "https://huggingface.co/Qwen/Qwen-Image-2.1",
				description:
					"Official Qwen Image 2.1 example of an illustration with native transparency. Local Q4_K_M output can differ.",
				scope: "base_model_output",
			},
			{
				url: "https://qianwen-res.oss-accelerate.aliyuncs.com/Qwen-Image/image2.1/images/example-15.png",
				kind: "image",
				source_url: "https://huggingface.co/Qwen/Qwen-Image-2.1",
				description:
					"Official Qwen Image 2.1 reference-to-image demonstration showing six input portraits alongside the generated group photograph. Local Q4_K_M output can differ.",
				scope: "base_model_output",
			},
		],
	},
	{
		bit_ids: ["z2i5zddnlzr9jcgqoakizohb"],
		model_id: "qwen-image-2512-q4-k-m",
		media: [
			{
				url: "https://qianwen-res.oss-accelerate-overseas.aliyuncs.com/Qwen-Image/image2512/image2512big.png",
				kind: "image",
				source_url: "https://huggingface.co/Qwen/Qwen-Image-2512",
				description:
					"Official Qwen-Image-2512 gallery of generated portraits, natural scenes and typography. Local Q4_K_M output can differ.",
				scope: "base_model_output",
			},
			{
				url: "https://qianwen-res.oss-cn-beijing.aliyuncs.com/Qwen-Image/image2512/%E5%B9%BB%E7%81%AF%E7%89%8711.JPG",
				kind: "image",
				source_url: "https://huggingface.co/Qwen/Qwen-Image-2512",
				description:
					"Official Qwen-Image-2512 typography example: a generated industrial infographic. Local Q4_K_M output can differ.",
				scope: "base_model_output",
			},
			{
				url: "https://qianwen-res.oss-cn-beijing.aliyuncs.com/Qwen-Image/image2512/%E5%B9%BB%E7%81%AF%E7%89%8712.JPG",
				kind: "image",
				source_url: "https://huggingface.co/Qwen/Qwen-Image-2512",
				description:
					"Official Qwen-Image-2512 typography example: a generated poster showing a daily routine in twelve panels. Local Q4_K_M output can differ.",
				scope: "base_model_output",
			},
		],
	},
	{
		bit_ids: ["rvoqtk2equik5nbihpen1ivm"],
		model_id: "z-image-turbo-q4-k",
		media: [
			{
				url: "https://huggingface.co/Tongyi-MAI/Z-Image-Turbo/resolve/main/assets/showcase_realistic.png",
				kind: "image",
				source_url: "https://huggingface.co/Tongyi-MAI/Z-Image-Turbo",
				description:
					"Official Z-Image-Turbo gallery of generated photorealistic scenes. Local Q4_K output can differ.",
				scope: "base_model_output",
			},
			{
				url: "https://huggingface.co/Tongyi-MAI/Z-Image-Turbo/resolve/main/assets/showcase_rendering.png",
				kind: "image",
				source_url: "https://huggingface.co/Tongyi-MAI/Z-Image-Turbo",
				description:
					"Official Z-Image-Turbo gallery demonstrating bilingual text rendering. Local Q4_K output can differ.",
				scope: "base_model_output",
			},
		],
	},
	{
		bit_ids: ["hr5wny6sy2y0v0qvhbr3xrf4"],
		model_id: "wan22-ti2v-5b-q4-k-m",
		media: [
			{
				url: "https://storage.googleapis.com/falserverless/model_tests/wan/v2.2-small-output.mp4",
				kind: "video",
				source_url: "https://fal.ai/models/fal-ai/wan/v2.2-5b/text-to-video",
				description:
					"Provider example from Wan 2.2 5B: a woman speaking in an office. Local Q4_K_M output can differ.",
				scope: "base_model_output",
			},
			{
				url: "https://storage.googleapis.com/falserverless/model_tests/wan/v2.2-small-i2v-output.mp4",
				kind: "video",
				source_url: "https://fal.ai/models/fal-ai/wan/v2.2-5b/image-to-video",
				description:
					"Provider image-to-video example from Wan 2.2 5B: the camera approaches and moves around a white dragon warrior. Local Q4_K_M output can differ.",
				scope: "base_model_output",
			},
		],
	},
	{
		bit_ids: ["j3pxklr0ujksf2fsojivh3qo"],
		model_id: "wan21-t2v-13b-fp16",
		media: [
			{
				url: "https://replicate.delivery/xezq/TG0H5sgHuSLgI1P9eWctMPDonHhIomqkU7CRvmt5SuGwmnJKA/t2v-1.3B_832x480_a_dog_is_riding_on_a_skateboar_20250226_162901.mp4",
				kind: "video",
				source_url: "https://replicate.com/wan-video/wan-2.1-1.3b/examples",
				description:
					"Provider example from Wan 2.1 T2V 1.3B: a dog riding a skateboard. Local settings can change the output.",
				scope: "base_model_output",
			},
			{
				url: "https://replicate.delivery/xezq/3R1uoO0GpQK9BNr9eMJ69Dr78dcdAv3zoQWXJwk7zbwasnJKA/t2v-1.3B_832x480_A_close_up_of_a_woman_20250226_164106.mp4",
				kind: "video",
				source_url: "https://replicate.com/wan-video/wan-2.1-1.3b/examples",
				description:
					"Provider example from Wan 2.1 T2V 1.3B: a close-up portrait of a woman. Local settings can change the output.",
				scope: "base_model_output",
			},
		],
	},
];
