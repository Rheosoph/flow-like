import { refreshBenchmarkDescription } from "./aa-v5-metadata";
import type {
	ModelClassification,
	ModelClassificationEstimates,
} from "./types";

const VERIFIED_AT = "2026-12-02";
const VERSION = "5.0.2";
const aa = (slug: string) => `https://artificialanalysis.ai/models/${slug}`;
const round = (value: number) => Math.round(value * 1000) / 1000;

interface Measurement {
	slug: string;
	name: string;
	effort?: string;
	score: number;
	terminal: number;
	code: number;
	science: number;
	pdf: number;
	briefcase: number;
	omniscience: number;
	accuracy: number;
	hallucination: number;
	automation: number;
	hle: number;
	crit: number;
	speed: number;
	ttft: number;
}

interface SeedInput {
	slug: string;
	modelId: string;
	name: string;
	creator: string;
	creatorSlug: string;
	release: string;
	description: string;
	details: string;
	icon: string;
	docs: string;
	license: string | null;
	input: number;
	output: number;
	context: number;
	maxOutput: number;
	modalities: string[];
	efforts?: string[];
	defaultEffort?: string;
	measurement?: Measurement;
	creativity: number;
	multilinguality: number;
	estimateBasis: string;
	estimateSources: string[];
	openness: number;
}

export function hostedModelSeed(input: SeedInput) {
	const modelUrl = `https://openrouter.ai/${input.modelId}`;
	const endpoints = `https://openrouter.ai/api/v1/models/${input.modelId}/endpoints`;
	const measurement = input.measurement;
	const blended = (input.input * 3 + input.output) / 4;
	const classification: ModelClassification = {
		coding: measurement
			? round((measurement.terminal + measurement.code) / 2)
			: 0.39,
		reasoning: measurement
			? round((measurement.hle + measurement.crit + measurement.science) / 3)
			: 0.3,
		function_calling: measurement ? round(measurement.automation) : 0.68,
		factuality: measurement
			? round((measurement.accuracy + 1 - measurement.hallucination) / 2)
			: 0.5,
		// Use the catalog's existing cost and throughput scales.
		cost: round(1 - Math.log(blended / 0.028) / Math.log(262.5 / 0.028)),
		speed: round(Math.log(measurement?.speed ?? 80) / Math.log(2148.933)),
		creativity: input.creativity,
		multilinguality: input.multilinguality,
		openness: input.openness,
		safety: 0,
	};
	const estimates: ModelClassificationEstimates = {};
	for (const field of ["creativity", "multilinguality"] as const) {
		estimates[field] = {
			value: classification[field],
			confidence: "low",
			reasoning: input.estimateBasis,
			sources: input.estimateSources,
			updated_at: VERIFIED_AT,
		};
	}
	if (!measurement) {
		for (const field of [
			"coding",
			"reasoning",
			"function_calling",
			"factuality",
			"speed",
		] as const) {
			estimates[field] = {
				value: classification[field],
				confidence: "low",
				reasoning:
					field === "speed"
						? "Conservative 80 output tokens per second estimate from Z.ai's reported 70 to 80 at peak load, normalized with log(speed)/log(2148.933). This is a provider claim, not an independent OpenRouter measurement."
						: "Provisional improvement over GLM 5.3's November 16 catalog ratings (coding 0.318, reasoning 0.203, tool use 0.622, factuality 0.467), informed by Z.ai's reported coding and reasoning improvements. Different test setups prevent a direct benchmark conversion.",
				sources: [input.docs, aa("glm-5-3")],
				updated_at: VERIFIED_AT,
			};
		}
	}
	const evaluations: Record<string, unknown> = {
		artificial_analysis_intelligence_index_version: VERSION,
		benchmark_verified_at: VERIFIED_AT,
		...(measurement
			? {
					benchmark_status: "measured",
					artificial_analysis_intelligence_index: measurement.score,
					benchmark_model_name: measurement.name,
					benchmark_model_slug: measurement.slug,
					benchmark_source_url: aa(measurement.slug),
					benchmark_reasoning_effort: measurement.effort ?? null,
					terminalbench_v4_1: measurement.terminal,
					frontiercode_v2_0: measurement.code,
					terminalbench_science_v0_1: measurement.science,
					gdp_pdf_all_pass: measurement.pdf,
					aa_briefcase_elo: measurement.briefcase,
					artificial_analysis_omniscience: measurement.omniscience,
					artificial_analysis_omniscience_accuracy: measurement.accuracy,
					artificial_analysis_omniscience_hallucination_rate:
						measurement.hallucination,
					automationbench_aa: measurement.automation,
					hle_diamond: measurement.hle,
					critpt_agentic_hard: measurement.crit,
				}
			: {
					benchmark_status: "estimated",
					artificial_analysis_intelligence_index: null,
					benchmark_source_url: input.docs,
					intelligence_estimate: {
						score: 39,
						low: 32,
						high: 46,
						confidence: "low",
						version: VERSION,
						method: "model-family-estimate",
						updated_at: VERIFIED_AT,
						reasoning:
							"GLM 5.3 scored 31.65 on AA v5.0.1 in the November 16 catalog snapshot. Z.ai reports stronger reasoning and coding for GLM 5.4. A provisional score of 39 allows for that improvement, with a broad 32 to 46 judgment range because no independent GLM 5.4 index is available and the benchmark revision has changed. This is an educated catalog estimate, not a measured result or a statistical interval.",
						sources: [
							aa("glm-5-3"),
							input.docs,
							"https://z.ai/blog/glm-5.4?lang=en",
							modelUrl,
						],
					},
				}),
	};
	const pricing = {
		input_micro_usd_per_million_tokens: Math.round(input.input * 1_000_000),
		output_micro_usd_per_million_tokens: Math.round(input.output * 1_000_000),
		request_micro_usd: 0,
	};
	return {
		slug: input.slug,
		model: {
			name: measurement?.name ?? "GLM 5.4",
			release_date: input.release,
			creator_name: input.creator,
			creator_slug: input.creatorSlug,
			evaluations,
			pricing: {
				price_1m_input_tokens: input.input,
				price_1m_output_tokens: input.output,
				price_1m_blended_3_to_1: blended,
			},
			median_output_tokens_per_second: measurement?.speed ?? null,
			median_time_to_first_token_seconds: measurement?.ttft ?? null,
			median_time_to_first_answer_token: measurement?.ttft ?? null,
		},
		bit: {
			type: input.modalities.includes("image") ? "Vlm" : "Llm",
			authors: [input.creator],
			hub: "api.flow-like.com",
			repository: modelUrl,
			license: input.license,
			model_slug: input.slug,
			parameters: {
				context_length: input.context,
				max_output_tokens: input.maxOutput,
				provider: {
					api_surface: "ChatCompletions",
					provider_name: "hosted:openrouter",
					model_id: input.modelId,
					version: null,
					params: { endpoint: "https://api.flow-like.com/api/v1", tier: "PRO" },
				},
				model_classification: classification,
				model_classification_estimates: estimates,
				classification_estimated_fields: Object.keys(estimates),
				classification_unavailable_fields: ["safety"],
				classification_method: {
					version: `aa-v${VERSION}`,
					coding:
						"Mean of Terminal-Bench 4.1 and FrontierCode-AA 2.0 task fractions where measured; otherwise the explicit family estimate.",
					reasoning:
						"Mean of HLE-Diamond, CritPt v2 Hard and Terminal-Bench Science task fractions where measured; otherwise the explicit family estimate.",
					function_calling:
						"AutomationBench-AA task fraction where measured; otherwise the explicit family estimate.",
					factuality:
						"Mean of AA-Omniscience accuracy and one minus hallucination rate where measured; otherwise the explicit family estimate.",
					speed:
						"log(output tokens per second)/log(2148.933); benchmark throughput is not a guarantee of OpenRouter response time.",
					cost: "Logarithmic normalization of blended 3:1 input/output price across the existing $0.028 to $262.50 catalog range.",
					openness:
						"Catalog license-category proxy, not a measured openness index. Proprietary/API-only models use 0.11; Ergo's restricted open weights use 0.33.",
					safety:
						"Unavailable. Numeric zero is required by the runtime and is not a safety measurement.",
					sources: [
						modelUrl,
						input.docs,
						...(measurement ? [aa(measurement.slug)] : []),
					],
					verified_at: VERIFIED_AT,
				},
				benchmark_notes:
					"The intelligence score primarily covers English text and tool tasks. Benchmark reasoning settings can differ from the runtime default. Estimates are labeled separately and are not measured benchmark results.",
				capabilities: {
					input_modalities: input.modalities,
					output_modalities: ["text"],
					function_calling: true,
					structured_outputs: true,
					streaming: true,
					reasoning: true,
					reasoning_required: true,
					...(input.efforts
						? {
								reasoning_efforts: input.efforts,
								default_reasoning_effort: input.defaultEffort,
							}
						: {}),
					sources: [modelUrl, endpoints, input.docs],
					verified_at: VERIFIED_AT,
				},
				pricing,
				pricing_reference: {
					version: 1,
					source: "openrouter",
					status: "listed",
					requested_model_id: input.modelId,
					resolved_model_id: input.modelId,
					routing_verified: true,
					checked_at: VERIFIED_AT,
					source_urls: [modelUrl, endpoints],
					basis:
						"Standard uncached provider token rates; excludes flex, batch and priority variants.",
					caveats: [
						"Provider prices are in USD. Routing, caching, tools and Flow-Like platform fees can change the final charge.",
					],
					display: {
						kind: "tokens",
						input: input.input,
						output: input.output,
						request: 0,
						fromBenchmark: false,
					},
					provider_options: [],
				},
			},
		},
		meta: {
			name: input.name,
			description: input.description,
			long_description: refreshBenchmarkDescription(
				`${input.details}\n\nRuns online through OpenRouter. No model download is needed. It returns written answers and can use tools connected to your workflow.\n\n${measurement ? "Creativity and language coverage ratings are provisional estimates. Coding, reasoning, tool use, factuality and speed use the cited measurements. The openness rating reflects the model's license category." : "The intelligence and capability ratings are provisional estimates, with sources and uncertainty recorded in the rating details."}`,
				evaluations,
			),
			icon: input.icon,
			website: modelUrl,
			docs_url: input.docs,
			use_case: input.description,
			tags: [
				input.creatorSlug,
				"hosted",
				"openrouter",
				"reasoning",
				"function-calling",
				...(input.modalities.includes("image") ? ["vision"] : []),
			],
			preview_media: [],
		},
	};
}

// Published in this order so Amazon is the most recently added catalog entry.
export const DECEMBER_HOSTED_MODELS = [
	hostedModelSeed({
		slug: "gemini-4-hydrogen",
		modelId: "google/gemini-4-hydrogen",
		name: "Google Hydrogen · Everyday Assistant",
		creator: "Google",
		creatorSlug: "google",
		release: "2026-11-12",
		description:
			"Get help with everyday questions, writing and document reviews. Understand pictures, recordings and video at a lower cost than Google Carbon.",
		details:
			"Gemini 4 Hydrogen helps with frequent tasks such as summarizing reports, drafting replies and finding information in visual or audio material. Choose it when response time and cost matter across many requests. It accepts text, images, audio, video and files, and returns text. OpenRouter uses medium reasoning effort by default; the benchmark shown uses xhigh.",
		icon: "https://cdn.flow-like.com/media/google.webp",
		docs: "https://openrouter.ai/google/gemini-4-hydrogen",
		license: "Proprietary",
		input: 1.5,
		output: 7.5,
		context: 1_048_576,
		maxOutput: 65_536,
		modalities: ["text", "image", "audio", "video", "file"],
		efforts: ["xhigh", "high", "medium", "low"],
		defaultEffort: "medium",
		creativity: 0.72,
		multilinguality: 0.85,
		openness: 0.11,
		estimateBasis:
			"Conservative family transfer: creativity 0.72 from the catalog's Gemini Flash writing rating, language coverage 0.85 from Gemini 4 Argon. These are provisional comparisons, not measured Hydrogen writing or multilingual results.",
		estimateSources: [aa("gemini-3-8-flash"), aa("gemini-4-argon")],
		measurement: {
			slug: "gemini-4-hydrogen",
			name: "Gemini 4 Hydrogen (Xhigh)",
			effort: "xhigh",
			score: 54.0707438832693,
			terminal: 0.55050505050505,
			code: 0.389591919191919,
			science: 0.495238095238095,
			pdf: 0.276,
			briefcase: 1567.36,
			omniscience: 46.266666666666666,
			accuracy: 0.5046666666666667,
			hallucination: 0.0847913862718708,
			automation: 0.7614416852922641,
			hle: 0.588,
			crit: 0.66,
			speed: 162.041709024258,
			ttft: 45.6482961444823,
		},
	}),
	hostedModelSeed({
		slug: "gemini-4-carbon",
		modelId: "google/gemini-4-carbon",
		name: "Google Carbon · Deep Analysis",
		creator: "Google",
		creatorSlug: "google",
		release: "2026-10-28",
		description:
			"Work through difficult questions, compare long documents and plan complex projects. Read images, recordings and video alongside your text.",
		details:
			"Gemini 4 Carbon is suited to detailed research, difficult decisions and work that needs several reasoning steps. It can compare documents and explain visual or audio material. It costs more than Hydrogen and may take longer to answer. OpenRouter uses medium reasoning effort by default; the benchmark shown uses high.",
		icon: "https://cdn.flow-like.com/media/google.webp",
		docs: "https://openrouter.ai/google/gemini-4-carbon",
		license: "Proprietary",
		input: 4,
		output: 20,
		context: 1_048_576,
		maxOutput: 32_768,
		modalities: ["text", "image", "audio", "video", "file"],
		efforts: ["high", "medium", "low"],
		defaultEffort: "medium",
		creativity: 0.72,
		multilinguality: 0.85,
		openness: 0.11,
		estimateBasis:
			"Conservative family transfer: creativity 0.72 from the catalog's Gemini Flash writing rating, language coverage 0.85 from Gemini 4 Argon. These are provisional comparisons, not measured Carbon writing or multilingual results.",
		estimateSources: [aa("gemini-3-8-flash"), aa("gemini-4-argon")],
		measurement: {
			slug: "gemini-4-carbon",
			name: "Gemini 4 Carbon (High)",
			effort: "high",
			score: 60.1267489305361,
			terminal: 0.661616161616162,
			code: 0.405606060606061,
			science: 0.647619047619048,
			pdf: 0.284,
			briefcase: 1610.63,
			omniscience: 53.5,
			accuracy: 0.5826666666666667,
			hallucination: 0.11421725239616613,
			automation: 0.7781660572624064,
			hle: 0.691,
			crit: 0.69,
			speed: 59.0427424300647,
			ttft: 79.0378104361266,
		},
	}),
	hostedModelSeed({
		slug: "flow-like-estimate-glm-5-4",
		modelId: "z-ai/glm-5.4",
		name: "GLM 5.4 · Visual Assistant",
		creator: "Z.ai",
		creatorSlug: "zai",
		release: "2026-11-23",
		description:
			"Turn documents, screenshots and video into useful answers. Get help with detailed tasks, writing and software projects.",
		details:
			"GLM 5.4 can read pictures and video alongside text, making it useful for explaining screenshots, reviewing documents and completing work across several steps. It thinks before answering, so complex requests can take longer. OpenRouter defaults to its highest reasoning effort. The catalog limits each reply to Z.ai's documented 131,072 tokens, even when another provider advertises more. Public model weights and their license were not available when this entry was checked.",
		icon: "https://artificialanalysis.ai/img/logos/zai.svg",
		docs: "https://docs.z.ai/guides/llm/glm-5.4",
		license: null,
		input: 1.4,
		output: 4.4,
		context: 1_048_576,
		maxOutput: 131_072,
		modalities: ["text", "image", "video"],
		efforts: ["max", "high", "low"],
		defaultEffort: "max",
		creativity: 0.72,
		multilinguality: 0.64,
		openness: 0.11,
		estimateBasis:
			"Conservative transfer from GLM 5.3 catalog ratings: creativity 0.72 and multilinguality 0.64. No independent GLM 5.4 writing or multilingual benchmark was found. New vision support does not establish improved writing or language coverage.",
		estimateSources: [aa("glm-5-3"), "https://z.ai/blog/glm-5.4?lang=en"],
	}),
	hostedModelSeed({
		slug: "amazon-ergo",
		modelId: "amazon/ergo-1.0",
		name: "Amazon Ergo · Work Assistant",
		creator: "Amazon",
		creatorSlug: "aws",
		release: "2026-12-01",
		description:
			"Turn a detailed request into a plan and work through it step by step. Summarize long text, help with code and complete tasks using connected tools.",
		details:
			"Amazon Ergo helps with work that involves planning, written information and several actions. Use it to review long text, develop software or carry out tasks with tools you connect. This OpenRouter model accepts text and returns text; images and recordings need to be converted to text first. Reasoning is always enabled. Amazon publishes the model weights under its own license with conditions on use.",
		icon: "https://cdn.flow-like.com/media/bit-icons/amazon-0a11bc5a0dcda1a8.webp",
		docs: "https://huggingface.co/Amazon-FMR/Ergo",
		license: "Amazon Ergo Open Weight License",
		input: 1,
		output: 3,
		context: 1_048_568,
		maxOutput: 131_072,
		modalities: ["text"],
		creativity: 0.6,
		multilinguality: 0.6,
		openness: 0.33,
		estimateBasis:
			"Conservative provisional midpoint ratings of 0.60 for writing and language coverage. Ergo's text reasoning and task benchmarks support broad usefulness but do not measure either capability directly; no independent writing or multilingual result was found.",
		estimateSources: [
			aa("amazon-ergo"),
			"https://huggingface.co/Amazon-FMR/Ergo",
		],
		measurement: {
			slug: "amazon-ergo",
			name: "Amazon Ergo",
			score: 38.0205690673569,
			terminal: 0.48989898989899,
			code: 0.287524747474747,
			science: 0.195238095238095,
			pdf: 0.162,
			briefcase: 1633.23,
			omniscience: 19.066666666666666,
			accuracy: 0.34,
			hallucination: 0.22626262626262628,
			automation: 0.6904749317975004,
			hle: 0.205,
			crit: 0.38,
			speed: 234.976868594063,
			ttft: 20.2555323983333,
		},
	}),
];

export type HostedModelSeed = (typeof DECEMBER_HOSTED_MODELS)[number];
