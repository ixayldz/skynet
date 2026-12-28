//! Register this installation as a stdio server. Only explicit setup runs a client CLI.
//! Authentication, model choice and billing remain with the host.
use anyhow::{Context, ensure};
use eframe::egui;
use serde_json::json;
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
};

#[derive(Debug, clap::Args)]
pub struct Args {
    #[arg(value_enum)]
    client: Option<Client>,
    /// Write one user-level registration. Without this flag only preview it.
    #[arg(long, requires = "client")]
    apply: bool,
    /// Permit the host to request live modes. Starts in dry-run either way.
    #[arg(long, requires = "client")]
    allow_live: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum Client {
    Codex,
    Claude,
    Cursor,
    Antigravity,
    #[value(name = "opencode")]
    OpenCode,
    Kiro,
}
const ALL: [Client; 6] = [
    Client::Codex,
    Client::Claude,
    Client::Cursor,
    Client::Antigravity,
    Client::OpenCode,
    Client::Kiro,
];
impl Client {
    fn cli(self) -> Option<&'static str> {
        match self {
            Self::Claude => Some("claude.exe"),
            Self::Codex => Some("codex.exe"),
            _ => None,
        }
    }
    fn config(self) -> Option<&'static str> {
        match self {
            Self::Cursor => Some(".cursor/mcp.json"),
            Self::Antigravity => Some(".gemini/config/mcp_config.json"),
            Self::OpenCode => Some(".config/opencode/opencode.json"),
            Self::Kiro => Some(".kiro/settings/mcp.json"),
            _ => None,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Cursor => "Cursor",
            Self::Antigravity => "Antigravity",
            Self::OpenCode => "OpenCode",
            Self::Kiro => "Kiro",
        }
    }
}

fn cli_path(name: &str) -> Option<PathBuf> {
    let cwd = env::current_dir().ok()?;
    env::split_paths(&env::var_os("PATH")?)
        .filter(|p| p.is_absolute() && p != &cwd && !p.to_string_lossy().starts_with(r"\\"))
        .map(|p| p.join(name))
        .find(|p| p.is_file())
}

#[derive(Clone)]
struct Plan {
    client: Client,
    server: PathBuf,
    live: bool,
    cli: Option<PathBuf>,
}
impl Plan {
    fn new(client: Client, live: bool) -> anyhow::Result<Self> {
        let server = env::current_exe()?.with_file_name("skynet.exe");
        ensure!(
            server.is_file() && server.to_str().is_some(),
            "Expected skynet.exe alongside the desktop app"
        );
        Ok(Self {
            client,
            server,
            live,
            cli: client.cli().and_then(cli_path),
        })
    }
    fn flags(&self) -> Vec<&'static str> {
        let mut args = vec!["mcp", "--no-model"];
        if self.live {
            args.push("--allow-live");
        }
        args
    }
    fn add(&self) -> Vec<&str> {
        let mut args = vec!["mcp", "add"];
        if self.client == Client::Claude {
            args.extend(["--scope", "user"]);
        }
        args.extend([
            "skynet",
            "--",
            self.server.to_str().expect("checked server path"),
        ]);
        args.extend(self.flags());
        args
    }
    fn preview(&self) -> String {
        if let Some(name) = self.client.cli() {
            // PowerShell literal quoting even for spaces, apostrophes and $ in the path.
            let quote = |v: &str| format!("'{}'", v.replace('\'', "''"));
            let mut out = format!(
                "& {}",
                quote(self.cli.as_deref().and_then(Path::to_str).unwrap_or(name))
            );
            for arg in self.add() {
                out.push(' ');
                out.push_str(&quote(arg));
            }
            return out;
        }
        let config = if self.client == Client::OpenCode {
            let mut cmd = vec![self.server.to_str().expect("checked server path")];
            cmd.extend(self.flags());
            json!({"mcp":{"skynet":{"type":"local","command":cmd,"enabled":true}}})
        } else {
            json!({"mcpServers":{"skynet":{"command":self.server,"args":self.flags()}}})
        };
        config.to_string()
    }
    fn create(&self, home: &Path) -> anyhow::Result<()> {
        let path = home.join(self.client.config().context("Missing configuration path")?);
        ensure!(home.is_absolute(), "Expected an absolute home directory");
        if self.client == Client::OpenCode {
            ensure!(
                !path.with_extension("jsonc").try_exists()?,
                "Merge the preview into the existing JSONC file"
            );
        }
        let parent = path.parent().context("Missing parent directory")?;
        fs::create_dir_all(parent)?;
        // No reading client secrets, no replacement even on races, no partial config.
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        writeln!(temp, "{}", self.preview())?;
        temp.as_file().sync_all()?;
        temp.persist_noclobber(path).map_err(|_| {
            anyhow::anyhow!(
                "Cannot create config. Merge the preview into any existing file manually."
            )
        })?;
        Ok(())
    }
    fn apply(&self) -> anyhow::Result<()> {
        if self.client.config().is_some() {
            return self.create(&env::home_dir().context("No user profile")?);
        }
        let cli = self.cli.as_ref().context("Client .exe missing from PATH")?;
        let command = || {
            let mut c = Command::new(cli);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                c.creation_flags(0x08000000);
            }
            c.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .env("DISABLE_AUTOUPDATER", "1")
                .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
            c
        };
        if self.client == Client::Codex {
            // Codex add replaces an existing entry. Fail closed on unknown errors.
            let result = command()
                .args(["mcp", "get", "skynet"])
                .stderr(Stdio::piped())
                .output()?;
            ensure!(
                !result.status.success()
                    && String::from_utf8_lossy(&result.stderr)
                        .lines()
                        .any(|l| l.trim() == "Error: No MCP server named 'skynet' found."),
                "Codex already has this name or its configuration could not be checked"
            );
        }
        // Claude add refuses a duplicate user-level name.
        ensure!(
            command().args(self.add()).status()?.success(),
            "Registration refused. Check the client and any existing skynet entry."
        );
        Ok(())
    }
}

pub fn run(args: Args) -> anyhow::Result<()> {
    for client in ALL
        .into_iter()
        .filter(|c| args.client.is_none_or(|v| v == *c))
    {
        let plan = Plan::new(client, args.allow_live)?;
        let target = client.config().unwrap_or(if plan.cli.is_some() {
            "CLI detected"
        } else {
            "CLI not found"
        });
        println!("{} ({target})\n{}", client.label(), plan.preview());
        if args.apply {
            plan.apply()?;
            println!("Registered. Restart the client and check its MCP tools.");
        }
    }
    Ok(())
}

#[derive(Default)]
pub(crate) struct Page {
    selected: Option<Plan>,
    work: Option<thread::JoinHandle<bool>>,
    status: &'static str,
}
impl Page {
    pub(crate) fn show(&mut self, ui: &mut egui::Ui, tr: bool) {
        let t = |en: &'static str, turkish: &'static str| if tr { turkish } else { en };
        ui.collapsing(t("Connect your AI client","Yapay zekâ istemcini bağla"),|ui|{
            ui.label(t("The client plans using its own account. It can read screen data even in dry run. Only connect trusted clients.",
            "Planı istemci kendi hesabıyla oluşturur. Denemede bile ekran verilerini okuyabilir. Sadece güvendiğin istemcileri bağla."));
            if let Some(job)=&self.work{
                if !job.is_finished(){ui.spinner();ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));return}
                self.status=if self.work.take().is_some_and(|j|j.join().unwrap_or(false)){
                    t("Registered. Restart the client and check MCP tools.","Kaydedildi. İstemciyi yeniden başlatıp MCP araçlarını kontrol et.")
                }else{t("Could not register. Check existing settings or merge the preview.","Kayıt yapılamadı. Mevcut ayarları kontrol et veya önizlemeyi elle birleştir.")};
            }
            ui.horizontal_wrapped(|ui|{
                for c in ALL{
                    if ui.selectable_label(self.selected.as_ref().is_some_and(|p|p.client==c),c.label()).clicked(){
                        self.selected=Plan::new(c,false).ok();
                        self.status=if self.selected.is_none(){t("Missing skynet.exe","skynet.exe bulunamadı")}else{""};
                    }
                }
            });
            if let Some(plan)=&mut self.selected{
                if let Some(path)=plan.client.config(){ui.monospace(format!("~/{path}"));ui.label(t("Only creates a new file. Merge existing settings manually.","Yalnızca yeni dosya oluşturur. Mevcut ayarlarla elle birleştir."));}
                let available=plan.client.cli().is_none()||plan.cli.is_some();
                if !available{ui.label(t("Client executable not found in PATH.","İstemci PATH içinde bulunamadı."));}
                if ui.checkbox(&mut plan.live,t("Allow switching to live control (Esc twice stops it)","Canlı kontrole geçişe izin ver (iki Esc durdurur)")).changed(){self.status="";}
                ui.label(egui::RichText::new(plan.preview()).monospace());
                ui.horizontal_wrapped(|ui|{
                    if ui.button(t("Copy","Kopyala")).clicked(){ui.ctx().copy_text(plan.preview());}
                    if ui.add_enabled(available,egui::Button::new(t("Register for this user","Bu kullanıcı için kaydet"))).clicked(){
                        let selected=plan.clone();
                        self.status="";
                        self.work=Some(thread::spawn(move||selected.apply().is_ok()));
                    }
                });
            }
            if !self.status.is_empty(){ui.label(self.status);}
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn plan(client: Client) -> Plan {
        Plan {
            client,
            server: PathBuf::from(r"C:\Test O'Brien\Skynet $1\skynet.exe"),
            live: false,
            cli: None,
        }
    }
    #[test]
    fn preview_is_literal_and_no_model_is_required() {
        for c in ALL {
            let mut p = plan(c);
            assert!(p.preview().contains("--no-model"));
            assert!(!p.preview().contains("--allow-live"));
            if c.cli().is_some() {
                assert!(p.preview().contains("O''Brien"));
                assert_eq!(p.add().contains(&"--scope"), c == Client::Claude);
            }
            p.live = true;
            assert!(p.preview().contains("--allow-live"));
        }
    }
    #[test]
    fn fresh_json_only_and_opencode_uses_command_array() {
        for c in ALL.into_iter().filter(|c| c.config().is_some()) {
            let home = tempfile::tempdir().unwrap();
            let mut p = plan(c);
            p.create(home.path()).unwrap();
            let file = home.path().join(c.config().unwrap());
            let old = fs::read(&file).unwrap();
            let data: serde_json::Value = serde_json::from_slice(&old).unwrap();
            if c == Client::OpenCode {
                assert_eq!(data["mcp"]["skynet"]["command"][1], "mcp");
            } else {
                assert_eq!(data["mcpServers"]["skynet"]["args"][1], "--no-model");
            }
            p.live = true;
            assert!(p.create(home.path()).is_err());
            assert_eq!(fs::read(file).unwrap(), old);
        }
    }
    #[test]
    fn never_shadow_jsonc() {
        let home = tempfile::tempdir().unwrap();
        let p = plan(Client::OpenCode);
        let file = home
            .path()
            .join(p.client.config().unwrap())
            .with_extension("jsonc");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "// settings").unwrap();
        assert!(p.create(home.path()).is_err());
    }
    #[test]
    fn reject_ambiguous_registration_and_provider_flags() {
        use clap::Parser;
        for args in [
            vec!["skynet", "connect", "--apply"],
            vec!["skynet", "mcp", "--no-model", "--planner", "local:model"],
            vec!["skynet", "mcp", "--no-model", "--decider", "heuristic"],
        ] {
            assert!(crate::Cli::try_parse_from(args).is_err());
        }
    }
}
