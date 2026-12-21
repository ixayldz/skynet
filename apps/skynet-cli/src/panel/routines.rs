use eframe::egui::{self, Ui};
use skynet_desktop::{Desktop, RecipeDraft, RecipeEntry};

#[derive(Default)]
pub(super) struct Editor {
    entries: Option<Vec<RecipeEntry>>,
    draft: Option<RecipeDraft>,
    manage: Option<(String, bool, String)>,
    notice: String,
}

impl Editor {
    pub(super) fn show(&mut self, ui: &mut Ui, desktop: &mut Desktop, tr: bool) {
        let t = |en: &'static str, tur: &'static str| if tr { tur } else { en };
        let error = t(
            "Cannot update. Check the name and reload if files changed.",
            "Güncellenemedi. Adı kontrol edin ve dosyalar değiştiyse yenileyin.",
        );
        if !self.notice.is_empty() {
            ui.label(&self.notice);
        }
        if let Some(draft) = &mut self.draft {
            let ready = edit(ui, draft, tr);
            let mut close = false;
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(ready, egui::Button::new(t("Save", "Kaydet")))
                    .clicked()
                {
                    if desktop.save_recipe(draft).is_ok() {
                        self.entries = None;
                        self.notice = t(
                            "Saved. Replay trust reset.",
                            "Kaydedildi. Güven sıfırlandı.",
                        )
                        .into();
                        close = true;
                    } else {
                        self.notice = error.into();
                    }
                }
                if ui.button(t("Cancel", "İptal")).clicked() {
                    close = true;
                    self.notice.clear();
                }
            });
            if close {
                self.draft = None;
            }
            return;
        }
        if let Some((id, enabled, name)) = &mut self.manage {
            ui.heading(id.as_str());
            ui.text_edit_singleline(name);
            let mut action = None;
            ui.horizontal_wrapped(|ui| {
                if ui.button(t("Rename", "Yeniden adlandır")).clicked() {
                    action = Some("rename");
                }
                if ui
                    .button(if *enabled {
                        t("Disable", "Devre dışı bırak")
                    } else {
                        t("Enable", "Etkinleştir")
                    })
                    .clicked()
                {
                    action = Some("toggle");
                }
                if ui.button(t("Cancel", "İptal")).clicked() {
                    action = Some("");
                }
            });
            ui.label(t(
                "To permanently delete, type the original name above.",
                "Kalıcı olarak silmek için yukarıya özgün adı yazın.",
            ));
            if ui
                .add_enabled(
                    name == id,
                    egui::Button::new(t("Delete permanently", "Kalıcı olarak sil")),
                )
                .clicked()
            {
                action = Some("delete");
            }
            if let Some(a) = action {
                if a.is_empty() || desktop.update_recipe(id, *enabled, a, name).is_ok() {
                    self.entries = None;
                    self.manage = None;
                    self.notice.clear();
                } else {
                    self.notice = error.into();
                }
            }
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button(t("+ New task", "+ Yeni görev")).clicked() {
                self.draft = Some(RecipeDraft::default());
                self.notice.clear();
            }
            if ui.button(t("Refresh", "Yenile")).clicked() {
                self.entries = None;
                self.notice.clear();
            }
        });
        if self.entries.is_none() {
            self.entries = desktop.list_recipes().ok();
            if self.entries.is_none() {
                self.notice = t("Cannot read recipes.", "Tarifler okunamadı.").into();
                self.entries = Some(vec![]);
            }
        }
        for r in self.entries.iter().flatten() {
            ui.separator();
            ui.horizontal_wrapped(|ui|{
                ui.strong(&r.id);
                ui.weak(if r.enabled {t("Enabled","Etkin")}else{t("Disabled","Devre dışı")});
                if ui.button(t("Edit steps","Adımları düzenle")).clicked(){
                    self.draft=desktop.edit_recipe(&r.id,r.enabled).ok();
                    self.notice=if self.draft.is_none(){t("Only simple navigation recipes are editable. Other recipes can still be managed.","Yalnızca basit gezinme tarifleri düzenlenebilir. Diğer tarifleri yönetebilirsiniz.").into()}else{String::new()};
                }
                if ui.button(t("Manage","Yönet")).clicked(){self.notice.clear();self.manage=Some((r.id.clone(),r.enabled,String::new()));}
            });
        }
    }
}

fn edit(ui: &mut Ui, draft: &mut RecipeDraft, tr: bool) -> bool {
    let t = |en: &'static str, tur: &'static str| if tr { tur } else { en };
    let existing = draft.existing();
    let r = &mut draft.recipe;
    ui.label(t("Navigation only. Never enter credentials. New tasks start disabled. Saving resets trust.","Yalnızca gezinme. Kimlik bilgisi girmeyin. Yeni görevler devre dışı başlar. Kaydetmek güveni sıfırlar."));
    ui.label(t("Name", "Ad"));
    ui.add_enabled(!existing, egui::TextEdit::singleline(&mut r.id));
    ui.label(t("Application (notepad.exe)", "Uygulama (notepad.exe)"));
    ui.text_edit_singleline(&mut r.app);
    ui.label(t("Spoken request", "Sesli istek"));
    ui.add(
        egui::TextEdit::singleline(&mut r.utterance_examples[0])
            .hint_text(t("Focus the search box", "Arama kutusuna odaklan")),
    );
    ui.label(t(
        "Use the UI Automation type and either the element name or AutomationId.",
        "UI Automation türünü ve öğenin adını veya AutomationId değerini girin.",
    ));
    let mut change = None;
    let count = r.steps.len();
    for (i, s) in r.steps.iter_mut().enumerate() {
        ui.group(|ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!("#{}", i + 1));
                if i > 0 && ui.button("↑").clicked() {
                    change = Some((i, i - 1));
                }
                if i + 1 < count && ui.button("↓").clicked() {
                    change = Some((i, i + 1));
                }
                if ui.button(t("Remove", "Kaldır")).clicked() {
                    change = Some((i, i));
                }
            });
            ui.horizontal_wrapped(|ui| {
                for (verb, label) in [
                    ("focus", t("Focus", "Odaklan")),
                    ("expand", t("Expand", "Genişlet")),
                    ("collapse", t("Collapse", "Daralt")),
                    ("select", t("Select", "Seç")),
                ] {
                    ui.selectable_value(
                        &mut s.action_template,
                        format!("{verb} {{target}}"),
                        label,
                    );
                }
            });
            if let Some(target) = &mut s.target {
                selector(ui, target, tr);
            }
            let mut check = s.expect.is_some();
            if ui
                .checkbox(
                    &mut check,
                    t(
                        "Verify an element after this step",
                        "Adımdan sonra bir öğeyi doğrula",
                    ),
                )
                .changed()
            {
                s.expect = if check {
                    RecipeDraft::step().target
                } else {
                    None
                };
            }
            if let Some(expected) = &mut s.expect {
                ui.label(t(
                    "Element expected after the action",
                    "Eylemden sonra beklenen öğe",
                ));
                selector(ui, expected, tr);
            }
        });
    }
    if let Some((i, j)) = change {
        if i == j {
            r.steps.remove(i);
        } else {
            r.steps.swap(i, j);
        }
    }
    if count < 64 && ui.button(t("+ Add step", "+ Adım ekle")).clicked() {
        r.steps.push(RecipeDraft::step());
    }
    ui.separator();
    if let Some(message) = draft.validation_message(tr) {
        ui.colored_label(ui.visuals().warn_fg_color, message);
        return false;
    }
    let steps = &draft.recipe.steps;
    let total = steps.len();
    let checks = steps.iter().filter(|s| s.expect.is_some()).count();
    ui.strong(if tr {
        format!("Kaydetmeye hazır · {total} adım · {checks} öğe kontrolü")
    } else {
        format!("Ready to save · Steps {total} · Element checks {checks}")
    });
    if checks < total {
        let missing = steps
            .iter()
            .enumerate()
            .filter(|(_, s)| s.expect.is_none())
            .map(|(i, _)| (i + 1).to_string())
            .collect::<Vec<_>>()
            .join(", ");
        ui.label(format!(
            "{} · {missing}",
            t(
                "Steps without an expected element",
                "Beklenen öğesi olmayan adımlar"
            )
        ));
    }
    ui.weak(t(
        "This review does not run the steps.",
        "Bu inceleme adımları çalıştırmaz.",
    ));
    true
}

fn selector(ui: &mut Ui, s: &mut skynet_brain::ElementSelector, tr: bool) {
    ui.horizontal_wrapped(|ui| {
        for (value, hint) in [
            (
                &mut s.control_type,
                if tr { "Tür (edit)" } else { "Type (edit)" },
            ),
            (&mut s.name, if tr { "Öğe adı" } else { "Element name" }),
            (&mut s.automation_id, "AutomationId"),
        ] {
            ui.add(
                egui::TextEdit::singleline(value)
                    .desired_width(135.0)
                    .hint_text(hint),
            );
        }
    });
    if !s.path_hint.is_empty() {
        ui.weak(s.path_hint.join(" › "));
    }
}
