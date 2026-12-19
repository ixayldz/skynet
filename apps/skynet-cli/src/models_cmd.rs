//! `skynet models [<vendor>]`: the vendor catalog (`docs/04-MODEL-ADAPTERS.md` §1a).

use std::fmt::Write as _;

use skynet_core::paths::Paths;
use skynet_models::{Catalog, Vendor};

use crate::UsageError;

/// Prints the vendor list, or one vendor's models.
pub fn models(vendor: Option<&str>) -> anyhow::Result<()> {
    let paths = Paths::discover()?;
    let catalog = Catalog::load(&paths.config_dir().join("vendors.toml"))
        .map_err(|err| UsageError(err.to_string()))?;
    let key_set = |v: &Vendor| {
        (!v.key_env.is_empty() && std::env::var_os(&v.key_env).is_some_and(|k| !k.is_empty()))
            || crate::run_cmd::resolve_key(&catalog, &v.id, &skynet_core::secrets::KeyringStore)
                .ok()
                .flatten()
                .is_some()
    };
    let text = match vendor {
        None => render_vendors(&catalog, &key_set),
        Some(id) => {
            let vendor = catalog.vendor(id).ok_or_else(|| {
                UsageError(format!(
                    "unknown vendor `{id}`; run `skynet models` to see the list"
                ))
            })?;
            let mut text = render_vendor(vendor, key_set(vendor));
            if vendor.list_models {
                text.push_str(&live_list(&catalog, vendor));
            }
            text
        }
    };
    print!("{text}");
    Ok(())
}

fn render_vendors(catalog: &Catalog, key_set: &dyn Fn(&Vendor) -> bool) -> String {
    let mut out = String::new();
    for v in catalog.vendors() {
        let key = if !v.needs_key() {
            "no key needed".to_owned()
        } else if key_set(v) {
            "key: set".to_owned()
        } else {
            format!("key: missing ({})", v.key_env)
        };
        let recommended = v
            .recommended()
            .map_or_else(|| "pick from live list".to_owned(), |m| m.id.clone());
        let _ = writeln!(out, "{:<12} {:<30} {:<28} {key}", v.id, v.name, recommended);
    }
    out.push_str("\nDetails: skynet models <vendor>\n");
    out
}

/// The vendor's live `GET /models` list, or why it could not be read.
fn live_list(catalog: &Catalog, vendor: &Vendor) -> String {
    let Some(base) = vendor.base_url(None) else {
        return String::new();
    };
    let key =
        match crate::run_cmd::resolve_key(catalog, &vendor.id, &skynet_core::secrets::KeyringStore)
        {
            Ok(key) => key,
            Err(err) => return format!("  live list: {err}\n"),
        };
    if vendor.needs_key() && key.is_none() {
        return "  live list: store a key first (`skynet keys set <vendor>`)\n".to_owned();
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => return format!("  live list: {err}\n"),
    };
    let curated: Vec<&str> = vendor.models.iter().map(|m| m.id.as_str()).collect();
    match runtime.block_on(skynet_models::list_vendor_models(
        vendor.adapter,
        base,
        key.as_deref(),
    )) {
        Ok(ids) => {
            let extra: Vec<&String> = ids
                .iter()
                .filter(|id| !curated.contains(&id.as_str()))
                .collect();
            let mut out = format!(
                "  live list: {} models ({} not in the curated list)\n",
                ids.len(),
                extra.len()
            );
            for id in extra.iter().take(40) {
                let _ = writeln!(out, "    {id}");
            }
            if extra.len() > 40 {
                let _ = writeln!(out, "    … and {} more", extra.len() - 40);
            }
            out
        }
        Err(err) => format!("  live list: not available ({err})\n"),
    }
}

fn render_vendor(v: &Vendor, key_set: bool) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{} ({})", v.name, v.id);
    for (region, url) in &v.regions {
        let marker = if *region == v.default_region {
            " (default)"
        } else {
            ""
        };
        let _ = writeln!(out, "  region {region}{marker}: {url}");
    }
    if v.needs_key() {
        let state = if key_set { "set" } else { "missing" };
        let _ = writeln!(out, "  key: {} ({state})", v.key_env);
    }
    if !v.docs.is_empty() {
        let _ = writeln!(out, "  docs: {}", v.docs);
    }
    if v.models.is_empty() {
        out.push_str("  no curated models; the live list from the vendor is used\n");
    }
    for m in &v.models {
        let star = if m.recommended { "*" } else { " " };
        let checked = m
            .verified
            .as_deref()
            .map_or_else(|| "unverified id".to_owned(), |d| format!("verified {d}"));
        let _ = writeln!(
            out,
            "  {star} {:<22} {:<24} [{}] {}",
            m.id,
            m.label,
            m.tags.join(", "),
            checked
        );
    }
    let _ = writeln!(out, "  * = recommended. Use as: {}:<model id>", v.id);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendor_list_marks_keys_and_recommendations() {
        let catalog = Catalog::builtin();
        let text = render_vendors(&catalog, &|v: &Vendor| v.id == "deepseek");
        let deepseek = text.lines().find(|l| l.starts_with("deepseek")).unwrap();
        assert!(deepseek.contains("deepseek-flash") && deepseek.contains("key: set"));
        let qwen = text.lines().find(|l| l.starts_with("qwen")).unwrap();
        assert!(qwen.contains("key: missing (DASHSCOPE_API_KEY)"));
        let ollama = text.lines().find(|l| l.starts_with("ollama")).unwrap();
        assert!(ollama.contains("no key needed"));
    }

    #[test]
    fn vendor_details_show_regions_and_models() {
        let catalog = Catalog::builtin();
        let text = render_vendor(catalog.vendor("qwen").unwrap(), false);
        assert!(text.contains("region singapore (default)"));
        assert!(text.contains("* qwen3.7-plus"));
        assert!(text.contains("unverified id"));
        let text = render_vendor(catalog.vendor("deepseek").unwrap(), true);
        assert!(text.contains("verified 2026-12-15"));
    }
}
