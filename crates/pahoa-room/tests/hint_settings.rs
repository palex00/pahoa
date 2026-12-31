//! Hint modes, fractional costs and per-slot hint settings.

mod common;

use common::*;
use pahoa_proto::server::{PrintJsonType, RoomUpdate};
use pahoa_proto::{ClientPacket, ServerPacket, client as cmd};
use pahoa_room::{ConnId, HintMode, Recorder, Room, RoomOptions, Snapshot};

const FIXTURE: &str = "AP_14318265276849580066.archipelago";

fn options(hint_mode: HintMode, hint_cost: &str, hint_total: u32) -> RoomOptions {
    RoomOptions {
        server_password: Some("hunter2".to_string()),
        hint_cost: hint_cost.parse().unwrap(),
        hint_mode,
        hint_total,
        ..Default::default()
    }
}

/// A room with one logged-in player who has no hints yet.
fn setup(options: RoomOptions) -> (Room, ConnId, u32) {
    let data = load(FIXTURE).unwrap();
    let (slot, name, game) = richest_player(&data);
    let mut room = room_for(data, options);
    let conn = join(&mut room, 1, &name, &game, 0b111);
    room.set_hints((0, slot), Vec::new());
    say(&mut room, conn, "!admin login hunter2");
    (room, conn, slot)
}

fn say(room: &mut Room, conn: ConnId, text: &str) -> Recorder {
    let mut sink = Recorder::default();
    let packet = ClientPacket::Say(cmd::Say {
        text: pahoa_proto::Arg::Ok(text.to_string()),
    });
    room.handle(conn, packet, &mut sink);
    sink
}

/// Every private reply to `conn`, from `!` and `/` commands alike.
fn replies(sink: &Recorder, conn: ConnId, room: &Room) -> Vec<String> {
    sink.packets_for(conn, room)
        .into_iter()
        .filter_map(|p| match p {
            ServerPacket::PrintJSON(m)
                if matches!(
                    m.print_type,
                    Some(PrintJsonType::AdminCommandResult | PrintJsonType::CommandResult)
                ) =>
            {
                Some(
                    m.data
                        .iter()
                        .filter_map(|part| part.text.as_deref())
                        .collect(),
                )
            }
            _ => None,
        })
        .collect()
}

fn admin(room: &mut Room, conn: ConnId, command: &str) -> String {
    let sink = say(room, conn, &format!("!admin {command}"));
    replies(&sink, conn, room).join("\n")
}

fn updates(sink: &Recorder, conn: ConnId, room: &Room) -> Vec<RoomUpdate> {
    sink.packets_for(conn, room)
        .into_iter()
        .filter_map(|p| match p {
            ServerPacket::RoomUpdate(u) => Some((**u).clone()),
            _ => None,
        })
        .collect()
}

/// Ask for one more copy of the player's most common item.
fn hint(room: &mut Room, conn: ConnId, slot: u32) -> String {
    let item = most_owed_item(room, slot).unwrap();
    let sink = say(room, conn, &format!("!hint {item}"));
    replies(&sink, conn, room).join("\n")
}

/// The hints `conn` was sent, as `(finding player, location, found)`.
fn shown(sink: &Recorder, conn: ConnId, room: &Room) -> Vec<(u32, i64, bool)> {
    sink.packets_for(conn, room)
        .into_iter()
        .filter_map(|p| match p {
            ServerPacket::PrintJSON(m) if m.print_type == Some(PrintJsonType::Hint) => {
                let item = m.item.unwrap();
                Some((item.player, item.location, m.found.unwrap()))
            }
            _ => None,
        })
        .collect()
}

/// Check the location a hint points at.
fn find(room: &mut Room, hint: (u32, i64, bool)) {
    room.register_location_checks((0, hint.0), &[hint.1], &mut Recorder::default());
}

fn used(room: &Room, slot: u32) -> i64 {
    room.hints_used((0, slot))
}

/// Check locations until the slot has earned `points`.
fn earn(room: &mut Room, slot: u32, points: usize) {
    let data = room.multidata().clone();
    let locations: Vec<i64> = data
        .locations
        .for_slot(slot)
        .iter()
        .filter(|entry| entry.receiver != slot)
        .map(|entry| entry.location)
        .take(points)
        .collect();
    assert_eq!(locations.len(), points, "the slot has too few locations");
    room.register_location_checks((0, slot), &locations, &mut Recorder::default());
}

fn another_player(room: &Room, not: u32) -> (u32, String, String) {
    let (slot, info) = room
        .multidata()
        .player_slots()
        .find(|(slot, _)| **slot != not)
        .expect("a second player");
    (*slot, info.name.clone(), info.game.clone())
}

#[test]
fn total_mode_grants_exactly_that_many_hints_without_points() {
    if skip_without(FIXTURE) {
        return;
    }
    let (mut room, conn, slot) = setup(options(HintMode::Total, "10", 2));

    let quote = say(&mut room, conn, "!hint");
    assert_eq!(
        replies(&quote, conn, &room),
        [
            "You have 2 of 2 hints left.",
            "Use !hints to list your active hints."
        ]
    );

    hint(&mut room, conn, slot);
    hint(&mut room, conn, slot);
    assert_eq!(used(&room, slot), 2);
    let refused = hint(&mut room, conn, slot);
    assert_eq!(used(&room, slot), 2);
    assert_eq!(refused, "You can't afford another hint right now!");
}

#[test]
fn a_total_of_zero_means_no_hints_even_when_the_cost_is_zero() {
    if skip_without(FIXTURE) {
        return;
    }
    let (mut room, conn, slot) = setup(options(HintMode::Total, "0", 0));
    hint(&mut room, conn, slot);
    assert_eq!(used(&room, slot), 0);
}

#[test]
fn switching_mode_keeps_counting_hints_already_used() {
    if skip_without(FIXTURE) {
        return;
    }
    let (mut room, conn, slot) = setup(options(HintMode::Total, "10", 3));
    hint(&mut room, conn, slot);
    hint(&mut room, conn, slot);

    admin(&mut room, conn, "/hint_mode percent");
    let balance = room.hint_balance((0, slot));
    assert_eq!(balance.points, -2 * balance.cost);

    admin(&mut room, conn, "/hint_mode total");
    assert_eq!(room.hint_balance((0, slot)).hints_left, 1);
}

#[test]
fn hybrid_mode_uses_points_first_and_free_hints_after() {
    if skip_without(FIXTURE) {
        return;
    }
    // 0.01% rounds up to a price of one point.
    let (mut room, conn, slot) = setup(options(HintMode::Hybrid, "0.01", 1));
    earn(&mut room, slot, 1);
    let left = |room: &Room| {
        let b = room.hint_balance((0, slot));
        (b.points, b.hints_left)
    };
    assert_eq!(left(&room), (1, 1));
    hint(&mut room, conn, slot);
    assert_eq!(left(&room), (0, 1));
    hint(&mut room, conn, slot);
    assert_eq!(left(&room), (0, 0));
    hint(&mut room, conn, slot);
    assert_eq!(used(&room, slot), 2);
}

#[test]
fn a_decimal_cost_is_set_exactly_and_sent_rounded_up() {
    if skip_without(FIXTURE) {
        return;
    }
    let (mut room, conn, _) = setup(options(HintMode::Percent, "10", 0));
    let sink = say(&mut room, conn, "!admin /hint_cost 7.5");
    assert_eq!(replies(&sink, conn, &room), ["Set option hint_cost to 7.5"]);
    assert_eq!(room.options.hint_cost, "7.5".parse().unwrap());
    assert_eq!(updates(&sink, conn, &room)[0].hint_cost, Some(8));
}

#[test]
fn a_slot_override_changes_that_slot_only_and_can_be_reset() {
    if skip_without(FIXTURE) {
        return;
    }
    let (mut room, conn, slot) = setup(options(HintMode::Percent, "10", 0));
    let (other, name, game) = another_player(&room, slot);
    let other_conn = join(&mut room, 2, &name, &game, 0b111);

    let sink = say(&mut room, conn, &format!("!admin /hint_cost 2.5 {name}"));
    assert_eq!(updates(&sink, other_conn, &room)[0].hint_cost, Some(3));
    assert!(updates(&sink, conn, &room).is_empty());
    admin(&mut room, conn, &format!("/hint_total 4 {name}"));
    admin(&mut room, conn, &format!("/hint_mode hybrid {name}"));

    let rules = |room: &Room, slot| room.hint_rules(Some((0, slot))).to_string();
    let room_rules = "percent mode, 10% per hint";
    assert_eq!(
        rules(&room, other),
        "hybrid mode, 2.5% per hint plus 4 free hint(s)"
    );
    assert_eq!(rules(&room, slot), room_rules);
    let listed = admin(&mut room, conn, "/hint_settings");
    assert_eq!(listed.lines().count(), 2, "{listed}");

    // One setting at a time, and the rest stay.
    admin(&mut room, conn, &format!("/hint_mode default {name}"));
    assert_eq!(rules(&room, other), "percent mode, 2.5% per hint");
    // A room-wide change does not reach an overridden setting.
    admin(&mut room, conn, "/hint_cost 20");
    assert_eq!(rules(&room, other), "percent mode, 2.5% per hint");

    admin(&mut room, conn, &format!("/hint_reset {name}"));
    assert_eq!(rules(&room, other), "percent mode, 20% per hint");

    admin(&mut room, conn, &format!("/hint_total 4 {name}"));
    let said = admin(&mut room, conn, "/hint_reset_all");
    assert_eq!(said, "Reset the hint settings of 1 slot(s).");
    assert_eq!(admin(&mut room, conn, "/hint_settings").lines().count(), 1);
}

#[test]
fn a_slot_name_may_contain_spaces_and_any_case() {
    if skip_without(FIXTURE) {
        return;
    }
    let mut data = (*load(FIXTURE).unwrap()).clone();
    let (slot, _, _) = first_player(&data);
    data.slot_info.get_mut(&slot).unwrap().name = "Two Words".to_string();
    let mut room = room_for(data.into(), options(HintMode::Percent, "10", 0));
    let (_, name, game) = another_player(&room, slot);
    let conn = join(&mut room, 1, &name, &game, 0b111);
    say(&mut room, conn, "!admin login hunter2");

    admin(&mut room, conn, "/hint_cost 5 two words");
    assert_eq!(room.hint_rules(Some((0, slot))).cost, 5.into());
}

#[test]
fn bad_arguments_change_nothing() {
    if skip_without(FIXTURE) {
        return;
    }
    let (mut room, conn, slot) = setup(options(HintMode::Percent, "10", 0));
    let name = room.multidata().slot_info[&slot].name.clone();
    for command in [
        "/hint_cost".to_string(),
        "/hint_cost reset".to_string(),
        "/hint_cost 5 no such player".to_string(),
        "/hint_reset".to_string(),
        "/hint_mode sideways".to_string(),
        format!("/hint_mode sideways {name}"),
        format!("/hint_cost -1 {name}"),
        format!("/hint_total 1.5 {name}"),
    ] {
        let sink = say(&mut room, conn, &format!("!admin {command}"));
        assert!(
            !replies(&sink, conn, &room).is_empty(),
            "{command} was silent"
        );
        assert!(!sink.dirty, "{command} took");
    }
    assert_eq!(admin(&mut room, conn, "/hint_settings").lines().count(), 1);
}

#[test]
fn settings_and_overrides_survive_a_save() {
    if skip_without(FIXTURE) {
        return;
    }
    let (mut room, conn, slot) = setup(options(HintMode::Hybrid, "7.25", 3));
    let name = room.multidata().slot_info[&slot].name.clone();
    admin(&mut room, conn, &format!("/hint_cost 0.5 {name}"));
    admin(&mut room, conn, &format!("/hint_mode total {name}"));

    let bytes = room.snapshot().encode(true);
    let mut restored = room_for(load(FIXTURE).unwrap(), RoomOptions::default());
    restored.restore(Snapshot::decode(&bytes).unwrap()).unwrap();

    for key in [None, Some((0, slot))] {
        assert_eq!(restored.hint_rules(key), room.hint_rules(key));
    }
    assert_eq!(restored.snapshot().encode(true), bytes);
}

#[test]
fn a_connecting_client_learns_its_own_cost_only_when_overrides_exist() {
    if skip_without(FIXTURE) {
        return;
    }
    let (mut room, conn, slot) = setup(options(HintMode::Percent, "10", 0));
    let (_, name, game) = another_player(&room, slot);
    let connect_updates = |room: &mut Room, id| {
        let mut sink = Recorder::default();
        room.on_connect(ConnId(id), &mut sink);
        room.handle(ConnId(id), connect(&name, &game, 0b111), &mut sink);
        updates(&sink, ConnId(id), room)
    };
    assert!(connect_updates(&mut room, 2).is_empty());

    admin(&mut room, conn, &format!("/hint_cost 25 {name}"));
    assert_eq!(connect_updates(&mut room, 3)[0].hint_cost, Some(25));
}

#[test]
fn hints_hides_found_ones_and_hints_all_does_not() {
    if skip_without(FIXTURE) {
        return;
    }
    let (mut room, conn, slot) = setup(options(HintMode::Total, "10", 2));
    for command in ["!hints", "!hints_all"] {
        let sink = say(&mut room, conn, command);
        assert_eq!(replies(&sink, conn, &room).len(), 1, "{command}");
    }

    hint(&mut room, conn, slot);
    hint(&mut room, conn, slot);
    let sink = say(&mut room, conn, "!hints");
    let active = shown(&sink, conn, &room);
    assert_eq!(active.len(), 2);

    find(&mut room, active[0]);
    let sink = say(&mut room, conn, "!hints");
    assert_eq!(shown(&sink, conn, &room), active[1..]);
    let sink = say(&mut room, conn, "!hints_all");
    assert_eq!(shown(&sink, conn, &room).len(), 2);
}

#[test]
fn hint_show_lists_existing_hints_and_gives_nothing_away() {
    if skip_without(FIXTURE) {
        return;
    }
    let (mut room, conn, slot) = setup(options(HintMode::Total, "10", 5));
    let item = most_owed_item(&room, slot).unwrap();
    let show = format!("!hint_show {item}");

    let sink = say(&mut room, conn, &show);
    assert!(shown(&sink, conn, &room).is_empty());
    assert_eq!(
        replies(&sink, conn, &room),
        [format!("You have no hints for \"{item}\".")]
    );

    hint(&mut room, conn, slot);
    hint(&mut room, conn, slot);
    let sink = say(&mut room, conn, &show);
    let hints = shown(&sink, conn, &room);
    assert_eq!(hints.len(), 2);
    find(&mut room, hints[0]);

    let finder = room.multidata().slot_info[&hints[1].0].clone();
    let other = join(&mut room, 2, &finder.name, &finder.game, 0b111);
    let stored = room.hints_for((0, slot)).len();
    let sink = say(&mut room, conn, &show);
    let mut found: Vec<bool> = shown(&sink, conn, &room).iter().map(|h| h.2).collect();
    found.sort_unstable();
    assert_eq!(found, [false, true]);
    if hints[1].0 != slot {
        assert!(shown(&sink, other, &room).is_empty());
    }
    assert_eq!(used(&room, slot), 2);
    assert_eq!(room.hints_for((0, slot)).len(), stored);
}

#[test]
fn only_the_new_hint_is_announced_and_a_refusal_shows_none() {
    if skip_without(FIXTURE) {
        return;
    }
    let (mut room, conn, slot) = setup(options(HintMode::Total, "10", 2));
    let item = most_owed_item(&room, slot).unwrap();
    let ask = format!("!hint {item}");

    let sink = say(&mut room, conn, &ask);
    let first = shown(&sink, conn, &room);
    assert_eq!(first.len(), 1);

    // Everyone listens, so nobody can be told of the first copy unnoticed.
    let players: Vec<_> = room
        .multidata()
        .player_slots()
        .filter(|(other, _)| **other != slot)
        .map(|(other, info)| (*other, info.name.clone(), info.game.clone()))
        .collect();
    let others: Vec<(u32, ConnId)> = players
        .into_iter()
        .map(|(other, name, game)| {
            let id = 100 + u64::from(other);
            (other, join(&mut room, id, &name, &game, 0b111))
        })
        .collect();

    let sink = say(&mut room, conn, &ask);
    let second = shown(&sink, conn, &room);
    assert_eq!(second.len(), 1);
    assert_ne!(first, second);
    for (other, listener) in &others {
        let expected = if *other == second[0].0 {
            &second[..]
        } else {
            &[]
        };
        assert_eq!(shown(&sink, *listener, &room), expected, "slot {other}");
    }

    let sink = say(&mut room, conn, &ask);
    assert!(shown(&sink, conn, &room).is_empty());
    for (other, listener) in &others {
        assert!(shown(&sink, *listener, &room).is_empty(), "slot {other}");
    }
}

#[test]
fn hinting_when_every_copy_is_known_points_to_hint_show() {
    if skip_without(FIXTURE) {
        return;
    }
    // Free hints grant every copy at once.
    let (mut room, conn, slot) = setup(options(HintMode::Percent, "0", 0));
    let item = most_owed_item(&room, slot).unwrap();
    hint(&mut room, conn, slot);
    let count = used(&room, slot);

    assert_eq!(
        hint(&mut room, conn, slot),
        format!(
            "Every \"{item}\" is already hinted or found. \
             Use !hint_show {item} to see your hints."
        )
    );
    assert_eq!(used(&room, slot), count);
}
