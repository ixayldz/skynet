//! One local lookup per explicit key press while this view has focus.
use super::translate;
use eframe::egui::{self, Ui};
use skynet_core::{config::Config, paths::Paths, redact::find_secrets};
use std::sync::mpsc;
use windows::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetPhysicalCursorPos};

#[derive(Default)]
pub(super) struct Lens {
    pending: Option<mpsc::Receiver<Option<String>>>,
    result: Option<String>,
}

impl Lens {
    pub(super) fn closed(&mut self, ui: &mut Ui, tr: bool) -> bool {
        let t = translate(tr);
        ui.heading(t("What is this?", "Bu ne?"));
        ui.label(t(
            "Keep Skynet focused. Point at a control without clicking and press F8. Local only.",
            "Skynet odakta kalsın. Tıklamadan bir denetimin üzerine gelin ve F8'e basın. Yalnızca yerel.",
        ));
        if ui.button(t("Back", "Geri")).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape))
        {
            return true;
        }
        let unavailable = t(
            "Cannot identify this control safely.",
            "Bu denetim güvenle tanımlanamadı.",
        );
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    ui.spinner();
                    return false;
                }
                answer => {
                    self.result = Some(answer.ok().flatten().unwrap_or_else(|| unavailable.into()));
                    self.pending = None;
                }
            }
        }
        if ui.input(|i| {
            i.focused
                && i.events.iter().any(|event| {
                    matches!(
                        event,
                        egui::Event::Key {
                            key: egui::Key::F8,
                            pressed: true,
                            repeat: false,
                            ..
                        }
                    )
                })
        }) {
            let mut point = POINT::default();
            self.result = Some(unavailable.into());
            // SAFETY: Windows writes only to this initialized, writable point.
            if unsafe { GetPhysicalCursorPos(&mut point) }.is_ok() {
                let (tx, rx) = mpsc::channel();
                let ctx = ui.ctx().clone();
                self.pending = Some(rx);
                self.result = None;
                let _ = std::thread::Builder::new().spawn(move || {
                    let _ = tx.send(lookup(point, tr));
                    ctx.request_repaint();
                });
                ui.spinner();
            }
        }
        if let Some(result) = &self.result {
            ui.label(result);
        }
        false
    }
}

fn lookup(point: POINT, tr: bool) -> Option<String> {
    let config = Config::load(&Paths::discover().ok()?).ok()?;
    if config.perception.private_mode {
        return Some(
            translate(tr)("Unavailable in private mode.", "Gizli modda kullanılamaz.").into(),
        );
    }
    let (role, name, enabled) = skynet_uia::Uia::spawn().ok()?.inspect(point.x, point.y)?;
    describe(role, &name, enabled, tr)
}

fn describe(role: &str, name: &str, enabled: bool, tr: bool) -> Option<String> {
    let t = translate(tr);
    let help = match role {
        "button" => t("Button · Runs a command.", "Düğme · Bir komut çalıştırır."),
        "splitbutton" => t(
            "Split button · The arrow shows other commands.",
            "Bölünmüş düğme · Ok diğer komutları gösterir.",
        ),
        "checkbox" => t(
            "Checkbox · Turns an option on or off.",
            "Onay kutusu · Bir seçeneği açar veya kapatır.",
        ),
        "radiobutton" => t(
            "Radio button · Selects one option in a group.",
            "Seçenek düğmesi · Gruptan tek seçenek seçer.",
        ),
        "menuitem" => t(
            "Menu item · Runs a command or opens a submenu.",
            "Menü öğesi · Komut çalıştırır veya alt menü açar.",
        ),
        "tabitem" => t(
            "Tab · Switches the visible page.",
            "Sekme · Görünen sayfayı değiştirir.",
        ),
        "hyperlink" => t("Link · Opens a destination.", "Bağlantı · Hedefi açar."),
        "scrollbar" => t(
            "Scroll bar · Moves through the content.",
            "Kaydırma çubuğu · İçerikte gezinir.",
        ),
        _ => return None,
    };
    let state = if enabled {
        ""
    } else {
        t(" Currently disabled.", " Şu anda devre dışı.")
    };
    let name = name.trim();
    let label = if name.is_empty()
        || name.len() > 120
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || " -_…().".contains(c))
        || !find_secrets(name).is_empty()
    {
        String::new()
    } else {
        format!("{} «{name}»\n", t("Label", "Etiket"))
    };
    let meaning = if !label.is_empty() && matches!(role, "button" | "splitbutton" | "menuitem") {
        match name
            .trim_end_matches(['.', '…'])
            .trim()
            .replace('İ', "i")
            .to_lowercase()
            .as_str()
        {
            "kaydet" | "save" => t(
                " Usually saves your changes to the current file.",
                " Genellikle değişiklikleri açık dosyaya kaydeder.",
            ),
            "farklı kaydet" | "save as" => t(
                " Usually lets you choose a file name and location.",
                " Genellikle dosyanın adını ve konumunu seçmenizi sağlar.",
            ),
            "sil" | "delete" | "remove" | "kaldır" => t(
                " May remove the selection. This may be permanent.",
                " Seçili öğeyi kaldırabilir. İşlem kalıcı olabilir.",
            ),
            "gönder" | "send" | "paylaş" | "share" => t(
                " May share content with others. Check recipients and attachments.",
                " İçeriği başkalarıyla paylaşabilir. Alıcıları ve ekleri kontrol edin.",
            ),
            "yapıştır" | "paste" => t(
                " Usually inserts the clipboard contents here.",
                " Genellikle panodaki içeriği buraya ekler.",
            ),
            "geri al" | "undo" => t(
                " Usually reverses the most recent change.",
                " Genellikle son değişikliği geri alır.",
            ),
            "bul" | "find" | "ara" | "search" => t(
                " Usually searches the current view or document.",
                " Genellikle açık sayfada veya belgede arama yapar.",
            ),
            "yazdır" | "print" => t(
                " May send the document to a printer.",
                " Belgeyi yazıcıya gönderebilir.",
            ),
            _ => "",
        }
    } else {
        ""
    };
    Some(format!("{label}{help}{meaning}{state}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hints_are_local_and_only_for_known_commands() {
        assert!(
            describe("menuitem", "Farklı Kaydet…", true, true)
                .unwrap()
                .contains("konumunu")
        );
        assert!(
            describe("button", "Send", true, false)
                .unwrap()
                .contains("recipients")
        );
        for (role, label) in [("button", "Send settings"), ("checkbox", "Send")] {
            assert!(
                !describe(role, label, true, false)
                    .unwrap()
                    .contains("recipients")
            );
        }
    }

    #[test]
    fn localizes_and_isolates_control_labels() {
        let answer = describe("button", "Kaydet", false, true).unwrap();
        assert!(answer.contains("«Kaydet»") && answer.contains("devre dışı"));
        assert!(describe("edit", "hidden", true, false).is_none());
        for label in ["hidden\nreview", "hidden@example.org", "hidden\u{202e}"] {
            assert!(
                !describe("button", label, true, false)
                    .unwrap()
                    .contains("hidden")
            );
        }
    }
}
