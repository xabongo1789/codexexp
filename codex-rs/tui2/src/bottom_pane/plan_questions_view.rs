use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyEventKind;
use crossterm::event::KeyModifiers;
use ratatui::buffer::Buffer;
use ratatui::layout::Margin;
use ratatui::layout::Rect;
use ratatui::style::Stylize as _;
use ratatui::text::Line;
use ratatui::widgets::Block;
use ratatui::widgets::Paragraph;
use ratatui::widgets::Wrap;
use ratatui::widgets::WidgetRef;

use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::bottom_pane::CancellationEvent;
use crate::bottom_pane::bottom_pane_view::BottomPaneView;
use crate::bottom_pane::textarea::TextArea;
use crate::bottom_pane::textarea::TextAreaState;
use crate::key_hint;
use crate::render::renderable::ColumnRenderable;
use crate::render::renderable::Renderable;
use crate::selection_list::selection_option_row;

use codex_core::protocol::PlanQuestion;
use codex_core::protocol::PlanQuestionsEvent;

#[derive(Clone, Debug)]
enum ViewStep {
    Question { idx: usize, highlighted: usize },
    OtherInput { idx: usize },
    Review { highlighted: usize },
}

pub(crate) struct PlanQuestionsView {
    app_event_tx: AppEventSender,
    original_prompt: String,
    questions: Vec<PlanQuestion>,
    answers: Vec<Option<String>>,
    step: ViewStep,
    complete: bool,
    other_textarea: TextArea,
    other_textarea_state: std::cell::RefCell<TextAreaState>,
}

impl PlanQuestionsView {
    pub(crate) fn new(ev: PlanQuestionsEvent, app_event_tx: AppEventSender) -> Self {
        let answers = vec![None; ev.questions.len()];
        Self {
            app_event_tx,
            original_prompt: ev.original_prompt,
            questions: ev.questions,
            answers,
            step: ViewStep::Question {
                idx: 0,
                highlighted: 0,
            },
            complete: false,
            other_textarea: TextArea::new(),
            other_textarea_state: std::cell::RefCell::new(TextAreaState::default()),
        }
    }

    fn move_highlight(&mut self, delta: i32) {
        let ViewStep::Question { idx, highlighted } = &mut self.step else {
            return;
        };
        let Some(question) = self.questions.get(*idx) else {
            return;
        };
        let max = question.options.len().saturating_add(1); // + "Other..."
        if max == 0 {
            return;
        }
        let cur = *highlighted as i32;
        let next = (cur + delta).rem_euclid(max as i32) as usize;
        *highlighted = next;
    }

    fn accept_current(&mut self) {
        let ViewStep::Question { idx, highlighted } = self.step.clone() else {
            return;
        };
        let Some(question) = self.questions.get(idx) else {
            return;
        };
        if highlighted < question.options.len() {
            self.answers[idx] = Some(question.options[highlighted].clone());
            self.advance_from_question(idx);
        } else {
            self.other_textarea_state.replace(TextAreaState::default());
            self.other_textarea.set_text(self.answers[idx].as_deref().unwrap_or(""));
            self.other_textarea.set_cursor(self.other_textarea.text().len());
            self.step = ViewStep::OtherInput { idx };
        }
    }

    fn advance_from_question(&mut self, idx: usize) {
        let next_idx = idx + 1;
        if next_idx < self.questions.len() {
            self.step = ViewStep::Question {
                idx: next_idx,
                highlighted: 0,
            };
        } else {
            self.step = ViewStep::Review { highlighted: 0 };
        }
    }

    fn accept_other_text(&mut self) {
        let ViewStep::OtherInput { idx } = self.step.clone() else {
            return;
        };
        let text = self.other_textarea.text().trim().to_string();
        if text.is_empty() {
            return;
        }
        self.answers[idx] = Some(text);
        self.advance_from_question(idx);
    }

    fn build_submission_text(&self) -> String {
        let mut out = String::new();
        out.push_str("[Plan mode]\n\n");
        if !self.original_prompt.trim().is_empty() {
            out.push_str("Original request:\n");
            out.push_str(self.original_prompt.trim());
            out.push_str("\n\n");
        }
        out.push_str("Answers:\n");
        for (idx, question) in self.questions.iter().enumerate() {
            let answer = self
                .answers
                .get(idx)
                .and_then(|v| v.as_deref())
                .unwrap_or("<no answer>");
            out.push_str(&format!("{n}) {q}\n- {a}\n\n", n = idx + 1, q = question.prompt, a = answer));
        }
        out.push_str("Proceed to implementation now.");
        out
    }

    fn send_submission(&mut self) {
        let text = self.build_submission_text();
        self.app_event_tx.send(AppEvent::SubmitUserMessage {
            text,
            image_paths: Vec::new(),
            plan_mode: false,
        });
        self.complete = true;
    }

    fn render_question_step(&self, idx: usize, highlighted: usize) -> ColumnRenderable<'_> {
        let mut column = ColumnRenderable::new();

        let header = Line::from(vec![
            "PLAN MODE".green().bold().into(),
            " ".into(),
            format!("({}/{})", idx + 1, self.questions.len()).dim(),
        ]);
        column.push(header);
        column.push("");

        if let Some(question) = self.questions.get(idx) {
            let prompt = Paragraph::new(question.prompt.clone()).wrap(Wrap { trim: false });
            column.push(prompt);
            column.push("");

            for (opt_idx, opt) in question.options.iter().enumerate() {
                column.push(selection_option_row(opt_idx, opt.clone(), highlighted == opt_idx));
            }
            column.push(selection_option_row(
                question.options.len(),
                "Other... (type your own answer)".to_string(),
                highlighted == question.options.len(),
            ));
        }

        column.push("");
        column.push(Line::from(vec![
            "Use ".dim(),
            key_hint::plain(KeyCode::Up).into(),
            "/".dim(),
            key_hint::plain(KeyCode::Down).into(),
            " and ".dim(),
            key_hint::plain(KeyCode::Enter).into(),
            " (Ctrl+C to cancel)".dim(),
        ]));
        column
    }

    fn render_other_input_step(&self, idx: usize) -> ColumnRenderable<'_> {
        let mut column = ColumnRenderable::new();

        let header = Line::from(vec![
            "PLAN MODE".green().bold().into(),
            " ".into(),
            format!("(custom {}/{})", idx + 1, self.questions.len()).dim(),
        ]);
        column.push(header);
        column.push("");

        if let Some(question) = self.questions.get(idx) {
            let prompt = Paragraph::new(question.prompt.clone()).wrap(Wrap { trim: false });
            column.push(prompt);
        }

        column.push("");
        column.push("Type your answer:".dim());
        column.push(TextAreaRenderable {
            textarea: &self.other_textarea,
            state: &self.other_textarea_state,
        });
        column.push("");
        column.push(Line::from(vec![
            "Press ".dim(),
            key_hint::plain(KeyCode::Enter).into(),
            " to confirm".dim(),
        ]));

        column
    }

    fn render_review_step(&self, highlighted: usize) -> ColumnRenderable<'_> {
        let mut column = ColumnRenderable::new();
        column.push(Line::from("PLAN MODE".green().bold()));
        column.push("");
        column.push("Review answers:".bold());
        column.push("");
        for (idx, question) in self.questions.iter().enumerate() {
            let answer = self
                .answers
                .get(idx)
                .and_then(|v| v.as_deref())
                .unwrap_or("<no answer>");
            column.push(Paragraph::new(format!(
                "{n}) {q}\n   {a}",
                n = idx + 1,
                q = question.prompt,
                a = answer
            )));
            column.push("");
        }
        column.push(selection_option_row(0, "Send request".to_string(), highlighted == 0));
        column.push(selection_option_row(1, "Cancel".to_string(), highlighted == 1));
        column
    }

    fn column(&self, width: u16) -> ColumnRenderable<'_> {
        match &self.step {
            ViewStep::Question { idx, highlighted } => self.render_question_step(*idx, *highlighted),
            ViewStep::OtherInput { idx } => self.render_other_input_step(*idx),
            ViewStep::Review { highlighted } => self.render_review_step(*highlighted),
        }
    }
}

impl BottomPaneView for PlanQuestionsView {
    fn handle_key_event(&mut self, key_event: KeyEvent) {
        if key_event.kind == KeyEventKind::Release {
            return;
        }

        match (&self.step, key_event) {
            (ViewStep::Question { .. }, KeyEvent { code: KeyCode::Up, .. })
            | (ViewStep::Question { .. }, KeyEvent { code: KeyCode::Char('k'), .. }) => {
                self.move_highlight(-1);
            }
            (ViewStep::Question { .. }, KeyEvent { code: KeyCode::Down, .. })
            | (ViewStep::Question { .. }, KeyEvent { code: KeyCode::Char('j'), .. }) => {
                self.move_highlight(1);
            }
            (
                ViewStep::Question { .. },
                KeyEvent {
                    code: KeyCode::Enter,
                    modifiers: KeyModifiers::NONE,
                    ..
                },
            ) => {
                self.accept_current();
            }
            (
                ViewStep::OtherInput { .. },
                KeyEvent {
                    code: KeyCode::Enter,
                    modifiers: KeyModifiers::NONE,
                    ..
                },
            ) => {
                self.accept_other_text();
            }
            (ViewStep::OtherInput { .. }, input) => {
                self.other_textarea.input(input);
            }
            (ViewStep::Review { .. }, KeyEvent { code: KeyCode::Up, .. })
            | (ViewStep::Review { .. }, KeyEvent { code: KeyCode::Char('k'), .. }) => {
                if let ViewStep::Review { highlighted } = &mut self.step {
                    *highlighted = if *highlighted == 0 { 1 } else { 0 };
                }
            }
            (ViewStep::Review { .. }, KeyEvent { code: KeyCode::Down, .. })
            | (ViewStep::Review { .. }, KeyEvent { code: KeyCode::Char('j'), .. }) => {
                if let ViewStep::Review { highlighted } = &mut self.step {
                    *highlighted = (*highlighted + 1) % 2;
                }
            }
            (
                ViewStep::Review { highlighted },
                KeyEvent {
                    code: KeyCode::Enter,
                    modifiers: KeyModifiers::NONE,
                    ..
                },
            ) => {
                if *highlighted == 0 {
                    self.send_submission();
                } else {
                    self.complete = true;
                }
            }
            _ => {}
        }
    }

    fn is_complete(&self) -> bool {
        self.complete
    }

    fn on_ctrl_c(&mut self) -> CancellationEvent {
        self.complete = true;
        CancellationEvent::Handled
    }
}

impl Renderable for PlanQuestionsView {
    fn render(&self, area: Rect, buf: &mut Buffer) {
        Block::bordered().render_ref(area, buf);
        let inner = area.inner(Margin::new(1, 1));
        if inner.is_empty() {
            return;
        }
        self.column(inner.width).render(inner, buf);
    }

    fn desired_height(&self, width: u16) -> u16 {
        let inner_width = width.saturating_sub(2);
        let body = self.column(inner_width).desired_height(inner_width);
        body.saturating_add(2)
    }

    fn cursor_pos(&self, area: Rect) -> Option<(u16, u16)> {
        if !matches!(self.step, ViewStep::OtherInput { .. }) {
            return None;
        }
        let inner = area.inner(Margin::new(1, 1));
        if inner.is_empty() {
            return None;
        }
        self.column(inner.width).cursor_pos(inner)
    }
}

struct TextAreaRenderable<'a> {
    textarea: &'a TextArea,
    state: &'a std::cell::RefCell<TextAreaState>,
}

impl Renderable for TextAreaRenderable<'_> {
    fn render(&self, area: Rect, buf: &mut Buffer) {
        let mut state = self.state.borrow_mut();
        ratatui::widgets::StatefulWidgetRef::render_ref(&(&*self.textarea), area, buf, &mut state);
        if self.textarea.text().is_empty() {
            Paragraph::new(Line::from("Type here...".dim()))
                .wrap(Wrap { trim: false })
                .render_ref(area, buf);
        }
    }

    fn desired_height(&self, width: u16) -> u16 {
        self.textarea.desired_height(width).max(3).min(8)
    }

    fn cursor_pos(&self, area: Rect) -> Option<(u16, u16)> {
        let state = *self.state.borrow();
        self.textarea.cursor_pos_with_state(area, state)
    }
}
