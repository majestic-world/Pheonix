use std::collections::HashSet;

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Choice, Event, Kind, Setting, Wire, choice, note, string};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Model {
    value: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    resolved_model: String,
    supports_adaptive_thinking: Option<bool>,
    supports_effort: Option<bool>,
    #[serde(default)]
    supported_effort_levels: Vec<String>,
}

#[derive(Default)]
pub(super) struct Options {
    models: Vec<Model>,
    styles: Vec<String>,
    model: String,
    effort: String,
    style: String,
    mode: String,
    budget: String,
    unsupported_keys: HashSet<String>,
    availability_note: String,
}

const MODES: &[(&str, &str)] = &[
    ("default", "Normal — perguntar quando necessário"),
    ("plan", "Planejar"),
    ("dontAsk", "Negar o que exigir aprovação"),
];

impl Options {
    pub(super) fn initialize(&mut self, mut data: Value) {
        if let Value::Array(rows) = data["models"].take() {
            self.models = rows
                .into_iter()
                .filter_map(|v| serde_json::from_value::<Model>(v).ok())
                .filter(|m| !m.value.is_empty())
                .collect();
        }
        if let Value::Array(styles) = data["available_output_styles"].take() {
            self.styles = styles
                .into_iter()
                .filter_map(|s| match s {
                    Value::String(s) => Some(s),
                    _ => None,
                })
                .collect();
        }
        self.style = string(&data, "output_style").into();
        self.mode = data["current_permission_mode"]
            .as_str()
            .unwrap_or("default")
            .into();
        self.budget = "default".into();
    }

    fn model_row(&self) -> Option<&Model> {
        if self.model.is_empty() {
            return None;
        }
        self.models
            .iter()
            .find(|m| m.value == self.model)
            .or_else(|| self.models.iter().find(|m| m.resolved_model == self.model))
    }

    fn apply_model(&mut self, reported: Option<&str>) -> bool {
        let Some(id) = reported.filter(|id| !id.is_empty()) else {
            return false;
        };
        if self.model == id || self.model_row().is_some_and(|m| m.resolved_model == id) {
            return false;
        }
        let selected = self
            .models
            .iter()
            .find(|m| m.value == id)
            .or_else(|| self.models.iter().find(|m| m.resolved_model == id))
            .map_or(id, |m| m.value.as_str());
        self.model = selected.to_owned();
        self.effort.clear();
        true
    }

    pub(super) fn readback(&mut self, data: &Value) {
        let applied = &data["applied"];
        self.apply_model(
            applied["model"]
                .as_str()
                .or_else(|| data["effective"]["model"].as_str()),
        );
        update(&mut self.effort, applied.get("effort"));
        update(&mut self.style, data["effective"].get("outputStyle"));
    }

    pub(super) fn observe(&mut self, frame: &Value) -> bool {
        match string(frame, "subtype") {
            "init" => {
                self.apply_model(frame["model"].as_str())
                    | update(&mut self.mode, frame.get("permissionMode"))
                    | update(&mut self.effort, frame.get("effort"))
                    | update(&mut self.style, frame.get("output_style"))
            }
            "status" => update(&mut self.mode, frame.get("permissionMode")),
            _ => false,
        }
    }

    fn levels(&self) -> &[String] {
        self.model_row()
            .filter(|m| m.supports_effort != Some(false))
            .map_or(&[], |m| m.supported_effort_levels.as_slice())
    }

    pub(super) fn change(&self, key: &str, value: &str) -> Option<Value> {
        if self.unsupported_keys.contains(key) {
            return None;
        }
        match key {
            "model"
                if !value.trim().is_empty()
                    && (self.models.is_empty() || self.models.iter().any(|m| m.value == value)) =>
            {
                Some(json!({"subtype":"set_model","model":value}))
            }
            "effort" if self.levels().iter().any(|s| s == value) => {
                Some(json!({"subtype":"apply_flag_settings","settings":{"effortLevel":value}}))
            }
            "style" if self.styles.iter().any(|s| s == value) => {
                Some(json!({"subtype":"apply_flag_settings","settings":{"outputStyle":value}}))
            }
            "permission" if MODES.iter().any(|(mode, _)| *mode == value) => {
                Some(json!({"subtype":"set_permission_mode","mode":value}))
            }
            "thinking" => {
                let budget = if value == "default" {
                    None
                } else {
                    Some(value.parse::<u32>().ok()?)
                };
                Some(json!({"subtype":"set_max_thinking_tokens","max_thinking_tokens":budget}))
            }
            _ => None,
        }
    }

    pub(super) fn confirm(&mut self, key: &str, value: String, response: &Value) {
        match key {
            "model" => {
                self.model = value;
                self.effort.clear();
            }
            "effort" => self.effort = value,
            "style" => self.style = value,
            "permission" => {
                self.mode = response["mode"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or(value)
            }
            "thinking" => self.budget = value,
            _ => {}
        }
    }

    pub(super) fn unsupported(&mut self, key: &str) {
        if matches!(key, "style" | "effort") {
            self.unsupported_keys.insert("style".into());
            self.unsupported_keys.insert("effort".into());
        } else {
            self.unsupported_keys.insert(key.into());
        }
    }

    pub(super) fn publish(&mut self, io: &mut Wire) {
        let mut all = Vec::with_capacity(5);
        let mut unavailable = Vec::new();
        let mut add = |key: &str, label: &str, value: &str, choices: Vec<Choice>| {
            if self.unsupported_keys.contains(key) {
                unavailable.push(format!(
                    "{label}: esta versão do Claude Code não oferece alteração em sessão."
                ));
            } else {
                all.push(Setting {
                    key: key.into(),
                    label: label.into(),
                    value: value.into(),
                    choices,
                });
            }
        };
        let models = self
            .models
            .iter()
            .map(|m| {
                choice(
                    &m.value,
                    if m.display_name.is_empty() {
                        &m.value
                    } else {
                        &m.display_name
                    },
                )
            })
            .collect();
        add("model", "Modelo", &self.model, models);
        let levels = self.levels();
        if !levels.is_empty() || self.unsupported_keys.contains("effort") {
            add(
                "effort",
                "Esforço",
                &self.effort,
                levels.iter().map(|s| choice(s, s)).collect(),
            );
        }
        if !self.styles.is_empty() || self.unsupported_keys.contains("style") {
            add(
                "style",
                "Estilo de saída",
                &self.style,
                self.styles.iter().map(|s| choice(s, s)).collect(),
            );
        }
        add(
            "permission",
            "Permissões",
            &self.mode,
            MODES.iter().map(|(id, l)| choice(id, l)).collect(),
        );
        let budget_label = if self
            .model_row()
            .is_some_and(|m| m.supports_adaptive_thinking == Some(true))
        {
            "Raciocínio adaptativo (sem limite fixo; 0 desativa; default restaura)"
        } else {
            "Limite de raciocínio solicitado (tokens; 0 desativa; default restaura)"
        };
        add("thinking", budget_label, &self.budget, Vec::new());
        if levels.is_empty() && !self.unsupported_keys.contains("effort") {
            unavailable.push(
                "Esforço indisponível: o Claude Code não anunciou níveis para o modelo atual."
                    .into(),
            );
        }
        if self.styles.is_empty() && !self.unsupported_keys.contains("style") {
            unavailable
                .push("Estilo de saída indisponível: o Claude Code não anunciou opções.".into());
        }
        let info = unavailable.join("\n");
        if info != self.availability_note {
            note(
                io,
                Kind::Info,
                "claude:capabilities",
                if info.is_empty() {
                    "Controles do modelo disponíveis."
                } else {
                    &info
                },
            );
            self.availability_note = info;
        }
        io.emit(Event::Options(all));
    }
}

fn update(target: &mut String, field: Option<&Value>) -> bool {
    let Some(field) = field else { return false };
    let value = field.as_str().unwrap_or_default();
    if value == target.as_str() {
        return false;
    }
    target.clear();
    target.push_str(value);
    true
}
