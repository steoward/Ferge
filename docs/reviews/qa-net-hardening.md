# QA Review — Net Hardening (commit `c9c5426`)

Scope: `crates/net/src/{transport,session,snapshot,messages}.rs` as changed by
`c9c5426` ("feat(net): protocol hardening - state gating, bounded queues, exact
parsing, atomic deltas, proactive rekey"). Read-only review; no source files
were modified. Adversarial traces below are deterministic code paths cited by
file:line; executed evidence is the crate test suite.

> **Wave-21 note (added 2026-12-15): this review describes an in-band rekey that
> no longer exists.** `e705470` deleted `TAG_REKEY`, `rekey()`, `rotate()`,
> `install_next_epoch()`, `next_key()`, `REKEY_HIGH_WATER` and the previous-epoch
> key/window; tag 7 is now reserved as `TAG_RETIRED_REKEY` and refused with a typed
> fault, and rotation is a caller-driven re-handshake (`docs/design/net-authentication.md`
> §6, `docs/reviews/wave-20-net.md` #7). Everything below about the high-water mark,
> the announcement window, `next_key` and `install_next_epoch` — the F2 finding
> (§"F2"), the "High-water rekey — verified" section, the epoch-wrap bullet and the
> `tick_rekeys_at_the_high_water_mark` test name — was true when this review was
> written and is kept as the history it is; the same goes for the two test names
> below that the removal renamed — `tick_rekeys_at_the_high_water_mark` and
> `sequence_exhaustion_stops_sealing_until_a_rekey` (today
> `sequence_exhaustion_stops_sealing_until_a_rehandshake`). Its findings on the
> queue caps, delta bounds and gating paths are unaffected and remain the record
> of that review.

Evidence run:

```text
$ cargo test -p ow-net
test result: ok. 80 passed; 0 failed; 0 ignored
```

Relevant executed tests include
`session::data_ping_and_close_are_ignored_before_establishment`,
`session::hello_and_welcome_with_trailing_bytes_are_rejected`,
`session::tick_rekeys_at_the_high_water_mark`,
`session::sequence_exhaustion_closes_instead_of_stalling`,
`snapshot::apply_delta_is_atomic`,
`snapshot::apply_delta_can_update_an_entity_it_adds`,
`snapshot::delta_entry_counts_cannot_force_large_allocations`,
`snapshot::delta_rejects_trailing_bytes`,
`transport::send_queue_is_bounded_by_datagrams_and_bytes`,
`transport::in_flight_data_is_bounded_and_leaves_the_queue_intact`,
`transport::unacknowledged_data_expires_and_reports_the_peer_unresponsive`,
`transport::delivered_payloads_are_capped_until_the_application_drains`,
`transport::incoming_payloads_over_max_payload_are_rejected`,
`transport::udp_receive_processes_a_bounded_number_of_datagrams_per_call`,
`messages::trailing_bytes_are_rejected`.

## Verdict

The six headline claims mostly hold and are covered by tests. No
unauthenticated bypass of the new gating/bounds was found: sealed-frame
sequence consumption happens only after successful AEAD open, delta counts are
bounded before allocation, and the queue/delivered caps are off-by-one clean
at their limits. The confirmed issues are edge-path regressions around the new
caps/rekey trigger, not breaks of the main paths:

| # | Severity | Finding |
|---|----------|---------|
| F1 | Medium | Pending expiry drops a sequence and creates a permanent in-order hole; the channel keeps sending into it |
| F2 | Medium | High-water rekey is tick-only; `seal()` bursts can burn the 1024-frame announcement window *(rekey removed in wave 21, `e705470`; historical)* |
| F3 | Low | `DeliveredFull` is checked before duplicate detection for buffered packets, suppressing duplicate ACKs |
| F4 | Low | `PeerUnresponsive`/`DeliveredFull` do not surface through `UdpLink`/`Loopback` composition |
| F5 | Low | A payload larger than `max_pending_bytes` wedges the send queue head-of-line, silently (custom configs) |
| F6 | Low | `Session::close()` at `u32::MAX` returns `None` without closing (pre-existing, exposed by the terminal-path claim) |
| F7 | Low | `MIN_ADDED_ENTRY_BYTES` is 26, true minimum is 27 (bound still safe, comment/constant wrong) |
| F8 | Low | Encoders can still produce sections `> MAX_DELTA_ENTRIES` that `Delta::from_bytes` now rejects |

## Confirmed bugs

### F1 — Medium: pending-lifetime expiry creates an unrecoverable sequence hole and does not latch closed

- Where: `crates/net/src/transport.rs:332-348` (expiry), `:238-260`
  (`queue`), `:414-451` (new sends), `:677-686` (`advance_delivery`).
- Evidence: `poll_outgoing` removes expired sequences from `pending`
  (lines 339-343), increments `stats.dropped`, sets
  `TransportError::PeerUnresponsive` (344-347) — then falls through in the same
  call and keeps sending *new* payloads with fresh sequences (416-451).
  Nothing latches: `self.error` is written only at 345-346, read only by
  `take_error` (278-280), and neither `queue()` nor `poll_outgoing()` checks
  it. On the receiver side, `advance_delivery` only delivers while
  `received` contains `next_expected` (678-685), so the expired sequence is a
  permanent hole: every later payload is buffered out-of-order, never
  delivered, and eventually falls outside the receive window for lack of ACK
  progress. A caller that polls `take_error` and ignores/delays teardown gets
  a silently wedged channel that still accepts `queue()` and emits traffic.
  (The pre-existing `max_retransmits` give-up path at 403-406 has the same
  hole shape; this commit adds a second, default-on trigger at 30 s.)
- Recommended fix: latch a terminal state on expiry — after setting
  `PeerUnresponsive`, make `queue()` return that error and `poll_outgoing()`
  emit nothing (or only ACK-only datagrams), and document that the channel
  must be discarded/recreated. At minimum, stop sending new payloads in the
  same `poll_outgoing` call that expires entries.

### F2 — Medium: proactive rekey only fires from `tick()`; DATA bursts via `seal()` bypass the high-water mark *(code removed in wave 21, `e705470`; kept as history — see the note at the top)*

- Where: `crates/net/src/session.rs:599-608` (only `REKEY_HIGH_WATER` check),
  `:520-527` (`seal`), `:325-351` (`seal_frame`, stops only at `u32::MAX`,
  lines 331-333).
- Evidence: `REKEY_HIGH_WATER` (= `u32::MAX - 1024`, line 50) is consulted
  solely in `tick()`. `seal()` checks only `Established` and calls
  `seal_frame`, which happily seals epoch-0 DATA at sequences
  `MAX-1024 ..= MAX-1`. An application that seals >1024 frames between ticks
  (a single burst loop; heartbeats are tick-driven) consumes the entire
  announcement window on DATA. At `MAX`, `seal()` returns `None`, and the
  next `tick()` goes to `Closed` (599-608 via `rekey()` failing in
  `seal_frame`) instead of rekeying — the proactive guarantee is lost,
  although there is no nonce-reuse/security break because the session closes.
  The committed test `tick_rekeys_at_the_high_water_mark` (1627-1643) sets
  the sequence and calls `tick()` directly, so it does not cover the
  seal-burst path; `sequence_exhaustion_stops_sealing_until_a_rekey`
  (1236-1253) shows a manual `rotate()` is needed at `MAX`.
- Recommended fix: enforce the high-water inside the sending path, not only
  in `tick()` — e.g. `seal()` returns `None` (without consuming a sequence)
  once `send_sequence >= REKEY_HIGH_WATER` so the caller ticks/rekeys first,
  or `seal_frame` rotates-and-announces before sealing when at/above the
  mark (needs a two-frame return or a queued-announcement buffer). Add a
  test: at `REKEY_HIGH_WATER`, `seal()` must not emit epoch-N DATA past the
  mark.

### F3 — Low: delivered cap is checked before duplicate detection, suppressing ACKs for already-buffered packets

- Where: `crates/net/src/transport.rs:539-565`.
- Evidence: when `delivered.len() >= max_delivered`, `receive()` returns
  `DeliveredFull` at 539-546 *before* the `received.entry(sequence)` duplicate
  check at 547-554. A retransmitted duplicate of a packet that is already
  buffered out-of-order therefore errors and never reaches
  `update_ack`/`advance_delivery` (563-565). The same duplicate, once its
  original has been delivered (`sequence < next_expected`, 559-562), takes
  the duplicate path and *is* acknowledged even at the cap. Data is not lost
  (the buffered copy is retained), but if the first ACK was lost on the wire,
  the sender retransmits uselessly until the application drains — inconsistent
  with the "refuse so the sender retransmits" rationale (540-541), since this
  packet needs no retransmission.
- Recommended fix: check `Occupied` (already-buffered duplicate) before the
  cap and treat it like the `< next_expected` duplicate (count duplicate,
  ACK it); apply `DeliveredFull` only to a `Vacant` insert.

### F4 — Low: expiry/pressure errors are swallowed by the composed link types

- Where: `crates/net/src/transport.rs:844-872` (`UdpLink::receive`, result
  discarded at 855), `:1091-1100` (`Loopback::step`, errors `continue`d at
  1096-1099); `take_error` (`:278-280`) has no `UdpLink` passthrough.
- Evidence: `ReliableChannel::take_error` itself works (test at 1355-1356,
  drains once), but a repo-wide search shows no caller outside that test:
  `UdpLink`/`Loopback` never surface `PeerUnresponsive`, `DeliveredFull`, or
  incoming `PayloadTooLarge`. It is reachable for `UdpLink` via `channel_mut`
  (822-824) and `Loopback` fields are public, so this is an observability/API
  gap, not a hidden-state bug — but the documented surfacing path
  (`take_error`) is effectively dead in the shipped composition, and combined
  with F1 the stall is silent at session level until heartbeat timeout.
- Recommended fix: add `UdpLink::take_error()` delegating to the channel, and
  document on `poll`/`receive` that callers must drain `take_error` after
  `poll_outgoing`; consider having `Loopback::step` stop discarding errors in
  test helpers.

### F5 — Low: payload larger than `max_pending_bytes` permanently blocks the queue head, with no error

- Where: `crates/net/src/transport.rs:429-433` (pop → doesn't fit →
  `push_front` → `break`), reachable because `queue()` (238-260) validates
  against `max_payload`/queue caps but never against `max_pending_bytes`.
- Evidence (custom configs only; defaults are safe since
  `max_pending_bytes` 4 MiB ≫ `max_payload` 1200): with
  `max_pending_bytes < payload.len() <= max_payload`, every `poll_outgoing`
  pops the same head payload, finds `pending_bytes + len > max`, pushes it
  back and breaks. The payload can never fly (even with empty `pending`),
  payloads behind it starve, `queued_len` never shrinks, and no error is
  recorded. The committed in-flight test (1332-1342) covers the
  second-payload-doesn't-fit case, not this one.
- Recommended fix: validate at construction that
  `max_pending_bytes >= max_payload` (and symmetrically sanity-check the
  other caps), or reject such payloads in `queue()` with `PayloadTooLarge`;
  alternatively drop-and-report (`PeerUnresponsive`-style) in `poll_outgoing`.

### F6 — Low: `close()` at sequence `u32::MAX` stalls in `Established` (pre-existing)

- Where: `crates/net/src/session.rs:530-538`; also `SessionTable::close`
  (`:768-772`).
- Evidence: `close()` does `let message = self.seal_frame(TAG_CLOSE, &[])?;`
  *before* `self.state = State::Closed`. When `send_sequence == u32::MAX`,
  `seal_frame` returns `None` (331-333), the `?` returns `None`, and the
  session remains `Established` — a silent stall for any caller treating
  `close()` as terminal. The new `tick()` terminal path (599-608) does close
  correctly, so eventual cleanup happens only if the caller keeps ticking.
- Recommended fix: on the `None` path at exhaustion, still transition to
  `Closed` (return `None` for "nothing sent" but close locally), or set the
  state before sealing.

### F7 — Low: `MIN_ADDED_ENTRY_BYTES` undercounts by one (bound remains safe)

- Where: `crates/net/src/snapshot.rs:14-21` vs `crates/net/src/state.rs:151-165`.
- Evidence: the true minimum added entry is id varint (1) + kind (1) + model
  varint (1) + position (12) + velocity (6) + heading (2) + health (2) +
  flags (2) = **27** bytes. The constant is `1 + 1 + 12 + 6 + 2 + 2 + 2 = 26`
  (only two 1-byte terms for three 1-byte fields). `reserve_entries` (25-38)
  therefore admits `count <= remaining/26` instead of `/27` — at most one
  extra entry's worth of `try_reserve`, still proportional to input size and
  capped at 65,536, so no hostile-allocation issue; the comment is simply
  wrong.
- Recommended fix: change to `1 + 1 + 1 + 12 + 6 + 2 + 2 + 2` (27) and fix the
  enumerating comment.

### F8 — Low: encoders can produce deltas the decoder now rejects (round-trip asymmetry above the cap)

- Where: `crates/net/src/snapshot.rs:180-211` (`to_bytes`/`encode_into`, no
  cap check), `:86-117` (`delta_from`, unbounded), and
  `crates/net/src/replication.rs:80-93` (planner splits added+updated but
  clones the full `removed` vec into the first packet, and clamps
  `max_entities_per_packet` only from below via `.max(1)`).
- Evidence: a `Delta` with >65,536 entries in any section encodes fine via
  `to_bytes()` but `from_bytes` rejects it in `reserve_entries` (snapshot.rs
  30-32). Such values are reachable from `snapshot.delta_from(&baseline)` on
  a >65,536-entity snapshot, or `plan_packets` with a large
  `max_entities_per_packet` / >65,536 removals. Practical reachability over
  the wire is nil today — `ReliableChannel::queue` rejects payloads over
  `max_payload` (transport.rs 239-244) long before a 65,536-entry added
  section (~1.7 MB) could be sent — but the direct `to_bytes`→`from_bytes`
  round-trip pattern used in tests/replication does break above the cap.
- Recommended fix: document `MAX_DELTA_ENTRIES` as an encoder obligation, or
  make `encode_into`/`plan_packets` enforce/split (including `removed`) so
  locally-produced deltas always round-trip.

## Hardening ideas (not confirmed bugs)

- **Gated frames refresh liveness and consume window slots:**
  `window.mark` (session.rs:468) and `last_received = now` (469) run before
  dispatch, so pre-establishment DATA/PING/CLOSE, PONG (ungated no-op arm,
  499), unknown tags, and even empty plaintext all consume the authenticated
  sequence and refresh `last_received`. Only a key holder can do this (mark
  happens after successful AEAD open, 465-468), and handshake deadlines use
  `started_at` (617), so the impact is limited to: (a) >63 early authenticated
  frames age the real CONFIRM out of the 64-bit replay window
  (ReplayWindow distance check, 143-144) and stall the handshake — the peer
  could stall it trivially anyway; (b) a gated frame just before establishment
  makes the established timeout (596) slightly generous. Consider updating
  `last_received` only for frames that are meaningful in the current state.
- **Test gap on gating:** `data_ping_and_close_are_ignored_before_establishment`
  (1564-1591) asserts silence but never then completes the handshake to prove
  established traffic still flows after gated frames, nor that the gated
  sequences were consumed (replay of the early DATA must stay rejected even
  after establishment). Add both assertions.
- **Tick timeout precedence:** `tick()` checks heartbeat timeout (596-598)
  before high-water rekey (599), so an exhausted-but-silent session emits
  `TimedOut`, not `Closed`. State still ends `Closed`; only the output variant
  differs from the mission wording. Worth a deliberate decision/test.
- **No config validation:** `ReliableChannelConfig` accepts zero caps,
  `max_pending_bytes < max_payload` (F5), zero/NaN/infinite
  `max_pending_lifetime`, and `receive_window: 0`. `UdpLink::receive` silently
  turns `max_datagrams_per_receive: 0` into 1 via `.max(1)` (847), contradicting
  a literal reading of the field doc. Validate or clamp+document at `new()`
  (203-227).
- **Foreign-peer datagrams don't count toward the per-receive bound:**
  `continue` on `from != self.peer` (851-853) skips `count += 1`, so a flood of
  foreign datagrams can spin one `receive()` call indefinitely. The doc says
  "datagrams processed" (118-119), so this is defensible, but counting
  discarded datagrams toward a work bound would be safer.
- **Oversized incoming payload discards its ACK header:** the
  `PayloadTooLarge` check (522-527) runs before `process_ack` (529-531), so a
  valid ACK piggybacked on an oversized datagram is lost and the sender must
  retransmit. Processing ACKs first would preserve progress (transport ACKs
  are unauthenticated either way).
- **Duplicate/overlapping delta sections are accepted:** `apply_delta`
  (snapshot.rs:123-149) validates only updated-mask/existence; added∩updated
  is meaningful (tested), but added∩removed, updated∩removed, duplicate ids
  within a section, and `baseline_tick != snapshot.tick` are silently given
  sequential semantics. `delta_from` never produces these; document the
  semantics or reject overlaps in a future protocol version.
- **O(n) byte accounting:** `queue()` recomputes `queued_bytes()` (268-270)
  on every call and `poll_outgoing` recomputes `pending_bytes()` (273-275) —
  O(n²) when filling the 4096-datagram queue. Track running counters.
- **Epoch wrap:** `install_next_epoch` uses `wrapping_add(1)` (559); after
  65,536 rekeys epoch 0 repeats (with a chained new key, so not a nonce-reuse
  break). Closing at epoch `u16::MAX` instead of wrapping would be cleaner;
  reachability needs a malicious/buggy authenticated peer forcing rotations.
  *(`install_next_epoch` and the rotation that called it were deleted in wave 21,
  `e705470`; a session now keeps the epoch its handshake installed, so this
  suggestion has no code to apply to. Kept as history.)*

## Claim-by-claim verification

### Pre-establishment gating — verified, with side effects noted

- DATA/PING/CLOSE arms are gated on `State::Established`
  (session.rs:490, 493, 507); REKEY was already gated (503) and CONFIRM /
  CONFIRM_ACK are role+state gated (475, 485). Public `seal()`/`close()`/
  `rekey()` also require Established (521, 531, 579). Closed sessions return
  before parsing (356-358).
- Sequence consumption: `would_accept` (457) → AEAD `open` (465) → `mark`
  (468). Gated frames therefore consume their authenticated sequence (replays
  stay rejected) but unauthenticated/spoofed frames cannot consume — mark is
  post-open. `last_received` refresh at 469 is the side effect noted above;
  it does not extend handshakes (deadline uses `started_at`, 617).
- Legitimate flow after gating: a CONFIRM sent before ≤63 gated frames is still
  within the replay window (136-145, 161-164) and accepted; normal
  established DATA round-trip is covered by
  `data_roundtrips_and_replays_are_rejected` (1166-1174). See test-gap note.

### `Delta::from_bytes` bounds — verified (modulo F7/F8)

- `reserve_entries` (snapshot.rs:25-38) rejects `count > MAX_DELTA_ENTRIES`
  (65,536) or `count > remaining / min_entry_bytes` *before* `try_reserve`,
  and maps allocation failure to `InvalidField("delta allocation")`. Tiny
  inputs therefore cannot force large allocations; allocation stays
  proportional to remaining bytes (amplification ≲ entity size / min-entry
  size) and hard-capped per section. Note the cap is per-section, so a packet
  may carry up to 3×65,536 entries total.
- Min-entry constants: added 26 (true 27, F7 — safe direction), updated 3
  (id+mask, exact for mask 0), removed 1 (exact). Remaining includes later
  sections' bytes, which only makes the check more permissive, never falsely
  rejecting legitimate encodings.
- Valid extremes (traced arithmetic; no executed max-size test exists):
  zero-count sections reserve 0 and parse (`no_changes_produces_an_empty_delta`);
  65,536 minimal added entries need ≥27 B each ≈1.77 MB, `remaining/26`≈68k
  passes; 65,536 mask-0 updated entries are 3 B each, `remaining/3` passes
  (196,609/3 = 65,536); 65,536 removed id-0s are 1 B each, equality passes.
  Over-cap counts are rejected even with bytes available (executed for the
  removed section, snapshot.rs:509-518; same shared function for all sections).

### Queue/backpressure caps — verified at exact limits (modulo F1/F3/F5)

- Queued datagrams: `len >= max` pre-push (245) — allows exactly the cap,
  error reports `queued == max`. Queued bytes: `sum + len > max` (252) —
  allows exactly `max` bytes, error reports pre-push byte sum. Executed:
  `send_queue_is_bounded_by_datagrams_and_bytes` (1288-1313), including
  3+2==5 accepted, +1 rejected, and 3+3>5 reporting `{queued:3, max:5}`.
- Pending datagrams/bytes: checked before pop (421-425), `>=`/`>` —
  allows exactly the cap; an oversized-for-pending payload is pushed back to
  the queue front intact (429-432, see F5 for the never-fits case). Executed:
  `in_flight_data_is_bounded_and_leaves_the_queue_intact` (1316-1342).
- Expiry: removes only `now - first_sent >= max_pending_lifetime` (335);
  `first_sent` is set on first wire send (441) and retransmits update only
  `last_sent` (366, 399), so retransmission does not extend life. Boundary
  `>=` is by trace (test uses 2.0 vs lifetime 1.0). `PeerUnresponsive` is set
  once (344-347, first-error-wins) and drained exactly once by `take_error`
  (278-280; executed 1345-1357). See F1/F4 for surfacing/latch gaps.
- Delivered: `advance_delivery` fills while `len < max` (678) and `receive`
  refuses at `len >= max` (539) — exactly `max` held, `max+1`-th new payload
  refused *without buffering or ACKing* (update_ack skipped), so the sender
  retains and retransmits it; piggybacked ACKs are still processed first
  (529). Executed: `delivered_payloads_are_capped_until_the_application_drains`
  (1360-1390). Duplicate-before-cap asymmetry: F3.

### Exact consumption — verified for all existing encoders

- HELLO (`build_hello` 260-268) / WELCOME (`build_welcome` 270-278):
  `!reader.is_empty()` checks (383, 418) run before *any* state assignment
  (386+, 421+), so padded messages leave the receiver untouched and a later
  legitimate HELLO/WELCOME still succeeds. Executed:
  `hello_and_welcome_with_trailing_bytes_are_rejected` (1594-1624).
- `NetMessage::Ping`: trailing check after varint (messages.rs:43-45).
  `NetMessage::Delta`: all remaining bytes go to `Delta::from_bytes`
  (38-39), whose trailing check (snapshot.rs:253-255) therefore covers the
  message. Executed: `messages::trailing_bytes_are_rejected` (77-85) and the
  ping/delta round-trips (59-74).
- No legitimate in-repo producer emits trailing bytes: session builders write
  exact fields, `Delta::to_bytes` is self-delimiting (188-211), planner
  packets round-trip (`packets_are_wire_roundtrippable`, replication.rs
  214-224), and the full transport-planner flow passes
  (`delta_planner_flows_through_the_reliable_channel`). The only asymmetry is
  above-cap sections nobody in-repo produces (F8).

### Atomic `apply_delta` — verified

- Validation of *all* updates (mask `& !FIELD_ALL`, existence in snapshot or
  in the delta's own `added` set) completes (snapshot.rs:128-135) before any
  mutation (136-147); `tick` is assigned last (147), so unknown-entity and
  bad-mask failures leave entities and tick untouched — including when the
  offending entry follows a valid added/updated entry (loop order is
  validate-all-then-apply; executed for unknown-second-entry and single
  bad-mask in `apply_delta_is_atomic`, 423-461).
- Same-delta add-then-update works (`apply_delta_can_update_an_entity_it_adds`,
  464-480) via the `introduced` set, preserving pre-hardening semantics.
  Successful reconstruction matches the reference (`applying_a_delta_reconstructs_the_target`,
  368-387; `delta_encoding_roundtrips`, 390-411). Remaining semantic gaps
  (overlaps, baseline mismatch) are listed as hardening ideas, not atomicity
  breaks: after validation, the apply loops (insert/merge/remove) cannot fail.

### High-water rekey — verified for the tick path (modulo F2/F6) *(code removed in wave 21, `e705470`; kept as history)*

- At `send_sequence >= REKEY_HIGH_WATER` (`MAX-1024`, session.rs:50),
  `tick()` (599-608) calls `rekey()`, which derives the next key *before*
  sealing (584-585) and installs it after (587), resetting the sequence
  (554-562). Reset to 0 means the announcement fires exactly once per
  crossing. The peer's REKEY arm (500-505) rotates only when established and
  the frame epoch is current; derivation is symmetric
  (`next_key`: current key + epoch bytes), so the peer adopts epoch 1 —
  executed in `tick_rekeys_at_the_high_water_mark` (1627-1643).
- Terminal path: at exactly `u32::MAX`, `seal_frame` returns `None`
  (331-333), `rekey()` returns `None`, and `tick()` sets `Closed` + emits
  `SessionOutput::Closed` (604-607) instead of stalling — executed in
  `sequence_exhaustion_closes_instead_of_stalling` (1646-1653). Caveats:
  timeout precedence can emit `TimedOut` instead (596-598), `seal()` bursts
  can bypass the proactive trigger entirely (F2), and `close()` at `MAX`
  does not close (F6).
