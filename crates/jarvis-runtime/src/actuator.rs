//! The Windows [`Actuator`]: UI Automation element actions, `SendInput` (Drive),
//! posted messages (Background) and `open` (`docs/05-WINDOWS-PLATFORM.md` §2–§3).

use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use jarvis_core::CoreError;
use jarvis_core::ir::{Action, ActionOutcome, ElRef, Key, MouseButton, Point};
use jarvis_core::mode::Mode;
use jarvis_core::obs::FrameGeometry;
use jarvis_core::traits::{Actuator, ExecContext};
use jarvis_input::{Injector, InputError, frame_to_screen};
use jarvis_uia::{ActOutcome, ElementAction, Uia, UiaError};

use jarvis_brain::KillCheck;

/// Drives Windows for the executor.
#[derive(Clone)]
pub struct WindowsActuator {
    uia: Uia,
    private_app: Option<String>,
    injector: Arc<Mutex<Injector>>,
}

impl std::fmt::Debug for WindowsActuator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowsActuator").finish_non_exhaustive()
    }
}

impl WindowsActuator {
    /// An actuator using `uia` for element actions; injected input stops when `killed` fires.
    #[must_use]
    pub fn new(uia: Uia, killed: KillCheck) -> Self {
        Self {
            uia,
            private_app: None,
            injector: Arc::new(Mutex::new(Injector::with_abort(killed))),
        }
    }

    /// In private mode, permit only window-bound UIA operations on the chosen app.
    #[must_use]
    pub fn with_privacy(mut self, config: &jarvis_core::config::PerceptionConfig) -> Self {
        self.private_app = config.private_mode.then(|| config.private_app.clone());
        self
    }

    /// Runs `work` with the injector on a blocking thread (injection may sleep between
    /// clicks and drag steps).
    async fn inject<F>(&self, work: F) -> ActionOutcome
    where
        F: FnOnce(&mut Injector) -> Result<(), InputError> + Send + 'static,
    {
        let injector = Arc::clone(&self.injector);
        let joined = tokio::task::spawn_blocking(move || {
            let mut injector = injector.lock().unwrap_or_else(PoisonError::into_inner);
            work(&mut injector)
        })
        .await;
        match joined {
            Ok(Ok(())) => ActionOutcome::Ok,
            Ok(Err(InputError::Aborted)) => {
                ActionOutcome::Refused("stopped by the kill switch".to_owned())
            }
            Ok(Err(err)) => ActionOutcome::Error(err.to_string()),
            Err(err) => ActionOutcome::Error(format!("input thread failed: {err}")),
        }
    }

    async fn element(&self, el: ElRef, action: ElementAction, ctx: &ExecContext) -> ActionOutcome {
        let name = action.name();
        let fallback_action = action.clone();
        let scope = self.private_app.as_ref().map(|app| {
            (
                ctx.hwnd.unwrap_or_default(),
                app.clone(),
                ctx.mode == Mode::Drive,
            )
        });
        match self.uia.act_scoped_async(el, action, scope).await {
            Ok(ActOutcome::Ok) => ActionOutcome::Ok,
            Ok(ActOutcome::Stale(_)) | Err(UiaError::UnknownElement(_)) => ActionOutcome::Stale,
            Ok(ActOutcome::Unsupported) if self.private_app.is_some() => {
                ActionOutcome::Refused("private mode disables raw input fallbacks".to_owned())
            }
            Ok(ActOutcome::Unsupported) if ctx.mode == Mode::Drive => {
                self.drive_fallback(el, fallback_action).await
            }
            Ok(ActOutcome::Unsupported) => ActionOutcome::Refused(format!(
                "{el} has no UI Automation pattern for `{name}`; needs Drive mode"
            )),
            Err(UiaError::PasswordField(_)) => {
                ActionOutcome::Refused("refusing to act on a protected field".to_owned())
            }
            Err(err) => ActionOutcome::Error(err.to_string()),
        }
    }

    /// Drive-mode fallbacks: click the element's centre, focus + select all + type, or the
    /// wheel at the centre.
    async fn drive_fallback(&self, el: ElRef, action: ElementAction) -> ActionOutcome {
        let node = match self.uia.node_async(el).await {
            Ok(Some(node)) => node,
            Ok(None) => return ActionOutcome::Stale,
            Err(err) => return ActionOutcome::Error(err.to_string()),
        };
        let Some(bounds) = node.bounds else {
            return ActionOutcome::Refused(format!("{el} has no position on screen"));
        };
        let centre = bounds.center();
        match action {
            ElementAction::Set { text } => {
                self.inject(move |inj| {
                    inj.click(centre, MouseButton::Left, 1)?;
                    inj.keys(&[Key::Ctrl, Key::Char('a')])?;
                    inj.type_text(&text)
                })
                .await
            }
            ElementAction::Scroll { dx, dy } => {
                self.inject(move |inj| inj.scroll(Some(centre), dx, dy))
                    .await
            }
            _ => {
                self.inject(move |inj| inj.click(centre, MouseButton::Left, 1))
                    .await
            }
        }
    }
}

fn to_screen(point: Point, frame: Option<&FrameGeometry>) -> Point {
    frame.map_or(point, |geometry| frame_to_screen(point, geometry))
}

#[async_trait]
impl Actuator for WindowsActuator {
    async fn execute(
        &self,
        action: &Action,
        ctx: &ExecContext,
    ) -> Result<ActionOutcome, CoreError> {
        let element = ElementAction::from_ir(action);
        if let Some(app) = &self.private_app
            && !private_action_allowed(app, ctx.hwnd, element.is_some())
        {
            return Ok(ActionOutcome::Refused(
                "private mode requires an element in the chosen app".to_owned(),
            ));
        }
        if let Some(hwnd) = ctx.hwnd {
            if jarvis_input::window_is_elevated(hwnd) {
                return Ok(ActionOutcome::Refused(
                    "the target window runs as administrator".to_owned(),
                ));
            }
        }
        if let Some((el, element_action)) = element {
            return Ok(self.element(el, element_action, ctx).await);
        }
        let drive = ctx.mode == Mode::Drive;
        let frame = ctx.frame.as_ref();
        let outcome = match action.clone() {
            Action::Click { at, button, count } => {
                let screen = to_screen(at, frame);
                if drive {
                    self.inject(move |inj| inj.click(screen, button, count))
                        .await
                } else {
                    match jarvis_input::post_click(screen, button, count, ctx.hwnd) {
                        Ok(()) => ActionOutcome::Ok,
                        Err(reason) => ActionOutcome::Refused(reason),
                    }
                }
            }
            Action::Scroll { at, dx, dy } if drive => {
                let at = at.map(|p| to_screen(p, frame));
                self.inject(move |inj| inj.scroll(at, dx, dy)).await
            }
            Action::Scroll { .. } => ActionOutcome::Refused(
                "wheel scrolling needs Drive mode; use `scroll eN dx dy` in Background mode"
                    .to_owned(),
            ),
            Action::Type { text } if drive => self.inject(move |inj| inj.type_text(&text)).await,
            Action::Type { text } => match ctx.hwnd {
                Some(hwnd) => match jarvis_input::post_text(hwnd, &text) {
                    Ok(()) => ActionOutcome::Ok,
                    Err(reason) => ActionOutcome::Refused(reason),
                },
                None => ActionOutcome::Refused(
                    "no target window for background typing; use `set eN \"text\"`".to_owned(),
                ),
            },
            Action::Move { at } => {
                let screen = to_screen(at, frame);
                self.inject(move |inj| inj.move_to(screen)).await
            }
            Action::Drag { from, to, button } => {
                let (from, to) = (to_screen(from, frame), to_screen(to, frame));
                self.inject(move |inj| inj.drag(from, to, button)).await
            }
            Action::Keys { chord } => self.inject(move |inj| inj.keys(&chord)).await,
            Action::Hold { key } => self.inject(move |inj| inj.hold_key(key)).await,
            Action::Release { key } => self.inject(move |inj| inj.release_key(key)).await,
            Action::HoldMouse { button } => self.inject(move |inj| inj.hold_mouse(button)).await,
            Action::ReleaseMouse { button } => {
                self.inject(move |inj| inj.release_mouse(button)).await
            }
            Action::Open { target } => match jarvis_input::open(&target, drive) {
                Ok(()) => ActionOutcome::Ok,
                Err(reason) => ActionOutcome::Error(reason),
            },
            other => ActionOutcome::Refused(format!("`{}` is not an OS action", other.op())),
        };
        Ok(outcome)
    }

    async fn release_all(&self) {
        let injector = Arc::clone(&self.injector);
        let _ = tokio::task::spawn_blocking(move || {
            injector
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .release_all();
        })
        .await;
    }
}

// SendInput and posted input cannot guarantee routing to the observed control.
fn private_action_allowed(app: &str, hwnd: Option<isize>, element: bool) -> bool {
    element && !app.trim().is_empty() && hwnd.is_some_and(|id| id != 0)
}

#[cfg(test)]
mod privacy_tests {
    use super::*;

    #[test]
    fn private_mode_blocks_hidden_targets_and_unbound_input() {
        assert!(!private_action_allowed("app.exe", None, true));
        assert!(!private_action_allowed("app.exe", Some(0), true));
        assert!(!private_action_allowed(" ", Some(1), true));
        assert!(!private_action_allowed("app.exe", Some(1), false));
        assert!(private_action_allowed("app.exe", Some(1), true));
    }
}
