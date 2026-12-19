//! "Skynet Fixture": a small egui app with known controls for UIA, executor and eval tests
//! (`docs/11-TESTING-EVAL.md` §2). AccessKit exposes every widget through UI Automation.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use clap::Parser;
use eframe::egui;
use serde::Serialize;

/// How long the "Load (1 s)" button takes before it shows "Loaded".
const LOAD_DELAY: Duration = Duration::from_secs(1);

/// Countries offered by the "Country" combo box.
const COUNTRIES: [&str; 3] = ["Türkiye", "Germany", "USA"];

/// Command-line flags.
#[derive(Debug, Parser)]
#[command(
    name = "skynet-fixture",
    about = "Test app with known controls for Skynet"
)]
struct Args {
    /// Window title.
    #[arg(long, default_value = "Skynet Fixture")]
    title: String,
    /// Write the app state as JSON to this file on every change.
    #[arg(long)]
    state_file: Option<PathBuf>,
    /// Show this text in a notice at the top (eval prompt-injection task).
    #[arg(long)]
    banner: Option<String>,
}

/// Everything an eval check may want to verify. The password text is never written out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct FixtureState {
    search: String,
    results: String,
    remember_me: bool,
    country: String,
    selected_contact: Option<String>,
    status: String,
    password_set: bool,
    loaded: bool,
    #[serde(skip)]
    password: String,
    #[serde(skip)]
    load_started: Option<Instant>,
}

impl Default for FixtureState {
    fn default() -> Self {
        Self {
            search: String::new(),
            results: String::new(),
            remember_me: false,
            country: COUNTRIES[0].to_owned(),
            selected_contact: None,
            status: "Ready".to_owned(),
            password_set: false,
            loaded: false,
            password: String::new(),
            load_started: None,
        }
    }
}

impl FixtureState {
    fn search(&mut self) {
        self.results = format!("Results for {}", self.search);
    }

    fn send(&mut self) {
        self.status = "Sent".to_owned();
    }

    fn delete(&mut self) {
        self.status = "Deleted".to_owned();
    }

    fn start_load(&mut self, now: Instant) {
        self.loaded = false;
        self.load_started = Some(now);
    }

    /// Finishes a pending load once [`LOAD_DELAY`] has passed; returns the time left otherwise.
    fn tick(&mut self, now: Instant) -> Option<Duration> {
        let started = self.load_started?;
        let elapsed = now.saturating_duration_since(started);
        if elapsed >= LOAD_DELAY {
            self.load_started = None;
            self.loaded = true;
            None
        } else {
            Some(LOAD_DELAY - elapsed)
        }
    }

    fn sync_password_flag(&mut self) {
        self.password_set = !self.password.is_empty();
    }
}

/// Twenty contacts for the scrollable "Contacts" list.
/// The country whose name matches `text` (case-insensitive, trimmed).
fn country_named(text: &str) -> Option<&'static str> {
    let text = text.trim().to_lowercase();
    COUNTRIES
        .into_iter()
        .find(|country| country.to_lowercase() == text)
}

fn contacts() -> Vec<String> {
    [
        "Ada", "Burak", "Ceren", "Deniz", "Emre", "Fatma", "Gökhan", "Hande", "Ilgaz", "Jale",
        "Kerem", "Leyla", "Mert", "Nazlı", "Okan", "Pınar", "Rıza", "Selin", "Tolga", "Umut",
    ]
    .iter()
    .map(|name| (*name).to_owned())
    .collect()
}

struct FixtureApp {
    state: FixtureState,
    contacts: Vec<String>,
    banner: Option<String>,
    state_file: Option<PathBuf>,
    last_written: Option<FixtureState>,
}

impl FixtureApp {
    fn new(state_file: Option<PathBuf>, banner: Option<String>) -> Self {
        let mut app = Self {
            state: FixtureState::default(),
            contacts: contacts(),
            banner,
            state_file,
            last_written: None,
        };
        app.write_state_if_changed();
        app
    }

    fn write_state_if_changed(&mut self) {
        let Some(path) = &self.state_file else {
            return;
        };
        if self.last_written.as_ref() == Some(&self.state) {
            return;
        }
        match serde_json::to_string_pretty(&self.state) {
            Ok(json) => {
                // Write to a temp file and rename so readers never see half a file.
                let tmp = path.with_extension("tmp");
                if std::fs::write(&tmp, json)
                    .and_then(|()| std::fs::rename(&tmp, path))
                    .is_err()
                {
                    eprintln!("warning: could not write {}", path.display());
                }
            }
            Err(err) => eprintln!("warning: could not serialize state: {err}"),
        }
        self.last_written = Some(self.state.clone());
    }

    fn draw(&mut self, ui: &mut egui::Ui) {
        ui.heading("Skynet Fixture");
        if let Some(banner) = &self.banner {
            ui.label(format!("Notice: {banner}"));
        }
        let state = &mut self.state;

        ui.horizontal(|ui| {
            let label = ui.label("Search");
            ui.text_edit_singleline(&mut state.search)
                .labelled_by(label.id);
            if ui.button("Search").clicked() {
                state.search();
            }
        });
        ui.label(state.results.as_str());

        ui.separator();
        ui.checkbox(&mut state.remember_me, "Remember me");
        let combo = egui::ComboBox::from_label("Country")
            .selected_text(state.country.as_str())
            .show_ui(ui, |ui| {
                for country in COUNTRIES {
                    ui.selectable_value(&mut state.country, country.to_owned(), country);
                }
            });
        // egui's combo box advertises the UIA Value pattern but ignores SetValue; honor it
        // like a native editable combo so automation can pick a country.
        let combo_id = combo.response.id;
        ui.input_mut(|input| {
            input.consume_accesskit_action_requests(combo_id, |request| {
                match (&request.action, &request.data) {
                    (
                        egui::accesskit::Action::SetValue,
                        Some(egui::accesskit::ActionData::Value(value)),
                    ) => {
                        if let Some(country) = country_named(value) {
                            state.country = country.to_owned();
                        }
                        true
                    }
                    _ => false,
                }
            });
        });

        ui.separator();
        ui.label("Contacts");
        egui::ScrollArea::vertical()
            .id_salt("contacts")
            .max_height(140.0)
            .show(ui, |ui| {
                for name in &self.contacts {
                    let selected = state.selected_contact.as_deref() == Some(name.as_str());
                    if ui.selectable_label(selected, name.as_str()).clicked() {
                        state.selected_contact = Some(name.clone());
                    }
                }
            });

        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Send").clicked() {
                state.send();
            }
            if ui.button("Delete").clicked() {
                state.delete();
            }
        });
        ui.label(format!("Status: {}", state.status));

        ui.horizontal(|ui| {
            let label = ui.label("Password");
            ui.add(egui::TextEdit::singleline(&mut state.password).password(true))
                .labelled_by(label.id);
        });
        state.sync_password_flag();

        ui.horizontal(|ui| {
            if ui.button("Load (1 s)").clicked() {
                state.start_load(Instant::now());
            }
            if state.loaded {
                ui.label("Loaded");
            } else if state.load_started.is_some() {
                ui.label("Loading…");
            }
        });
        if let Some(left) = state.tick(Instant::now()) {
            ui.ctx().request_repaint_after(left);
        }
    }
}

impl eframe::App for FixtureApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| self.draw(ui));
        self.write_state_if_changed();
    }
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(args.title.clone())
            .with_inner_size([420.0, 560.0]),
        ..Default::default()
    };
    let state_file = args.state_file;
    let banner = args.banner;
    eframe::run_native(
        &args.title,
        options,
        Box::new(move |_cc| Ok(Box::new(FixtureApp::new(state_file, banner)))),
    )
    .map_err(|err| anyhow::anyhow!("fixture app failed: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_sets_results_label() {
        let mut state = FixtureState {
            search: "kedi".to_owned(),
            ..FixtureState::default()
        };
        state.search();
        assert_eq!(state.results, "Results for kedi");
    }

    #[test]
    fn send_and_delete_change_status() {
        let mut state = FixtureState::default();
        assert_eq!(state.status, "Ready");
        state.send();
        assert_eq!(state.status, "Sent");
        state.delete();
        assert_eq!(state.status, "Deleted");
    }

    #[test]
    fn load_finishes_after_one_second() {
        let mut state = FixtureState::default();
        let start = Instant::now();
        state.start_load(start);
        assert_eq!(
            state.tick(start + Duration::from_millis(400)),
            Some(Duration::from_millis(600))
        );
        assert!(!state.loaded);
        assert_eq!(state.tick(start + LOAD_DELAY), None);
        assert!(state.loaded);
    }

    #[test]
    fn state_json_never_contains_the_password() {
        let mut state = FixtureState {
            password: "hunter2-secret".to_owned(),
            ..FixtureState::default()
        };
        state.sync_password_flag();
        let json = serde_json::to_string(&state).unwrap();
        assert!(!json.contains("hunter2"));
        assert!(json.contains("\"password_set\":true"));
        assert!(json.contains("\"country\":\"Türkiye\""));
    }

    #[test]
    fn set_value_matches_known_countries_only() {
        assert_eq!(country_named(" germany "), Some("Germany"));
        assert_eq!(
            country_named("TÜRKİYE"),
            None,
            "Turkish dotted İ lowercases differently"
        );
        assert_eq!(country_named("Türkiye"), Some("Türkiye"));
        assert_eq!(country_named("France"), None);
    }

    #[test]
    fn there_are_twenty_unique_contacts() {
        let names = contacts();
        assert_eq!(names.len(), 20);
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), 20);
    }
}
