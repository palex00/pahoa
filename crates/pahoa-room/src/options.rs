//! Runtime-adjustable room settings.
//!
//! Defaults follow the standalone server (`settings.py:525-632`); WebHost
//! overrides several of these at construction (`customserver.py:74-76`), and
//! `/option` may change any of them while the room is live.

use pahoa_proto::Permission;
use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

/// A hint price in percent, held in exact hundredths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HintCost(u64);

impl HintCost {
    pub fn hundredths(self) -> u64 {
        self.0
    }

    /// `None` above what [`FromStr`] can produce.
    pub fn from_hundredths(hundredths: u64) -> Option<Self> {
        (hundredths / 100 <= u64::from(u32::MAX)).then_some(Self(hundredths))
    }

    /// The point cost of one hint for a slot with `total_locations`.
    ///
    /// `max(1, int(hint_cost * 0.01 * total))`, or 0 when hints are free
    /// (`MultiServer.py:729-732`). Whole percentages keep that float formula,
    /// rounding quirks included; fractions have no reference and are exact.
    pub fn for_locations(self, total_locations: usize) -> i64 {
        if self.0 == 0 {
            return 0;
        }
        let raw = if self.0.is_multiple_of(100) {
            ((self.0 / 100) as f64 * 0.01 * total_locations as f64) as i64
        } else {
            let exact = u128::from(self.0) * total_locations as u128 / 10_000;
            i64::try_from(exact).unwrap_or(i64::MAX)
        };
        raw.max(1)
    }

    /// The value clients are told. The protocol field is an int, so fractions
    /// round up: a client may overestimate a price but never underestimate it.
    pub fn wire(self) -> u32 {
        u32::try_from(self.0.div_ceil(100)).unwrap_or(u32::MAX)
    }

    /// A JSON number, still an integer for whole percentages.
    pub fn to_json(self) -> serde_json::Value {
        if self.0.is_multiple_of(100) {
            (self.0 / 100).into()
        } else {
            (self.0 as f64 / 100.0).into()
        }
    }
}

impl From<u32> for HintCost {
    fn from(percent: u32) -> Self {
        Self(u64::from(percent) * 100)
    }
}

impl fmt::Display for HintCost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (whole, fraction) = (self.0 / 100, self.0 % 100);
        match fraction {
            0 => write!(f, "{whole}"),
            n if n % 10 == 0 => write!(f, "{whole}.{}", n / 10),
            n => write!(f, "{whole}.{n:02}"),
        }
    }
}

impl FromStr for HintCost {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let parse = || {
            let number = text.strip_suffix('%').unwrap_or(text);
            let (whole, fraction) = number.split_once('.').unwrap_or((number, "0"));
            let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
            if !digits(whole) || !digits(fraction) || fraction.len() > 2 {
                return None;
            }
            let whole: u32 = whole.parse().ok()?;
            let hundredths: u64 = format!("{fraction:0<2}").parse().ok()?;
            Some(Self(u64::from(whole) * 100 + hundredths))
        };
        parse().ok_or_else(|| {
            format!("Could not read '{text}' as a percentage with at most two decimals.")
        })
    }
}

/// How a slot pays for hints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HintMode {
    /// Points, at a percentage of the slot's locations. The reference's rule.
    #[default]
    Percent,
    /// A fixed number of hints for the whole game; points are ignored.
    Total,
    /// Points first, then a fixed number of free hints.
    Hybrid,
}

impl HintMode {
    pub const ALL: [Self; 3] = [Self::Percent, Self::Total, Self::Hybrid];

    pub fn as_text(self) -> &'static str {
        match self {
            Self::Percent => "percent",
            Self::Total => "total",
            Self::Hybrid => "hybrid",
        }
    }
}

impl FromStr for HintMode {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|mode| mode.as_text().eq_ignore_ascii_case(text))
            .ok_or_else(|| {
                format!("Unrecognized hint_mode value '{text}', known: percent, total, hybrid")
            })
    }
}

/// One slot's deviations from the room's hint settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HintOverrides {
    pub mode: Option<HintMode>,
    pub cost: Option<HintCost>,
    pub total: Option<u32>,
}

impl HintOverrides {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// The hint settings in force for one slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HintRules {
    pub mode: HintMode,
    pub cost: HintCost,
    pub total: u32,
}

impl HintRules {
    /// What a slot can still spend, given every hint it has bought so far.
    ///
    /// `used` is one count across all modes, so switching mode never refills
    /// or forgets anything.
    pub fn balance(&self, earned: i64, total_locations: usize, used: i64) -> HintBalance {
        let cost = self.cost.for_locations(total_locations);
        let total = i64::from(self.total);
        let (points, hints_left, overdrawn) = match self.mode {
            HintMode::Percent => (earned - cost * used, 0, 0),
            HintMode::Total => (earned, (total - used).max(0), 0),
            HintMode::Hybrid if cost == 0 => (earned, total, 0),
            HintMode::Hybrid => {
                let by_points = used.min(earned / cost);
                let left = total - (used - by_points);
                (earned - cost * by_points, left.max(0), (-left).max(0))
            }
        };
        HintBalance {
            rules: *self,
            total_locations,
            cost,
            points,
            hints_left,
            overdrawn,
        }
    }

    /// `hint_cost` as clients should see it. In total mode it is 1, the
    /// cheapest price that does not read as "free".
    pub fn wire_cost(&self) -> u32 {
        match self.mode {
            HintMode::Total => 1,
            HintMode::Percent | HintMode::Hybrid => self.cost.wire(),
        }
    }
}

impl fmt::Display for HintRules {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { mode, cost, total } = self;
        match mode {
            HintMode::Percent => write!(f, "percent mode, {cost}% per hint"),
            HintMode::Total => write!(f, "total mode, {total} hint(s)"),
            HintMode::Hybrid => {
                write!(f, "hybrid mode, {cost}% per hint plus {total} free hint(s)")
            }
        }
    }
}

/// A slot's hint funds at one moment. See [`HintRules::balance`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HintBalance {
    pub rules: HintRules,
    total_locations: usize,
    /// Points per hint. Meaningless in total mode.
    pub cost: i64,
    pub points: i64,
    /// Hints left that cost no points. Always 0 in percent mode.
    pub hints_left: i64,
    /// Hybrid mode: hints used beyond what the settings now allow. Points pay
    /// these off before they buy another one.
    overdrawn: i64,
}

fn counted(n: i64, noun: &str) -> String {
    let plural = if n == 1 { "" } else { "s" };
    format!("{n} {noun}{plural}")
}

impl HintBalance {
    pub fn unlimited(&self) -> bool {
        self.rules.mode != HintMode::Total && self.cost == 0
    }

    pub fn can_afford(&self) -> bool {
        let by_points = self.rules.mode != HintMode::Total && self.points >= self.cost;
        by_points || self.hints_left > 0
    }

    /// The answer to a bare `!hint`, given how many locations are unchecked.
    pub fn quote(&self, check_points: u32, unchecked: usize) -> Vec<String> {
        let total = self.rules.total;
        let mut lines = Vec::new();
        if self.rules.mode == HintMode::Total {
            lines.push(format!(
                "You have {} of {total} hints left.",
                self.hints_left
            ));
        } else if self.unlimited() {
            lines.push("Hints are free.".to_string());
        } else {
            lines.push(format!(
                "A hint costs {} ({}% of your {}). You get {} per location checked.",
                counted(self.cost, "point"),
                self.rules.cost,
                counted(self.total_locations as i64, "location"),
                counted(i64::from(check_points), "point"),
            ));
            let affordable = (self.points / self.cost).max(0);
            let mut line = format!("You can afford {}.", counted(affordable, "hint"));
            if let Some(checks) = self.checks_to_next(check_points)
                && checks <= unchecked as i64
            {
                let checks = counted(checks, "more location");
                line.push_str(&format!(" Check {checks} for another one."));
            }
            lines.push(line);
            if self.rules.mode == HintMode::Hybrid {
                lines.push(format!(
                    "You also have {} of {total} free hints left.",
                    self.hints_left
                ));
            }
        }
        lines
    }

    /// How many more checks buy one more hint, or `None` if checks earn nothing.
    fn checks_to_next(&self, check_points: u32) -> Option<i64> {
        if check_points == 0 {
            return None;
        }
        let affordable = (self.points / self.cost).max(0);
        let missing = self.cost * (affordable + self.overdrawn + 1) - self.points;
        Some((missing as u64).div_ceil(u64::from(check_points)) as i64)
    }

    /// Why another hint cannot be paid for.
    pub fn shortfall(&self) -> String {
        let Self { cost, points, .. } = self;
        let total = self.rules.total;
        match self.rules.mode {
            HintMode::Percent => format!("You have {points} and need at least {cost}."),
            HintMode::Total => format!("You have 0 of {total} hints left."),
            HintMode::Hybrid => format!(
                "You have {points} points and need at least {cost}, with 0 of {total} free \
                 hints left."
            ),
        }
    }

    /// `hint_points` as clients should see it.
    ///
    /// Clients only know points and a percentage, so hints that cost no points
    /// are converted at the price the client will compute for itself.
    pub fn wire_points(&self) -> i64 {
        let price = HintCost::from(self.rules.wire_cost()).for_locations(self.total_locations);
        match self.rules.mode {
            HintMode::Percent => self.points,
            HintMode::Total => self.hints_left * price,
            HintMode::Hybrid => self.points + self.hints_left * price,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RoomOptions {
    /// Required by every client on `Connect`. `None` means no password.
    ///
    /// Mutually exclusive with [`slot_passwords`](Self::slot_passwords): a room
    /// has one password, a password per slot, or none at all.
    pub password: Option<String>,
    /// Per-slot passwords, keyed by slot number.
    ///
    /// `None` means the mode is off. `Some` means it is **in force**, and a
    /// slot missing from the map is **refused**, not admitted: the map says
    /// who holds a key, not who needs one.
    ///
    /// That is deliberate and it fails closed. `PAHOA_SLOT_PASSWORDS` arrives
    /// as JSON from another system, and a map that is merely *incomplete* would
    /// otherwise produce a room where most slots need a credential and one does
    /// not, with nothing anywhere saying so. The likeliest way to get there is
    /// building the map from a slot list that filters out spectators, leaving
    /// the one slot that watches every world as the single unauthenticated
    /// door.
    ///
    /// It also makes clearing a slot's password a **lock**, not an opening,
    /// which is the useful answer during live abuse: one call bars a slot
    /// without restarting the room or disturbing anyone else.
    ///
    /// Checked *after* the slot name is resolved, unlike
    /// [`password`](Self::password), which can be checked before anything about
    /// the client is known.
    pub slot_passwords: Option<BTreeMap<u32, String>>,
    /// Enables `!admin login`. `None` disables remote administration entirely.
    pub server_password: Option<String>,
    /// Hint price as a *percentage* of a slot's total locations, not an
    /// absolute cost. Zero makes hints free.
    pub hint_cost: HintCost,
    pub hint_mode: HintMode,
    /// Hints per slot in total mode, or free hints per slot in hybrid mode.
    pub hint_total: u32,
    pub location_check_points: u32,
    pub release_mode: Permission,
    pub collect_mode: Permission,
    pub remaining_mode: Permission,
    pub countdown_mode: Permission,
    pub item_cheat: bool,
    /// 0 = exact version match required, 1 = strict, 2 = permissive.
    pub compatibility: u8,
    /// Server tags advertised in `RoomInfo`.
    pub tags: Vec<String>,
}

impl Default for RoomOptions {
    fn default() -> Self {
        Self {
            password: None,
            slot_passwords: None,
            server_password: None,
            hint_cost: 10.into(),
            hint_mode: HintMode::Percent,
            hint_total: 0,
            location_check_points: 1,
            release_mode: Permission::Auto,
            collect_mode: Permission::Auto,
            remaining_mode: Permission::Goal,
            countdown_mode: Permission::Enabled,
            item_cheat: true,
            compatibility: 2,
            tags: vec!["AP".to_string()],
        }
    }
}

impl RoomOptions {
    /// The room-wide point cost of one hint for a slot with `total_locations`.
    pub fn hint_cost_for(&self, total_locations: usize) -> i64 {
        self.hint_cost.for_locations(total_locations)
    }

    /// The room's hint settings with one slot's overrides applied.
    pub fn hint_rules(&self, overrides: HintOverrides) -> HintRules {
        HintRules {
            mode: overrides.mode.unwrap_or(self.hint_mode),
            cost: overrides.cost.unwrap_or(self.hint_cost),
            total: overrides.total.unwrap_or(self.hint_total),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_cost_is_a_percentage_with_a_floor_of_one() {
        let o = RoomOptions {
            hint_cost: 10.into(),
            ..Default::default()
        };
        assert_eq!(o.hint_cost_for(1000), 100);
        assert_eq!(o.hint_cost_for(50), 5);
        // Truncates toward zero, then floors at 1 so hints are never free by
        // accident in a small world.
        assert_eq!(o.hint_cost_for(5), 1);
        assert_eq!(o.hint_cost_for(1), 1);
    }

    #[test]
    fn zero_hint_cost_means_free() {
        let o = RoomOptions {
            hint_cost: 0.into(),
            ..Default::default()
        };
        assert_eq!(o.hint_cost_for(1000), 0);
        assert_eq!(o.hint_cost_for(1), 0);
    }

    fn cost(text: &str) -> HintCost {
        text.parse().unwrap()
    }

    fn rules(mode: HintMode, percent: &str, total: u32) -> HintRules {
        HintRules {
            mode,
            cost: cost(percent),
            total,
        }
    }

    #[test]
    fn a_fractional_cost_is_exact_and_truncates() {
        assert_eq!(cost("7.5").for_locations(200), 15);
        assert_eq!(cost("7.5").for_locations(100), 7);
        assert_eq!(cost("0.25").for_locations(400), 1);
        assert_eq!(cost("0.01").for_locations(10), 1);
    }

    #[test]
    fn a_whole_cost_keeps_the_reference_float_rounding() {
        // `int(29 * 0.01 * 100)` is 28 in Python.
        assert_eq!(cost("29").for_locations(100), 28);
        assert_eq!(cost("29.0").for_locations(100), 28);
    }

    #[test]
    fn percent_mode_matches_the_reference_for_every_whole_cost() {
        for percent in 0..=100u32 {
            let r = rules(HintMode::Percent, &percent.to_string(), 0);
            for total in [1usize, 7, 50, 131, 999, 4321] {
                let cost = match percent {
                    0 => 0,
                    _ => ((f64::from(percent) * 0.01 * total as f64) as i64).max(1),
                };
                let b = r.balance(30, total, 2);
                assert_eq!((b.cost, b.points), (cost, 30 - 2 * cost));
                assert_eq!((r.wire_cost(), b.wire_points()), (percent, b.points));
            }
        }
    }

    #[test]
    fn a_cost_reads_back_as_it_was_written() {
        for (text, shown) in [
            ("10", "10"),
            ("7.5", "7.5"),
            ("7.50%", "7.5"),
            ("7.05", "7.05"),
            ("0.25", "0.25"),
        ] {
            assert_eq!(cost(text).to_string(), shown);
            assert_eq!(cost(text).to_json().to_string(), shown);
        }
        for bad in ["", "-5", "7.555", "7.", ".5", "1e3", "NaN", "4294967296"] {
            assert!(bad.parse::<HintCost>().is_err(), "{bad:?} parsed");
        }
    }

    #[test]
    fn clients_are_told_a_fraction_rounded_up() {
        assert_eq!(cost("7.5").wire(), 8);
        assert_eq!(cost("0.01").wire(), 1);
        assert_eq!(cost("10").wire(), 10);
        assert_eq!(cost("0").wire(), 0);
    }

    #[test]
    fn total_mode_counts_every_hint_and_ignores_points() {
        let r = rules(HintMode::Total, "0", 5);
        assert_eq!(r.balance(1000, 100, 3).hints_left, 2);
        assert!(!r.balance(1000, 100, 5).can_afford());
        assert_eq!(r.balance(1000, 100, 9).hints_left, 0);
        assert!(!r.balance(0, 100, 0).unlimited());
    }

    #[test]
    fn hybrid_mode_spends_points_before_free_hints() {
        let r = rules(HintMode::Hybrid, "10", 2);
        let funds = |earned, used| {
            let b = r.balance(earned, 100, used);
            (b.points, b.hints_left)
        };
        assert_eq!(funds(15, 0), (15, 2));
        assert_eq!(funds(15, 1), (5, 2));
        assert_eq!(funds(15, 2), (5, 1));
        assert_eq!(funds(15, 3), (5, 0));
        assert!(!r.balance(15, 100, 3).can_afford());
        // More hints used than the settings now allow: earned points pay off
        // the excess before they buy anything.
        assert_eq!(funds(25, 5), (5, 0));
        assert!(!r.balance(50, 100, 7).can_afford());
        assert!(r.balance(60, 100, 7).can_afford());
    }

    #[test]
    fn clients_compute_the_right_number_of_hints() {
        for (r, earned, used, hints) in [
            (rules(HintMode::Percent, "10", 9), 120, 1, 1),
            (rules(HintMode::Total, "10", 5), 1000, 2, 3),
            (rules(HintMode::Hybrid, "10", 4), 120, 3, 3),
        ] {
            let balance = r.balance(earned, 500, used);
            let price = HintCost::from(r.wire_cost()).for_locations(500);
            assert_eq!(balance.wire_points() / price, hints, "{r}");
        }
    }

    #[test]
    fn a_quote_counts_locations_rather_than_points() {
        let quote = |r: HintRules, earned, used, check_points, unchecked| {
            r.balance(earned, 200, used).quote(check_points, unchecked)
        };
        let percent = rules(HintMode::Percent, "7.5", 0);
        assert_eq!(
            quote(percent, 40, 0, 2, 100),
            [
                "A hint costs 15 points (7.5% of your 200 locations). \
                 You get 2 points per location checked.",
                "You can afford 2 hints. Check 3 more locations for another one.",
            ]
        );
        // In debt by 5, so the next hint is 20 points away.
        assert_eq!(
            quote(percent, 10, 1, 1, 100)[1],
            "You can afford 0 hints. Check 20 more locations for another one."
        );
        // Nothing is promised that checking cannot deliver.
        assert_eq!(quote(percent, 40, 0, 2, 2)[1], "You can afford 2 hints.");
        assert_eq!(quote(percent, 40, 0, 0, 100)[1], "You can afford 2 hints.");

        let total = rules(HintMode::Total, "7.5", 5);
        assert_eq!(quote(total, 40, 2, 1, 100), ["You have 3 of 5 hints left."]);
        let free = rules(HintMode::Percent, "0", 0);
        assert_eq!(quote(free, 0, 9, 1, 100), ["Hints are free."]);
    }

    #[test]
    fn a_hybrid_quote_lists_free_hints_and_works_off_the_excess_first() {
        let r = rules(HintMode::Hybrid, "10", 2);
        let quote = |earned, used| r.balance(earned, 100, used).quote(1, 100);
        assert_eq!(
            quote(25, 1)[1..],
            [
                "You can afford 1 hint. Check 5 more locations for another one.",
                "You also have 2 of 2 free hints left.",
            ]
        );
        // Two by points, two free and one too many, which costs 10 points extra.
        assert_eq!(
            quote(25, 5)[1],
            "You can afford 0 hints. Check 15 more locations for another one."
        );
    }

    #[test]
    fn overrides_apply_one_setting_at_a_time() {
        let room = RoomOptions {
            hint_mode: HintMode::Hybrid,
            hint_total: 3,
            ..Default::default()
        };
        let slot = HintOverrides {
            cost: Some(cost("7.5")),
            ..Default::default()
        };
        assert_eq!(room.hint_rules(slot), rules(HintMode::Hybrid, "7.5", 3));
    }
}
