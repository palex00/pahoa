//! The `/hint_*` commands: hint settings for the room and for single slots.
//!
//! A pahoa extension; the reference only has `/option hint_cost`.

use super::*;
use crate::effect::JournalEvent;

impl Room {
    pub(super) fn server_cmd_hint_settings(
        &mut self,
        conn: ConnId,
        command: &str,
        rest: &str,
        out: &mut dyn EffectSink,
    ) {
        let reply = match command {
            "hint_settings" => {
                let lines = self.hint_settings_lines();
                self.notify_admin(conn, lines, out);
                return;
            }
            "hint_reset_all" => Ok(self.reset_all_hint_overrides(out)),
            "hint_reset" if rest.is_empty() => Err("Usage: /hint_reset <slot name>".to_string()),
            "hint_reset" => self
                .find_player(rest)
                .map(|key| self.set_hint_overrides(key, HintOverrides::default(), out)),
            setting => {
                let (value, slot) = match rest.split_once(char::is_whitespace) {
                    Some((value, slot)) => (value, slot.trim()),
                    None => (rest, ""),
                };
                self.change_hint_setting(setting, value, slot, out)
            }
        };
        let text = reply.unwrap_or_else(|refusal| refusal);
        self.admin_out(conn, text, out);
    }

    fn change_hint_setting(
        &mut self,
        setting: &str,
        value: &str,
        slot: &str,
        out: &mut dyn EffectSink,
    ) -> Result<String, String> {
        if value.is_empty() {
            return Err(format!("Usage: /{setting} <value|reset> [slot name]"));
        }
        let reset = value.eq_ignore_ascii_case("reset") || value.eq_ignore_ascii_case("default");
        if slot.is_empty() {
            if reset {
                return Err(format!(
                    "Name the slot to reset: /{setting} {value} <slot name>. \
                     /hint_reset_all resets every slot."
                ));
            }
            return self
                .apply_option(setting, value, "!admin", out)
                .map_err(|lines| lines.join(" "));
        }

        let key = self.find_player(slot)?;
        let mut overrides = self.hint_overrides.get(&key).copied().unwrap_or_default();
        match setting {
            "hint_mode" => overrides.mode = (!reset).then(|| value.parse()).transpose()?,
            "hint_cost" => overrides.cost = (!reset).then(|| value.parse()).transpose()?,
            _ => {
                overrides.total = (!reset)
                    .then(|| value.parse())
                    .transpose()
                    .map_err(|_| format!("Could not read '{value}' as a whole number."))?;
            }
        }
        Ok(self.set_hint_overrides(key, overrides, out))
    }

    /// Replace a slot's overrides, and record and announce what changed.
    fn set_hint_overrides(
        &mut self,
        key: SlotKey,
        new: HintOverrides,
        out: &mut dyn EffectSink,
    ) -> String {
        let old = if new.is_empty() {
            self.hint_overrides.remove(&key)
        } else {
            self.hint_overrides.insert(key, new)
        }
        .unwrap_or_default();

        let name = self.slot_alias(key);
        let as_text = |o: HintOverrides| {
            [
                ("hint_mode", o.mode.map(|m| m.as_text().to_string())),
                ("hint_cost", o.cost.map(|c| c.to_string())),
                ("hint_total", o.total.map(|t| t.to_string())),
            ]
        };
        for ((option, before), (_, after)) in as_text(old).into_iter().zip(as_text(new)) {
            if before == after {
                continue;
            }
            let value = after.as_deref();
            tracing::info!(slot = key.1, option, ?value, "slot hint setting changed");
            out.journal_event(JournalEvent::slot_option_changed(
                self.clock, key, &name, option, value,
            ));
        }
        if old != new {
            out.mark_dirty();
            self.push_hint_settings(key, out);
        }

        let rules = self.hint_rules(Some(key));
        if new.is_empty() {
            format!("{name} follows the room's hint settings: {rules}")
        } else {
            format!("Hint settings for {name}: {rules}")
        }
    }

    fn reset_all_hint_overrides(&mut self, out: &mut dyn EffectSink) -> String {
        let keys: Vec<SlotKey> = self.hint_overrides.keys().copied().collect();
        for key in &keys {
            self.set_hint_overrides(*key, HintOverrides::default(), out);
        }
        format!("Reset the hint settings of {} slot(s).", keys.len())
    }

    fn hint_settings_lines(&self) -> Vec<String> {
        let mut lines = vec![format!("Room: {}", self.hint_rules(None))];
        for key in self.hint_overrides.keys() {
            let rules = self.hint_rules(Some(*key));
            lines.push(format!("{}: {rules}", self.slot_alias(*key)));
        }
        lines
    }

    /// Tell a slot's clients their hint cost and points.
    pub(super) fn push_hint_settings(&self, key: SlotKey, out: &mut dyn EffectSink) {
        out.broadcast(
            Recipients::Slot(key),
            &[ServerPacket::RoomUpdate(Box::new(RoomUpdate {
                hint_points: Some(self.hint_balance(key).wire_points()),
                hint_cost: Some(self.hint_rules(Some(key)).wire_cost()),
                ..Default::default()
            }))],
        );
    }

    /// The player called `wanted`: by slot name, then ignoring case, then by
    /// alias. Seed names go first so an alias cannot shadow another slot.
    fn find_player(&self, wanted: &str) -> Result<SlotKey, String> {
        let players = || {
            self.data
                .teams()
                .flat_map(move |team| self.data.player_slots().map(move |(slot, _)| (team, *slot)))
        };
        let same = |name: &str| name.to_lowercase() == wanted.to_lowercase();

        let mut found: Vec<SlotKey> = players()
            .filter(|key| self.slot_name(*key) == wanted)
            .collect();
        if found.is_empty() {
            found = players()
                .filter(|key| same(&self.slot_name(*key)))
                .collect();
        }
        if found.is_empty() {
            found = players()
                .filter(|key| self.name_aliases.get(key).is_some_and(|alias| same(alias)))
                .collect();
        }
        match found[..] {
            [key] => Ok(key),
            [] => Err(format!("No player is called '{wanted}'.")),
            _ => Err(format!(
                "'{wanted}' matches more than one player. Use the exact slot name."
            )),
        }
    }
}
