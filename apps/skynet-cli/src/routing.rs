//! Optional per-task planner override. No probes, credential lookups or config writes.
use skynet_core::config::Config;
use skynet_models::{Catalog, CatalogModel, ProviderString};

pub(crate) fn select(
    catalog: &Catalog,
    config: &Config,
    task: &str,
    economy_model: Option<&str>,
) -> Option<String> {
    if !simple_command(task) || !config.models.overrides.is_empty() {
        return None;
    }
    let mut planner = config.models.planner.parse::<ProviderString>().ok()?;
    let vendor = catalog.vendor(&planner.vendor)?;
    // User catalogs may redefine even a built-in vendor's default endpoint or model IDs.
    if vendor.local || Catalog::builtin().vendor(&planner.vendor)? != vendor {
        return None;
    }
    if let Some(url) = &planner.base_url
        && !vendor.regions.values().any(|region| region == url)
    {
        return None;
    }
    planner.model = cheaper_model(&vendor.models, &planner.model, economy_model)?
        .id
        .clone();
    Some(planner.to_string())
}

fn cheaper_model<'a>(
    models: &'a [CatalogModel],
    saved: &str,
    economy_model: Option<&str>,
) -> Option<&'a CatalogModel> {
    let current = models.iter().find(|model| model.id == saved)?;
    let cheap = |model: &CatalogModel| model.tags.iter().any(|tag| tag == "cheap");
    if economy_model.is_none() && cheap(current) {
        return None;
    }
    models.iter().find(|model| {
        model.id != saved
            && (!current.vision || model.vision)
            && economy_model.map_or_else(|| cheap(model), |id| model.id == id)
    })
}

fn simple_command(task: &str) -> bool {
    if task.len() > 96 || !task.chars().all(|c| c.is_alphanumeric() || c == ' ') {
        return false;
    }
    let lower = task.to_lowercase();
    let words: Vec<_> = lower.split_whitespace().collect();
    if !(2..=4).contains(&words.len())
        || words
            .iter()
            .any(|word| matches!(*word, "and" | "then" | "or" | "ve" | "sonra" | "veya"))
    {
        return false;
    }
    matches!(
        words.as_slice(),
        ["open" | "click" | "type" | "scroll" | "press", ..]
            | [.., "aç" | "tıkla" | "yaz" | "kaydır" | "bas"]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRO: &str = "deepseek:deepseek-v4-pro";
    const FLASH: &str = "deepseek:deepseek-flash";

    fn route(planner: &str, task: &str) -> Option<String> {
        let mut config = Config::default();
        config.models.planner = planner.to_owned();
        select(&Catalog::builtin(), &config, task, None)
    }

    #[test]
    fn simple_commands_keep_the_explicit_endpoint() {
        assert_eq!(route(PRO, "Open Notepad").as_deref(), Some(FLASH));
        assert_eq!(
            route(
                "deepseek:deepseek-v4-pro@https://api.deepseek.com",
                "Not defterini aç"
            )
            .as_deref(),
            Some("deepseek:deepseek-flash@https://api.deepseek.com")
        );
    }

    #[test]
    fn custom_endpoints_unknown_models_and_already_cheap_models_stay_put() {
        for planner in [
            FLASH,
            "deepseek:custom",
            "unknown:model",
            "deepseek:deepseek-v4-pro@https://api.deepseek.com.example.org",
        ] {
            assert_eq!(route(planner, "click OK"), None);
        }
    }

    #[test]
    fn ambiguous_compound_or_long_tasks_keep_the_saved_planner() {
        for task in [
            "",
            "compare reports",
            "open mail and send",
            "open mail\nclick send",
            "open file; delete",
            "open the most recent report",
            &format!("type {}", "x".repeat(96)),
        ] {
            assert_eq!(route(PRO, task), None);
        }
    }

    #[test]
    fn never_trade_vision_for_cost() {
        let catalog = Catalog::builtin();
        let mut models = catalog.vendor("deepseek").unwrap().models.clone();
        for model in &mut models {
            model.vision = model.id == "deepseek-v4-pro";
        }
        assert!(cheaper_model(&models, "deepseek-v4-pro", None).is_none());
        assert!(cheaper_model(&models, "deepseek-v4-pro", Some("deepseek-flash")).is_none());
    }

    #[test]
    fn explicit_choice_inherits_region_and_cannot_supply_a_provider_or_url() {
        let catalog = Catalog::builtin();
        let vendor = catalog.vendor("qwen").unwrap();
        let mut config = Config::default();
        let saved = vendor.models.iter().find(|model| !model.vision).unwrap();
        let other = vendor
            .models
            .iter()
            .find(|model| model.id != saved.id)
            .unwrap();
        config.models.planner = vendor
            .provider_string(&saved.id, Some("beijing"))
            .to_string();
        let choose = |id: &str| select(&catalog, &config, "open mail", Some(id));
        assert_eq!(
            choose(&other.id),
            Some(
                vendor
                    .provider_string(&other.id, Some("beijing"))
                    .to_string()
            )
        );
        for id in [
            FLASH,
            "unknown",
            &saved.id,
            &format!("{}@https://example.org", other.id),
        ] {
            assert_eq!(choose(id), None);
        }
    }
}
