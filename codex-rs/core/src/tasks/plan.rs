use std::sync::Arc;

use async_trait::async_trait;
use codex_protocol::models::ContentItem;
use codex_protocol::models::ResponseInputItem;
use codex_protocol::models::ResponseItem;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::PlanQuestion;
use codex_protocol::protocol::PlanQuestionsEvent;
use codex_protocol::protocol::SubAgentSource;
use codex_protocol::protocol::TurnCompleteEvent;
use codex_protocol::protocol::TurnStartedEvent;
use codex_protocol::user_input::UserInput;
use tokio_util::sync::CancellationToken;

use crate::codex::TurnContext;
use crate::codex_delegate::run_codex_thread_one_shot_with_source;
use crate::state::TaskKind;

use super::SessionTask;
use super::SessionTaskContext;

#[derive(Clone, Copy, Default)]
pub(crate) struct PlanTask;

#[async_trait]
impl SessionTask for PlanTask {
    fn kind(&self) -> TaskKind {
        TaskKind::Regular
    }

    async fn run(
        self: Arc<Self>,
        session: Arc<SessionTaskContext>,
        ctx: Arc<TurnContext>,
        input: Vec<UserInput>,
        cancellation_token: CancellationToken,
    ) -> Option<String> {
        if input.is_empty() {
            return None;
        }

        let original_prompt = extract_text_prompt(&input);
        let sess = session.clone_session();

        sess.send_event(
            ctx.as_ref(),
            EventMsg::TurnStarted(TurnStartedEvent {
                model_context_window: ctx.client.get_model_context_window(),
            }),
        )
        .await;

        let initial_input_for_turn: ResponseInputItem = ResponseInputItem::from(input);
        let response_item: ResponseItem = initial_input_for_turn.into();
        sess.record_response_item_and_emit_turn_item(ctx.as_ref(), response_item)
            .await;

        let analysis_config = plan_subagent_config(ctx.as_ref());
        let analysis_prompts = plan_analysis_prompts(original_prompt.as_str());

        let (ui_report, core_report, ux_report) = tokio::join!(
            run_plan_subagent(
                analysis_config.clone(),
                session.clone(),
                ctx.clone(),
                SubAgentSource::Other("plan-ui".to_string()),
                analysis_prompts.ui,
                cancellation_token.child_token(),
            ),
            run_plan_subagent(
                analysis_config.clone(),
                session.clone(),
                ctx.clone(),
                SubAgentSource::Other("plan-core".to_string()),
                analysis_prompts.core,
                cancellation_token.child_token(),
            ),
            run_plan_subagent(
                analysis_config.clone(),
                session.clone(),
                ctx.clone(),
                SubAgentSource::Other("plan-ux".to_string()),
                analysis_prompts.ux,
                cancellation_token.child_token(),
            ),
        );

        let combined_report = format!(
            "<plan_mode_analysis>\n\
Sub-agent (UI):\n{ui}\n\n\
Sub-agent (Core):\n{core}\n\n\
Sub-agent (UX/Edge cases):\n{ux}\n\
</plan_mode_analysis>",
            ui = ui_report.unwrap_or_default().trim(),
            core = core_report.unwrap_or_default().trim(),
            ux = ux_report.unwrap_or_default().trim(),
        );

        sess.record_conversation_items(
            ctx.as_ref(),
            &[ResponseItem::Message {
                id: None,
                role: "developer".to_string(),
                content: vec![ContentItem::InputText {
                    text: combined_report.clone(),
                }],
            }],
        )
        .await;

        let planner_prompt = format!(
            "You are the planning-mode coordinator.\n\n\
User request:\n{original_prompt}\n\n\
Internal sub-agent reports:\n{combined_report}\n\n\
Generate exactly 3 clarifying multiple-choice questions to ask the user before coding.\n\
Requirements:\n\
- Each question must have exactly 4 options.\n\
- Options must be mutually exclusive, concrete, and short.\n\
- The questions should help disambiguate implementation details for this feature.\n\
- Output ONLY valid JSON with this shape:\n\
{{\"questions\":[{{\"id\":\"q1\",\"prompt\":\"...\",\"options\":[\"...\",\"...\",\"...\",\"...\"]}}, ...]}}\n",
            original_prompt = original_prompt,
            combined_report = combined_report
        );

        let planner_config = plan_subagent_config(ctx.as_ref());
        let raw_questions = run_plan_subagent(
            planner_config,
            session.clone(),
            ctx.clone(),
            SubAgentSource::Other("plan-questions".to_string()),
            planner_prompt,
            cancellation_token.child_token(),
        )
        .await
        .unwrap_or_default();

        let questions =
            parse_plan_questions(&raw_questions).unwrap_or_else(|| fallback_questions());

        sess.send_event(
            ctx.as_ref(),
            EventMsg::PlanQuestions(PlanQuestionsEvent {
                original_prompt,
                questions,
            }),
        )
        .await;

        None
    }
}

struct AnalysisPrompts {
    ui: String,
    core: String,
    ux: String,
}

fn plan_analysis_prompts(user_prompt: &str) -> AnalysisPrompts {
    let base = format!(
        "Analyze the repository to implement this request:\n{user_prompt}\n\n\
Constraints:\n\
- Do NOT propose code changes; this is analysis only.\n\
- Do NOT request file edits.\n\
- Prefer concrete file paths, key modules, and an execution plan.\n"
    );
    AnalysisPrompts {
        ui: format!(
            "{base}Focus area: TUI/UX.\n\
Identify where Ctrl+P key handling should live, where the plan-mode indicator should render, and how to implement a multi-step questionnaire UI.\n"
        ),
        core: format!(
            "{base}Focus area: core workflow.\n\
Identify the best way to run 3 sub-agents for analysis and then surface a structured questionnaire back to the TUI.\n"
        ),
        ux: format!(
            "{base}Focus area: edge cases.\n\
Call out keybinding conflicts, cancellation behavior, and safe defaults (sandbox/approval restrictions) for sub-agents.\n"
        ),
    }
}

fn plan_subagent_config(ctx: &TurnContext) -> crate::config::Config {
    let config = ctx.client.config();
    let mut cfg = config.as_ref().clone();
    cfg.include_apply_patch_tool = false;
    cfg.features
        .disable(crate::features::Feature::WebSearchRequest);
    cfg.tools_web_search_request = false;
    let _ = cfg
        .sandbox_policy
        .set(crate::protocol::SandboxPolicy::new_read_only_policy());
    let _ = cfg.approval_policy.set(crate::protocol::AskForApproval::OnRequest);
    cfg
}

async fn run_plan_subagent(
    config: crate::config::Config,
    session: Arc<SessionTaskContext>,
    ctx: Arc<TurnContext>,
    sub_agent_source: SubAgentSource,
    prompt: String,
    cancellation_token: CancellationToken,
) -> Option<String> {
    let delegate_cancel = cancellation_token.child_token();
    let receiver = run_codex_thread_one_shot_with_source(
        config,
        session.auth_manager(),
        session.models_manager(),
        vec![UserInput::Text { text: prompt }],
        session.clone_session(),
        ctx.clone(),
        sub_agent_source,
        delegate_cancel,
        None,
    )
    .await
    .ok()
    .map(|io| io.rx_event)?;

    loop {
        tokio::select! {
            _ = cancellation_token.cancelled() => {
                return None;
            }
            ev = receiver.recv() => {
                let Ok(event) = ev else {
                    return None;
                };
                if let EventMsg::TurnComplete(TurnCompleteEvent{ last_agent_message }) = event.msg {
                    return last_agent_message;
                }
                if matches!(event.msg, EventMsg::TurnAborted(_)) {
                    return None;
                }
            }
        }
    }
}

fn extract_text_prompt(items: &[UserInput]) -> String {
    items
        .iter()
        .find_map(|item| match item {
            UserInput::Text { text } => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

#[derive(serde::Deserialize)]
struct PlanQuestionsPayload {
    questions: Vec<PlanQuestion>,
}

fn parse_plan_questions(text: &str) -> Option<Vec<PlanQuestion>> {
    if let Ok(payload) = serde_json::from_str::<PlanQuestionsPayload>(text) {
        return normalize_plan_questions(payload.questions);
    }

    if let (Some(start), Some(end)) = (text.find('{'), text.rfind('}'))
        && start < end
        && let Some(slice) = text.get(start..=end)
        && let Ok(payload) = serde_json::from_str::<PlanQuestionsPayload>(slice)
    {
        return normalize_plan_questions(payload.questions);
    }

    None
}

fn normalize_plan_questions(mut questions: Vec<PlanQuestion>) -> Option<Vec<PlanQuestion>> {
    if questions.is_empty() {
        return None;
    }

    questions.truncate(3);
    for (idx, question) in questions.iter_mut().enumerate() {
        if question.id.trim().is_empty() {
            question.id = format!("q{}", idx + 1);
        }
        question.options.retain(|opt| !opt.trim().is_empty());
        if question.options.len() > 4 {
            question.options.truncate(4);
        }
    }

    if questions.len() == 3 && questions.iter().all(|q| q.options.len() == 4) {
        Some(questions)
    } else {
        None
    }
}

fn fallback_questions() -> Vec<PlanQuestion> {
    vec![
        PlanQuestion {
            id: "q1".to_string(),
            prompt: "Where should the Plan Mode indicator appear?".to_string(),
            options: vec![
                "In the footer/status line".to_string(),
                "Next to the prompt symbol".to_string(),
                "In the header".to_string(),
                "Both footer + prompt".to_string(),
            ],
        },
        PlanQuestion {
            id: "q2".to_string(),
            prompt: "How should Ctrl+P behave when a popup/menu is open?".to_string(),
            options: vec![
                "Always toggle Plan Mode".to_string(),
                "Only toggle when composer is focused".to_string(),
                "Never toggle; keep popup navigation".to_string(),
                "Make it configurable".to_string(),
            ],
        },
        PlanQuestion {
            id: "q3".to_string(),
            prompt: "What should sub-agents be allowed to do during analysis?".to_string(),
            options: vec![
                "Read-only tools only".to_string(),
                "Same as main agent (respect approvals)".to_string(),
                "No tools; reasoning only".to_string(),
                "Ask before each tool".to_string(),
            ],
        },
    ]
}
