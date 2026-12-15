//! `jarvis models [<vendor>]`: the vendor catalog (`docs/04-MODEL-ADAPTERS.md` §1a).

use std::fmt::Write as _;

use jarvis_core::paths::Paths;
use jarvis_models::{Catalog, Vendor};

use crate::UsageError;

/// Prints the vendor list, or one vendor's models.
pub fn models(vendor: Option<&str>) -> anyhow::Result<()> {
    let paths = Paths::discover()?;
    let catalog = Catalog::load(&paths.config_dir().join("vendors.toml"))
        .map_err(|err| UsageError(err.to_string()))?;
    let key_set = |v: &Vendor| {
        !v.key_env.is_empty() && std::env::var_os(&v.key_env).is_some_and(|k| !k.is_empty())
    };
    let text = match vendor {
        None => render_vendors(&catalog, &key_set),
        Some(id) => {
            let vendor = catalog.vendor(id).ok_or_else(|| {
                UsageError(format!(
                    "unknown vendor `{id}`; run `jarvis models` to see the list"
                ))
            })?;
            render_vendor(vendor, key_set(vendor))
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
    out.push_str("\nDetails: jarvis models <vendor>\n");
    out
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
