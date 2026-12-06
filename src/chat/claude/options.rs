use std::collections::HashSet;

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Change, Choice, Event, Kind, Setting, Wire, choice, note, string};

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
    supports_fast_mode: Option<bool>,
    #[serde(default)]
    supported_effort_levels: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FastMode {
    Off,
    On,
    Cooldown,
}

impl FastMode {
    fn reported(frame: &Value) -> Option<Self> {
        // sdk_opt_in_required is the one blocker the flag itself is meant to lift.
        let reason = &frame["fast_mode_disabled_reason"];
        match frame["fast_mode_state"].as_str()? {
            "off" if reason.is_null() || reason == "sdk_opt_in_required" => Some(Self::Off),
            "on" if reason.is_null() => Some(Self::On),
            "cooldown" if reason.is_null() => Some(Self::Cooldown),
            _ => None,
        }
    }

    fn value(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::On | Self::Cooldown => "on",
        }
    }
}

#[derive(Default)]
pub(super) struct Options {
    models: Vec<Model>,
    styles: Vec<String>,
    model: String,
    effort: String,
    fast: Option<FastMode>,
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
        self.fast = FastMode::reported(&data);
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

    fn model_is(&self, requested: &str, reported: &str) -> bool {
        requested == reported || self.models.iter().any(|m| {
            m.value == requested && !m.resolved_model.is_empty() && m.resolved_model == reported
        })
    }

    pub(super) fn matches(&self, key: &str, requested: &str) -> bool {
        match key {
            "model" => self.model_is(requested, &self.model),
            "permission" => self.mode == requested,
            "thinking" => self.budget == requested,
            "effort" => self.effort == requested && self.levels().iter().any(|level| level == requested),
            "style" => self.style == requested,
            "fastMode" => self.fast_mode().is_some_and(|mode| mode.value() == requested),
            _ => false,
        }
    }

    pub(super) fn reported_model(data: &Value) -> Option<&str> {
        data["applied"]["model"].as_str()
            .or_else(|| data["effective"]["model"].as_str())
            .filter(|id| !id.is_empty())
    }

    pub(super) fn readback(&mut self, data: &Value, change: Option<&Change>, verify_fast: bool) -> bool {
        let applied = &data["applied"];
        let model = Self::reported_model(data);
        // Several aliases can resolve to the same native model. Keep the selected alias
        // only when the peer actually reports that model.
        if let (Some(model), Some(change)) = (model, change)
            && change.key == "model" && self.model_is(&change.value, model)
        {
            self.apply_model(Some(&change.value));
        } else {
            self.apply_model(model);
        }
        update(&mut self.mode, applied.get("permissionMode"));
        update(&mut self.effort, applied.get("effort"));
        update(&mut self.style, data["effective"].get("outputStyle"));
        // Merged settings alone are NOT proof of Fast support or even activation.
        // After a successful explicit change, check the flag for a policy override.
        let check_fast = change.is_some_and(|c| c.key == "fastMode")
            || (verify_fast && data["effective"].get("fastMode").is_some());
        if check_fast && self.fast.is_some() {
            self.fast = match data["effective"]["fastMode"].as_bool() {
                Some(true) if self.fast == Some(FastMode::Cooldown) => self.fast,
                Some(true) => Some(FastMode::On),
                Some(false) => Some(FastMode::Off),
                None => None,
            };
        }
        change.is_none_or(|c| {
            let reported = match c.key.as_str() {
                "model" => model.is_some(),
                "effort" => applied["effort"].is_string(),
                "style" => data["effective"]["outputStyle"].is_string(),
                "fastMode" => data["effective"]["fastMode"].is_boolean(),
                _ => false,
            };
            reported && self.matches(&c.key, &c.value)
        })
    }

    pub(super) fn observe(&mut self, frame: &Value) -> bool {
        match string(frame, "subtype") {
            "init" => {
                self.apply_model(frame["model"].as_str())
                    | update(&mut self.mode, frame.get("permissionMode"))
                    | update(&mut self.effort, frame.get("effort"))
                    | update(&mut self.style, frame.get("output_style"))
                    | self.observe_fast(frame)
            }
            "status" => update(&mut self.mode, frame.get("permissionMode")),
            _ => false,
        }
    }

    pub(super) fn observe_fast(&mut self, frame: &Value) -> bool {
        let fast = FastMode::reported(frame);
        let changed = self.fast != fast;
        self.fast = fast;
        changed
    }

    fn fast_mode(&self) -> Option<FastMode> {
        self.fast.filter(|_| {
            self.model_row()
                .is_some_and(|m| m.supports_fast_mode == Some(true))
        })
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
            "fastMode" if self.fast_mode().is_some() && matches!(value, "off" | "on") => {
                Some(json!({"subtype":"apply_flag_settings","settings":{"fastMode":value == "on"}}))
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

    pub(super) fn confirm(&mut self, change: &Change, response: &Value, observed: bool) -> bool {
        let value = change.value.as_str();
        match change.key.as_str() {
            "model" => match response.get("model") {
                Some(model) => {
                    let Some(model) = model.as_str().filter(|id| !id.is_empty()) else { return false };
                    if self.model_is(value, model) {
                        self.apply_model(Some(value));
                    } else {
                        self.apply_model(Some(model));
                    }
                }
                None if !observed => { self.apply_model(Some(value)); }
                None => {}
            },
            "effort" => value.clone_into(&mut self.effort),
            "fastMode" if self.fast.is_some() => {
                self.fast = Some(if value == "on" { FastMode::On } else { FastMode::Off });
            }
            "style" => value.clone_into(&mut self.style),
            "permission" => match response.get("mode") {
                Some(mode) => {
                    let Some(mode) = mode.as_str() else { return false };
                    mode.clone_into(&mut self.mode);
                }
                None if !observed => value.clone_into(&mut self.mode),
                None => {}
            },
            "thinking" => value.clone_into(&mut self.budget),
            _ => {}
        }
        self.matches(&change.key, value)
    }

    pub(super) fn unsupported(&mut self, key: &str) {
        if matches!(key, "fastMode" | "style" | "effort") {
            // All three use the same unsupported control request subtype.
            self.unsupported_keys
                .extend(["fastMode", "style", "effort"].map(str::to_owned));
        } else {
            self.unsupported_keys.insert(key.into());
        }
    }

    pub(super) fn publish(&mut self, io: &mut Wire) {
        let mut all = Vec::with_capacity(6);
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
        let fast = self.fast_mode();
        if let Some(fast) = fast {
            add(
                "fastMode",
                "Modo rápido",
                fast.value(),
                vec![choice("off", "Desativado"), choice("on", "Ativado")],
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
        if fast == Some(FastMode::Cooldown) {
            unavailable.push("Modo rápido em pausa por limite de uso. O Claude usa a velocidade padrão até o fim da pausa.".into());
        }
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
