import { readFileSync } from "node:fs";
import { CATALOG_PREVIEWS, previewDescription } from "./catalog-preview";
import { MUSE_VIDEO_PREVIEW } from "./catalog-preview-visual";
import { findCatalogQualityRating } from "./catalog-quality";
import type { ModelClassification } from "./types";

const checked = "2026-12-18";
const version = "5.0.2";
const google = "https://cdn.flow-like.com/media/google.webp";
const mistral =
	"https://cdn.flow-like.com/media/bit-icons/mistralai-610851956e4447dd.webp";
const jev =
	"https://cdn.flow-like.com/bits/avatars/openrouter/typesafe/40fe116f8438653bf6bad9b198f23371627f52b52b8654d6852e8345a014e585.png";
const modelUrl = (id: string) => `https://openrouter.ai/${id}`;
const aa = (slug: string) => `https://artificialanalysis.ai/models/${slug}`;

interface Card {
	name: string;
	description: string;
	long_description: string;
	use_case: string;
	icon: string;
	docs_url?: string;
	tags: string[];
}

interface Entry {
	id: string;
	previous?: string;
	modelId: string;
	type: "Vlm" | "Llm" | "ImageGeneration" | "VideoGeneration" | "SystemOne";
	creator: string;
	creatorSlug: string;
	license?: string;
	release: string | null;
	card: Card;
	parameters: Record<string, unknown>;
	slug: string;
	evaluations: Record<string, unknown>;
}

function provider(
	model_id: string,
	api_surface = "ChatCompletions",
	tier = "PRO",
) {
	return {
		provider_name: "hosted:openrouter",
		model_id,
		api_surface,
		params: { endpoint: "https://api.flow-like.com/api/v1", tier },
	};
}

function tokenPrices(input: number, output: number, request = 0) {
	return {
		input_micro_usd_per_million_tokens: Math.round(input * 1_000_000),
		output_micro_usd_per_million_tokens: Math.round(output * 1_000_000),
		request_micro_usd: Math.round(request * 1_000_000),
	};
}

interface Assistant extends Omit<Entry, "parameters" | "type" | "evaluations"> {
	input: number;
	output: number;
	maxOutput: number;
	modalities: string[];
	score: number;
	evidence: string;
	sources: string[];
	classification: Omit<ModelClassification, "cost" | "safety" | "speed">;
	speed: number;
	tier?: string;
}

function assistant(input: Assistant): Entry {
	const {
		input: prompt,
		output,
		maxOutput,
		modalities,
		score,
		evidence,
		sources,
		classification,
		speed,
		tier,
		...entry
	} = input;
	const round = (n: number) => Math.round(n * 1000) / 1000;
	const blended = (prompt * 3 + output) / 4;
	const model = modelUrl(entry.modelId);
	const ratings = {
		...classification,
		cost: round(1 - Math.log(blended / 0.028) / Math.log(262.5 / 0.028)),
		speed: round(Math.log(speed) / Math.log(2148.933)),
		safety: 0,
	};
	const estimated = ["creativity", "multilinguality"] as const;
	return {
		...entry,
		type: "Vlm",
		evaluations: {
			artificial_analysis_intelligence_index_version: version,
			artificial_analysis_intelligence_index: null,
			benchmark_status: "estimated",
			benchmark_verified_at: checked,
			intelligence_estimate: {
				score,
				low: score - 5,
				high: score + 5,
				confidence: "low",
				version,
				method: "model-family-estimate",
				updated_at: checked,
				sources,
				reasoning: `${evidence} The five-point margin on either side reflects uncertainty about the benchmark version and settings.`,
			},
		},
		parameters: {
			context_length: 1_048_576,
			max_output_tokens: maxOutput,
			provider: provider(entry.modelId, "ChatCompletions", tier),
			pricing: tokenPrices(prompt, output),
			capabilities: {
				input_modalities: modalities,
				output_modalities: ["text"],
				function_calling: true,
				structured_outputs: true,
				streaming: true,
				reasoning: true,
				verified_at: checked,
				sources: [
					model,
					`https://openrouter.ai/api/v1/models/${entry.modelId}/endpoints`,
				],
			},
			model_classification: ratings,
			classification_unavailable_fields: ["safety"],
			classification_estimated_fields: estimated,
			model_classification_estimates: Object.fromEntries(
				estimated.map((field) => [
					field,
					{
						value: ratings[field],
						confidence: "low",
						updated_at: checked,
						sources: [model, ...sources],
						reasoning:
							"Provisional writing and language ratings based on similar assistants. The technical tests do not measure writing style or performance in every language.",
					},
				]),
			),
			classification_method: {
				sources,
				verified_at: checked,
				coding: "Average of Terminal-Bench 4.1 and FrontierCode-AA 2.0.",
				reasoning:
					"Average of HLE-Diamond, CritPt Hard and Terminal-Bench Science.",
				function_calling: "AutomationBench-AA task score.",
				factuality:
					"Average of Omniscience accuracy and the share of answers without hallucinations.",
				cost: "Log scale from $0.028 to $262.50 per million tokens, with three input tokens per output token.",
				speed:
					"Log of Artificial Analysis output tokens per second divided by log(2148.933).",
				openness:
					"Catalog rating based on the license and availability of model weights.",
			},
		},
	};
}

const assistants = [
	assistant({
		id: "f2fj3av0knzf0geg5cgpxxv1",
		previous: "deepseek/deepseek-v4.1-flash-1017",
		modelId: "deepseek/deepseek-v4.1-flash-1214",
		slug: "flow-like-estimate-deepseek-v4-1-flash-1214",
		creator: "DeepSeek",
		creatorSlug: "deepseek",
		license: "MIT",
		release: "2026-12-14",
		card: {
			name: "DeepSeek Flash",
			description:
				"Make sense of a long report or a confusing screenshot. Ask what changed and get a short list of things to check.",
			long_description:
				"Share a screenshot alongside a description of what you expected to see. DeepSeek Flash can explain the message on screen and suggest what to try next. It can also compare long passages and help you check code.\n\nThis Bit uses DeepSeek V4.1 Flash 1214, the December 14, 2026 update. It accepts text and pictures and replies in writing.",
			use_case:
				"Turn an error message into step-by-step instructions for a colleague.",
			icon: "https://cdn.flow-like.com/media/deepseek.webp",
			tags: [
				"hosted",
				"openrouter",
				"deepseek",
				"premium",
				"chat",
				"coding",
				"reasoning",
				"tool-calling",
				"vision",
				"text-generation",
			],
		},
		tier: "PREMIUM",
		input: 0.3,
		output: 1.2,
		maxOutput: 393_216,
		modalities: ["text", "image"],
		score: 41,
		evidence:
			"OpenRouter lists 41 points for the December release at maximum effort, up from 32 for October. We use that rounded result as a guide to the catalog scale.",
		sources: [
			aa("deepseek-v4-1-flash"),
			"https://openrouter.ai/compare/deepseek/deepseek-v4.1-flash-1017/deepseek/deepseek-v4.1-flash-1214",
		],
		speed: 233.03,
		classification: {
			coding: 0.407,
			reasoning: 0.352,
			function_calling: 0.758,
			factuality: 0.373,
			creativity: 0.41,
			multilinguality: 0.68,
			openness: 0.44,
		},
	}),
	assistant({
		id: "g138so2gabbwdo2x2dly0mra",
		previous: "google/gemini-4-hydrogen",
		modelId: "google/gemini-helium",
		slug: "flow-like-estimate-gemini-helium",
		creator: "Google",
		creatorSlug: "google",
		license: "Proprietary",
		release: checked,
		card: {
			name: "Gemini Helium",
			description:
				"Find the decisions in a meeting recording, compare them with your notes and draft a follow-up email.",
			long_description:
				"Gemini Helium takes over from Gemini Hydrogen. It can read a PDF alongside a photo, recording or video, then answer questions in writing. For a project meeting, ask it to list each decision with the person responsible and flag dates that still need agreement.",
			use_case: "Compare a recorded discussion with the plan in a document.",
			icon: google,
			tags: [
				"google",
				"hosted",
				"openrouter",
				"gemini",
				"chat",
				"reasoning",
				"function-calling",
				"vision",
				"audio",
				"video",
				"documents",
			],
		},
		input: 1.5,
		output: 7.5,
		maxOutput: 65_536,
		modalities: ["text", "image", "audio", "video", "file"],
		score: 55,
		evidence:
			"Hydrogen scored 54.07 on the catalog scale. Helium’s stronger results on coding and science tasks suggest a modest increase, though its factual accuracy varies by task.",
		sources: [aa("gemini-helium"), aa("gemini-4-hydrogen")],
		speed: 250.83,
		classification: {
			coding: 0.509,
			reasoning: 0.622,
			function_calling: 0.852,
			factuality: 0.689,
			creativity: 0.72,
			multilinguality: 0.85,
			openness: 0.11,
		},
	}),
	assistant({
		id: "xkryet1c42kctto1xwr0jt4u",
		modelId: "mistralai/mistral-5-nano",
		slug: "flow-like-estimate-mistral-5-nano",
		creator: "Mistral AI",
		creatorSlug: "mistral",
		license: "Mistral 5 Ecosystem Open Weight License",
		release: "2026-12-17",
		card: {
			name: "Mistral 5 Nano",
			description:
				"Work through a busy inbox. Pick out dates, sort requests by topic and draft short replies at a lower cost than Mistral 5 Flash.",
			long_description:
				"Choose Nano for short jobs you repeat often. Give it a message or screenshot and tell it which details to look for. For example, it can pick out an order number and requested delivery date, then draft a confirmation for you to review.",
			use_case:
				"Turn a batch of booking requests into a list of dates and guest counts.",
			icon: mistral,
			tags: [
				"mistral",
				"hosted",
				"openrouter",
				"chat",
				"reasoning",
				"function-calling",
				"vision",
				"extraction",
			],
		},
		input: 0.0525,
		output: 0.15,
		maxOutput: 262_144,
		modalities: ["text", "image"],
		score: 36,
		evidence:
			"OpenRouter lists a rounded Intelligence Index of 36 for Nano. Its results on multi-step tasks also place it below Flash.",
		sources: [
			aa("mistral-5-0-nano"),
			"https://openrouter.ai/compare/mistralai/mistral-5-flash/mistralai/mistral-5-nano",
		],
		speed: 361.39,
		classification: {
			coding: 0.305,
			reasoning: 0.276,
			function_calling: 0.752,
			factuality: 0.51,
			creativity: 0.56,
			multilinguality: 0.7,
			openness: 0.44,
		},
	}),
	assistant({
		id: "v11gob6cq38wg5nbxraefrz9",
		modelId: "mistralai/mistral-5-flash",
		slug: "flow-like-estimate-mistral-5-flash",
		creator: "Mistral AI",
		creatorSlug: "mistral",
		license: "Mistral 5 Ecosystem Open Weight License",
		release: "2026-12-17",
		card: {
			name: "Mistral 5 Flash",
			description:
				"Compare lengthy proposals and see where they disagree. Ask for a side-by-side summary with the questions worth asking next.",
			long_description:
				"Choose Flash when the answer depends on details spread across several pages. Paste the proposals, include screenshots of any tables and say what matters to you. Flash can highlight missing costs or conflicting dates and explain how they affect your choice. Nano costs less for routine sorting.",
			use_case:
				"Compare two supplier quotes against your budget and delivery date.",
			icon: mistral,
			tags: [
				"mistral",
				"hosted",
				"openrouter",
				"chat",
				"reasoning",
				"function-calling",
				"vision",
				"analysis",
			],
		},
		input: 0.105,
		output: 0.3,
		maxOutput: 262_144,
		modalities: ["text", "image"],
		score: 40,
		evidence:
			"OpenRouter lists a rounded Intelligence Index of 40 for Flash. Its stronger results on multi-step tasks support a higher rating than Nano.",
		sources: [
			aa("mistral-5-0-flash"),
			"https://openrouter.ai/compare/mistralai/mistral-5-flash/mistralai/mistral-5-nano",
		],
		speed: 229.22,
		classification: {
			coding: 0.347,
			reasoning: 0.363,
			function_calling: 0.793,
			factuality: 0.458,
			creativity: 0.62,
			multilinguality: 0.72,
			openness: 0.44,
		},
	}),
];

function specialist(
	entry: Omit<Entry, "creator" | "creatorSlug" | "slug" | "evaluations">,
): Entry {
	const rating = findCatalogQualityRating(entry);
	if (!rating) throw new Error(`Missing quality rating for ${entry.modelId}`);
	return {
		...entry,
		creator: rating.creator_name,
		creatorSlug: rating.creator_slug,
		slug: rating.slug,
		evaluations: { quality_estimate: rating.quality_estimate },
	};
}

function decision(
	id: string,
	modelId: string,
	release: string | null,
	input: number,
	card: Card,
	previous?: string,
) {
	return specialist({
		id,
		modelId,
		previous,
		type: "SystemOne",
		release,
		card,
		parameters: {
			context_length: 262_144,
			provider: provider(modelId, "SystemOne"),
			pricing: tokenPrices(input, 0),
			capabilities: {
				input_modalities: ["text", "image"],
				output_modalities: ["decisions"],
			},
		},
	});
}

const decisionTags = [
	"systemone",
	"decisions",
	"classification",
	"scoring",
	"yes-no",
	"hosted",
	"openrouter",
	"pro",
	"vision",
];
const decisions = [
	decision(
		"d6893vww7zw9imehpaqss1k8",
		"google/gemini-decision-2",
		"2026-12-15",
		0.1,
		{
			name: "Gemini Decision 2",
			description:
				"Give Gemini a set of choices and let it pick the best match. Use it to send each request to the right team or flag it for review.",
			long_description:
				"Set out your categories and explain what belongs in each one. For example, a message about a missing parcel could go to delivery support, while a refund request goes to billing. You can ask for a choice, a score or a yes-or-no answer. Use the confidence score to pass uncertain cases to a person.",
			use_case:
				"Sort a shared inbox by department and set aside unclear requests.",
			icon: google,
			tags: [...decisionTags, "google", "gemini"],
		},
	),
	decision(
		"zxdnoj7kcwvf9jcg3llvafe0",
		"typesafe/jev-1.16",
		"2026-12-16",
		0.021,
		{
			name: "Jev Decisions 1.16",
			description:
				"Check several things about a message or picture at once. Find out what a customer needs and whether the request is urgent.",
			long_description:
				"Give Jev a checklist and the answers it can choose from. For a damaged parcel, ask whether the photo shows damage, whether the order number is present and who should follow up. Each answer comes with a confidence score. This entry stays on version 1.16 when TypeSafe releases a new model.",
			use_case:
				"Check which details are missing before passing a return request to a colleague.",
			icon: jev,
			tags: [...decisionTags, "typesafe"],
		},
		"typesafe/jev-1.13",
	),
	decision(
		"issfbd5vazd2lp8ip5po4lvu",
		"~typesafe/jev-latest",
		null,
		0.021,
		{
			name: "Jev Latest",
			description:
				"Sort messages or pictures using the newest Jev release. Choose this option to receive updates automatically.",
			long_description:
				"Give Jev your labels and a few rules for choosing between them. It can classify a request, assign a score or answer several yes-or-no questions at once.\n\nOn December 18, 2026, Jev Latest uses version 1.16. Results and prices can change with a new release. Choose Jev Decisions 1.16 if you want to keep using that version.",
			use_case: "Group customer feedback by topic as new messages arrive.",
			icon: jev,
			tags: [...decisionTags, "typesafe", "latest-release"],
		},
		"~typesafe/jev-latest",
	),
];

interface ImageSpec {
	id: string;
	parameters: {
		provider: { model_id: string };
		pricing: { request_micro_usd: number };
	};
	meta: { en: Card };
}
const bundle: { bits: ImageSpec[] } = JSON.parse(
	readFileSync(
		new URL(
			"../../apps/utils/bit-cli/specs/hosted-openrouter.json",
			import.meta.url,
		),
		"utf8",
	),
);
function imageEntry(modelId: string, release: string) {
	const spec = bundle.bits.find(
		(bit) => bit.parameters.provider.model_id === modelId,
	);
	if (!spec) throw new Error(`Missing image spec for ${modelId}`);
	return specialist({
		id: spec.id,
		modelId,
		release,
		type: "ImageGeneration",
		parameters: spec.parameters,
		card: spec.meta.en,
	});
}

// The runtime requires all ten numeric fields on a chat Bit, even for an audio specialist.
const unscored: ModelClassification = {
	creativity: 0,
	multilinguality: 0,
	coding: 0,
	reasoning: 0,
	safety: 0,
	function_calling: 0,
	cost: 0,
	speed: 0,
	factuality: 0,
	openness: 0,
};
const music: Entry = {
	id: "j16oc1jm80v50r0gujqubhnh",
	modelId: "google/lyria-4",
	type: "Llm",
	creator: "Google",
	creatorSlug: "google",
	license: "Proprietary",
	release: "2026-12-15",
	slug: "flow-like-estimate-quality-musicgeneration-google-lyria-4",
	card: {
		name: "Lyria 4",
		description:
			"Make a song with vocals or an instrumental soundtrack. Describe the mood, instruments and pace you have in mind.",
		long_description:
			"For a travel video, try a relaxed guitar opening that builds into a lively chorus as the scenery changes. Ask for an instrumental if someone will be speaking over it. For a song, include a theme or your own lyrics.\n\nChoose audio output for the reply. A track can last from 45 seconds to five minutes. OpenRouter charges by the song.",
		use_case:
			"Make background music for a short film or a theme song for a podcast.",
		icon: google,
		tags: [
			"hosted",
			"openrouter",
			"google",
			"music",
			"audio",
			"song",
			"soundtrack",
		],
	},
	parameters: {
		context_length: 1_048_576,
		max_output_tokens: 65_536,
		provider: provider("google/lyria-4"),
		model_classification: unscored,
		classification_unavailable_fields: Object.keys(unscored),
		capabilities: {
			input_modalities: ["text", "audio"],
			output_modalities: ["text", "audio"],
			streaming: true,
			function_calling: false,
			structured_outputs: false,
			reasoning: false,
		},
		// Songs have a flat request fee. An explicit audio tariff enables audio replies.
		pricing: {
			...tokenPrices(0, 0, 0.1),
			modalities: { audio: { output_micro_usd_per_million_tokens: 0 } },
		},
	},
	evaluations: {
		quality_estimate: {
			category: "MusicGeneration",
			score: 85,
			low: 68,
			high: 94,
			confidence: "low",
			updated_at: checked,
			criteria:
				"How well a song follows the requested style and holds together from start to finish, including the clarity of any vocals.",
			reasoning:
				"Lyria supports full arrangements with separate song sections and optional vocals. The public sample illustrates one style. We have less evidence for unusual instruments or exact lyrics across languages.",
			sources: [modelUrl("google/lyria-4")],
		},
	},
};

function seed(entry: Entry) {
	const preview =
		entry.type === "VideoGeneration"
			? MUSE_VIDEO_PREVIEW
			: CATALOG_PREVIEWS.find((item) => item.model_id === entry.modelId);
	const media = preview?.media ?? [];
	const website = modelUrl(entry.modelId);
	return {
		id: entry.id,
		previous: entry.previous,
		modelId: entry.modelId,
		bit: {
			type: entry.type,
			model_slug: entry.slug,
			parameters: entry.parameters,
			authors: [entry.creator],
			repository: website,
			license: entry.license ?? null,
		},
		model: {
			name: entry.card.name,
			creator_name: entry.creator,
			creator_slug: entry.creatorSlug,
			release_date: entry.release,
			evaluations: entry.evaluations,
		},
		meta: {
			docs_url: website,
			...entry.card,
			website,
			thumbnail:
				media
					.find((asset) => asset.kind !== "audio")
					?.url.replace(/original-0\.\w+$/, "thumb-0.webp") ?? entry.card.icon,
			preview_media: media.map((asset) => asset.url),
			long_description: media.length
				? previewDescription(entry.card.long_description, media)
				: entry.card.long_description,
		},
	};
}

export const OPENROUTER_REFRESH = [
	...assistants,
	...decisions,
	music,
	imageEntry("google/gemini-nano-banana-3", "2026-12-08"),
	imageEntry("meta/muse-image-2", "2026-12-16"),
].map(seed);

// Keep this outside both the catalog publisher and the live preview inventory until
// Flow-Like can submit, meter and retrieve OpenRouter video jobs.
export const MUSE_VIDEO_DRAFT = seed(
	specialist({
		id: "or3d479519c784d1cedfe1a4",
		modelId: "meta/muse-video-2",
		type: "VideoGeneration",
		release: "2026-12-16",
		parameters: {
			provider: {
				provider_name: "hosted:openrouter",
				model_id: "meta/muse-video-2",
			},
			capabilities: {
				input_modalities: ["text", "image", "audio", "video"],
				output_modalities: ["video"],
			},
			pricing: {
				input_micro_usd_per_video_second: 80_000,
				output_micro_usd_per_video_second: 80_000,
			},
		},
		card: {
			name: "Muse Video 2",
			description:
				"Turn a scene idea into a short video with matching sound. Start with a description or use a picture to guide the look.",
			long_description:
				"Describe what moves, where the camera goes and what you want to hear. For a bakery ad, start close to a loaf as it comes out of the oven and pull back to reveal the busy shop. Muse Video 2 makes 720p clips from 4 to 30 seconds long. OpenRouter charges for each second of generated video and any video you supply.",
			use_case: "Try a shot for a short ad before filming it.",
			icon: "https://cdn.flow-like.com/media/meta.webp",
			tags: [
				"meta",
				"hosted",
				"openrouter",
				"video-generation",
				"storyboard",
				"sound",
			],
		},
	}),
);
