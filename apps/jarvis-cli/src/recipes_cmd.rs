//! Recipe files in `%LOCALAPPDATA%\Jarvis\recipes\<id>.toml` and `jarvis recipes …`
//! (`docs/07-BRAIN.md` §9, `docs/10-CONFIG.md` §4).

use std::path::{Path, PathBuf};

use jarvis_brain::Recipe;
use jarvis_core::paths::Paths;

use crate::UsageError;

fn file_for(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.toml"))
}

/// Every readable recipe in `dir` (invalid files are skipped with a warning).
pub(crate) fn load_all(dir: &Path) -> Vec<Recipe> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut recipes = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        match std::fs::read_to_string(&path).map(|text| toml::from_str::<Recipe>(&text)) {
            Ok(Ok(recipe)) => recipes.push(recipe),
            Ok(Err(err)) => tracing::warn!(path = %path.display(), %err, "skipping invalid recipe"),
            Err(err) => tracing::warn!(path = %path.display(), %err, "cannot read recipe"),
        }
    }
    recipes.sort_by(|a, b| a.id.cmp(&b.id));
    recipes
}

fn write(dir: &Path, recipe: &Recipe) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let text = toml::to_string_pretty(recipe).map_err(std::io::Error::other)?;
    let path = file_for(dir, &recipe.id);
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path)
}

/// Saves a newly recorded recipe. The same steps under the same id only add the new
/// utterance example; different steps under a taken id get a numbered id.
pub(crate) fn save_recorded(dir: &Path, mut recipe: Recipe) -> std::io::Result<String> {
    let existing = load_all(dir);
    let base = recipe.id.clone();
    for n in 1.. {
        let id = if n == 1 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        match existing.iter().find(|r| r.id == id) {
            None => {
                recipe.id = id.clone();
                write(dir, &recipe)?;
                return Ok(id);
            }
            Some(old) if old.steps == recipe.steps && old.app == recipe.app => {
                let mut merged = old.clone();
                for example in &recipe.utterance_examples {
                    if !merged.utterance_examples.contains(example) {
                        merged.utterance_examples.push(example.clone());
                    }
                }
                write(dir, &merged)?;
                return Ok(id);
            }
            Some(_) => {}
        }
    }
    unreachable!("invariant: the id search above always returns")
}

/// Counts a replay as a success or failure.
pub(crate) fn count_run(dir: &Path, id: &str, success: bool) {
    let Some(mut recipe) = load_all(dir).into_iter().find(|r| r.id == id) else {
        return;
    };
    if success {
        recipe.success_count += 1;
    } else {
        recipe.fail_count += 1;
    }
    if let Err(err) = write(dir, &recipe) {
        tracing::warn!(%err, "could not update the recipe counters");
    }
}

pub fn list() -> anyhow::Result<()> {
    let paths = Paths::discover()?;
    let recipes = load_all(&paths.recipes_dir());
    if recipes.is_empty() {
        println!("no recipes yet (a verified task in background/drive mode records one)");
    }
    for recipe in recipes {
        println!(
            "{:<48} {:<22} ok {} / failed {}  \"{}\"",
            recipe.id,
            recipe.app,
            recipe.success_count,
            recipe.fail_count,
            recipe.utterance_examples.first().map_or("", String::as_str)
        );
    }
    Ok(())
}

pub fn show(id: &str) -> anyhow::Result<()> {
    let paths = Paths::discover()?;
    let path = file_for(&paths.recipes_dir(), id);
    let text = std::fs::read_to_string(&path)
        .map_err(|_| UsageError(format!("no recipe `{id}`; see `jarvis recipes list`")))?;
    print!("{text}");
    Ok(())
}

pub fn remove(id: &str) -> anyhow::Result<()> {
    let paths = Paths::discover()?;
    let path = file_for(&paths.recipes_dir(), id);
    std::fs::remove_file(&path)
        .map_err(|_| UsageError(format!("no recipe `{id}`; see `jarvis recipes list`")))?;
    println!("removed recipe {id}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use jarvis_brain::RecipeStep;

    use super::*;

    fn recipe(id: &str, template: &str, example: &str) -> Recipe {
        Recipe {
            id: id.to_owned(),
            utterance_examples: vec![example.to_owned()],
            params: Vec::new(),
            steps: vec![RecipeStep {
                action_template: template.to_owned(),
                target: None,
                expect: None,
            }],
            app: "app.exe".to_owned(),
            created: "t".to_owned(),
            success_count: 0,
            fail_count: 0,
        }
    }

    #[test]
    fn saving_merges_examples_or_picks_a_free_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        assert_eq!(
            save_recorded(path, recipe("app-save", "keys ctrl+s", "kaydet")).unwrap(),
            "app-save"
        );
        assert_eq!(
            save_recorded(path, recipe("app-save", "keys ctrl+s", "save it")).unwrap(),
            "app-save"
        );
        assert_eq!(
            save_recorded(path, recipe("app-save", "keys ctrl+shift+s", "save as")).unwrap(),
            "app-save-2"
        );
        let all = load_all(path);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].utterance_examples, ["kaydet", "save it"]);
        count_run(path, "app-save", true);
        count_run(path, "app-save", false);
        let saved = load_all(path)
            .into_iter()
            .find(|r| r.id == "app-save")
            .unwrap();
        assert_eq!((saved.success_count, saved.fail_count), (1, 1));
        std::fs::write(path.join("broken.toml"), "not = [a recipe").unwrap();
        assert_eq!(load_all(path).len(), 2, "invalid files are skipped");
    }
}
