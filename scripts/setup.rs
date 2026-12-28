// Standalone Windows packaging tool. Only package-setup.ps1 supplies files.rs.
#![windows_subsystem = "windows"]
use std::{
    env, fs,
    io::{self, ErrorKind, Write},
    os::windows::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

static FILES: &[(&str, &[u8])] = include!("files.rs");
const DIRS: &[&str] = &[
    "eval",
    "eval/tasks",
    "eval/tasks/basic",
    "eval/tasks/bilingual",
    "eval/tasks/office",
];
const MARKER: &str = ".skynet-setup";
const OWNER: &[u8] = b"Skynet Windows per-user installation v1\n";

#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBoxW(owner: usize, text: *const u16, caption: *const u16, flags: u32) -> i32;
}

fn dialog(message: &str, flags: u32) -> i32 {
    let text: Vec<_> = message.encode_utf16().chain([0]).collect();
    let title: Vec<_> = "Skynet Setup".encode_utf16().chain([0]).collect();
    // SAFETY: Both UTF-16 buffers are NUL-terminated and live throughout this synchronous call.
    unsafe { MessageBoxW(0, text.as_ptr(), title.as_ptr(), flags) }
}

fn require(ok: bool) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::Error::other("unexpected installation contents"))
    }
}

// Check each component before descending, including dangling links and junctions.
fn exists(path: &Path, directory: bool) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) => {
            require(m.file_attributes() & 0x400 == 0 && m.is_dir() == directory)?;
            Ok(true)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn directories(path: &Path) -> io::Result<()> {
    require(
        !path
            .components()
            .any(|part| part == std::path::Component::ParentDir),
    )?;
    require(path.is_absolute() && !path.to_string_lossy().starts_with(r"\\"))?;
    for dir in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if !exists(dir, true)? {
            fs::create_dir(dir)?;
        }
    }
    Ok(())
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    fs::File::create_new(path)?.write_all(bytes)
}

fn verify(folder: &Path) -> io::Result<()> {
    let marker = folder.join(MARKER);
    require(
        exists(&marker, false)?
            && fs::metadata(&marker)?.len() == OWNER.len() as u64
            && fs::read(marker)? == OWNER,
    )?;
    for dir in DIRS {
        require(exists(&folder.join(dir), true)?)?;
    }
    for (name, _) in FILES {
        require(exists(&folder.join(name), false)?)?;
    }
    // The fixed layout plus exact counts prevents removing extra user files.
    let mut count = 0;
    for dir in std::iter::once("").chain(DIRS.iter().copied()) {
        for item in fs::read_dir(folder.join(dir))? {
            item?;
            count += 1;
        }
    }
    require(count == DIRS.len() + FILES.len() + 1)
}

fn clean(folder: &Path) -> io::Result<()> {
    require(exists(folder, true)?)?;
    // A failed staging operation may have encountered a junction or symlink.
    // Check the entire directory chain before removing even a single file.
    for dir in DIRS {
        exists(&folder.join(dir), true)?;
    }
    for name in FILES.iter().map(|f| f.0).chain([MARKER]) {
        let path = folder.join(name);
        if exists(&path, false)? {
            fs::remove_file(path)?;
        }
    }
    for name in DIRS.iter().rev() {
        let path = folder.join(name);
        if exists(&path, true)? {
            fs::remove_dir(path)?;
        }
    }
    fs::remove_dir(folder)
}

struct Setup {
    app: PathBuf,
    link: PathBuf,
}
impl Setup {
    fn new(programs: &Path, menu: &Path) -> io::Result<Self> {
        directories(programs)?;
        directories(menu)?;
        Ok(Self {
            app: programs.join("Skynet"),
            link: menu.join("Skynet.lnk"),
        })
    }

    // Use the inbox shell COM object. Paths are never interpolated into code.
    fn shortcut(&self, create: bool) -> io::Result<()> {
        let system = PathBuf::from(env::var_os("SystemRoot").ok_or(ErrorKind::NotFound)?);
        let status=Command::new(system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
            .creation_flags(0x08000000)
            .env("SK_LINK",&self.link).env("SK_DIR",&self.app)
            .env("SK_CREATE",if create {"yes"} else {"no"})
            .args(["-NoLogo","-NoProfile","-NonInteractive","-Command",r#"
                $ErrorActionPreference='Stop'
                $target=[IO.Path]::Combine($env:SK_DIR,'skynet-desktop.exe')
                $link=(New-Object -ComObject WScript.Shell).CreateShortcut($env:SK_LINK)
                if ($env:SK_CREATE -eq 'yes') {
                    if ([IO.File]::Exists($env:SK_LINK)) { exit 1 }
                    $link.TargetPath=$target
                    $link.WorkingDirectory=$env:SK_DIR
                    $link.Description='Skynet desktop'
                    $link.Save()
                } elseif ($link.TargetPath -ne $target -or $link.Arguments -or $link.Description -ne 'Skynet desktop') { exit 1 }
            "#]).status()?;
        require(status.success())
    }

    fn inspect(&self) -> io::Result<bool> {
        let installed = exists(&self.app, true)?;
        if installed {
            verify(&self.app)?;
        }
        if exists(&self.link, false)? {
            require(installed)?;
            self.shortcut(false)?;
        }
        Ok(installed)
    }

    fn change(&self, uninstall: bool) -> io::Result<()> {
        let installed = self.inspect()?;
        let backup = self.app.with_extension("previous");
        let stage = self.app.with_extension("incoming");
        require(!exists(&backup, true)? && !exists(&stage, true)?)?;
        if !uninstall {
            fs::create_dir(&stage)?;
            let populate = || -> io::Result<()> {
                for dir in DIRS {
                    fs::create_dir(stage.join(dir))?;
                }
                for (name, data) in FILES {
                    write_new(&stage.join(name), data)?;
                }
                write_new(&stage.join(MARKER), OWNER)?;
                verify(&stage)
            };
            if let Err(e) = populate() {
                let _ = clean(&stage);
                return Err(e);
            }
        }
        if installed && let Err(e) = fs::rename(&self.app, &backup) {
            if !uninstall {
                clean(&stage)?;
            }
            return Err(e);
        }
        let publish = || -> io::Result<()> {
            if uninstall {
                require(installed)?;
                if exists(&self.link, false)? {
                    fs::remove_file(&self.link)?;
                }
            } else {
                let create_shortcut = !exists(&self.link, false)?;
                fs::rename(&stage, &self.app)?;
                if create_shortcut && let Err(e) = self.shortcut(true) {
                    fs::rename(&self.app, &stage)?;
                    return Err(e);
                }
            }
            Ok(())
        };
        if let Err(e) = publish() {
            if installed {
                fs::rename(&backup, &self.app)?;
            }
            if !uninstall {
                clean(&stage)?;
            }
            return Err(e);
        }
        if installed {
            verify(&backup)?;
            clean(&backup)?;
        }
        Ok(())
    }
}

fn smoke() -> io::Result<()> {
    let folder = env::current_exe()?.with_extension(format!("test-{}", std::process::id()));
    fs::create_dir(&folder)?;
    let setup = Setup::new(&folder, &folder)?;
    write_new(&setup.link, b"unrelated")?;
    require(setup.change(false).is_err() && fs::read(&setup.link)? == b"unrelated")?;
    fs::remove_file(&setup.link)?;
    fs::create_dir(&setup.app)?;
    require(setup.change(false).is_err() && setup.app.is_dir())?;
    fs::remove_dir(&setup.app)?;
    setup.change(false)?;
    require(setup.inspect()? && setup.link.is_file())?;
    let extra = setup.app.join("keep.txt");
    write_new(&extra, b"personal")?;
    require(setup.change(true).is_err() && fs::read(&extra)? == b"personal")?;
    fs::remove_file(extra)?;
    fs::write(setup.app.join("README.md"), b"old release")?;
    setup.change(false)?;
    for (name, data) in FILES {
        require(fs::read(setup.app.join(name))? == *data)?;
    }
    setup.change(true)?;
    fs::remove_dir(folder)
}

fn interactive() -> io::Result<()> {
    let profile = |name| {
        env::var_os(name)
            .map(PathBuf::from)
            .ok_or(ErrorKind::NotFound)
    };
    let setup = Setup::new(
        &profile("LOCALAPPDATA")?.join("Programs"),
        &profile("APPDATA")?.join(r"Microsoft\Windows\Start Menu\Programs"),
    )?;
    let uninstall = if setup.inspect()? {
        match dialog(
            "Close Skynet first.\n\nYes: replace installed program files\nNo: uninstall Skynet\nCancel: leave unchanged",
            3 | 0x200,
        ) {
            6 => false,
            7 if dialog(
                "Remove Skynet and its Start menu shortcut? Your profile and keys will stay.",
                4 | 0x100,
            ) == 6 =>
            {
                true
            }
            _ => return Ok(()),
        }
    } else {
        if dialog(
            &format!(
                "Install Skynet for your account and add a Start menu shortcut?\n\n{}",
                setup.app.display()
            ),
            1,
        ) != 1
        {
            return Ok(());
        }
        false
    };
    setup.change(uninstall)?;
    dialog(
        if uninstall {
            "Skynet removed. Your profile and keys are unchanged."
        } else {
            "Installed. Open Skynet from the Start menu."
        },
        0x40,
    );
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let result = if args.is_empty() {
        interactive()
    } else if args == ["--smoke"] {
        smoke()
    } else {
        return ExitCode::FAILURE;
    };
    if result.is_err() {
        if args.is_empty() {
            dialog(
                "Setup could not finish. Exit Skynet from the tray, close the CLI and check for conflicting files or links in Programs and Start. Windows PowerShell must be available.",
                0x10,
            );
        }
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
