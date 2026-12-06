use super::super::{Choice, Setting};
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Route {
    Select,
    Boolean,
    LegacyModel,
    LegacyMode,
}

pub(super) struct Control {
    pub(super) setting: Setting,
    pub(super) route: Route,
}

impl Control {
    pub(super) fn change(&self, session: &str, value: &str) -> Option<(&'static str, Value)> {
        let s = &self.setting;
        if !s.choices.iter().any(|c| c.id == value) {
            return None;
        }
        Some(match self.route {
            Route::Select => (
                "session/set_config_option",
                json!({"sessionId":session, "configId":s.key, "value":value}),
            ),
            Route::Boolean => (
                "session/set_config_option",
                json!({"sessionId":session, "configId":s.key, "type":"boolean", "value":value == "true"}),
            ),
            Route::LegacyModel => (
                "session/set_model",
                json!({"sessionId":session, "modelId":value}),
            ),
            Route::LegacyMode => (
                "session/set_mode",
                json!({"sessionId":session, "modeId":value}),
            ),
        })
    }
}

fn choice(v: &Value, field: &str, group: Option<&str>) -> Option<Choice> {
    let id = v[field].as_str()?;
    let name = v["name"].as_str().unwrap_or(id);
    let label = match group {
        Some(group) => format!("{group} / {name}"),
        None => name.to_owned(),
    };
    Some(Choice {
        id: id.to_owned(),
        label,
    })
}

fn config(v: &Value) -> Option<Control> {
    let key = v["id"].as_str()?;
    let (route, value, choices) = match v["type"].as_str()? {
        "select" => {
            let options = v["options"].as_array()?;
            let mut choices = Vec::with_capacity(options.len());
            for option in options {
                if let Some(group) = option["options"].as_array() {
                    let name = option["name"].as_str();
                    choices.extend(group.iter().filter_map(|o| choice(o, "value", name)));
                } else if let Some(c) = choice(option, "value", None) {
                    choices.push(c);
                }
            }
            (
                Route::Select,
                v["currentValue"].as_str()?.to_owned(),
                choices,
            )
        }
        "boolean" => (
            Route::Boolean,
            v["currentValue"].as_bool()?.to_string(),
            vec![
                Choice {
                    id: "false".into(),
                    label: "Desativado".into(),
                },
                Choice {
                    id: "true".into(),
                    label: "Ativado".into(),
                },
            ],
        ),
        _ => return None,
    };
    (!choices.is_empty()).then(|| Control {
        route,
        setting: Setting {
            key: key.to_owned(),
            label: v["name"].as_str().unwrap_or(key).to_owned(),
            value,
            choices,
        },
    })
}

pub(super) fn configs(values: &[Value]) -> Vec<Control> {
    values.iter().filter_map(config).collect()
}

pub(super) fn initial(result: &Value) -> Vec<Control> {
    if let Some(options) = result["configOptions"].as_array() {
        return configs(options);
    }
    let mut controls = Vec::new();
    for (route, field, key, label, current, available, id_field) in [
        (
            Route::LegacyModel,
            "models",
            "model",
            "Modelo",
            "currentModelId",
            "availableModels",
            "modelId",
        ),
        (
            Route::LegacyMode,
            "modes",
            "mode",
            "Modo",
            "currentModeId",
            "availableModes",
            "id",
        ),
    ] {
        let data = &result[field];
        if let (Some(value), Some(options)) = (data[current].as_str(), data[available].as_array()) {
            let choices: Vec<_> = options
                .iter()
                .filter_map(|o| choice(o, id_field, None))
                .collect();
            if !choices.is_empty() {
                controls.push(Control {
                    route,
                    setting: Setting {
                        key: key.into(),
                        label: label.into(),
                        value: value.into(),
                        choices,
                    },
                });
            }
        }
    }
    controls
}
