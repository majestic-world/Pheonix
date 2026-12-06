use super::{Driver, Event, Setting, Wire, choice, rows, s, setting};
use serde_json::{Value, json};

/// Earlier servers silently ignore `serviceTierForTurn`. Do not substitute the
/// older `serviceTier` field: it would mutate the thread's saved routing.
pub(super) fn supports_turn_tier(user_agent: &str) -> bool {
    let Some((_, version)) = user_agent.split_ascii_whitespace().next().and_then(|ua| ua.rsplit_once('/')) else {
        return false;
    };
    let mut parts = version.splitn(3, '.');
    let Some(major) = parts.next().and_then(|v| v.parse::<u32>().ok()) else { return false };
    let Some(minor) = parts.next().and_then(|v| v.parse::<u32>().ok()) else { return false };
    let Some(patch) = parts.next() else { return false };
    (major, minor) > (0, 151) || ((major, minor) == (0, 151) && patch.parse::<u32>().is_ok())
}

fn advertised_tiers(model: &Value) -> impl Iterator<Item = (&str, &str)> {
    let current = rows(&model["serviceTiers"]);
    let legacy = if current.is_empty() { rows(&model["additionalSpeedTiers"]) } else { &[] };
    current.iter().map(|t| (s(t, "id"), s(t, "name")))
        .chain(legacy.iter().filter_map(Value::as_str).map(|id| match id {
            // The deprecated catalog spelled Fast this way; its request id is priority.
            "fast" => ("priority", "Fast"),
            id => (id, id),
        }))
        .filter(|(id, _)| !id.is_empty())
}

fn is_fast(id: &str, name: &str) -> bool {
    matches!(id, "priority" | "fast") || (id != "default" && name.eq_ignore_ascii_case("fast"))
}

impl Driver {
    pub(super) fn selected_model(&self) -> Option<&Value> {
        self.models.iter().find(|m| s(m, "model") == self.model)
    }

    pub(super) fn speed_settings(&self, model: &Value, opts: &mut Vec<Setting>) {
        if !self.turn_tiers_supported { return; }
        let mut tiers = Vec::new();
        let mut fast = None;
        for (id, label) in advertised_tiers(model) {
            if is_fast(id, label) {
                if !self.fast_enabled { continue; }
                fast.get_or_insert(id);
            }
            if !tiers.iter().any(|t: &super::Choice| t.id == id) {
                tiers.push(choice(id, label));
            }
        }
        if tiers.is_empty() { return; }
        if let Some(fast_id) = fast {
            // A catalog default is a suggestion to clients, not an opt-in.
            // Omission inherits only the native tier already set on the thread.
            let tier = if self.tier.is_empty() { s(&self.defaults, "tier") } else { &self.tier };
            let active = tier == fast_id || (matches!(fast_id, "fast" | "priority") && matches!(tier, "fast" | "priority"));
            opts.push(setting("fastMode", "Modo Fast", if active { "on" } else { "off" },
                vec![choice("off", "Desativado"), choice("on", "Ativado")]));
        }
        // Keep the full service-tier picker: other native speeds and the option
        // to inherit configuration are not expressible by the Fast toggle.
        tiers.insert(0, choice("", "Conforme a configuração"));
        if !tiers.iter().any(|t| t.id == "default") {
            tiers.push(choice("default", "Velocidade padrão"));
        }
        opts.push(setting("tier", "Nível de serviço", &self.tier, tiers));
    }

    pub(super) fn set_fast_mode(&mut self, on: bool) {
        // Action::Set validated the offered setting before dispatching here.
        self.tier = if on {
            self.selected_model().and_then(|model| advertised_tiers(model)
                .find(|(id, label)| is_fast(id, label)))
                .expect("validated Fast setting requires an advertised tier").0.into()
        } else {
            "default".into()
        };
    }

    pub(super) fn received_features(&mut self, result: &Value, io: &mut Wire) {
        if let Some(feature) = rows(&result["data"]).iter().find(|f| f["name"] == "fast_mode") {
            self.fast_enabled = feature["enabled"] == true;
            io.emit(Event::Options(self.settings()));
        } else if let Some(cursor) = result["nextCursor"].as_str() {
            self.rpc("experimentalFeature/list", json!({"threadId":self.thread,"cursor":cursor}), io);
        }
    }
}
