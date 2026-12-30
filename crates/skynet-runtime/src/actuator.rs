//! The Windows [`Actuator`]: UI Automation element actions, `SendInput` (Drive),
//! posted messages (Background) and `open` (`docs/05-WINDOWS-PLATFORM.md` §2–§3).

use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use skynet_core::CoreError;
use skynet_core::ir::{Action, ActionOutcome, ElRef, Key, MouseButton, Point};
use skynet_core::mode::Mode;
use skynet_core::obs::FrameGeometry;
use skynet_core::traits::{Actuator, ExecContext};
use skynet_input::{Injector, InputError, frame_to_screen};
use skynet_uia::{ActOutcome, ElementAction, Uia, UiaError};

use skynet_brain::{KillCheck, switches_window};

/// Why keyboard input was not sent, or not sent completely.
const NOT_IN_FRONT: &str = "another window is in front, so the keys were not sent to it (text may be \
                            incomplete); use `focus eN` in the target window and check it first";
const LEFT_WINDOW: &str = "the stroke was stopped where it would leave the window or another window covers it; \
                           look at the picture before drawing again";
const COVERED: &str = "another window covers that point; nothing was clicked";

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
    pub fn with_privacy(mut self, config: &skynet_core::config::PerceptionConfig) -> Self {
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
            Ok(Err(InputError::TargetLost)) => ActionOutcome::Refused(NOT_IN_FRONT.to_owned()),
            Ok(Err(err)) => ActionOutcome::Error(err.to_string()),
            Err(err) => ActionOutcome::Error(format!("input thread failed: {err}")),
        }
    }

    /// Clicks when `at` belongs to the observed window (or a menu or popup of its program).
    async fn click(
        &self,
        hwnd: Option<isize>,
        at: Point,
        button: MouseButton,
        count: u8,
    ) -> ActionOutcome {
        if hwnd.is_some_and(|hwnd| !skynet_input::click_reaches(hwnd, at)) {
            return ActionOutcome::Refused(COVERED.to_owned());
        }
        self.inject(move |inj| inj.click(at, button, count)).await
    }

    /// Types while the observed window stays in front.
    async fn type_text(&self, hwnd: Option<isize>, text: String) -> ActionOutcome {
        self.inject(move |inj| {
            inj.type_text_while(&text, &|| hwnd.is_none_or(skynet_input::keys_reach))
        })
        .await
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
                self.drive_fallback(el, fallback_action, ctx.hwnd).await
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
    async fn drive_fallback(
        &self,
        el: ElRef,
        action: ElementAction,
        hwnd: Option<isize>,
    ) -> ActionOutcome {
        let node = match self.uia.node_async(el).await {
            Ok(Some(node)) => node,
            Ok(None) => return ActionOutcome::Stale,
            Err(err) => return ActionOutcome::Error(err.to_string()),
        };
        let Some(bounds) = node.bounds else {
            return ActionOutcome::Refused(format!("{el} has no position on screen"));
        };
        let centre = bounds.center();
        let cell = skynet_uia::is_spreadsheet_cell(&node);
        match action {
            // A click selects the cell and typing replaces its content. Delete drops Excel's
            // automatic completion, Enter commits the value.
            ElementAction::Set { text } if cell => {
                if let Err(reason) = check_cell_text(&text) {
                    return ActionOutcome::Refused(reason.to_owned());
                }
                if hwnd.is_some_and(|hwnd| !skynet_input::click_reaches(hwnd, centre)) {
                    return ActionOutcome::Refused(COVERED.to_owned());
                }
                self.inject(move |inj| {
                    let on_target = || hwnd.is_none_or(skynet_input::keys_reach);
                    inj.click(centre, MouseButton::Left, 1)?;
                    if text.is_empty() {
                        return inj.keys(&[Key::Delete]);
                    }
                    inj.type_text_while(&text, &on_target)?;
                    if !on_target() {
                        return Err(InputError::TargetLost);
                    }
                    inj.keys(&[Key::Delete])?;
                    inj.keys(&[Key::Enter])
                })
                .await
            }
            ElementAction::Set { text } => {
                if hwnd.is_some_and(|hwnd| !skynet_input::click_reaches(hwnd, centre)) {
                    return ActionOutcome::Refused(COVERED.to_owned());
                }
                self.inject(move |inj| {
                    let on_target = || hwnd.is_none_or(skynet_input::keys_reach);
                    inj.click(centre, MouseButton::Left, 1)?;
                    if !on_target() {
                        return Err(InputError::TargetLost);
                    }
                    inj.keys(&[Key::Ctrl, Key::Char('a')])?;
                    inj.type_text_while(&text, &on_target)
                })
                .await
            }
            ElementAction::Scroll { dx, dy } => {
                self.inject(move |inj| inj.scroll(Some(centre), dx, dy))
                    .await
            }
            _ => self.click(hwnd, centre, MouseButton::Left, 1).await,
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
            if skynet_input::window_is_elevated(hwnd) {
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
                    self.click(ctx.hwnd, screen, button, count).await
                } else {
                    match skynet_input::post_click(screen, button, count, ctx.hwnd) {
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
            Action::Type { text } if drive => self.type_text(ctx.hwnd, text).await,
            Action::Type { text } => match ctx.hwnd {
                Some(hwnd) => match skynet_input::post_text(hwnd, &text) {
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
            Action::Draw {
                points,
                closed,
                straight,
            } => {
                let points: Vec<Point> = points.iter().map(|p| to_screen(*p, frame)).collect();
                let path = skynet_input::stroke_path(&points, closed, straight);
                let hwnd = ctx.hwnd;
                let outcome = self
                    .inject(move |inj| {
                        inj.stroke(&path, &|p| {
                            hwnd.is_none_or(|hwnd| skynet_input::click_reaches(hwnd, p))
                        })
                    })
                    .await;
                if outcome == ActionOutcome::Refused(NOT_IN_FRONT.to_owned()) {
                    ActionOutcome::Refused(LEFT_WINDOW.to_owned())
                } else {
                    outcome
                }
            }
            // The planner put the approved window into the context.
            Action::Switch { .. } => match ctx.hwnd {
                Some(hwnd) if drive => {
                    let raised =
                        tokio::task::spawn_blocking(move || skynet_input::bring_to_front(hwnd))
                            .await
                            .unwrap_or(false);
                    if raised {
                        ActionOutcome::Ok
                    } else {
                        ActionOutcome::Refused("Windows did not bring that window forward".into())
                    }
                }
                Some(_) => ActionOutcome::Ok,
                None => ActionOutcome::Refused("that window is gone".to_owned()),
            },
            Action::Keys { chord } if !drive => match ctx.hwnd {
                Some(hwnd) => match skynet_input::post_caret(hwnd, &chord) {
                    Ok(()) => ActionOutcome::Ok,
                    Err(reason) => ActionOutcome::Refused(reason),
                },
                None => ActionOutcome::Refused("no target window for background keys".to_owned()),
            },
            // Windows shortcuts work from anywhere; other keys go to the window in front.
            Action::Keys { chord }
                if !switches_window(&chord)
                    && ctx.hwnd.is_some_and(|hwnd| !skynet_input::keys_reach(hwnd)) =>
            {
                ActionOutcome::Refused(NOT_IN_FRONT.to_owned())
            }
            Action::Keys { chord } => self.inject(move |inj| inj.keys(&chord)).await,
            Action::Hold { key } => self.inject(move |inj| inj.hold_key(key)).await,
            Action::Release { key } => self.inject(move |inj| inj.release_key(key)).await,
            Action::HoldMouse { button } => self.inject(move |inj| inj.hold_mouse(button)).await,
            Action::ReleaseMouse { button } => {
                self.inject(move |inj| inj.release_mouse(button)).await
            }
            Action::Open { target } => match skynet_input::open(&target, drive) {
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

// Excel treats these keys as navigation. Flattening them would silently merge a row into one cell.
fn check_cell_text(text: &str) -> Result<(), &'static str> {
    if text.contains(['\n', '\r', '\t']) {
        return Err(
            "Excel cell unchanged: set does not support tabs or line breaks. For a row use a separate set for each target cell.",
        );
    }
    Ok(())
}

// SendInput and posted input cannot guarantee routing to the observed control.
fn private_action_allowed(app: &str, hwnd: Option<isize>, element: bool) -> bool {
    element && !app.trim().is_empty() && hwnd.is_some_and(|id| id != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excel_rejects_combined_rows_but_accepts_individual_cell_edits() {
        for combined in ["Omar\t34", "Omar\n34", "Omar\r34", "Omar\t34\r\n"] {
            assert!(check_cell_text(combined).is_err());
        }
        for cell in ["Omar", "34", "Kalem", "21", "İki sözcük", "=B2+B3", ""] {
            assert_eq!(check_cell_text(cell), Ok(()));
        }
    }

    #[test]
    fn private_mode_blocks_hidden_targets_and_unbound_input() {
        assert!(!private_action_allowed("app.exe", None, true));
        assert!(!private_action_allowed("app.exe", Some(0), true));
        assert!(!private_action_allowed(" ", Some(1), true));
        assert!(!private_action_allowed("app.exe", Some(1), false));
        assert!(private_action_allowed("app.exe", Some(1), true));
    }
}
