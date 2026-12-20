use super::{Desktop, INVALID, IO, Result};
use serde::Serialize;
use skynet_brain::Recipe;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Serialize)]
pub struct RecipeEntry {
    pub id: String,
    pub enabled: bool,
}

// The CLI only loads .toml files. Keep disabled recipes beside them.
fn path(dir: &Path, id: &str, enabled: bool) -> Result<PathBuf> {
    if !fs::symlink_metadata(dir).map_err(|_| IO)?.is_dir() {
        return Err(INVALID);
    }
    if !Recipe::valid_id(id) {
        return Err(INVALID);
    }
    let extension = if enabled { "toml" } else { "disabled" };
    Ok(dir.join(format!("{id}.{extension}")))
}

fn read(file: &Path, id: &str) -> Result<Recipe> {
    if !fs::symlink_metadata(file).map_err(|_| IO)?.is_file() {
        return Err(INVALID);
    }
    let recipe: Recipe =
        toml::from_str(&fs::read_to_string(file).map_err(|_| IO)?).map_err(|_| INVALID)?;
    if recipe.id != id {
        return Err(INVALID);
    }
    Ok(recipe)
}

impl<S> Desktop<S> {
    pub fn list_recipes(&self) -> Result<Vec<RecipeEntry>> {
        let dir = self.paths.recipes_dir();
        match dir.symlink_metadata() {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(INVALID),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(IO),
        }
        let entries = fs::read_dir(&dir).map_err(|_| IO)?;
        let mut result = Vec::new();
        for entry in entries {
            let file = entry.map_err(|_| IO)?.path();
            let enabled = match file.extension().and_then(|s| s.to_str()) {
                Some("toml") => true,
                Some("disabled") => false,
                _ => continue,
            };
            let Some(id) = file.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if path(&dir, id, enabled).is_ok() && read(&file, id).is_ok() {
                result.push(RecipeEntry {
                    id: id.to_owned(),
                    enabled,
                });
            }
        }
        result.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(result)
    }

    pub fn update_recipe(
        &mut self,
        id: &str,
        enabled: bool,
        action: &str,
        name: &str,
    ) -> Result<()> {
        let dir = self.paths.recipes_dir();
        let source = path(&dir, id, enabled)?;
        let mut recipe = read(&source, id)?;
        let target = match action {
            "delete" => return fs::remove_file(source).map_err(|_| IO),
            "toggle" => path(&dir, id, !enabled)?,
            "rename" => {
                if path(&dir, name, !enabled)?.try_exists().map_err(|_| IO)? {
                    return Err(INVALID);
                }
                recipe.id = name.to_owned();
                path(&dir, name, enabled)?
            }
            _ => return Err(INVALID),
        };
        let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|_| IO)?;
        let text = toml::to_string_pretty(&recipe).map_err(|_| INVALID)?;
        tmp.write_all(text.as_bytes()).map_err(|_| IO)?;
        tmp.persist_noclobber(&target).map_err(|_| IO)?;
        if fs::remove_file(source).is_err() {
            let _ = fs::remove_file(target);
            return Err(IO);
        }
        Ok(())
    }
}

use skynet_brain::{ElementSelector, RecipeStep};
use skynet_core::ir::Action;

pub struct RecipeDraft {
    pub recipe: Recipe,
    original: Option<(bool, String)>,
}

impl Default for RecipeDraft {
    fn default() -> Self {
        Self {
            recipe: Recipe {
                id: String::new(),
                app: String::new(),
                utterance_examples: vec![String::new()],
                steps: vec![Self::step()],
                params: vec![],
                created: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
                    .to_string(),
                success_count: 0,
                fail_count: 0,
            },
            original: None,
        }
    }
}

fn safe_field(value: &str) -> bool {
    value.len() <= 512
        && value.trim() == value
        && !value.contains(['{', '}'])
        && !value.chars().any(char::is_control)
        && super::validate_text(value).is_ok()
        && ![
            "password", "parola", "şifre", "secret", "token", "api_key", "api-key", "bearer ",
        ]
        .iter()
        .any(|key| value.to_lowercase().contains(key))
}

fn valid_selector(s: &ElementSelector) -> bool {
    !s.control_type.is_empty()
        && (!s.name.is_empty() || !s.automation_id.is_empty())
        && safe_field(&s.control_type)
        && safe_field(&s.name)
        && safe_field(&s.automation_id)
        && s.path_hint.iter().all(|part| safe_field(part))
}

impl RecipeDraft {
    pub fn step() -> RecipeStep {
        RecipeStep {
            action_template: "focus {target}".into(),
            target: Some(ElementSelector {
                control_type: "edit".into(),
                name: String::new(),
                automation_id: String::new(),
                path_hint: vec![],
            }),
            expect: None,
        }
    }

    pub fn existing(&self) -> bool {
        self.original.is_some()
    }

    pub fn valid(&self) -> bool {
        let r = &self.recipe;
        Recipe::valid_id(&r.id)
            && safe_field(&r.id)
            && safe_field(&r.created)
            && safe_field(&r.app)
            && r.app.to_ascii_lowercase().ends_with(".exe")
            && r.app.len() > 4
            && !r.app.contains(['/', '\\', ':'])
            && r.params.is_empty()
            && r.utterance_examples.len() == 1
            && safe_field(&r.utterance_examples[0])
            && !r.utterance_examples[0].is_empty()
            && (1..=64).contains(&r.steps.len())
            && r.steps.iter().all(|step| {
                if !step.target.as_ref().is_some_and(valid_selector)
                    || !step.expect.as_ref().is_none_or(valid_selector)
                    || step.action_template.len() > 32
                {
                    return false;
                }
                let line = step.action_template.replace("{target}", "e1");
                let Ok(Some(action)) = skynet_ir::parse_line(1, &line) else {
                    return false;
                };
                matches!(
                    action,
                    Action::Focus { .. }
                        | Action::Expand { .. }
                        | Action::Collapse { .. }
                        | Action::Select { .. }
                ) && skynet_ir::serialize_line(&action).replace("e1", "{target}")
                    == step.action_template
            })
    }
}

impl<S> Desktop<S> {
    pub fn edit_recipe(&self, id: &str, enabled: bool) -> Result<RecipeDraft> {
        let file = path(&self.paths.recipes_dir(), id, enabled)?;
        if !file.symlink_metadata().map_err(|_| IO)?.is_file() {
            return Err(INVALID);
        }
        let text = fs::read_to_string(file).map_err(|_| IO)?;
        let recipe: Recipe = toml::from_str(&text).map_err(|_| INVALID)?;
        let draft = RecipeDraft {
            recipe,
            original: Some((enabled, text)),
        };
        if draft.recipe.id != id || !draft.valid() {
            return Err(INVALID);
        }
        Ok(draft)
    }

    pub fn save_recipe(&mut self, draft: &RecipeDraft) -> Result<()> {
        if !draft.valid() {
            return Err(INVALID);
        }
        let mut recipe = draft.recipe.clone();
        recipe.success_count = 0;
        recipe.fail_count = 0;
        let dir = self.paths.recipes_dir();
        fs::create_dir_all(&dir).map_err(|_| IO)?;
        let enabled = draft.original.as_ref().is_some_and(|(enabled, _)| *enabled);
        let file = path(&dir, &recipe.id, enabled)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&dir).map_err(|_| IO)?;
        tmp.write_all(
            toml::to_string_pretty(&recipe)
                .map_err(|_| INVALID)?
                .as_bytes(),
        )
        .map_err(|_| IO)?;
        if path(&dir, &recipe.id, !enabled)?
            .try_exists()
            .map_err(|_| IO)?
        {
            return Err(INVALID);
        }
        if let Some((_, original)) = &draft.original {
            let previous: Recipe = toml::from_str(original).map_err(|_| INVALID)?;
            if previous.id != recipe.id
                || !file.symlink_metadata().map_err(|_| IO)?.is_file()
                || fs::read_to_string(&file).map_err(|_| IO)? != *original
            {
                return Err(INVALID);
            }
            tmp.persist(file).map_err(|_| IO)?;
        } else {
            tmp.persist_noclobber(file).map_err(|_| IO)?;
        }
        Ok(())
    }
}
