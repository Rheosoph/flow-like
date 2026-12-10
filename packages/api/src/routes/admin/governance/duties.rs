use crate::{
    entity::sea_orm_active_enums::AiRiskCategory,
    routes::app::ai_act::questionnaire::{answer_yes, keys},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = GovDutyStatus)]
#[serde(rename_all = "snake_case")]
pub enum DutyStatus {
    Todo,
    Done,
    /// Flow-Like does it for every project (run and decision logs).
    Platform,
    NotNeeded,
    /// The duty applies but Flow-Like does not record evidence for it yet.
    Untracked,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[schema(as = GovDuty)]
#[serde(rename_all = "camelCase")]
pub struct Duty {
    pub id: String,
    pub article: String,
    pub status: DutyStatus,
    pub answer_key: Option<String>,
}

fn duty(id: &str, article: &str, status: DutyStatus, answer_key: Option<&str>) -> Duty {
    Duty {
        id: id.to_string(),
        article: article.to_string(),
        status,
        answer_key: answer_key.map(str::to_string),
    }
}

fn answered(answers: &Value, key: &str) -> DutyStatus {
    if answer_yes(answers, key) == Some(true) {
        DutyStatus::Done
    } else {
        DutyStatus::Todo
    }
}

/// The EU AI Act duties that apply to one system, with what the platform knows about each.
/// `obligations` are the stored transparency obligations (snake_case ids from the classifier).
pub fn duties(risk: &AiRiskCategory, obligations: &[String], answers: &Value) -> Vec<Duty> {
    if *risk == AiRiskCategory::Prohibited {
        return Vec::new();
    }
    let mut out = vec![duty("ai_literacy", "Art. 4", DutyStatus::Untracked, None)];
    if *risk == AiRiskCategory::High {
        out.extend([
            duty("risk_management", "Art. 9", DutyStatus::Untracked, None),
            duty("data_governance", "Art. 10", DutyStatus::Untracked, None),
            duty(
                "technical_documentation",
                "Art. 11",
                DutyStatus::Untracked,
                None,
            ),
            duty("logging", "Art. 12", DutyStatus::Platform, None),
            duty(
                "instructions",
                "Art. 13",
                answered(answers, keys::INSTRUCTIONS),
                Some(keys::INSTRUCTIONS),
            ),
            duty(
                "human_oversight",
                "Art. 14",
                answered(answers, keys::HUMAN_OVERSIGHT),
                Some(keys::HUMAN_OVERSIGHT),
            ),
            duty("accuracy", "Art. 15", DutyStatus::Untracked, None),
            duty("fria", "Art. 27", DutyStatus::Untracked, None),
            duty(
                "conformity_registration",
                "Art. 43, 47–49",
                DutyStatus::Untracked,
                None,
            ),
        ]);
    }
    let transparency = answered(answers, keys::ACK_TRANSPARENCY);
    for (obligation, id, article) in [
        (
            "disclose_ai_interaction",
            "disclose_ai_interaction",
            "Art. 50(1)",
        ),
        (
            "label_generated_content",
            "label_generated_content",
            "Art. 50(2)",
        ),
        (
            "disclose_emotion_biometric",
            "disclose_emotion_biometric",
            "Art. 50(3)",
        ),
    ] {
        if obligations.iter().any(|o| o == obligation) {
            out.push(duty(
                id,
                article,
                transparency,
                Some(keys::ACK_TRANSPARENCY),
            ));
        }
    }
    out
}

/// Transparency obligations stored on an assessment, as their snake_case ids.
pub fn obligation_ids(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub fn needs_transparency(obligations: &[String]) -> bool {
    obligations.iter().any(|o| {
        matches!(
            o.as_str(),
            "disclose_ai_interaction" | "label_generated_content" | "disclose_emotion_biometric"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ids(duties: &[Duty]) -> Vec<&str> {
        duties.iter().map(|d| d.id.as_str()).collect()
    }

    #[test]
    fn prohibited_systems_have_no_duties_to_track() {
        assert!(duties(&AiRiskCategory::Prohibited, &[], &json!({})).is_empty());
    }

    #[test]
    fn minimal_systems_only_owe_ai_literacy() {
        assert_eq!(
            ids(&duties(&AiRiskCategory::Minimal, &[], &json!({}))),
            vec!["ai_literacy"]
        );
    }

    #[test]
    fn high_risk_reads_oversight_and_instructions_from_answers() {
        let answers = json!({ "human_oversight": "yes", "instructions_documented": false });
        let list = duties(&AiRiskCategory::High, &[], &answers);
        let status = |id: &str| list.iter().find(|d| d.id == id).unwrap().status;
        assert_eq!(status("human_oversight"), DutyStatus::Done);
        assert_eq!(status("instructions"), DutyStatus::Todo);
        assert_eq!(status("logging"), DutyStatus::Platform);
        assert_eq!(status("technical_documentation"), DutyStatus::Untracked);
    }

    #[test]
    fn transparency_duties_follow_the_stored_obligations() {
        let obligations = vec![
            "disclose_ai_interaction".to_string(),
            "human_oversight".to_string(),
        ];
        let list = duties(
            &AiRiskCategory::Limited,
            &obligations,
            &json!({ "ack_transparency": true }),
        );
        assert_eq!(ids(&list), vec!["ai_literacy", "disclose_ai_interaction"]);
        assert_eq!(list[1].status, DutyStatus::Done);
        assert!(needs_transparency(&obligations));
        assert!(!needs_transparency(&["human_oversight".to_string()]));
    }
}
