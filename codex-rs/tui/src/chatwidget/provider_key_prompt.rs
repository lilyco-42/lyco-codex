use codex_model_provider_info::DEEPSEEK_PROVIDER_ID;
use codex_model_provider_info::DEEPSEEK_PROVIDER_NAME;
use codex_utils_redacted_string::RedactedString;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::Paragraph;
use ratatui::widgets::Widget;

use super::ChatWidget;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::bottom_pane::BottomPaneView;
use crate::bottom_pane::CancellationEvent;
use crate::render::renderable::Renderable;

struct ProviderKeyPrompt {
    title: String,
    key: String,
    submit: Option<Box<dyn FnOnce(RedactedString) -> AppEvent>>,
    tx: AppEventSender,
}

impl ChatWidget {
    pub(crate) fn open_deepseek_key_prompt(&mut self) {
        self.open_provider_key_prompt("DeepSeek", |api_key| AppEvent::SwitchProvider {
            id: DEEPSEEK_PROVIDER_ID.into(),
            name: DEEPSEEK_PROVIDER_NAME.into(),
            api_key: Some(api_key),
        });
    }

    pub(super) fn add_custom_provider_prompt(&mut self, args: &str) {
        use codex_model_provider_info::WireApi;

        let usage = "/provider add <id> <base_url> <env_key> <model> [responses|chat]";
        let parts: Vec<&str> = args.split_whitespace().collect();
        let (id, base_url, env_key, model, wire_api) = match parts.as_slice() {
            [id, base_url, env_key, model] | [id, base_url, env_key, model, "responses"] => {
                (*id, *base_url, *env_key, *model, WireApi::Responses)
            }
            [id, base_url, env_key, model, "chat"] => {
                (*id, *base_url, *env_key, *model, WireApi::Chat)
            }
            _ => {
                self.add_error_message(usage.into());
                return;
            }
        };
        if self.config.model_providers.contains_key(id)
            || !id.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
            })
        {
            self.add_error_message(
                "Choose an unused provider ID using lowercase letters, digits, - or _.".into(),
            );
            return;
        }
        if codex_model_provider_info::lyco_provider_key_path(env_key).is_err() {
            self.add_error_message("Enter a valid API key environment variable name.".into());
            return;
        }
        let Ok(base_url) = url::Url::parse(base_url) else {
            self.add_error_message("Enter a valid provider URL.".into());
            return;
        };
        if !matches!(base_url.scheme(), "http" | "https")
            || base_url.host_str().is_none()
            || !base_url.username().is_empty()
            || base_url.password().is_some()
            || base_url.query().is_some()
            || base_url.fragment().is_some()
        {
            self.add_error_message(
                "Enter an HTTP(S) base URL without credentials, a query or fragment.".into(),
            );
            return;
        }

        let name = id.to_owned();
        let id = name.clone();
        let display_name = name.clone();
        let env_key = env_key.to_owned();
        let model = model.to_owned();
        self.open_provider_key_prompt(&display_name, move |api_key| AppEvent::AddCustomProvider {
            id,
            name,
            base_url: base_url.to_string(),
            env_key,
            api_key,
            model,
            wire_api,
        });
    }

    pub(super) fn open_provider_key_prompt(
        &mut self,
        provider: &str,
        submit: impl FnOnce(RedactedString) -> AppEvent + 'static,
    ) {
        let title = if crate::oorda_lily::is_zh_locale() {
            format!("{provider} API 密钥 · 回车保存 · Esc 取消")
        } else {
            format!("{provider} API key · Enter to save · Esc to cancel")
        };
        self.bottom_pane.show_view(Box::new(ProviderKeyPrompt {
            title,
            key: String::new(),
            submit: Some(Box::new(submit)),
            tx: self.app_event_tx.clone(),
        }));
    }
}

impl BottomPaneView for ProviderKeyPrompt {
    fn handle_key_event(&mut self, event: KeyEvent) {
        match event.code {
            KeyCode::Enter
                if !self.key.is_empty() && event.kind == crossterm::event::KeyEventKind::Press =>
            {
                if let Some(submit) = self.submit.take() {
                    self.tx.send(submit(std::mem::take(&mut self.key).into()));
                }
            }
            KeyCode::Char(ch)
                if !ch.is_whitespace() && !crate::key_hint::has_ctrl_or_alt(event.modifiers) =>
            {
                self.key.push(ch);
            }
            KeyCode::Backspace => {
                self.key.pop();
            }
            _ => {}
        }
    }

    fn handle_paste(&mut self, pasted: String) -> bool {
        let pasted = pasted.trim();
        if pasted.is_empty() || pasted.chars().any(char::is_whitespace) {
            return false;
        }
        self.key.push_str(pasted);
        true
    }

    fn on_ctrl_c(&mut self) -> CancellationEvent {
        self.submit = None;
        CancellationEvent::Handled
    }

    fn is_complete(&self) -> bool {
        self.submit.is_none()
    }
}

impl Renderable for ProviderKeyPrompt {
    fn desired_height(&self, _width: u16) -> u16 {
        2
    }

    fn render(&self, area: Rect, buf: &mut Buffer) {
        let mask = "•".repeat(self.key.chars().count().min(usize::from(area.width)));
        Paragraph::new(format!("{}\n{mask}", self.title)).render(area, buf);
    }
}
