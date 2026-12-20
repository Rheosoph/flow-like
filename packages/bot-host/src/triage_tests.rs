use super::*;
use crate::gate::ApprovalGate;
use async_trait::async_trait;
use flow_like::flow::copilot::{
    HostTools,
    decision::{DecisionParticipant, EFFORT_QUESTION, QUESTION},
    tool_grants::{GrantKey, GrantStore},
    turn_hints::TurnEffort,
};
use flow_like::flow_like_model_provider::systemone::{
    SystemOneAnswer, SystemOneQuestion, SystemOneResponse,
};
use flow_like_types::bot::BotCapability;
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

struct NoGrants;

#[async_trait]
impl GrantStore for NoGrants {
    async fn list(&self) -> flow_like_types::Result<Vec<GrantKey>> {
        Ok(Vec::new())
    }
    async fn put(&self, _: &str, _: &str) -> flow_like_types::Result<()> {
        Ok(())
    }
    async fn delete(&self, _: &str, _: &str) -> flow_like_types::Result<bool> {
        Ok(false)
    }
}

/// How the decision model answers a request that carries the triage's questions.
#[derive(Clone, Copy)]
enum Combined {
    Answers,
    Fails,
    SessionChanged,
}

struct Decider {
    combined: Combined,
    asked: Mutex<Vec<bool>>,
}

impl Decider {
    fn new(combined: Combined) -> Self {
        Self {
            combined,
            asked: Mutex::new(Vec::new()),
        }
    }

    fn asked(&self) -> Vec<bool> {
        self.asked.lock().unwrap().clone()
    }
}

fn choice(question: &SystemOneQuestion, chosen: &str) -> SystemOneAnswer {
    let SystemOneQuestion::Choice { criteria, .. } = question else {
        panic!("expected a choice")
    };
    SystemOneAnswer::Choice {
        choice: chosen.into(),
        confidence: 1.0,
        probabilities: criteria
            .keys()
            .map(|id| (id.clone(), if id == chosen { 1.0 } else { 0.0 }))
            .collect(),
    }
}

fn answers(request: &SystemOneRequest, participation: &str) -> SystemOneResponse {
    SystemOneResponse {
        model: "decision".into(),
        usage: None,
        extra: BTreeMap::new(),
        answers: request
            .questions
            .iter()
            .map(|(id, question)| {
                let answer = match id.as_str() {
                    QUESTION => choice(question, participation),
                    EFFORT_QUESTION => choice(question, TurnEffort::High.as_str()),
                    _ => SystemOneAnswer::Noul { noul: 0.5 },
                };
                (id.clone(), answer)
            })
            .collect(),
    }
}

#[async_trait]
impl TurnRunner for Decider {
    async fn classify(
        &self,
        _: &TurnJob,
        request: &SystemOneRequest,
    ) -> Result<Option<SystemOneResponse>, RunError> {
        let triaged = request.questions.contains_key(EFFORT_QUESTION);
        self.asked.lock().unwrap().push(triaged);
        match (triaged, self.combined) {
            (true, Combined::Fails) => Err(RunError::Failed {
                code: CODE_SETUP.into(),
                message: "The proxy rejected the answer".into(),
            }),
            (true, Combined::SessionChanged) => Err(RunError::SessionChanged),
            (true, Combined::Answers) => Ok(Some(answers(request, "answer_now"))),
            (false, _) => Ok(Some(answers(request, "no_answer"))),
        }
    }

    async fn run(&self, _: TurnJob) -> Result<String, RunError> {
        panic!("A participation decision never runs the bot")
    }

    fn cancel(&self, _: &str) {}
}

fn job() -> TurnJob {
    TurnJob {
        usage: Default::default(),
        run_id: "turn".into(),
        bot_id: "bot".into(),
        conversation_id: "room".into(),
        profile_id: None,
        prompt: "Who can look at the build?".into(),
        acknowledgement: false,
        live_call: false,
        tool_gate: None,
        ephemeral_user_context: false,
        seed_taint: Default::default(),
        shared_context: None,
        suppress_owner_notifications: false,
        history: Vec::new(),
        room_updates: None,
        memory: None,
        gate: ApprovalGate::new(Arc::new(NoGrants), "turn"),
        requester: None,
        hub_token: None,
        answered_round: None,
        claim: None,
        recovery: None,
        notes: None,
        trail: None,
        reply_files: None,
        discussion: None,
        reply_stream: None,
        triage: None,
    }
}

fn room_request() -> SystemOneRequest {
    decision::request(
        "bot",
        json!({"prompt": "Who can look at the build?"}),
        &[
            DecisionParticipant {
                id: "bot".into(),
                name: "Ada".into(),
                kind: "bot".into(),
            },
            DecisionParticipant {
                id: "user".into(),
                name: "Alex".into(),
                kind: "user".into(),
            },
        ],
    )
    .unwrap()
}

fn tool_offer() -> TriageOffer {
    TriageOffer {
        skills: Vec::new(),
        topic: false,
        tools: vec![("web_search".into(), "Search the web".into())],
    }
}

#[tokio::test]
async fn one_call_decides_participation_and_triages_the_turn() {
    let decider = Decider::new(Combined::Answers);
    let (decided, triage) = decide(&decider, &job(), &room_request(), Some(&tool_offer()))
        .await
        .unwrap();
    assert_eq!(decided, Decision::AnswerNow);
    assert_eq!(triage.unwrap().effort, Some(TurnEffort::High));
    assert_eq!(decider.asked(), vec![true]);
}

#[tokio::test]
async fn a_failed_combined_call_still_yields_the_participation_decision() {
    let decider = Decider::new(Combined::Fails);
    let (decided, triage) = decide(&decider, &job(), &room_request(), Some(&tool_offer()))
        .await
        .unwrap();
    assert_eq!(decided, Decision::NoAnswer);
    assert_eq!(triage, None);
    assert_eq!(decider.asked(), vec![true, false]);
}

#[tokio::test]
async fn a_changed_session_is_not_asked_again() {
    let decider = Decider::new(Combined::SessionChanged);
    let decided = decide(&decider, &job(), &room_request(), Some(&tool_offer())).await;
    assert!(matches!(decided, Err(RunError::SessionChanged)));
    assert_eq!(decider.asked(), vec![true]);
}

#[tokio::test]
async fn without_an_offer_only_participation_is_asked() {
    let decider = Decider::new(Combined::Answers);
    let (decided, triage) = decide(&decider, &job(), &room_request(), None)
        .await
        .unwrap();
    assert_eq!(decided, Decision::NoAnswer);
    assert_eq!(triage, None);
    assert_eq!(decider.asked(), vec![false]);
}

#[test]
fn a_timed_out_decision_carries_no_triage() {
    let (decided, triage) = split::<()>(Err(()));
    assert!(decided.is_err());
    assert_eq!(triage, None);
    let (decided, triage) = split::<()>(Ok(Ok((Decision::AnswerNow, Some(Triage::default())))));
    assert!(matches!(decided, Ok(Ok(Decision::AnswerNow))));
    assert_eq!(triage, Some(Triage::default()));
}

fn skill(name: &str) -> SkillIndexEntry {
    SkillIndexEntry {
        name: name.into(),
        description: format!("Use {name}"),
    }
}

fn skilled_bot() -> BotRunContext {
    BotRunContext {
        bot_id: "bot".into(),
        capabilities: vec![BotCapability::Skills],
        workspace_app_id: Some("workspace".into()),
        decision_model: Some("decision".into()),
        host_tools: HostTools::linked().with_conversation_key("triage-tests-room".into()),
        skills: vec![skill("alpha"), skill("beta"), skill("gamma")],
        ..Default::default()
    }
}

fn ranked(names: &[&str]) -> Option<Triage> {
    Some(Triage {
        effort: Some(TurnEffort::Low),
        skills: Some(names.iter().copied().map(skill).collect()),
        ..Default::default()
    })
}

#[test]
fn the_offer_asks_to_rank_the_skills_the_run_shows() {
    let asked = offer(&skilled_bot(), "profile").expect("a decision model triages the turn");
    assert_eq!(
        asked.skills,
        vec![skill("alpha"), skill("beta"), skill("gamma")]
    );
    assert!(!asked.tools.is_empty());
}

#[test]
fn a_ranking_of_the_runs_skills_is_taken_into_the_run() {
    let mut bot = skilled_bot();
    let triage = accept(&mut bot, "profile", ranked(&["gamma", "alpha", "beta"])).unwrap();
    assert_eq!(triage.effort, Some(TurnEffort::Low));
    assert_eq!(triage.skills, None);
    assert!(bot.skills_ranked);
    assert_eq!(
        bot.skills,
        vec![skill("gamma"), skill("alpha"), skill("beta")]
    );
}

#[test]
fn a_triage_that_does_not_answer_the_runs_questions_leaves_the_run_to_triage_itself() {
    for triage in [
        ranked(&["alpha", "beta"]),
        ranked(&["alpha", "beta", "delta"]),
        Some(Triage::default()),
    ] {
        let mut bot = skilled_bot();
        assert_eq!(accept(&mut bot, "profile", triage), None);
        assert!(!bot.skills_ranked);
        assert_eq!(
            bot.skills,
            vec![skill("alpha"), skill("beta"), skill("gamma")]
        );
    }
    let mut unskilled = BotRunContext {
        skills: Vec::new(),
        ..skilled_bot()
    };
    assert_eq!(accept(&mut unskilled, "profile", ranked(&["alpha"])), None);
    assert!(accept(&mut unskilled, "profile", Some(Triage::default())).is_some());
}

#[test]
fn a_turn_the_run_does_not_triage_takes_no_triage() {
    for bot in [
        BotRunContext {
            live_call: true,
            ..skilled_bot()
        },
        BotRunContext {
            acknowledgement: true,
            ..skilled_bot()
        },
        BotRunContext {
            decision_model: None,
            ..skilled_bot()
        },
    ] {
        let mut bot = bot;
        assert_eq!(offer(&bot, "profile"), None);
        assert_eq!(
            accept(&mut bot, "profile", ranked(&["gamma", "alpha", "beta"])),
            None
        );
        assert!(!bot.skills_ranked);
    }
}
