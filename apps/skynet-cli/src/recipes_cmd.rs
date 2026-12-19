//! Recipe files in `%LOCALAPPDATA%\Skynet\recipes\<id>.toml` and `skynet recipes …`
//! (`docs/07-BRAIN.md` §9, `docs/10-CONFIG.md` §4).

use std::{
    fs,
    io::{self, Write},
    path::Path,
};

use skynet_brain::Recipe;
use skynet_core::paths::Paths;

use crate::UsageError;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid recipe")
}

fn read(dir: &Path, id: &str) -> io::Result<Recipe> {
    if !Recipe::valid_id(id) || !dir.symlink_metadata()?.is_dir() {
        return Err(invalid());
    }
    let file = dir.join(format!("{id}.toml"));
    if !file.symlink_metadata()?.is_file() {
        return Err(invalid());
    }
    let recipe: Recipe = toml::from_str(&fs::read_to_string(file)?).map_err(|_| invalid())?;
    if recipe.id != id {
        return Err(invalid());
    }
    Ok(recipe)
}

fn occupied(file: &Path) -> io::Result<bool> {
    match file.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Every readable recipe in `dir` (invalid files are skipped with a warning).
pub(crate) fn load_all(dir: &Path) -> Vec<Recipe> {
    if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut recipes = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        match read(dir, id) {
            Ok(recipe) => recipes.push(recipe),
            Err(_) => tracing::warn!("skipping invalid or unreadable recipe"),
        }
    }
    recipes.sort_by(|a, b| a.id.cmp(&b.id));
    recipes
}

fn write(dir: &Path, recipe: &Recipe, replace: bool) -> io::Result<()> {
    let path = dir.join(format!("{}.toml", recipe.id));
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(
        toml::to_string_pretty(recipe)
            .map_err(|_| invalid())?
            .as_bytes(),
    )?;
    if replace {
        read(dir, &recipe.id)?;
        tmp.persist(path).map_err(|e| e.error)?;
    } else {
        tmp.persist_noclobber(path).map_err(|e| e.error)?;
    }
    Ok(())
}

/// Saves a newly recorded recipe. The same steps under the same id only add the new
/// utterance example; different steps under a taken id get a numbered id.
pub(crate) fn save_recorded(dir: &Path, mut recipe: Recipe) -> std::io::Result<String> {
    if !Recipe::valid_id(&recipe.id) {
        return Err(invalid());
    }
    fs::create_dir_all(dir)?;
    if !dir.symlink_metadata()?.is_dir() {
        return Err(invalid());
    }
    let existing = load_all(dir);
    let base = recipe.id.clone();
    for n in 1.. {
        let id = if n == 1 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        if !Recipe::valid_id(&id) {
            return Err(invalid());
        }
        if occupied(&dir.join(format!("{id}.disabled")))? {
            continue;
        }
        match existing.iter().find(|r| r.id == id) {
            None => {
                if occupied(&dir.join(format!("{id}.toml")))? {
                    continue;
                }
                recipe.id = id.clone();
                write(dir, &recipe, false)?;
                return Ok(id);
            }
            Some(old) if old.steps == recipe.steps && old.app == recipe.app => {
                let mut merged = old.clone();
                for example in &recipe.utterance_examples {
                    if !merged.utterance_examples.contains(example) {
                        merged.utterance_examples.push(example.clone());
                    }
                }
                write(dir, &merged, true)?;
                return Ok(id);
            }
            Some(_) => {}
        }
    }
    unreachable!("invariant: the id search above always returns")
}

/// Counts a replay as a success or failure.
pub(crate) fn count_run(dir: &Path, id: &str, success: bool) {
    let Ok(mut recipe) = read(dir, id) else {
        return;
    };
    if success {
        recipe.success_count = recipe.success_count.saturating_add(1);
    } else {
        recipe.fail_count = recipe.fail_count.saturating_add(1);
    }
    if let Err(err) = write(dir, &recipe, true) {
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
    let recipe = read(&paths.recipes_dir(), id).map_err(|_| missing())?;
    print!(
        "{}",
        toml::to_string_pretty(&recipe).map_err(|_| invalid())?
    );
    Ok(())
}

fn missing() -> UsageError {
    UsageError("no such recipe; see `skynet recipes list`".to_owned())
}

pub fn remove(id: &str) -> anyhow::Result<()> {
    let dir = Paths::discover()?.recipes_dir();
    read(&dir, id).map_err(|_| missing())?;
    fs::remove_file(dir.join(format!("{id}.toml"))).map_err(|_| missing())?;
    println!("removed recipe {id}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use skynet_brain::RecipeStep;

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
    fn reserved_names_invalid_files_and_disabled_ids_are_preserved() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let sample = recipe("app", "keys ctrl+s", "save");
        for id in ["../app", "nul", "COM1", "a:b", "a\\b", ""] {
            assert!(save_recorded(dir, recipe(id, "keys ctrl+s", "save")).is_err());
        }
        let text = toml::to_string(&sample).unwrap();
        fs::write(dir.join("app.disabled"), &text).unwrap();
        fs::write(dir.join("app-2.toml"), "invalid").unwrap();
        fs::write(dir.join("app-3.toml"), &text).unwrap();
        count_run(dir, "app-3", true);
        assert!(load_all(dir).is_empty());
        assert_eq!(save_recorded(dir, sample).unwrap(), "app-4");
        assert_eq!(
            fs::read_to_string(dir.join("app-2.toml")).unwrap(),
            "invalid"
        );
        for file in ["app.disabled", "app-3.toml"] {
            assert_eq!(fs::read_to_string(dir.join(file)).unwrap(), text);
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
