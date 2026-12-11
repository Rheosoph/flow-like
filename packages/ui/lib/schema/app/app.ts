export interface IApp {
	allow_forking?: boolean;
	authors: string[];
	avg_rating?: number | null;
	bits: string[];
	/** Set on a bot's workspace app: the id of the bot it belongs to. */
	bot_id?: null | string;
	boards: string[];
	changelog?: null | string;
	created_at: ISystemTime;
	download_count: number;
	events: string[];
	execution_mode: IAppExecutionMode;
	forked_at?: ISystemTime | null;
	/** The app this one was forked from. Copies of a fork keep that original. */
	forked_from?: null | string;
	/**
	 * The id seeds that map ids of `forked_from` into this app, oldest first.
	 * Empty: ids were copied unchanged. Absent: never recorded.
	 */
	fork_id_seeds?: null | string[];
	frontend?: null | IFrontendConfiguration;
	id: string;
	interactions_count: number;
	page_ids: string[];
	price?: number | null;
	primary_category?: IAppCategory | null;
	rating_count: number;
	rating_sum: number;
	relevance_score?: number | null;
	/** The owner refuses bots here: every bot's access answers `APP_REFUSES_BOTS`. */
	refuse_bots?: boolean;
	secondary_category?: IAppCategory | null;
	/** Owner-declared app type. Null/undefined means unclassified. */
	app_type?: IAppType | null;
	status: IAppStatus;
	templates: string[];
	updated_at: ISystemTime;
	version?: null | string;
	visibility: IAppVisibility;
	widget_ids: string[];
	[property: string]: any;
}

export interface ISystemTime {
	nanos_since_epoch: number;
	secs_since_epoch: number;
	[property: string]: any;
}

export enum IAppExecutionMode {
	Any = "Any",
	Local = "Local",
	Remote = "Remote",
}

export interface IFrontendConfiguration {
	landing_page?: null | string;
	/**
	 * App-wide stylesheet. Hand-maintained alongside the Rust
	 * `FrontendConfiguration` — schema generation from the JsonSchema derives is
	 * manual in this repo and never runs in CI.
	 */
	custom_css?: null | string;
	/** The app publisher's legal notice (imprint), linked from hosted pages. */
	legal_notice_url?: null | string;
	/** The app publisher's privacy policy, linked from hosted pages. */
	privacy_policy_url?: null | string;
	[property: string]: any;
}

/**
 * What kind of thing the app is, structurally — orthogonal to
 * {@link IAppCategory}, which says what the app is *about*.
 */
export enum IAppType {
	Agent = "Agent",
	CustomInterface = "CustomInterface",
	DataFocus = "DataFocus",
	DataPipeline = "DataPipeline",
	Analytics = "Analytics",
	Form = "Form",
	Automation = "Automation",
	ApiService = "ApiService",
	KnowledgeBase = "KnowledgeBase",
	Learning = "Learning",
}

export enum IAppCategory {
	Anime = "Anime",
	Business = "Business",
	Communication = "Communication",
	CustomerSupport = "CustomerSupport",
	DataAnalytics = "DataAnalytics",
	DeveloperTools = "DeveloperTools",
	DocumentsKnowledge = "DocumentsKnowledge",
	Education = "Education",
	Entertainment = "Entertainment",
	Finance = "Finance",
	FoodAndDrink = "FoodAndDrink",
	Games = "Games",
	Health = "Health",
	HrPeople = "HrPeople",
	IndustrialIot = "IndustrialIot",
	LearningUniversity = "LearningUniversity",
	Lifestyle = "Lifestyle",
	Music = "Music",
	News = "News",
	Operations = "Operations",
	Other = "Other",
	Photography = "Photography",
	Productivity = "Productivity",
	SalesMarketing = "SalesMarketing",
	ScienceEngineering = "ScienceEngineering",
	SecurityCompliance = "SecurityCompliance",
	Shopping = "Shopping",
	Social = "Social",
	Sports = "Sports",
	Travel = "Travel",
	Utilities = "Utilities",
	Weather = "Weather",
}

export enum IAppStatus {
	Active = "Active",
	Archived = "Archived",
	Inactive = "Inactive",
}

export enum IAppVisibility {
	Offline = "Offline",
	Private = "Private",
	Prototype = "Prototype",
	Public = "Public",
	PublicRequestAccess = "PublicRequestAccess",
}
