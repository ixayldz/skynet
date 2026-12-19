use std::{
    fs,
    io::{Read, Write},
    path::Path,
    sync::Mutex,
};

use serde::{Deserialize, Serialize};
use skynet_safety::{DEFAULT_POLICY_TOML, Policy, VerdictKind};

use super::{Desktop, INVALID, IO, Result, validate_text};

const LIMIT: usize = 64 * 1024;
static WRITE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize, PartialEq)]
pub struct PolicyDocument {
    pub text: String,
    pub exists: bool,
}

fn checked(text: &str) -> Result<(Policy, toml::Value)> {
    if text.len() > LIMIT {
        return Err(INVALID);
    }
    validate_text(text)?;
    let value: toml::Value = toml::from_str(text).map_err(|_| INVALID)?;
    // Check decoded strings too, including TOML Unicode escapes.
    validate_text(&toml::to_string(&value).map_err(|_| INVALID)?)?;
    let policy = Policy::from_toml(text).map_err(|_| INVALID)?;
    if policy.threshold.is_some_and(|v| !(0.0..=1.0).contains(&v)) {
        return Err(INVALID);
    }
    Ok((policy, value))
}

fn rules(value: &toml::Value) -> &[toml::Value] {
    value
        .get("rule")
        .and_then(toml::Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn read(path: &Path) -> Result<PolicyDocument> {
    for parent in path
        .ancestors()
        .skip(1)
        .filter(|p| !p.as_os_str().is_empty())
    {
        match parent.symlink_metadata() {
            Ok(meta) if meta.is_dir() => {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if meta.file_attributes() & 0x400 != 0 {
                        return Err(IO);
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            _ => return Err(IO),
        }
    }
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(PolicyDocument {
            text: DEFAULT_POLICY_TOML.to_owned(),
            exists: false,
        }),
        Ok(meta) if meta.is_file() && meta.len() <= LIMIT as u64 => {
            let mut text = String::new();
            fs::File::open(path)
                .map_err(|_| IO)?
                .take(LIMIT as u64 + 1)
                .read_to_string(&mut text)
                .map_err(|_| IO)?;
            checked(&text)?;
            Ok(PolicyDocument { text, exists: true })
        }
        _ => Err(IO),
    }
}

impl<S> Desktop<S> {
    pub fn get_policy(&self) -> Result<PolicyDocument> {
        read(&self.paths.policy_file())
    }

    pub fn save_policy(&self, original: PolicyDocument, text: &str, confirmed: bool) -> Result<()> {
        if !confirmed || original.text.len() > LIMIT || text.len() > LIMIT {
            return Err(INVALID);
        }
        let _guard = WRITE_LOCK.lock().map_err(|_| IO)?;
        let path = self.paths.policy_file();
        if read(&path)? != original {
            return Err(INVALID);
        }
        let (old, before) = checked(&original.text)?;
        let (new, after) = checked(text)?;
        // First match wins. Preserve all prior predicates and their order.
        if new.confirm_timeout_s != old.confirm_timeout_s
            || new.threshold.is_some() != old.threshold.is_some()
            || new.threshold > old.threshold
            || !rules(&after).starts_with(rules(&before))
            || new
                .rules
                .iter()
                .skip(old.rules.len())
                .any(|rule| !matches!(rule.verdict, VerdictKind::Confirm | VerdictKind::Deny))
        {
            return Err(INVALID);
        }
        let dir = path.parent().ok_or(IO)?;
        fs::create_dir_all(dir).map_err(|_| IO)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(|_| IO)?;
        temp.write_all(text.as_bytes())
            .and_then(|_| temp.as_file().sync_all())
            .map_err(|_| IO)?;
        if self.paths.policy_file() != path || read(&path)? != original {
            return Err(INVALID);
        }
        if original.exists {
            temp.persist(path).map_err(|_| IO)?;
        } else {
            temp.persist_noclobber(path).map_err(|_| IO)?;
        }
        Ok(())
    }
}
