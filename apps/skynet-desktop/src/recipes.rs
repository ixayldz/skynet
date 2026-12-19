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
