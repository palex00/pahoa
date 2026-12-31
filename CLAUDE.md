# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

pahoa is a pure-Rust reimplementation of the Archipelago MultiServer, built for one container per room and sized for about 2000 slots and 6000 connections. "The reference" in comments and docs means Archipelago's Python server; citations like `MultiServer.py:836` point into it.

## Commands

The toolchain is pinned to 1.95 by `rust-toolchain.toml`. CI (`.gitlab-ci.yml`) runs exactly these:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

```sh
cargo test -p pahoa-room --test datastore                                     # one integration test file
cargo test -p pahoa-room --test datastore getting_an_absent_key_yields_null   # one test
cargo run -p pahoa -- serve seed.archipelago --port 38281 --save-dir <dir>
cargo run -p pahoa -- inspect seed.archipelago
cargo run -p pahoa -- selftest                                                # known-answer tests
docker build -t pahoa .                                                       # static musl image; also runs selftest and a linkage check
```

**A green test run may have skipped tests.** Seeds are not redistributable, so `.archipelago` fixtures are gitignored. Tests that need one look in `crates/pahoa-pickle/tests/fixtures/` (or `PAHOA_FIXTURE_DIR`) and print `SKIP:` before passing when it is absent. The differential tests also need `python3`. Use `-- --nocapture` to see skips.

`tools/README.md` covers the vector generators, checks against real Archipelago clients, the load test and the Autobahn WebSocket conformance run.

## Architecture

Crates, from the bottom up:

- `pahoa-pickle`: closed-subset pickle reader with a class allowlist. `pahoa-multidata` builds the typed seed model on it.
- `pahoa-pyrandom`, `pahoa-datastore`: bit-exact CPython `random`, and Python semantics for the data storage `Set` operations.
- `pahoa-proto`: packet types and JSON codec, no I/O.
- `pahoa-room`: all game logic as a synchronous state machine. No tokio, no sockets, no I/O; keep it that way.
- `pahoa-net`: the transport: listener, actor, shards, WebSocket layer, HTTP, TLS, save storage, journal.
- `pahoa`: the CLI binary, including option and environment-secret parsing.

Path of a message: a per-connection reader task (`server.rs`) decodes frames and sends `ActorMsg` to the single actor task (`actor.rs`), which owns the `Room`. The room emits packets through an `EffectSink`, addressed to a `Recipients` value that describes the audience rather than listing connections. The actor encodes once and hands the bytes to K shard tasks (`shard.rs`), which expand the audience, compress at most once per shard, and queue to per-connection writers.

HTTP (health, room description, tracker, admin API, metrics) shares the game port, and `--filtered-port` adds a second listener serving the scoped feed.

### Invariants

- **The actor awaits only its mailbox.** Outbound sends are `try_send`; parsing, compression and disk I/O happen on other tasks or threads.
- **The room never enumerates connections for a broadcast.** Add a `Recipients` variant and expand it in the shard.
- **Never drop a frame for a slow client; close the connection.** `send_new_items` advances `send_index` as it sends, so a dropped `ReceivedItems` desynchronizes the client silently, while a reconnect resyncs. For the same reason, filters may only touch advisory traffic. See `budget.rs` and `filter.rs`.
- **Snapshots must stay O(slots).** Large room collections sit behind `Arc` and are mutated with `Arc::make_mut`; encoding happens off the actor.
- **Save layout changes bump `FORMAT_VERSION`** in `pahoa-room/src/save.rs`, with reads of new fields gated on the version. Older saves must still load; newer ones are refused.
- **WebSocket code is in-house** (`pahoa-net/src/ws/`) because broadcasts need pre-compressed frames shared across connections. `tokio-tungstenite` is a dev-dependency only, as an independent test peer.

## Matching the reference

Behavior follows Archipelago, including its quirks; the targeted release is `SERVER_VERSION` in `pahoa-multidata`. Deliberate divergences are explained in comments where they occur.

- Outbound JSON is byte-exact: key order, `"class"` tags, compact separators. The `serde_json` features `preserve_order` and `arbitrary_precision` are required for correctness (`docs/numbers.md`).
- `arbitrary_precision` makes `Number` equality textual: a parsed `1.50` does not equal a parsed `1.5`. Compare data storage values with `pyvalue::py_eq`.
- Inbound decoding tolerates what Python silently accepts, such as `113.0` for an int or `0` for a bool. Use the helpers in `pahoa-proto/src/lenient.rs`; a plain serde type that is too strict disconnects real players.
- Committed vectors (`tests/*vectors*`) are generated from CPython or Archipelago by `tools/gen-*.py`. Do not hand-edit them to make a test pass; a diff there is a behavioral change.
- `hint_blacklist` is not present in seeds, so it is compiled in from `pahoa-multidata/src/hint_blacklist.rs`.

## Other conventions

- **Seeds are untrusted input.** Parser limits are calibrated against real seeds, and `crates/pahoa-multidata/tests/poison.rs` asserts that at compile time.
- **Players, spectators and groups are different kinds of slot.** Use `connectable_slots` for "who is in the room" and `player_slots` for "what has been achieved" (`docs/slots.md`).
- **Dependencies must build static-musl.** Use rustls with `ring` (not `aws_lc_rs`) and flate2 with `zlib-rs`; no OpenSSL or system libraries.
- **stdout carries only the startup line**, and nothing with `--log-format json`; logs go to stderr. `crates/pahoa/tests/logging_contract.rs` tests this.
- The README is the user-facing reference for flags, HTTP routes and metrics, and `docs/` holds the design documents (journal, numbers, scoped feed, slots, tracker). Update them along with the behavior they describe.
- The version lives in the root `Cargo.toml` under `[workspace.package]`; a bump also changes `Cargo.lock`.
