//! `skynet mcp [--http]`: Skynet as an MCP server (ROADMAP T5.1, FR-63, US-12).
//!
//! stdio by default (stdout carries only protocol messages; everything else goes to stderr);
//! `--http` serves `POST /mcp` on the loopback address from `[mcp] http_addr` with the
//! bearer token from `Skynet/mcp` (or `SKYNET_MCP_TOKEN`).
//!
//! Safety: every action passes the same gate as `skynet run` / `skynet act` (with
//! `ActionSource::Mcp`); confirmations are answered only by the person at the computer
//! (pill or voice), never by the MCP client; live modes need `--allow-live` at launch and the
//! Esc×2 kill switch, which stops everything and refuses further live calls.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use skynet_brain::TaskOutcome;
use skynet_core::config::Config;
use skynet_core::ir::ActionSource;
use skynet_core::mode::Mode;
use skynet_core::secrets::{KeyringStore, SecretStore};
use skynet_guard::Guard;
use skynet_mcp::{Content, HttpOptions, Server, ToolCall, ToolHost, ToolResult};
use skynet_runtime::KillCheck;
use skynet_uia::Uia;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

use crate::confirm::ConfirmHub;
use crate::run_cmd::{Prepared, TaskContext, check_drive_allowed, prepare_with, start_guard};
use crate::terminal::Terminal;
use crate::{EnvironmentError, UsageError};

/// Finished tasks kept for `task_status`.
const KEEP_TASKS: usize = 50;
/// Largest HTTP request body.
const MAX_BODY: usize = 1 << 20;
/// Env var that overrides the stored MCP token.
const TOKEN_ENV: &str = "SKYNET_MCP_TOKEN";

/// Options of `skynet mcp`.
pub struct McpArgs<'a> {
    pub no_model: bool,
    pub http: bool,
    pub allow_live: bool,
    pub mode: Mode,
    pub planner: Option<&'a str>,
    pub decider: Option<&'a str>,
    pub no_overlay: bool,
}

pub fn mcp(args: &McpArgs<'_>) -> anyhow::Result<()> {
    let Prepared {
        paths,
        config,
        provider,
        adapter,
        decider,
        model_notes,
    } = if args.no_model {
        crate::run_cmd::prepare_model_free()?
    } else {
        prepare_with(args.planner, args.decider, true)?
    };
    if is_live(args.mode) && !args.allow_live {
        return Err(UsageError(format!(
            "starting in {} mode needs --allow-live (you agree that MCP clients may act on this computer)",
            args.mode
        ))
        .into());
    }
    check_drive_allowed(&config, args.mode)?;
    let http = if args.http {
        Some(http_settings(&config)?)
    } else {
        None
    };

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let stop_all = CancellationToken::new();
    // Live modes refuse to run without the kill switch (AGENTS.md hard rule).
    let (guard, killed): (Option<Guard>, KillCheck) = if args.allow_live {
        let (guard, killed) = start_guard(&config, &runtime, &stop_all)?;
        (Some(guard), killed)
    } else {
        (None, Arc::new(|| false))
    };
    let confirm = ConfirmHub::new();
    let (tools, mcp_allow) = if args.no_model {
        (None, Vec::new())
    } else {
        runtime.block_on(crate::mcp_tools::start(&config.mcp))
    };
    let context = TaskContext {
        updates: None,
        speaker: if args.no_model {
            None
        } else {
            TaskContext::speaker(&config, &runtime, &stop_all)
        },
        screen: TaskContext::screen_overlay(args.no_overlay, &confirm, config.language),
        paths,
        config,
        adapter,
        decider,
        terminal: Terminal::detached(),
        uia: Uia::spawn()?,
        killed: Arc::clone(&killed),
        confirm,
        voice_answers: crate::confirm::VoiceAnswers::Off,
        // Unconfirmed recipes would ask on the terminal, which is the protocol channel here.
        use_recipes: false,
        no_model: args.no_model,
        terminal_answers: false,
        tools,
        mcp_allow,
        user_input: guard
            .as_ref()
            .map(|guard| crate::run_cmd::user_input_counter(guard, &runtime)),
        model_notes,
        ask: None,
        direct: Default::default(),
        conversation: false,
    };
    if context.adapter.id().to_string().starts_with("reflex:") {
        eprintln!(
            "note: the planner `{provider}` is not usable (missing key?); observe/act work, run_task will fail"
        );
    }
    if context.screen.is_none() {
        eprintln!("note: without the screen overlay, actions that need confirmation are refused");
    }
    eprintln!(
        "skynet mcp: planner {provider}, mode {}{}; Esc twice stops everything",
        args.mode,
        if args.allow_live {
            ", live modes allowed"
        } else {
            ""
        }
    );

    let (tx, rx) = mpsc::unbounded_channel();
    let server = Arc::new(Server::new(
        McpHost { tx },
        "skynet",
        env!("CARGO_PKG_VERSION"),
    ));
    let worker = Worker {
        ctx: Rc::new(context),
        mode: RefCell::new(args.mode),
        allow_live: args.allow_live,
        killed,
        stop_all: stop_all.clone(),
        tasks: Rc::new(RefCell::new(Tasks::default())),
        desk: Arc::new(tokio::sync::Mutex::new(())),
    };
    let local = tokio::task::LocalSet::new();
    let result = local.block_on(&runtime, async move {
        tokio::task::spawn_local(worker.run(rx));
        match http {
            Some((addr, token)) => {
                let listener = tokio::net::TcpListener::bind(addr)
                    .await
                    .map_err(|err| EnvironmentError(format!("cannot listen on {addr}: {err}")))?;
                eprintln!("MCP endpoint: http://{addr}/mcp (bearer token from Skynet/mcp)");
                skynet_mcp::serve_http(
                    server,
                    listener,
                    HttpOptions {
                        token,
                        max_body: MAX_BODY,
                    },
                )
                .await
                .map_err(|err| anyhow::anyhow!("{err}"))
            }
            None => skynet_mcp::serve_lines(
                server,
                tokio::io::BufReader::new(tokio::io::stdin()),
                tokio::io::stdout(),
            )
            .await
            .map_err(anyhow::Error::from),
        }
    });
    stop_all.cancel();
    drop(guard);
    result
}

fn is_live(mode: Mode) -> bool {
    matches!(mode, Mode::Background | Mode::Drive)
}

/// The loopback address and token for `--http`.
fn http_settings(config: &Config) -> anyhow::Result<(SocketAddr, String)> {
    if !config.mcp.http_enabled {
        return Err(UsageError(
            "the HTTP endpoint is off; set `[mcp] http_enabled = true` in skynet.toml".to_owned(),
        )
        .into());
    }
    let addr: SocketAddr = config
        .mcp
        .http_addr
        .parse()
        .map_err(|_| UsageError(format!("bad [mcp] http_addr `{}`", config.mcp.http_addr)))?;
    if !addr.ip().is_loopback() {
        return Err(UsageError(format!(
            "[mcp] http_addr must be a loopback address such as 127.0.0.1:8766 (got {addr})"
        ))
        .into());
    }
    let token = match std::env::var(TOKEN_ENV).or_else(|_| std::env::var("JARVIS_MCP_TOKEN")) {
        Ok(token) if !token.trim().is_empty() => Some(token.trim().to_owned()),
        _ => KeyringStore
            .get("mcp")
            .map_err(|e| EnvironmentError(e.to_string()))?,
    };
    let Some(token) = token else {
        return Err(UsageError(
            "no MCP token; store one with `skynet keys set mcp` (at least 16 characters)"
                .to_owned(),
        )
        .into());
    };
    if token.chars().count() < skynet_mcp::MIN_TOKEN_LEN {
        return Err(UsageError(format!(
            "the MCP token must be at least {} characters",
            skynet_mcp::MIN_TOKEN_LEN
        ))
        .into());
    }
    Ok((addr, token))
}

/// Hands tool calls to the desktop worker (which runs on the main thread's `LocalSet`).
struct McpHost {
    tx: mpsc::UnboundedSender<Request>,
}

struct Request {
    call: ToolCall,
    client: String,
    reply: oneshot::Sender<ToolResult>,
}

#[async_trait]
impl ToolHost for McpHost {
    async fn call(&self, call: ToolCall, client: &str) -> ToolResult {
        let (reply, answer) = oneshot::channel();
        let request = Request {
            call,
            client: client.to_owned(),
            reply,
        };
        if self.tx.send(request).is_err() {
            return ToolResult::error("Skynet is shutting down");
        }
        answer
            .await
            .unwrap_or_else(|_| ToolResult::error("the call was dropped (Skynet is shutting down)"))
    }
}

/// Where a task is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TaskState {
    Running,
    Finished { text: String, is_error: bool },
}

struct TaskEntry {
    id: String,
    task: String,
    started: Instant,
    cancel: CancellationToken,
    state: watch::Receiver<TaskState>,
}

#[derive(Default)]
struct Tasks {
    next: u64,
    entries: VecDeque<TaskEntry>,
}

impl Tasks {
    fn running(&self) -> Option<&TaskEntry> {
        self.entries
            .iter()
            .find(|entry| *entry.state.borrow() == TaskState::Running)
    }

    fn find(&self, id: Option<&str>) -> Option<&TaskEntry> {
        match id {
            Some(id) => self.entries.iter().find(|entry| entry.id == id),
            None => self.entries.back(),
        }
    }
}

struct Worker {
    ctx: Rc<TaskContext>,
    mode: RefCell<Mode>,
    allow_live: bool,
    killed: KillCheck,
    stop_all: CancellationToken,
    tasks: Rc<RefCell<Tasks>>,
    /// Held while a task or an action uses the desktop (one at a time).
    desk: Arc<tokio::sync::Mutex<()>>,
}

const KILLED: &str = "the person pressed Esc twice (kill switch): Skynet stopped and will not act \
                      again until `skynet mcp` is restarted";

impl Worker {
    async fn run(self, mut rx: mpsc::UnboundedReceiver<Request>) {
        let mut direct = None;
        while let Some(Request {
            call,
            client,
            reply,
        }) = rx.recv().await
        {
            match call {
                ToolCall::Observe { hwnd, image } => {
                    let ctx = Rc::clone(&self.ctx);
                    let mode = *self.mode.borrow();
                    tokio::task::spawn_local(async move {
                        let _ = reply.send(observe(&ctx, mode, hwnd, image).await);
                    });
                }
                ToolCall::RunTask { task, hwnd, wait_s } => {
                    let result = self.start_task(task, hwnd);
                    match result {
                        Ok(state) if wait_s > 0 => {
                            let tasks = Rc::clone(&self.tasks);
                            tokio::task::spawn_local(async move {
                                let mut state = state;
                                let _ =
                                    reply.send(wait_for(&tasks, &mut state, None, wait_s).await);
                            });
                        }
                        Ok(_) => {
                            let tasks = self.tasks.borrow();
                            let _ = reply.send(tasks.find(None).map_or_else(
                                || ToolResult::error("internal: the task vanished"),
                                |entry| ToolResult::text(format!(
                                    "started task {} — call task_status with task_id \"{}\" for the outcome",
                                    entry.id, entry.id
                                )),
                            ));
                        }
                        Err(result) => {
                            let _ = reply.send(result);
                        }
                    }
                }
                ToolCall::TaskStatus { task_id, wait_s } => {
                    let found = self
                        .tasks
                        .borrow()
                        .find(task_id.as_deref())
                        .map(|entry| entry.state.clone());
                    match found {
                        None => {
                            let _ = reply.send(ToolResult::error(match task_id {
                                Some(id) => format!("no task `{id}`"),
                                None => "no task has been started".to_owned(),
                            }));
                        }
                        Some(mut state) => {
                            let tasks = Rc::clone(&self.tasks);
                            tokio::task::spawn_local(async move {
                                let result =
                                    wait_for(&tasks, &mut state, task_id.as_deref(), wait_s).await;
                                let _ = reply.send(result);
                            });
                        }
                    }
                }
                ToolCall::Act { line, hwnd } => {
                    let mode = *self.mode.borrow();
                    if (self.killed)() {
                        let _ = reply.send(ToolResult::error(KILLED));
                        continue;
                    }
                    let Ok(desk) = Arc::clone(&self.desk).try_lock_owned() else {
                        let _ = reply.send(ToolResult::error(
                            "a task is using the desktop; wait for it (task_status) or call stop",
                        ));
                        continue;
                    };
                    let ctx = Rc::clone(&self.ctx);
                    let cancel = self.stop_all.child_token();
                    direct = Some(cancel.clone());
                    let mut stopped = crate::line_exec::direct_check(
                        Arc::clone(&ctx.killed),
                        mode,
                        ctx.user_input.clone(),
                        cancel.clone(),
                    );
                    tokio::task::spawn_local(async move {
                        let result =
                            act(&ctx, mode, &line, hwnd, &client, &mut stopped, &cancel).await;
                        cancel.cancel();
                        drop(desk);
                        let _ = reply.send(result);
                    });
                }
                ToolCall::Stop => {
                    if let Some(cancel) = direct.take().filter(|token| !token.is_cancelled()) {
                        cancel.cancel();
                        self.ctx.confirm.answer(false);
                        let _ = reply.send(ToolResult::text("stopping direct action"));
                        continue;
                    }
                    let tasks = self.tasks.borrow();
                    let _ = reply.send(match tasks.running() {
                        Some(entry) => {
                            entry.cancel.cancel();
                            ToolResult::text(format!("stopping task {}", entry.id))
                        }
                        None => ToolResult::text("nothing is running"),
                    });
                }
                ToolCall::SetMode { mode } => {
                    let _ = reply.send(self.set_mode(mode));
                }
            }
        }
    }

    fn set_mode(&self, mode: Mode) -> ToolResult {
        if is_live(mode) {
            if !self.allow_live {
                return ToolResult::error(
                    "live modes are off: the person must start `skynet mcp --allow-live`",
                );
            }
            if (self.killed)() {
                return ToolResult::error(KILLED);
            }
            if let Err(err) = check_drive_allowed(&self.ctx.config, mode) {
                return ToolResult::error(err.to_string());
            }
        }
        if self.tasks.borrow().running().is_some() {
            return ToolResult::error(
                "a task is running; stop it or wait before changing the mode",
            );
        }
        *self.mode.borrow_mut() = mode;
        ToolResult::text(format!("mode is now {mode}"))
    }

    /// Starts a task; returns its state receiver, or the refusal.
    fn start_task(
        &self,
        task: String,
        hwnd: Option<isize>,
    ) -> Result<watch::Receiver<TaskState>, ToolResult> {
        if (self.killed)() {
            return Err(ToolResult::error(KILLED));
        }
        let Ok(desk) = Arc::clone(&self.desk).try_lock_owned() else {
            let busy = self
                .tasks
                .borrow()
                .running()
                .map(|entry| format!("task {} is running", entry.id))
                .unwrap_or_else(|| "an action is running".to_owned());
            return Err(ToolResult::error(format!(
                "{busy}; wait for it (task_status) or call stop"
            )));
        };
        let mode = *self.mode.borrow();
        let cancel = self.stop_all.child_token();
        let (state_tx, state) = watch::channel(TaskState::Running);
        let id = {
            let mut tasks = self.tasks.borrow_mut();
            tasks.next += 1;
            let id = format!("t{}", tasks.next);
            tasks.entries.push_back(TaskEntry {
                id: id.clone(),
                task: task.clone(),
                started: Instant::now(),
                cancel: cancel.clone(),
                state: state.clone(),
            });
            while tasks.entries.len() > KEEP_TASKS {
                tasks.entries.pop_front();
            }
            id
        };
        eprintln!("mcp: task {id} ({mode}): {task}");
        let ctx = Rc::clone(&self.ctx);
        tokio::task::spawn_local(async move {
            let outcome = ctx.run_task(&task, mode, hwnd, cancel, None, None).await;
            drop(desk);
            let (text, is_error) = match outcome {
                Ok(outcome) => describe_outcome(outcome),
                Err(err) => (format!("failed: {err:#}"), true),
            };
            eprintln!("mcp: task {id}: {text}");
            let _ = state_tx.send(TaskState::Finished { text, is_error });
        });
        Ok(state)
    }
}

fn describe_outcome(outcome: TaskOutcome) -> (String, bool) {
    match outcome {
        TaskOutcome::Done {
            verified: false, ..
        } => ("outcome not verified, review before retrying".into(), true),
        TaskOutcome::Done {
            summary,
            verified: true,
        } => (format!("done: {summary}"), false),
        TaskOutcome::Failed { reason } => (format!("failed: {reason}"), true),
        TaskOutcome::NeedsUser { question } => (
            format!("needs an answer: {question} (start a new task that includes the answer)"),
            false,
        ),
        TaskOutcome::Stopped => ("stopped".to_owned(), true),
    }
}

/// Waits up to `wait_s` for a task to finish and describes where it is.
async fn wait_for(
    tasks: &Rc<RefCell<Tasks>>,
    state: &mut watch::Receiver<TaskState>,
    id: Option<&str>,
    wait_s: u32,
) -> ToolResult {
    if wait_s > 0 {
        let _ = tokio::time::timeout(
            Duration::from_secs(u64::from(wait_s)),
            state.wait_for(|state| *state != TaskState::Running),
        )
        .await;
    }
    let tasks = tasks.borrow();
    let entry = tasks.find(id);
    let label = entry.map_or_else(String::new, |entry| {
        format!("task {} ({}): ", entry.id, entry.task)
    });
    let current = state.borrow().clone();
    match current {
        TaskState::Running => {
            let secs = entry.map_or(0, |entry| entry.started.elapsed().as_secs());
            ToolResult::text(format!(
                "{label}running for {secs} s; call task_status again (wait_s up to 120) or stop"
            ))
        }
        TaskState::Finished { text, is_error } => ToolResult {
            content: vec![Content::Text(format!("{label}{text}"))],
            is_error,
        },
    }
}

/// `observe`: the rendered UI tree (and a JPEG when asked).
async fn observe(ctx: &TaskContext, mode: Mode, hwnd: Option<isize>, image: bool) -> ToolResult {
    match crate::line_exec::observe(ctx, mode, hwnd, image).await {
        Err(err) => ToolResult::error(err),
        Ok(screen) => {
            let mut content = vec![Content::Text(screen.text)];
            match screen.jpeg {
                Some(jpeg) => content.push(Content::Image {
                    data: jpeg,
                    mime_type: "image/jpeg".to_owned(),
                }),
                None if image => {
                    content.push(Content::Text("(no screenshot could be taken)".to_owned()));
                }
                None => {}
            }
            ToolResult {
                content,
                is_error: false,
            }
        }
    }
}

/// `act`: one IR line through the gate and the executor (like `skynet act`).
async fn act(
    ctx: &TaskContext,
    mode: Mode,
    line: &str,
    hwnd: Option<isize>,
    client: &str,
    stopped: &mut KillCheck,
    cancel: &CancellationToken,
) -> ToolResult {
    let source = ActionSource::Mcp {
        client: client.to_owned(),
    };
    match crate::line_exec::act_line(ctx, mode, line, hwnd, source, stopped, cancel).await {
        Ok(text) => ToolResult::text(text),
        Err(text) => ToolResult::error(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcomes_read_well_for_a_model() {
        assert_eq!(
            describe_outcome(TaskOutcome::Done {
                summary: "saved".to_owned(),
                verified: true
            }),
            ("done: saved".to_owned(), false)
        );
        assert!(describe_outcome(TaskOutcome::Stopped).1);
        let (text, is_error) = describe_outcome(TaskOutcome::NeedsUser {
            question: "Which file?".to_owned(),
        });
        assert!(text.contains("Which file?") && !is_error);
    }

    #[tokio::test]
    async fn waiting_reports_running_then_finished() {
        let tasks = Rc::new(RefCell::new(Tasks::default()));
        let (tx, mut state) = watch::channel(TaskState::Running);
        tasks.borrow_mut().entries.push_back(TaskEntry {
            id: "t1".to_owned(),
            task: "kedi ara".to_owned(),
            started: Instant::now(),
            cancel: CancellationToken::new(),
            state: state.clone(),
        });
        let running = wait_for(&tasks, &mut state, None, 0).await;
        assert!(matches!(&running.content[0], Content::Text(t) if t.contains("running")));
        assert!(tasks.borrow().running().is_some());
        tx.send(TaskState::Finished {
            text: "done: found".to_owned(),
            is_error: false,
        })
        .expect("send");
        let done = wait_for(&tasks, &mut state, Some("t1"), 5).await;
        assert_eq!(
            done.content,
            vec![Content::Text("task t1 (kedi ara): done: found".to_owned())]
        );
        assert!(tasks.borrow().running().is_none());
    }
}
