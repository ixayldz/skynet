//! What the file system says about a task (`docs/07-BRAIN.md` §7).
//!
//! A model that pressed Save believes the file is where the user wants it. The screen
//! rarely shows the folder, so tasks used to end with "done" although a copy went to
//! Documents. This module turns the [`FileJournal`] into notes for the model and into a
//! check that `done` has to pass.

use std::path::Path;
use std::sync::{Arc, LazyLock};

use regex::Regex;
use skynet_core::ir::{Action, Key};
use skynet_core::obs::UiTree;
use skynet_core::traits::{FileChange, FileEvent, FileJournal};

/// Most characters of titles and typed text kept to recognize the task's own files.
const NAMES_MAX: usize = 8 * 1024;
/// Longest typed text that can be a file name.
const PATH_MAX: usize = 260;
/// Shortest file name (without extension) that is matched; shorter ones match by accident.
const STEM_MIN: usize = 3;
/// Most files named in one note.
const NOTED_MAX: usize = 6;

/// Programs that edit one document file per window.
const LOCAL_APPS: [&str; 5] = [
    "notepad.exe",
    "notepad++.exe",
    "wordpad.exe",
    "mspaint.exe",
    "soffice.bin",
];
/// The same, for programs that can also save to the cloud.
const CLOUD_APPS: [&str; 3] = ["winword.exe", "excel.exe", "powerpnt.exe"];

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|_| unreachable!("static regex"))
}

/// The user asked to save: "kaydet", "kaydeder misin", "kaydetmeyi unutma", but not
/// "kaydedilen dosya" (the saved file). Refusals are excluded below.
static SAVES: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)\b(kaydet|kaydetsene|kaydetmen\w*|kaydetmeyi|kaydeder|kaydedebilir|kaydedip|kaydederek|kaydedin|kaydediver|kaydedelim|kaydedilsin|save|saves|saving)\b",
    )
});
static NOT_SAVING: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)\b(kaydetme|kaydetmeyin|kaydetmeden|kaydedilmeden|don['’]t save|do not save|without saving)\b",
    )
});
/// The user asked to write something.
static WRITES: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)\b(yaz|yazıp|yazın|yazar|yazsana|yazıver|yazalım|write|type)\b"));
/// The user asked for another file or place, so the open file may stay as it is.
static OTHER_FILE: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"(?i)\b(farklı kaydet|kopya\w*|olarak|adıyla|ismiyle|yeni ad\w*|dışa aktar|masaüstü\w*|belgeler\w*",
        r"|indirilenler\w*|klasör\w*|dizin\w*|flash|usb|as|copy|named|called|export|desktop|documents|downloads",
        r"|folder|directory|pdf)\b|\b[a-z]:|\.\w{2,5}\b",
    ))
});
static SAME_FOLDER: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?i)\b(same (folder|directory|place)|aynı (klasör\w*|yer\w*|dizin\w*))\b")
});

/// A window of a document program and the file it shows, if known.
struct DocumentWindow {
    pid: u32,
    /// Files on the command line of the program.
    known: Vec<String>,
    open: Option<String>,
}

/// Collects what is needed to judge the files of one task.
pub(crate) struct Evidence {
    journal: Arc<dyn FileJournal>,
    task: String,
    /// Lowercase window titles and typed text of this task.
    names: String,
    /// Document programs the task worked in.
    windows: Vec<DocumentWindow>,
    /// One of them can store documents in the cloud.
    cloud_app: bool,
    noted: Vec<FileChange>,
    /// The model was already told that no file was saved.
    missing_told: bool,
    typed: Typed,
}

/// What the task typed so far; the text itself is not kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Typed {
    Nothing,
    OnlyBlank,
    Text,
}

impl Evidence {
    pub(crate) fn new(journal: Arc<dyn FileJournal>) -> Self {
        Self {
            journal,
            task: String::new(),
            names: String::new(),
            windows: Vec::new(),
            cloud_app: false,
            noted: Vec::new(),
            missing_told: false,
            typed: Typed::Nothing,
        }
    }

    /// Starts over for `task`.
    pub(crate) fn start(&mut self, task: &str) {
        self.journal.reset();
        task.clone_into(&mut self.task);
        self.names.clear();
        self.windows.clear();
        self.cloud_app = false;
        self.noted.clear();
        self.missing_told = false;
        self.typed = Typed::Nothing;
        self.remember(task);
    }

    /// The user changed the running task: what they said last decides what must be on disk.
    pub(crate) fn amend(&mut self, text: &str) {
        text.clone_into(&mut self.task);
        self.missing_told = false;
        self.remember(text);
    }

    fn remember(&mut self, text: &str) {
        let text = text.to_lowercase();
        if self.names.len() + text.len() < NAMES_MAX && !self.names.contains(&text) {
            self.names.push('\n');
            self.names.push_str(&text);
        }
    }

    /// A window of the task was observed; returns a note about its document, once.
    pub(crate) fn see_window(&mut self, tree: &UiTree) -> Option<String> {
        self.remember(&tree.window_title);
        let is = |app: &&str| app.eq_ignore_ascii_case(&tree.process_name);
        let cloud = CLOUD_APPS.iter().any(is);
        if !(cloud || LOCAL_APPS.iter().any(is)) || tree.pid == 0 {
            return None;
        }
        self.cloud_app |= cloud;
        let at = self
            .windows
            .iter()
            .position(|window| window.pid == tree.pid);
        let at = at.unwrap_or_else(|| {
            self.windows.push(DocumentWindow {
                pid: tree.pid,
                known: self.journal.documents(tree.pid),
                open: None,
            });
            self.windows.len() - 1
        });
        let window = &mut self.windows[at];
        if window.open.is_some() {
            return None;
        }
        let title = tree.window_title.to_lowercase();
        let shows = |path: &&String| stem(path).is_some_and(|stem| title.contains(&stem));
        let open = window.known.iter().find(shows)?.clone();
        window.open = Some(open.clone());
        (self.wants_save() || SAME_FOLDER.is_match(&self.task))
            .then(|| format!("the open document is {}", shown(&open)))
    }

    /// An action ran; its text may name a file.
    pub(crate) fn see_action(&mut self, action: &Action) {
        if let Action::Keys { chord } = action
            && chord.contains(&Key::Ctrl)
            && chord.contains(&Key::Char('v'))
        {
            self.typed = Typed::Text;
        }
        let (Action::Type { text } | Action::Set { text, .. }) = action else {
            return;
        };
        if !text.trim().is_empty() {
            self.typed = Typed::Text;
        } else if self.typed == Typed::Nothing {
            self.typed = Typed::OnlyBlank;
        }
        if text.len() <= PATH_MAX && !text.contains('\n') {
            self.remember(text);
        }
    }

    fn wants_save(&self) -> bool {
        SAVES.is_match(&self.task) && !NOT_SAVING.is_match(&self.task)
    }

    /// Changes to files this task named or had open. Other programs also write files; those
    /// are neither shown to the model nor judged.
    fn own(&self) -> Vec<FileChange> {
        self.journal
            .changes()
            .into_iter()
            .filter(|change| {
                let named = |path: &str| {
                    stem(path).is_some_and(|stem| {
                        stem.chars().count() >= STEM_MIN && mentions(&self.names, &stem)
                    })
                };
                named(&change.path)
                    || matches!(&change.event, FileEvent::Renamed { from } if named(from))
            })
            .collect()
    }

    /// A different goal may have written a matching file while this goal was suspended.
    pub(crate) fn changed_since_observation(&self) -> bool {
        self.own().iter().any(|file| !self.noted.contains(file))
    }

    /// Files (not folders) that this task wrote and that still exist, in order.
    pub(crate) fn saved(&self) -> Vec<String> {
        self.own()
            .into_iter()
            .filter(|change| !change.folder && change.event != FileEvent::Removed)
            .map(|change| change.path)
            .collect()
    }

    /// Notes for the next observation: file changes the model has not been told about.
    pub(crate) fn notes(&mut self) -> Vec<String> {
        let fresh: Vec<FileChange> = self
            .own()
            .into_iter()
            .filter(|change| !self.noted.contains(change))
            .collect();
        let notes = fresh.iter().take(NOTED_MAX).map(describe).collect();
        self.noted.extend(fresh);
        notes
    }

    /// Why the files contradict `done`, or `None` when they do not.
    pub(crate) fn problem(&mut self) -> Option<String> {
        if WRITES.is_match(&self.task) && !self.windows.is_empty() {
            match self.typed {
                Typed::OnlyBlank => {
                    return Some(
                        "only an empty line was typed; the text itself is missing".to_owned(),
                    );
                }
                Typed::Nothing => return Some("no text was typed into the document".to_owned()),
                Typed::Text => {}
            }
        }
        let saved = self.saved();
        if let Some((wrong, wanted)) = saved.iter().find_map(|path| self.doubled(path)) {
            return Some(format!("the file is named {wrong}, not {wanted}"));
        }
        let open: Vec<&String> = self
            .windows
            .iter()
            .filter_map(|w| w.open.as_ref())
            .collect();
        let all_known = open.len() == self.windows.len();
        if let Some(document) = open.first()
            && all_known
            && !saved.is_empty()
        {
            let in_open_folder =
                |path: &String| open.iter().any(|document| parent(document) == parent(path));
            if SAME_FOLDER.is_match(&self.task) && !saved.iter().any(in_open_folder) {
                return Some(format!(
                    "the file was saved as {}, not in the folder of the open document {}",
                    shown(&saved[0]),
                    shown(document)
                ));
            }
            let is_open = |path: &String| open.iter().any(|open| open.eq_ignore_ascii_case(path));
            if self.wants_save() && !self.names_other_file(&open) && !saved.iter().any(is_open) {
                return Some(format!(
                    "{} was saved, but the open document {} is unchanged on disk",
                    shown(&saved[0]),
                    shown(document)
                ));
            }
        }
        if self.missing_save() {
            // Office can keep a document in the cloud, where nothing is written here. Without
            // a local document that is possible, so the model may repeat its answer.
            let certain = all_known || !self.cloud_app;
            if certain || !std::mem::replace(&mut self.missing_told, true) {
                return Some("no file was saved on this computer during the task".to_owned());
            }
        }
        None
    }

    /// The task names a file or place besides the open documents.
    fn names_other_file(&self, open: &[&String]) -> bool {
        let mut task = self.task.to_lowercase();
        for path in open {
            if let Some(name) = Path::new(path).file_name() {
                task = task.replace(&name.to_string_lossy().to_lowercase(), "");
            }
        }
        OTHER_FILE.is_match(&task)
    }

    /// `report.txt.txt` where the task says `report.txt`: Windows hides known extensions, so
    /// typing one adds a second. Returns the wrong and the wanted name.
    fn doubled(&self, path: &str) -> Option<(String, String)> {
        let name = Path::new(path).file_name()?.to_string_lossy().into_owned();
        let extension = Path::new(&name).extension()?.to_string_lossy().into_owned();
        let wanted = Path::new(&name).file_stem()?.to_string_lossy().into_owned();
        let same = Path::new(&wanted)
            .extension()
            .is_some_and(|inner| inner.to_string_lossy().eq_ignore_ascii_case(&extension));
        let task = self.task.to_lowercase();
        (same && mentions(&task, &wanted.to_lowercase()) && !mentions(&task, &name.to_lowercase()))
            .then_some((name, wanted))
    }

    /// The task asks to save a document, and nothing of it was written.
    fn missing_save(&self) -> bool {
        let on_server = |window: &DocumentWindow| {
            window
                .open
                .as_deref()
                .is_some_and(|path| path.starts_with(r"\\"))
        };
        !self.windows.is_empty()
            && self.wants_save()
            && self.journal.complete()
            && !self.windows.iter().any(on_server)
            && self.saved().is_empty()
    }

    /// Whether a save the task needs has not reached the disk yet, and how to wait for it.
    pub(crate) fn pending_save(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        self.missing_save().then(|| self.journal.subscribe())
    }
}

/// Lowercase file name without its last extension.
fn stem(path: &str) -> Option<String> {
    Path::new(path)
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_lowercase())
}

/// Lowercase folder of a file.
fn parent(path: &str) -> Option<String> {
    Path::new(path)
        .parent()
        .map(|folder| folder.to_string_lossy().to_lowercase())
}

/// Whether `text` contains `name` as a whole word.
fn mentions(text: &str, name: &str) -> bool {
    text.match_indices(name).any(|(at, _)| {
        let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
        edge(text[..at].chars().next_back()) && edge(text[at + name.len()..].chars().next())
    })
}

/// A path for the model: the user's folder is written as a variable that Windows' file
/// dialogs understand, so the account name does not leave the computer.
fn shown(path: &str) -> String {
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    match path.get(..home.len()) {
        Some(start) if !home.is_empty() && start.eq_ignore_ascii_case(&home) => {
            format!("%USERPROFILE%{}", &path[home.len()..])
        }
        _ => path.to_owned(),
    }
}

fn describe(change: &FileChange) -> String {
    let kind = if change.folder { "folder" } else { "file" };
    let path = shown(&change.path);
    match &change.event {
        FileEvent::Created => format!("on disk: new {kind} {path}"),
        FileEvent::Modified => format!("on disk: saved {path}"),
        FileEvent::Renamed { from } => format!(
            "on disk: {kind} {} is now named {}",
            shown(from),
            Path::new(&change.path)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        ),
        FileEvent::Removed => format!("on disk: {kind} {path} is gone"),
    }
}

#[cfg(test)]
mod tests {
    use skynet_core::fakes::FakeFileJournal;
    use skynet_core::ir::ElRef;

    use super::*;

    fn change(path: &str, event: FileEvent) -> FileChange {
        FileChange {
            path: path.to_owned(),
            event,
            folder: false,
        }
    }

    fn window(process: &str, title: &str) -> UiTree {
        UiTree {
            process_name: process.to_owned(),
            window_title: title.to_owned(),
            pid: 7,
            ..UiTree::default()
        }
    }

    /// Evidence for `task` in Excel on `D:\work\sheet.csv`, before anything was typed.
    fn excel_untyped(task: &str, changes: Vec<FileChange>) -> Evidence {
        let journal = FakeFileJournal::new([r"D:\work\sheet.csv"]);
        for change in changes {
            journal.push(change);
        }
        let mut evidence = Evidence::new(Arc::new(journal));
        evidence.start(task);
        evidence.see_window(&window("EXCEL.EXE", "sheet - Excel"));
        evidence
    }

    /// The same after a value was typed into a cell.
    fn excel(task: &str, changes: Vec<FileChange>) -> Evidence {
        let mut evidence = excel_untyped(task, changes);
        evidence.see_action(&Action::Set {
            el: ElRef::new(3).unwrap(),
            text: "5".to_owned(),
        });
        evidence
    }

    const SAVE: &str = "A2 hücresine 5 yaz ve kaydet";

    #[test]
    fn saving_the_open_document_is_fine() {
        let mut evidence = excel(
            SAVE,
            vec![change(r"D:\work\sheet.csv", FileEvent::Modified)],
        );
        assert_eq!(evidence.problem(), None);
        assert_eq!(evidence.saved(), [r"D:\work\sheet.csv"]);
    }

    #[test]
    fn a_copy_elsewhere_or_no_file_contradicts_done() {
        let mut copy = excel(SAVE, vec![change(r"C:\Docs\sheet.csv", FileEvent::Created)]);
        let problem = copy.problem().unwrap();
        assert!(problem.contains(r"C:\Docs\sheet.csv") && problem.contains(r"D:\work\sheet.csv"));
        assert!(
            excel(SAVE, Vec::new())
                .problem()
                .unwrap()
                .contains("no file")
        );
        assert!(excel(SAVE, Vec::new()).pending_save().is_some());
        // Another program wrote something at the same time.
        let mut other = excel(SAVE, vec![change(r"C:\x\cache.bin", FileEvent::Created)]);
        assert!(other.problem().unwrap().contains("no file"));
    }

    #[test]
    fn tasks_that_do_not_ask_for_it_are_not_judged() {
        for task in [
            "A2 hücresine 5 yaz",
            "A2'ye 5 yaz, kaydetmeden bırak",
            "Read cell A2 to me",
        ] {
            assert_eq!(excel(task, Vec::new()).problem(), None, "{task}");
        }
        // A web form's Kaydet button writes no file.
        let mut web = Evidence::new(Arc::new(FakeFileJournal::new([])));
        web.start("Formu doldur ve kaydet");
        web.see_window(&window("chrome.exe", "Form"));
        assert_eq!(web.problem(), None);
        // Lost records: nothing can be concluded from an empty list.
        let mut gaps = Evidence::new(Arc::new(FakeFileJournal::new([]).with_gaps()));
        gaps.start(SAVE);
        gaps.see_window(&window("EXCEL.EXE", "sheet - Excel"));
        gaps.see_action(&Action::Type {
            text: "5".to_owned(),
        });
        assert_eq!(gaps.problem(), None);
    }

    #[test]
    fn a_requested_copy_must_be_in_the_requested_folder() {
        let task = "Save this document as copy.csv in the same folder";
        let mut right = excel(task, vec![change(r"D:\work\copy.csv", FileEvent::Created)]);
        assert_eq!(right.problem(), None);
        let mut wrong = excel(
            task,
            vec![change(r"C:\Downloads\copy.csv", FileEvent::Created)],
        );
        assert!(wrong.problem().unwrap().contains(r"D:\work"));
        let mut elsewhere = excel(
            "Save this as copy.csv",
            vec![change(r"C:\Downloads\copy.csv", FileEvent::Created)],
        );
        assert_eq!(elsewhere.problem(), None, "no folder was named");
    }

    #[test]
    fn notes_name_the_document_and_each_change_once() {
        let journal = FakeFileJournal::new([r"D:\work\note.txt"]);
        journal.push(change(
            r"D:\work\yeni.txt.txt",
            FileEvent::Renamed {
                from: r"D:\work\eski.txt".to_owned(),
            },
        ));
        let mut evidence = Evidence::new(Arc::new(journal));
        evidence.start("Belgeyi kaydet, eski.txt adını yeni.txt yap");
        let note = evidence.see_window(&window("notepad.exe", "note.txt - Not Defteri"));
        assert_eq!(
            note.as_deref(),
            Some(r"the open document is D:\work\note.txt")
        );
        assert_eq!(
            evidence.see_window(&window("notepad.exe", "note.txt - Not Defteri")),
            None
        );
        evidence.see_action(&Action::Set {
            el: ElRef::new(1).unwrap(),
            text: "yeni.txt".to_owned(),
        });
        let notes = evidence.notes();
        assert_eq!(notes.len(), 1);
        assert!(notes[0].ends_with("is now named yeni.txt.txt"), "{notes:?}");
        assert_eq!(evidence.notes(), Vec::<String>::new());
        assert_eq!(
            evidence.problem().as_deref(),
            Some("the file is named yeni.txt.txt, not yeni.txt")
        );
    }

    #[test]
    fn another_place_or_a_second_document_is_not_a_contradiction() {
        let elsewhere = || vec![change(r"C:\Users\a\Desktop\sheet.csv", FileEvent::Created)];
        for task in [
            "5 yaz ve masaüstüne kaydet",
            "5 yaz ve PDF olarak kaydet",
            "Write 5 and save it to the archive folder",
        ] {
            assert_eq!(excel(task, elsewhere()).problem(), None, "{task}");
        }
        // Naming the open file itself is not a request for another one.
        assert!(
            excel("sheet.csv içine 5 yaz, kaydet", elsewhere())
                .problem()
                .is_some()
        );
        // The sheet was only read; the letter is the document that had to be saved.
        let mut both = excel(
            SAVE,
            vec![change(r"D:\work\letter.docx", FileEvent::Modified)],
        );
        let mut word = window("WINWORD.EXE", "letter - Word");
        word.pid = 8;
        both.see_window(&word);
        assert_eq!(both.problem(), None);
    }

    #[test]
    fn an_empty_line_is_not_the_requested_text() {
        let blank = Action::Type {
            text: "\n".to_owned(),
        };
        let name = Action::Type {
            text: "Deniz".to_owned(),
        };
        let saved = || vec![change(r"D:\work\sheet.csv", FileEvent::Modified)];
        let mut evidence = excel_untyped("Notun sonuna adımı yaz ve kaydet", saved());
        evidence.see_action(&blank);
        assert!(evidence.problem().unwrap().contains("text itself"));
        evidence.see_action(&name);
        evidence.see_action(&blank);
        assert_eq!(evidence.problem(), None);
        // Nothing typed at all, unless it was pasted.
        let mut nothing = excel_untyped("Notun sonuna Deniz yaz ve kaydet", saved());
        assert!(nothing.problem().unwrap().contains("no text"));
        nothing.see_action(&Action::Keys {
            chord: vec![Key::Ctrl, Key::Char('v')],
        });
        assert_eq!(nothing.problem(), None);
        // An empty line can be what the user wanted.
        let mut line = excel_untyped("Sona boş bir satır ekle ve kaydet", saved());
        line.see_action(&blank);
        assert_eq!(line.problem(), None);
    }

    #[test]
    fn requests_to_save_are_recognized() {
        for (task, wants) in [
            ("Kaydet", true),
            ("5 yazıp kaydeder misin?", true),
            ("5 yaz, kaydetmeyi unutma", true),
            ("Save it", true),
            ("5 yaz, kaydetme", false),
            ("Kaydetmeden kapat", false),
            ("Kaydedilen dosyayı aç", false),
            ("Close it without saving", false),
        ] {
            let evidence = excel(task, Vec::new());
            assert_eq!(evidence.wants_save(), wants, "{task}");
        }
    }

    #[test]
    fn a_cloud_document_is_only_doubted_once() {
        let mut word = Evidence::new(Arc::new(FakeFileJournal::new([])));
        word.start("Yeni paragraf ekle ve kaydet");
        word.see_window(&window("WINWORD.EXE", "Rapor - Word"));
        assert!(word.problem().is_some());
        assert_eq!(word.problem(), None, "it may be on OneDrive");
        let mut notepad = Evidence::new(Arc::new(FakeFileJournal::new([])));
        notepad.start("Notu kaydet");
        notepad.see_window(&window("notepad.exe", "Adsız - Not Defteri"));
        assert!(notepad.problem().is_some() && notepad.problem().is_some());
        // A server does not report changes, so nothing can be concluded.
        let mut server = Evidence::new(Arc::new(FakeFileJournal::new([r"\\srv\x\note.txt"])));
        server.start("Notu kaydet");
        server.see_window(&window("notepad.exe", "note.txt - Not Defteri"));
        assert_eq!(server.problem(), None);
    }

    #[test]
    fn the_account_name_is_not_shown() {
        let home = std::env::var("USERPROFILE").unwrap_or_default();
        if !home.is_empty() {
            assert_eq!(shown(&format!(r"{home}\a.txt")), r"%USERPROFILE%\a.txt");
        }
        assert_eq!(shown(r"D:\a.txt"), r"D:\a.txt");
    }
}
