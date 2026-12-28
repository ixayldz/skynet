use super::*;
use skynet_core::secrets::MemoryStore;

#[test]
fn navigation_feedback_identifies_checks_without_echoing_input() {
    let mut draft = RecipeDraft::default();
    draft.recipe.id = "Arama".into();
    draft.recipe.app = "explorer.exe".into();
    draft.recipe.utterance_examples[0] = "Aramaya odaklan".into();
    draft.recipe.steps[0].target.as_mut().unwrap().name = "Ara".into();
    draft.recipe.steps.push(draft.recipe.steps[0].clone());
    draft.recipe.steps[1].expect = RecipeDraft::step().target;
    let check = draft.recipe.steps[1].expect.as_mut().unwrap();
    check.name = "password=private".into();
    for (tr, prefix) in [
        (false, "Step 2 · Enter the expected"),
        (true, "Adım 2 · Beklenen"),
    ] {
        let feedback = draft.validation_message(tr).unwrap();
        assert!(feedback.starts_with(prefix));
        assert!(!feedback.contains("private"));
    }
    draft.recipe.steps[1].expect.as_mut().unwrap().name = "Sonuçlar".into();
    assert!(draft.valid());
    draft.recipe.steps[1].action_template = "focus e2".into();
    assert!(!draft.valid());
}

#[test]
fn navigation_drafts_validate_and_detect_stale_edits() {
    let (_temp, mut desktop) = fixture();
    let mut draft = RecipeDraft::default();
    draft.recipe.id = "demo".into();
    draft.recipe.app = "notepad.exe".into();
    draft.recipe.utterance_examples[0] = "focus editor".into();
    draft.recipe.success_count = 8;
    assert!(!draft.valid());
    draft.recipe.steps[0].target.as_mut().unwrap().name = "Editor".into();
    desktop.save_recipe(&draft).unwrap();
    assert!(desktop.save_recipe(&draft).is_err());
    let mut edit = desktop.edit_recipe("demo", false).unwrap();
    assert_eq!(edit.recipe.success_count, 0);
    edit.recipe.steps[0].action_template = "keys Win+R".into();
    assert!(desktop.save_recipe(&edit).is_err());
    edit.recipe.steps[0].action_template = "select e1".into();
    assert!(!edit.valid());
    edit.recipe.steps[0].action_template = "select {target}".into();
    edit.recipe.steps[0].expect = RecipeDraft::step().target;
    assert!(!edit.valid());
    edit.recipe.steps[0].expect = None;
    edit.recipe.utterance_examples[0] = "password=redacted".into();
    assert!(!edit.valid());
    edit.recipe.utterance_examples[0] = "select editor".into();
    desktop.save_recipe(&edit).unwrap();
    assert!(desktop.save_recipe(&edit).is_err());
}

#[test]
fn audio_probe_requires_saved_selection_and_approved_endpoint() {
    let (_temp, d) = fixture();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    for (role, provider) in [
        ("planner", "windows"),
        ("tts", "openai:unsaved"),
        ("stt", "windows"),
    ] {
        assert_eq!(runtime.block_on(d.test_audio(role, provider)), Err(INVALID));
    }
    assert!(
        models::validate_audio("openai-compatible:whisper-1@https://api.openai.com/v1").is_ok()
    );
    for url in [
        "https://api.openai.com.example.org/v1",
        "https://other.example/v1",
        "http://localhost:8080",
    ] {
        assert!(models::validate_audio(&format!("openai-compatible:whisper-1@{url}")).is_err());
    }
}

#[test]
fn policy_edits_require_confirmation_and_preserve_prior_safety() {
    let (_temp, d) = fixture();
    let path = d.paths.policy_file();
    let original = d.get_policy().unwrap();
    let base = original.text.clone();
    let edited = format!(
        "{}\n[[rule]]\nid='extra'\nverdict='deny'\nreason='blocked'\n",
        base.replace("threshold = 0.7", "threshold = 0.5")
    );
    assert!(d.save_policy(original, &edited, false).is_err());
    for bad in [
        base.replace("0.7", "0.9"),
        base.replace("0.7", "nan"),
        base.replace("timeout_s = 10", "timeout_s = 30"),
        base.replace("send|", ""),
        edited.replace("'deny'", "'allow'"),
        format!("{base}\n# sk-exampleonly123"),
        " ".repeat(65537),
        "threshold = [".to_owned(),
        String::new(),
    ] {
        assert!(d.save_policy(d.get_policy().unwrap(), &bad, true).is_err());
    }
    assert!(!path.exists());
    let stale = d.get_policy().unwrap();
    d.save_policy(d.get_policy().unwrap(), &edited, true)
        .unwrap();
    assert!(d.save_policy(stale, &base, true).is_err());
    let fresh = d.get_policy().unwrap();
    assert_eq!(fresh.text, edited);
    d.save_policy(fresh, &format!("{edited}\n"), true).unwrap();
    fs::write(&path, format!("{base}\n# sk-exampleonly123")).unwrap();
    assert!(d.get_policy().is_err());
}

#[cfg(unix)]
#[test]
fn policy_symlinks_are_rejected() {
    let (_temp, d) = fixture();
    let original = d.get_policy().unwrap();
    let path = d.paths.policy_file();
    let target = path.with_extension("other");
    fs::write(&target, &original.text).unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    assert!(d.get_policy().is_err());
    assert!(d.save_policy(original, "", true).is_err());
}

#[test]
fn recipe_management_checks_identity_and_never_overwrites() {
    let (_temp, mut d) = fixture();
    let dir = d.paths.recipes_dir();
    fs::create_dir_all(&dir).unwrap();
    let text = "id='demo'\napp='test'\ncreated='today'\nsteps=[]\nutterance_examples=[]";
    fs::write(dir.join("demo.toml"), text).unwrap();
    fs::write(dir.join("other.toml"), text).unwrap();
    assert_eq!(d.list_recipes().unwrap().len(), 1);
    assert!(d.update_recipe("other", true, "delete", "").is_err());
    for bad in ["../bad", "NUL", "com1", "bad:stream", "other", ""] {
        assert!(d.update_recipe("demo", true, "rename", bad).is_err());
    }
    d.update_recipe("demo", true, "toggle", "").unwrap();
    assert!(!dir.join("demo.toml").exists());
    assert!(!d.list_recipes().unwrap()[0].enabled);
    fs::write(dir.join("demo.toml"), text).unwrap();
    assert!(d.update_recipe("demo", false, "toggle", "").is_err());
    d.update_recipe("demo", false, "rename", "Çalış").unwrap();
    d.update_recipe("Çalış", false, "toggle", "").unwrap();
    d.update_recipe("Çalış", true, "delete", "").unwrap();
    assert_eq!(d.list_recipes().unwrap()[0].id, "demo");
}
#[test]
fn endpoint_credentials_are_rejected() {
    for url in [
        "https://user:pass@example.invalid",
        "https://example.invalid?key=value",
    ] {
        assert!(validate_text(url).is_err());
    }
}
#[test]
fn advanced_settings_keep_credentials_separate_and_require_confirmation() {
    let (_temp, d) = fixture();
    let paths = d.local_paths();
    assert_eq!(paths.logs, d.paths.logs_dir());
    assert_eq!(paths.policy, d.paths.policy_file());
    let token = "0123456789abcdef";
    d.save_mcp_token(token, true).unwrap();
    assert!(d.save_mcp_token("fedcba9876543210", false).is_err());
    for invalid in [
        "",
        "0123456789abcde",
        "0123456789abcdef ",
        "0123456789abcdef\n",
    ] {
        assert_eq!(d.save_mcp_token(invalid, true), Err(INVALID));
    }
    assert_eq!(d.store.get("mcp").unwrap().as_deref(), Some(token));
    let snapshot = serde_json::to_string(&d.get_settings().unwrap()).unwrap();
    assert!(!snapshot.contains(token));
    assert!(!d.paths.config_file().exists());
}

fn fixture() -> (tempfile::TempDir, Desktop<MemoryStore>) {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::with_home(temp.path());
    paths.ensure_dirs().unwrap();
    (
        temp,
        Desktop {
            paths,
            store: MemoryStore::new(),
            catalog: Catalog::builtin(),
            live: Default::default(),
        },
    )
}

#[test]
fn live_choices_are_bound_to_their_catalog_region() {
    let (_temp, mut d) = fixture();
    let v = d.catalog.vendor("ollama").unwrap();
    assert!(v.models.is_empty());
    assert!(d.provider("ollama:demo:8b").is_err());
    let ids = [
        "demo:8b",
        "demo:8b",
        "../file",
        "hidden-value",
        "bad@https://example.invalid",
        "a?key=token",
    ];
    let choices = d
        .remember_models(
            v,
            "local",
            ids.map(String::from).into(),
            Some("hidden-value"),
        )
        .unwrap();
    assert_eq!(choices.len(), 1);
    let mut settings = d.get_settings().unwrap().settings;
    settings.planner = choices[0].providers["local"].clone();
    d.save_settings(settings).unwrap();
    assert_eq!(d.get_settings().unwrap().settings.planner, "ollama:demo:8b");
    assert!(d.provider("lmstudio:demo:8b").is_err());
    assert!(
        d.provider("ollama:demo:8b@https://example.invalid")
            .is_err()
    );
    let v = d.catalog.vendor("qwen").unwrap();
    d.remember_models(v, "beijing", vec!["demo".into()], None)
        .unwrap();
    assert!(d.provider("qwen:demo").is_err());
    assert!(
        d.provider(&v.provider_string("demo", Some("beijing")).to_string())
            .is_ok()
    );
}

#[test]
fn local_whisper_round_trips_only_the_fixed_stt_preset() {
    let (_temp, mut d) = fixture();
    let mut settings = d.get_settings().unwrap().settings;
    settings.stt = crate::LOCAL_WHISPER_STT.into();
    d.save_settings(settings).unwrap();
    let mut settings = d.get_settings().unwrap().settings;
    assert_eq!(settings.stt, crate::LOCAL_WHISPER_STT);
    settings.stt = settings.stt.replace("127.0.0.1", "127.0.0.1.example.org");
    assert!(d.save_settings(settings).is_err());
    let mut settings = d.get_settings().unwrap().settings;
    settings.tts = crate::LOCAL_WHISPER_STT.into();
    assert!(d.save_settings(settings).is_err());
}

#[test]
fn safety_and_audio_edits_are_bounded() {
    let (_temp, mut d) = fixture();
    let mut s = d.get_settings().unwrap().settings;
    s.confirmations = false;
    assert!(d.save_settings(s).is_err());
    let mut s = d.get_settings().unwrap().settings;
    s.stt = "openai-compatible:whisper-1@https://example.invalid/v1".into();
    assert!(d.save_settings(s).is_err());
    let mut s = d.get_settings().unwrap().settings;
    s.stt = "openai:gpt-4o-mini-transcribe".into();
    s.tts = "openai:gpt-4o-mini-tts".into();
    s.risk_threshold = 0.4;
    s.pointer_tolerance = PointerTolerance::Assistive;
    d.save_settings(s).unwrap();
    let mut s = d.get_settings().unwrap().settings;
    assert_eq!(s.risk_threshold, 0.4);
    assert_eq!(s.tts, "openai:gpt-4o-mini-tts");
    assert_eq!(s.pointer_tolerance, PointerTolerance::Assistive);
    s.risk_threshold = 0.9;
    assert!(d.save_settings(s).is_err());
}

#[test]
fn validated_edits_preserve_other_sections() {
    let (_temp, mut d) = fixture();
    let file = d.paths.config_file();
    fs::write(
        &file,
        "[audio]\ninput_device='Headset'\n[safety]\nconfirmations=true\n",
    )
    .unwrap();
    let mut s = d.get_settings().unwrap().settings;
    s.tts_enabled = true;
    d.save_settings(s).unwrap();
    let saved = fs::read_to_string(&file).unwrap();
    assert!(saved.contains("Headset") && saved.contains("confirmations"));
    assert!(d.get_settings().unwrap().settings.tts_enabled);
    let mut s = d.get_settings().unwrap().settings;
    s.planner = "anthropic:test@https://example.invalid".into();
    assert!(d.save_settings(s).is_err());
    let mut s = d.get_settings().unwrap().settings;
    s.max_turns = 0;
    assert!(d.save_settings(s).is_err());
    assert_eq!(fs::read_to_string(file).unwrap(), saved);
}

#[test]
fn credentials_stay_out_of_snapshots() {
    let (_temp, d) = fixture();
    d.save_key("deepseek", "test-only-value").unwrap();
    assert_eq!(
        d.store.get("deepseek").unwrap().as_deref(),
        Some("test-only-value")
    );
    assert!(d.save_key("unknown", "test-only-value").is_err());
    let snapshot = d.get_settings().unwrap();
    for vendor in &snapshot.vendors {
        for model in &vendor.models {
            for p in model.providers.values() {
                assert!(d.provider(p).is_ok());
            }
        }
    }
    assert!(
        !serde_json::to_string(&snapshot)
            .unwrap()
            .contains("test-only-value")
    );
    assert!(!d.paths.config_file().exists());
}

#[test]
fn history_only_returns_matching_action_rows() {
    let (_temp, d) = fixture();
    fs::write(d.paths.run_file("sample"),r#"{"kind":"usage"}
{"session":"sample","task":"fixture","provider":"fake:test","mode":"dry-run","turn":1,"line":1,"action":"DONE","observed_at":10,"sent_at":11,"first_token_at":12,"parsed_at":13,"dispatched_at":14,"settled_at":15,"outcome":"simulated"}
{"unfinished":"#).unwrap();
    assert_eq!(d.list_history().unwrap()[0].id, "sample");
    let rows = d.get_run("sample").unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(
        [
            row.observed_at,
            row.sent_at,
            row.first_token_at,
            row.parsed_at,
            row.dispatched_at,
            row.settled_at
        ],
        [10, 11, 12, 13, 14, 15].map(Some)
    );
    assert!(d.get_run("../sample").is_err());
    assert!(d.get_run("C:\\sample").is_err());
}

#[test]
fn drive_mode_needs_confirmation_and_keeps_other_settings() {
    let (_temp, mut d) = fixture();
    let mut settings = d.get_settings().unwrap().settings;
    settings.max_turns = 7;
    d.save_settings(settings).unwrap();
    assert!(!d.get_settings().unwrap().drive_allowed);
    assert!(d.allow_drive(true, false).is_err());
    assert!(!d.get_settings().unwrap().drive_allowed);
    d.allow_drive(true, true).unwrap();
    // Saving the other settings does not change the choice.
    let settings = d.get_settings().unwrap().settings;
    assert_eq!(settings.max_turns, 7);
    d.save_settings(settings).unwrap();
    assert!(d.get_settings().unwrap().drive_allowed);
    d.allow_drive(false, false).unwrap();
    assert!(!d.get_settings().unwrap().drive_allowed);
}
