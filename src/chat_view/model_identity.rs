use gpui::SharedString;

#[derive(Clone)]
pub(super) struct ModelIdentity {
    pub(super) name: SharedString,
    pub(super) provider: Option<SharedString>,
    pub(super) title: SharedString,
    pub(super) route: SharedString,
    search: SharedString,
}

impl ModelIdentity {
    pub(super) fn new(id: &str, label: &str, qualified_ids: bool) -> Self {
        let route = SharedString::from(id.to_owned());
        let label = label.trim();
        let (group, label) = if qualified_ids {
            // The ACP adapter preserves a named option group as `group / name`.
            label
                .split_once(" / ")
                .filter(|(group, _)| !group.trim().is_empty())
                .map_or((None, label), |(group, name)| {
                    (Some(group.trim()), name.trim())
                })
        } else {
            (None, label)
        };
        let parts = if qualified_ids {
            id.split_once('/')
                .filter(|(provider, model)| !provider.is_empty() && !model.is_empty())
        } else {
            None
        };
        let provider = group
            .map(|name| SharedString::from(name.to_owned()))
            .or_else(|| parts.map(|(provider, _)| provider_title(provider)));
        let name = if label.is_empty() || label == id {
            parts.map_or_else(|| route.clone(), |(_, model)| model.to_owned().into())
        } else {
            SharedString::from(label.to_owned())
        };
        let title = provider.as_ref().map_or_else(
            || name.clone(),
            |provider| format!("{provider} · {name}").into(),
        );
        let search = format!("{}\n{name}\n{id}", provider.as_deref().unwrap_or_default())
            .to_lowercase()
            .into();
        Self {
            name,
            provider,
            title,
            route,
            search,
        }
    }

    pub(super) fn matches(&self, query: &str) -> bool {
        query.split_whitespace().all(|term| {
            if !term.chars().any(char::is_uppercase) {
                self.search.contains(term)
            } else if term.is_ascii() {
                self.search
                    .as_bytes()
                    .windows(term.len())
                    .any(|window| window.eq_ignore_ascii_case(term.as_bytes()))
            } else {
                self.search.contains(term.to_lowercase().as_str())
            }
        })
    }
}

fn provider_title(provider: &str) -> SharedString {
    match provider {
        "openai" => "OpenAI".into(),
        "openrouter" => "OpenRouter".into(),
        "xai" => "xAI".into(),
        "aws" => "AWS".into(),
        _ => {
            let mut name = provider.to_owned();
            if provider.starts_with(|c: char| c.is_ascii_lowercase())
                && !provider.bytes().any(|b| b.is_ascii_uppercase())
            {
                name[..1].make_ascii_uppercase();
            }
            name.into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn homonyms_keep_distinct_providers_and_exact_routes() {
        let venice = ModelIdentity::new("venice/deepseek-v3", "DeepSeek", true);
        let router = ModelIdentity::new("openrouter/deepseek/deepseek-v3:free", "DeepSeek", true);
        assert_eq!(venice.title.as_ref(), "Venice · DeepSeek");
        assert_eq!(router.title.as_ref(), "OpenRouter · DeepSeek");
        assert_eq!(router.name.as_ref(), "DeepSeek");
        assert_eq!(
            router.route.as_ref(),
            "openrouter/deepseek/deepseek-v3:free"
        );
        assert!(router.matches("V3:FREE openrouter"));
        assert!(!venice.matches("V3:FREE"));
    }

    #[test]
    fn route_fallback_drops_only_the_first_namespace() {
        let id = "xAI/team/model:fast";
        for label in [id, ""] {
            let model = ModelIdentity::new(id, label, true);
            assert_eq!(model.provider.as_deref(), Some("xAI"));
            assert_eq!(model.title.as_ref(), "xAI · team/model:fast");
            assert_eq!(model.route.as_ref(), id);
        }
    }

    #[test]
    fn grouped_acp_names_preserve_spelling_and_do_not_repeat_the_route_prefix() {
        let model = ModelIdentity::new("my-api/models/v1", "My API / my-api/models/v1", true);
        assert_eq!(model.title.as_ref(), "My API · models/v1");
        assert!(model.matches("my-api API v1"));
        let opaque = ModelIdentity::new("opaque-key", "Lab API / Prototype", true);
        assert_eq!(opaque.title.as_ref(), "Lab API · Prototype");
    }

    #[test]
    fn opaque_or_unsupported_routes_do_not_invent_a_provider() {
        for (id, label, qualified, title) in [
            ("unmapped", "Friendly", true, "Friendly"),
            ("/model", "", true, "/model"),
            ("provider/", "", true, "provider/"),
            ("team/model", "", false, "team/model"),
            ("team/model", "Family / Size", false, "Family / Size"),
        ] {
            let model = ModelIdentity::new(id, label, qualified);
            assert!(model.provider.is_none());
            assert_eq!(model.title.as_ref(), title);
        }
    }

    #[test]
    fn search_requires_every_term_but_not_field_order() {
        let model = ModelIdentity::new("venice/token:trial", "Éclair XL", true);
        assert!(model.matches(" XL\tVEN\nTRIAL ÉCL "));
        assert!(model.matches("écl trial"));
        assert!(model.matches(" \t "));
        assert!(!model.matches("trial unlimited"));
    }
}
