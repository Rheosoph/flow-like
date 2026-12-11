use crate::app::{
    App, AppCategory, AppExecutionMode, AppStatus, AppType, AppVisibility, FrontendConfiguration,
};
use flow_like_types::{FromProto, Timestamp, ToProto};
use std::time::SystemTime;

impl ToProto<flow_like_types::proto::App> for App {
    fn to_proto(&self) -> flow_like_types::proto::App {
        flow_like_types::proto::App {
            id: self.id.clone(),
            authors: self.authors.clone(),
            bits: self.bits.clone(),
            boards: self.boards.clone(),
            events: self.events.clone(),
            changelog: self.changelog.clone(),
            primary_category: self.primary_category.clone().map(|c| c.to_proto()),
            secondary_category: self.secondary_category.clone().map(|c| c.to_proto()),
            app_type: self.app_type.clone().map(|t| t.to_proto()),
            status: self.status.to_proto(),
            version: self.version.clone(),
            visibility: self.visibility.to_proto(),
            avg_rating: self.avg_rating.map(|v| v as f32),
            relevance_score: self.relevance_score.map(|v| v as f32),
            download_count: self.download_count as i64,
            interaction_count: self.interactions_count as i64,
            price: self.price.map(|p| p as i32),
            rating_count: self.rating_count as i64,
            rating_sum: self.rating_sum as i64,
            execution_mode: Some(self.execution_mode.to_proto()),
            templates: self.templates.clone(),
            created_at: Some(Timestamp::from(self.created_at)),
            updated_at: Some(Timestamp::from(self.updated_at)),
            widget_ids: self.widget_ids.clone(),
            page_ids: self.page_ids.clone(),
            route_mappings: Default::default(),
            packages: self
                .packages
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            allow_forking: Some(self.allow_forking),
            forked_from: self.forked_from.clone(),
            forked_at: self.forked_at.map(Timestamp::from),
            fork_id_seeds: self
                .fork_id_seeds
                .clone()
                .map(|seeds| flow_like_types::proto::ForkIdSeeds { seeds }),
            frontend: self.frontend.as_ref().map(|frontend| frontend.to_proto()),
            bot_id: self.bot_id.clone(),
            refuse_bots: self.refuse_bots.then_some(true),
        }
    }
}

impl FromProto<flow_like_types::proto::App> for App {
    fn from_proto(proto: flow_like_types::proto::App) -> Self {
        App {
            id: proto.id,
            authors: proto.authors,
            bits: proto.bits,
            boards: proto.boards,
            events: proto.events,
            templates: proto.templates,
            changelog: proto.changelog,
            execution_mode: AppExecutionMode::from_proto(proto.execution_mode.unwrap_or(0)),
            avg_rating: proto.avg_rating.map(|v| v as f64),
            relevance_score: proto.relevance_score.map(|v| v as f64),
            download_count: proto.download_count as u64,
            interactions_count: proto.interaction_count as u64,
            rating_count: proto.rating_count as u64,
            rating_sum: proto.rating_sum as u64,
            primary_category: proto.primary_category.map(AppCategory::from_proto),
            secondary_category: proto.secondary_category.map(AppCategory::from_proto),
            app_type: proto.app_type.and_then(AppType::from_proto),
            status: AppStatus::from_proto(proto.status),
            version: proto.version,
            visibility: AppVisibility::from_proto(proto.visibility),
            price: proto.price.map(|p| p as u32),
            created_at: proto
                .created_at
                .map(|t| SystemTime::try_from(t).unwrap_or(SystemTime::UNIX_EPOCH))
                .unwrap_or(SystemTime::UNIX_EPOCH),
            updated_at: proto
                .updated_at
                .map(|t| SystemTime::try_from(t).unwrap_or(SystemTime::UNIX_EPOCH))
                .unwrap_or(SystemTime::UNIX_EPOCH),
            widget_ids: proto.widget_ids,
            page_ids: proto.page_ids,
            packages: proto.packages.into_iter().collect(),
            allow_forking: proto.allow_forking.unwrap_or(false),
            forked_from: proto.forked_from,
            forked_at: proto.forked_at.and_then(|t| SystemTime::try_from(t).ok()),
            fork_id_seeds: proto.fork_id_seeds.map(|ids| ids.seeds),
            bot_id: proto.bot_id,
            refuse_bots: proto.refuse_bots.unwrap_or(false),
            app_state: None,
            frontend: proto.frontend.map(FrontendConfiguration::from_proto),
        }
    }
}

impl FrontendConfiguration {
    fn to_proto(&self) -> flow_like_types::proto::FrontendConfiguration {
        flow_like_types::proto::FrontendConfiguration {
            landing_page: self.landing_page.clone(),
            custom_css: self.custom_css.clone(),
            legal_notice_url: self.legal_notice_url.clone(),
            privacy_policy_url: self.privacy_policy_url.clone(),
        }
    }

    fn from_proto(proto: flow_like_types::proto::FrontendConfiguration) -> Self {
        FrontendConfiguration {
            landing_page: proto.landing_page,
            custom_css: proto.custom_css,
            legal_notice_url: proto.legal_notice_url,
            privacy_policy_url: proto.privacy_policy_url,
        }
    }
}

impl AppType {
    /// Proto reserves 0 for `APP_TYPE_UNSPECIFIED`, so the wire values are
    /// deliberately offset by one from the Rust discriminants.
    fn to_proto(&self) -> i32 {
        match self {
            AppType::Agent => 1,
            AppType::CustomInterface => 2,
            AppType::DataFocus => 3,
            AppType::DataPipeline => 4,
            AppType::Analytics => 5,
            AppType::Form => 6,
            AppType::Automation => 7,
            AppType::ApiService => 8,
            AppType::KnowledgeBase => 9,
            AppType::Learning => 10,
        }
    }

    /// `None` for unspecified or unknown values — an app the current build
    /// cannot classify stays unclassified rather than being mislabelled.
    fn from_proto(value: i32) -> Option<Self> {
        match value {
            1 => Some(AppType::Agent),
            2 => Some(AppType::CustomInterface),
            3 => Some(AppType::DataFocus),
            4 => Some(AppType::DataPipeline),
            5 => Some(AppType::Analytics),
            6 => Some(AppType::Form),
            7 => Some(AppType::Automation),
            8 => Some(AppType::ApiService),
            9 => Some(AppType::KnowledgeBase),
            10 => Some(AppType::Learning),
            _ => None,
        }
    }
}

impl AppCategory {
    fn to_proto(&self) -> i32 {
        match self {
            AppCategory::Other => 0,
            AppCategory::Productivity => 1,
            AppCategory::Social => 2,
            AppCategory::Entertainment => 3,
            AppCategory::Education => 4,
            AppCategory::Health => 5,
            AppCategory::Finance => 6,
            AppCategory::Lifestyle => 7,
            AppCategory::Travel => 8,
            AppCategory::News => 9,
            AppCategory::Sports => 10,
            AppCategory::Shopping => 11,
            AppCategory::FoodAndDrink => 12,
            AppCategory::Music => 13,
            AppCategory::Photography => 14,
            AppCategory::Utilities => 15,
            AppCategory::Weather => 16,
            AppCategory::Games => 17,
            AppCategory::Business => 18,
            AppCategory::Communication => 19,
            AppCategory::Anime => 20,
            AppCategory::DocumentsKnowledge => 21,
            AppCategory::DataAnalytics => 22,
            AppCategory::DeveloperTools => 23,
            AppCategory::Operations => 24,
            AppCategory::SalesMarketing => 25,
            AppCategory::CustomerSupport => 26,
            AppCategory::HrPeople => 27,
            AppCategory::SecurityCompliance => 28,
            AppCategory::IndustrialIot => 29,
            AppCategory::ScienceEngineering => 30,
            AppCategory::LearningUniversity => 31,
        }
    }

    fn from_proto(value: i32) -> Self {
        match value {
            0 => AppCategory::Other,
            1 => AppCategory::Productivity,
            2 => AppCategory::Social,
            3 => AppCategory::Entertainment,
            4 => AppCategory::Education,
            5 => AppCategory::Health,
            6 => AppCategory::Finance,
            7 => AppCategory::Lifestyle,
            8 => AppCategory::Travel,
            9 => AppCategory::News,
            10 => AppCategory::Sports,
            11 => AppCategory::Shopping,
            12 => AppCategory::FoodAndDrink,
            13 => AppCategory::Music,
            14 => AppCategory::Photography,
            15 => AppCategory::Utilities,
            16 => AppCategory::Weather,
            17 => AppCategory::Games,
            18 => AppCategory::Business,
            19 => AppCategory::Communication,
            20 => AppCategory::Anime,
            21 => AppCategory::DocumentsKnowledge,
            22 => AppCategory::DataAnalytics,
            23 => AppCategory::DeveloperTools,
            24 => AppCategory::Operations,
            25 => AppCategory::SalesMarketing,
            26 => AppCategory::CustomerSupport,
            27 => AppCategory::HrPeople,
            28 => AppCategory::SecurityCompliance,
            29 => AppCategory::IndustrialIot,
            30 => AppCategory::ScienceEngineering,
            31 => AppCategory::LearningUniversity,
            _ => AppCategory::Other, // Default
        }
    }
}

impl AppExecutionMode {
    fn to_proto(&self) -> i32 {
        match self {
            AppExecutionMode::Any => 0,
            AppExecutionMode::Local => 1,
            AppExecutionMode::Remote => 2,
        }
    }

    fn from_proto(value: i32) -> Self {
        match value {
            0 => AppExecutionMode::Any,
            1 => AppExecutionMode::Local,
            2 => AppExecutionMode::Remote,
            _ => AppExecutionMode::Any,
        }
    }
}

impl AppStatus {
    fn to_proto(&self) -> i32 {
        match self {
            AppStatus::Active => 0,
            AppStatus::Inactive => 1,
            AppStatus::Archived => 2,
        }
    }

    fn from_proto(value: i32) -> Self {
        match value {
            0 => AppStatus::Active,
            1 => AppStatus::Inactive,
            2 => AppStatus::Archived,
            _ => AppStatus::Active, // Default
        }
    }
}

impl AppVisibility {
    fn to_proto(&self) -> i32 {
        match self {
            AppVisibility::Public => 0,
            AppVisibility::PublicRequestAccess => 1,
            AppVisibility::Private => 2,
            AppVisibility::Prototype => 3,
            AppVisibility::Offline => 4,
        }
    }

    fn from_proto(value: i32) -> Self {
        match value {
            0 => AppVisibility::Public,
            1 => AppVisibility::PublicRequestAccess,
            2 => AppVisibility::Private,
            3 => AppVisibility::Prototype,
            4 => AppVisibility::Offline,
            _ => AppVisibility::Public, // Default
        }
    }
}

#[cfg(test)]
mod taxonomy_tests {
    use super::{AppCategory, AppType};
    use flow_like_types::proto;

    #[test]
    fn app_category_wire_values_round_trip_without_renumbering() {
        let categories = [
            AppCategory::Other,
            AppCategory::Productivity,
            AppCategory::Social,
            AppCategory::Entertainment,
            AppCategory::Education,
            AppCategory::Health,
            AppCategory::Finance,
            AppCategory::Lifestyle,
            AppCategory::Travel,
            AppCategory::News,
            AppCategory::Sports,
            AppCategory::Shopping,
            AppCategory::FoodAndDrink,
            AppCategory::Music,
            AppCategory::Photography,
            AppCategory::Utilities,
            AppCategory::Weather,
            AppCategory::Games,
            AppCategory::Business,
            AppCategory::Communication,
            AppCategory::Anime,
            AppCategory::DocumentsKnowledge,
            AppCategory::DataAnalytics,
            AppCategory::DeveloperTools,
            AppCategory::Operations,
            AppCategory::SalesMarketing,
            AppCategory::CustomerSupport,
            AppCategory::HrPeople,
            AppCategory::SecurityCompliance,
            AppCategory::IndustrialIot,
            AppCategory::ScienceEngineering,
            AppCategory::LearningUniversity,
        ];
        for (wire, category) in categories.into_iter().enumerate() {
            let wire = wire as i32;
            assert_eq!(category.to_proto(), wire);
            let proto: proto::AppCategory = category.clone().into();
            assert_eq!(proto as i32, wire);
            assert_eq!(AppCategory::from(proto) as i32, wire);
            assert_eq!(AppCategory::from_proto(wire) as i32, wire);
            assert_eq!(AppCategory::try_from(wire).unwrap() as i32, wire);
            let json = flow_like_types::json::to_value(&category).unwrap();
            let decoded: AppCategory = flow_like_types::json::from_value(json.clone()).unwrap();
            assert_eq!(flow_like_types::json::to_value(decoded).unwrap(), json);
        }
        assert_eq!(AppCategory::from_proto(999) as i32, 0);
        assert!(AppCategory::try_from(999).is_err());
    }

    #[test]
    fn app_type_wire_values_keep_unspecified_separate() {
        let types = [
            AppType::Agent,
            AppType::CustomInterface,
            AppType::DataFocus,
            AppType::DataPipeline,
            AppType::Analytics,
            AppType::Form,
            AppType::Automation,
            AppType::ApiService,
            AppType::KnowledgeBase,
            AppType::Learning,
        ];
        for (index, app_type) in types.into_iter().enumerate() {
            let wire = index as i32 + 1;
            assert_eq!(app_type.to_proto(), wire);
            assert_eq!(AppType::from_proto(wire), Some(app_type.clone()));
            assert!(proto::AppType::try_from(wire).is_ok());
            let json = flow_like_types::json::to_value(&app_type).unwrap();
            let decoded: AppType = flow_like_types::json::from_value(json).unwrap();
            assert_eq!(decoded, app_type);
        }
        assert_eq!(AppType::from_proto(0), None);
        assert_eq!(AppType::from_proto(999), None);
    }
}
