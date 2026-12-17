# QA Review — Net crate after third hardening round (`2361dc1`)

Scope: `crates/net/src/{transport,session,snapshot,messages,replication}.rs` at
HEAD (the net crate is unchanged since `2361dc1`; `git diff 2361dc1 HEAD --
crates/net` is empty). Adversarial follow-up to round 3: pending-expiry
latching, reserved rekey window, duplicate ACK before the delivered cap,
`UdpLink`/`Loopback` error surfacing, queue-time payload rejection, close at
exhaustion, exact minimum entry sizes, fallible encoders, overlapping delta
sections, running byte accounting, epoch-limit close, gated-frame liveness.
Read-only review; no source files modified. Only this report was written in
the repo.

> **Wave-21 note (added 2026-12-15): two statements above and the rekey findings
> below no longer describe the tree.** (1) "The net crate is unchanged since
> `2361dc1`" was true when this was written; `git diff 2361dc1 HEAD -- crates/net`
> is no longer empty (waves 20–21 changed `crates/net/src/*`). (2) `e705470`
> deleted the in-band rekey — `TAG_REKEY`, `rekey()`, `rotate()`,
> `install_next_epoch()`, `next_key()`, `REKEY_HIGH_WATER` and the previous-epoch
> key/window are gone, tag 7 is reserved and refused with a typed fault, and
> rotation is a caller-driven re-handshake. F8, the epoch-limit-close row, the
> `TAG_REKEY`-is-meaningful nit and the `install_next_epoch` wrap suggestion are
> therefore history: they were true of the code this review examined, and they are
> kept rather than rewritten. The findings on pending expiry, duplicate ACKs,
> error surfacing, queue bounds and delta sections are unaffected.

Evidence:

```text
$ cargo test -p ow-net
test result: ok. 98 passed; 0 failed; 0 ignored
```

Plus a throwaway public-API probe crate in `%TEMP%\qa-net3-probe` (path
dependency on `crates/net`, no repo source touched). Probe IDs P1–P9 below are
reproducible from the observations quoted; line refs are to current HEAD.

## Verdict

Most round-3 fixes hold under their committed tests and at their exact caps
(see claim-by-claim table). The regressions/incomplete fixes found are
*state-machine edges around the new latches and guards*, plus one
unauthenticated server-side wedge the earlier rounds missed:

| # | Severity | Finding |
|---|----------|---------|
| F1 | **High** | Forged (low-order-key) HELLOs insert never-expiring Idle zombies in `SessionTable` — 64 small packets permanently lock out legitimate clients (P4) |
| F2 | Medium | `max_retransmits` give-up drops a sequence but does not latch `failed` (unlike expiry): permanent in-order hole, everything ACKed, no error ever surfaces (P1) |
| F3 | Medium | `queue()` accepts an empty payload, which can never be ACKed; it retransmits until pending-expiry latches and kills the whole channel (P2) |
| F4 | Medium | Degenerate-config clamp (round 3) is incomplete: `max_payload`/`max_queued_bytes`/`max_pending_bytes` = 0 dead-end the channel, and `rto_min > rto_max` panics in `poll_outgoing` after the first RTT sample (P3) |
| F5 | Low | `UdpLink::take_error` still swallows `DeliveredFull` (and oversized/malformed receive errors); only `PeerUnresponsive` ever reaches it, despite the doc promising delivered-queue pressure (P5) |
| F6 | Low | `Loopback` errors accumulate in an unbounded `Vec` until `take_errors` is called; every retransmit of a refused datagram appends again (P6) |
| F7 | Low | `close()` from any pre-`Established` state is a silent no-op (does not close), and `SessionTable::close` therefore cannot evict a `WelcomeSent` entry either (P7) |
| F8 | Low | Reserved rekey window is bypassed by inbound-PING-triggered PONG seals (`seal_frame` direct), and `rekey()` at sequence `u32::MAX` returns `None` without latching `Closed` (code-traced, see F8) *(rekey and its reservation removed in wave 21, `e705470`; historical)* |
| F9 | Low | `UdpLink::receive` uses a fixed 2048-byte buffer while `max_payload` is configurable above it: the datagram is lost (Windows: `WSAEMSGSIZE` error per retry; truncating platforms: accepted as a shorter complete payload) (P8) |

## Confirmed bugs

### F1 — High: derive-failed HELLOs permanently wedge `SessionTable`

- Where: `crates/net/src/session.rs:386-400` (HELLO arm), `:426-430` (client
  mirror), `:731-762` (`SessionTable::handle`), `:653-660` + `:782-797`
  (`tick`).
- Evidence (probe P4, production `SecureSessionTable::secure_with_capacity(.., 4)`
  and a direct `SecureSession::server_secure`):
  - A HELLO with a valid-length but low-order X25519 point passes
    `valid_peer_public` (314-323), gets `session_id` assigned at line 390
    **before** `derive_key()` at 395. On derive failure only `peer_public`
    is cleared (396); `session_id()` still returns `Some(1923917812)`-style
    values, state stays `Idle`, key stays empty, outputs are empty.
  - The client-side mirror was fixed correctly: WELCOME derive failure clears
    `session_id = 0` (428). The server path was not.
  - `SessionTable::handle` keys insertion purely on `session_id()`
    (738-739) and only evicts *closed* entries at capacity (746-757), so each
    forged HELLO inserts a zombie. Probe: 8 forged HELLOs (52 bytes each,
    varying only the nonce) → `table_len` saturates at cap 4, outputs always
    empty.
  - Zombie sessions are in `State::Idle`; `Session::tick`'s match has no
    `Idle` arm that closes (653-660), and `SessionTable::tick` only removes
    `is_closed()` sessions (789-795). Probe: after `table.tick(1000.0)`
    (handshake_timeout = 5 s) outputs = 0, `table_len` still 4.
  - A subsequent legitimate `SecureSession::client_secure` HELLO gets
    `outputs=0` and is dropped (capacity full, nothing closed to evict, the
    freshly generated WELCOME is discarded at 755). **64 unauthenticated
    ~52-byte HELLOs permanently lock out every legitimate client until the
    server process/table is recreated.** This is worse than the plain
    capacity bound (valid HELLOs at least become `WelcomeSent` and are
    evicted by the handshake tick).
- Fix: assign `session_id` (and `started_at`) only *after* `derive_key()`
  succeeds in the HELLO arm — or clear `session_id = 0` on the failure path,
  mirroring line 428. Defense in depth: have `SessionTable::handle` insert
  only sessions that reached `WelcomeSent`, and/or make `Idle` tick-close
  when a stale `started_at` is set. Add a regression test: forged HELLOs
  leave `table.len() == 0`, and a legitimate HELLO still succeeds after
  `max_sessions` forged ones.

### F2 — Medium: `max_retransmits` give-up creates the same permanent hole expiry now latches against — but without latching

- Where: `crates/net/src/transport.rs:439-462` (give-up path), contrast
  `:371-398` (expiry path now sets `failed`).
- Evidence (probe P1, `max_retransmits: 1`, otherwise non-degenerate config):
  sender queues payloads 0,1,2; datagram 0 is lost, 1 and 2 are delivered and
  ACKed (`pending=1`, receiver `delivered=0`). At the RTO, seq 0 hits
  `attempts >= max_retransmits` (443-446), is removed via `remove_pending`,
  `stats.dropped = 1` — and nothing else: `failed=false`, `take_error=None`.
  `queue()` still returns `Ok(())`; seq 3 is sent, received, buffered and
  ACKed. Final observation: `sender pending=0 failed=false take_error=None
  receiver_delivered=[]`. The channel reports complete success while
  `advance_delivery` (741-750) can never pass the seq-0 hole. It stays
  silent forever as long as fewer than `receive_window` further payloads are
  queued (nothing stays pending long enough for the expiry latch to fire;
  buffered packets are ACKed and retired by the sender, retained forever in
  the receiver's `received` map). This is exactly the round-2 F1 hole; round 3
  latched the expiry trigger but left its sibling trigger inconsistent.
  Requires a non-default `max_retransmits > 0` (default 0 = forever, line 99).
- Fix: give-up must latch identically to expiry — set `self.failed = true`
  and `PeerUnresponsive` (first-error-wins) when dropping for
  `max_retransmits`, and document that any dropped sequence is terminal.
  Add a mirror of `pending_expiry_latches_the_channel_dead` for the
  give-up path.

### F3 — Medium: empty payloads are accepted by `queue()` and can never be ACKed; expiry latch then kills the channel

- Where: `crates/net/src/transport.rs:265-292` (`queue`, no emptiness check),
  `:586` (`receive` ignores empty payloads — they are pure-ACK datagrams),
  `:371-398` (expiry latch).
- Evidence (probe P2, `max_pending_lifetime: 1.0`): `queue(vec![])` → `Ok`;
  `poll_outgoing` emits a 20-byte header-only datagram with the data
  sequence; peer `receive` → `Ok`, peer `poll_outgoing` emits **no**
  acknowledgement (nothing marked the payload), `take_delivered` empty.
  Sender retransmits the empty datagram at RTO (pending stuck at 1), and at
  t=2 `failed=true`, `queue(x)` → `Err(PeerUnresponsive)`. One empty `Vec`
  (a plausible caller bug, e.g. an empty application message) silently
  wedges and eventually kills the entire channel — the round-3 latch turns
  what used to be a stuck head-of-line into delayed total channel death,
  with no error at queue time. Note the session layer is immune (sealed
  frames are never empty); this bites direct `ReliableChannel`/`UdpLink`
  users, which the crate exposes as the primary transport API.
- Fix: reject empty payloads in `queue()` at queue time (new
  `TransportError` variant, e.g. `EmptyPayload`, or reuse
  `PayloadTooLarge { size: 0, .. }` — a distinct variant is clearer), since
  `receive()` legitimately uses empty payloads for pure ACKs generated
  internally via `datagram()` and those paths are unaffected.

### F4 — Medium: degenerate-config clamp is incomplete — zero caps dead-end, bad RTO bounds panic

- Where: `crates/net/src/transport.rs:212-223` (clamp list), `:320-325`
  (`rto()`), `:720-732` (`sample_rtt`).
- Evidence (probe P3):
  - Clamped: `receive_window`, `max_outgoing_per_poll`,
    `max_queued_datagrams`, `max_pending_datagrams`, `max_delivered`,
    `max_datagrams_per_receive`, non-finite/non-positive
    `max_pending_lifetime`. **Not clamped:** `max_payload`,
    `max_queued_bytes`, `max_pending_bytes`, `rto_base`, `rto_min`,
    `rto_max`.
  - `max_payload=0` → `queue(b"x")` = `PayloadTooLarge { size: 1, max: 0 }`
    forever; `poll_outgoing` always empty. `max_queued_bytes=0` →
    `QueueFull { queued: 0, max: 0 }` forever. `max_pending_bytes=0` →
    `PayloadTooLarge` forever. The caller-visible clamped config
    (`channel.config()`) shows the zeros — a silently dead channel, contrary
    to the doc claim "clamping degenerate configuration to values that can
    still make progress" (210-211) and the test name
    `degenerate_configs_are_clamped_to_progress` (which does not cover these
    three fields).
  - `rto_min=2.0, rto_max=1.0`: before any RTT sample `rto()` returns
    `rto_base` unclamped (322), so the channel appears to work; after the
    first ACK sample (`sample_rtt` sets `srtt=Some`, called from
    `process_ack` 687), the next `poll_outgoing`/`rto()` evaluates
    `(..).clamp(2.0, 1.0)` at line 323 and **panics** ("min > max, or either
    was NaN", core `f64::clamp`). Probe confirmed via `catch_unwind`:
    `panicked=true`. Same panic class for NaN `rto_min`/`rto_max`.
- Fix: extend `new()` sanitization: clamp `max_payload`,
  `max_queued_bytes`, `max_pending_bytes` to ≥ 1 (or validate
  `max_pending_bytes >= max_payload`-style invariants); sanitize RTO bounds
  — non-finite/non-positive `rto_min`/`rto_max`/`rto_base` fall back to
  defaults and enforce `rto_min <= rto_max` (e.g. `rto_max = rto_max.max(rto_min)`
  after sanitizing both). Extend `degenerate_configs_are_clamped_to_progress`
  to cover every field and a post-sample `poll_outgoing` for the RTO case.

### F5 — Low: `UdpLink` still swallows receive-side pressure; `take_error` doc overclaims

- Where: `crates/net/src/transport.rs:890-896` (`take_error` doc),
  `:917-945` (`receive`, result discarded at 929), `:315-317` (channel
  `error` is only ever assigned in the expiry path, 385-387).
- Evidence (probe P5): over real loopback UDP sockets, `max_delivered=1`
  link; seq 0 delivered; seq 1 arrives → internally `DeliveredFull`, but
  `UdpLink::receive` returns `Ok(1)` and `link.take_error()` returns `None`.
  The doc at 892-893 promises `take_error` "reports queue backpressure,
  delivered-queue pressure and peer-unresponsive failures" — in fact
  `channel.error` is set in exactly one place (expiry → `PeerUnresponsive`),
  so `DeliveredFull`, incoming `PayloadTooLarge`, and `Malformed` from
  `receive` are still discarded by `UdpLink` (and `QueueFull` is only ever
  seen synchronously from `queue()`). Data is not lost (sender retransmits),
  but a caller following the doc will never learn to drain. Round 3 added
  the passthrough and a test for the one case that already worked.
- Fix: retain the last `receive()` error on `UdpLink` (first-wins slot) and
  surface it from `take_error`, or record `DeliveredFull` in
  `channel.error` inside `receive()` as expiry does; align the doc with
  whichever errors actually surface. Add a UDP test mirroring
  `udp_link_exposes_channel_errors` for the delivered-full case.

### F6 — Low: `Loopback` error collection is unbounded between drains

- Where: `crates/net/src/transport.rs:1140` (`errors: Vec`), `:1173-1177`
  (push per refused datagram), `:1183-1192` (`take_errors`).
- Evidence (probe P6): `Loopback` with `max_delivered=1`, server application
  never draining, `take_errors` never called: after 60 steps the undrained
  backlog is 20 entries; after 600 steps, 186 entries — growing linearly
  with retransmissions for as long as the loopback lives. Every
  `DeliveredFull` refusal (retries included) appends a fresh
  `(Direction, TransportError)`. The in-repo pumps
  (`session.rs:1026ff`, `secure.rs:89ff`, benchmark `src/bin/benchmark.rs:602`)
  never call `take_errors`, so any future `DeliveredFull` in those loops
  grows memory until process end. The Vec is private, so the growth is
  invisible until drain.
- Fix: coalesce or cap (e.g. keep first entry per `(direction, kind)` plus an
  overflow counter, or a small bounded ring), or document + assert the
  drain-per-step obligation. A count-based summary suits a test harness.

### F7 — Low: `close()` before establishment neither closes nor (via the table) evicts

- Where: `crates/net/src/session.rs:555-563` (`close` requires
  `Established`), `:805-815` (`SessionTable::close` evicts only if
  `is_closed()`).
- Evidence (probe P7): client in `HelloSent`: `close()` → `None`,
  `is_closed=false`. Server in `WelcomeSent`: same. Table-level:
  after a HELLO creates a `WelcomeSent` entry,
  `table.close(id)` → `None` and `table.len()` stays 1. Round 3 fixed the
  *Established-at-`u32::MAX`* stall (555-563 now always closes locally) but
  left the adjacent states with the same silent no-op shape the pre-round-3
  review flagged for the exhaustion case: a caller treating `close()` as
  terminal leaves a `HelloSent`/`Handshaking`/`WelcomeSent` session lingering
  until a tick-driven handshake timeout happens to fire — and if the caller
  stops ticking (because it believes it closed the session), it lingers
  indefinitely (compounding F1-style table pressure, though tickable
  handshakes do expire when ticked).
- Fix: make `close()` transition *any* non-`Closed` state to `Closed`
  (returning a frame only when `Established` and sealable), so
  `SessionTable::close` evicts/handshake-aborts uniformly. Update the doc
  ("moves to the closed state" is currently only true from `Established`).

### F8 — Low: PONG seals bypass the reserved rekey window; `rekey()` at `u32::MAX` does not latch closed *(code removed in wave 21, `e705470`; kept as history — see the note at the top)*

- Where: `crates/net/src/session.rs:542-549` (`seal` guard),
  `:509-514` (PONG arm calls `seal_frame` directly), `:609-624` (`rekey`),
  contrast `:613-616` (epoch-limit path *does* set `Closed`) and
  `:636-645` (`tick` converts a failed `rekey` into `Closed`).
- Evidence (code-traced; reaching `REKEY_HIGH_WATER` via the public API
  needs ~2³² seals, so no probe): `seal()` refuses at `>= REKEY_HIGH_WATER`
  (543), but the inbound-PING handler seals `TAG_PONG` via `seal_frame`
  (510) with no high-water check. An authenticated peer flooding ≥1025 PINGs
  that are processed (and answered) in one batch between `tick()` calls
  burns the entire 1024-frame announcement window on PONGs; at
  `send_sequence == u32::MAX` the PONG seal silently fails (`if let Some`,
  510-513). The doc claim at 538-541 ("A burst of seals therefore cannot
  burn the announcement window") holds only for `seal()` callers. Worse,
  once at `MAX`, a direct `rekey()` call does
  `let next = self.next_key()?; let message = self.seal_frame(..)?` (619-620)
  and returns `None` **leaving the session `Established` and permanently
  mute** (`seal()` also refuses), inconsistent with the epoch-limit branch
  in the same function (613-616) which closes. Only `tick()` (636-645) or
  `close()` rescues it; an application loop of seal→`None`→rekey→`None`
  without ticking wedges `Established` forever on this side (the peer does
  eventually heartbeat-time-out). Authenticated-peer-only and requires the
  PONG burn (or any other internal `seal_frame` burst) to reach `MAX`, hence
  Low — but it is a direct hole in the round-3 "reserved window" fix.
- Fix: gate the PONG arm (and audit all internal `seal_frame` callers) with
  the same `send_sequence < REKEY_HIGH_WATER` check — at/above the mark,
  drop the PONG and let `tick()` rotate; and in `rekey()`, latch
  `State::Closed` when the announcement seal fails at exhaustion, mirroring
  the epoch-limit branch.

### F9 — Low: `UdpLink::receive` fixed 2048-byte buffer vs configurable `max_payload`

- Where: `crates/net/src/transport.rs:918` (`[0u8; 2048]`), `:903-910`
  (`poll` can emit datagrams of `20 + max_payload` bytes).
- Evidence (probe P8, Windows): both links `max_payload=3000`, 3000-byte
  payload queued and sent (`sent_datagrams=1`). `receive` → `Err`
  `Uncategorized (os error 10040, WSAEMSGSIZE)` — the datagram is consumed
  by the OS and lost; retries at t=0.5 and t=1.0 (sender retransmit) each
  error identically, `delivered=[]` forever (until sender pending-expiry
  latches the channel dead per F3's mechanism). On truncating platforms
  (POSIX `recvfrom`) the same code instead returns the first 2048 bytes,
  which `receive()` accepts as a *complete* 2028-byte payload (no length
  field in the transport header) — silent corruption instead of loss. Either
  way, any `max_payload > 2028` configuration wedges or corrupts over
  `UdpLink` while working fine over `Loopback`. Default 1200 is safe; hence
  Low.
- Fix: size the receive buffer from config (`HEADER_BYTES + max_payload`,
  allocated once in `UdpLink` or per call), and clamp `max_payload` in
  `UdpLink::bind/from_endpoint` to the UDP-safe maximum.

## Claim-by-claim verification of the round-3 fixes

| Fix | Verdict |
|---|---|
| Pending-expiry latching | **Partial.** Expiry now latches (`transport.rs:383-398`, tested). Sibling give-up path does not (F2); empty payloads feed packets into the latch (F3). Intentional side behavior verified by probe P9: a failed channel still *receives*, delivers, and emits ACKs — matches the comment at 391-392, but note "a final acknowledgement" actually repeats on every poll while `ack_dirty` recurs. |
| Reserved rekey window | **Partial.** `seal()` guard correct and tested at the exact boundary (`session.rs:543`, test sets `HW-1` → last DATA seq `HW-1`, next seal refused without consuming). Bypass via PONG seals + `rekey()`-at-MAX non-latch (F8). |
| Duplicate ACK before delivered cap | **Verified.** Occupied (buffered) duplicates ACK even at cap (`transport.rs:593-598`), vacant inserts still refuse (`600-608`); existing test + trace (a buffered `next_expected` under a full delivered queue also ACKs via Occupied). Off-by-one clean: cap refuses only *new* inserts. |
| `UdpLink`/`Loopback` error surfacing | **Partial.** `PeerUnresponsive` now surfaces via both (tests pass). `DeliveredFull` still swallowed on the UDP path (F5); Loopback collection unbounded (F6). |
| Queue-time payload rejection | **Partial.** `payload > max_pending_bytes` rejected at queue (269-276) with `max = min(max_payload, max_pending_bytes)`; equality fits both at queue and in-flight (`>`, not `>=`, at 479). Empty payloads not rejected (F3); zero `max_pending_bytes` config dead-ends (F4). |
| Close at exhaustion | **Partial.** `Established` at `u32::MAX` now closes locally and `SessionTable::close` evicts (test passes). Pre-`Established` states still no-op (F7). |
| Exact minimum entry sizes | **Verified.** `MIN_ADDED_ENTRY_BYTES` = 27 (`snapshot.rs:20`, id+kind+model+pos+vel+heading+health+flags), updated = 3, removed = 1; `reserve_entries` (28-41) rejects `count > remaining/min` before `try_reserve`. At-cap and one-short cases are tested; valid minimal packets pass because `remaining` at reserve time includes later sections (never falsely rejects a legit encoding). |
| Fallible encoders | **Verified.** `Delta::encode_into` checks all three sections before writing anything (199-205), `to_bytes` propagates, `NetMessage::encode` propagates (messages.rs:26); planner clamps and splits (`replication.rs:82-115`) so produced packets round-trip, including the >cap removals test. Nit: `to_bytes` preallocates its capacity estimate (190-192) *before* the cap check inside `encode_into` — wasteful on oversized local deltas, bounded by the caller's own Vec sizes. |
| Overlapping delta sections | **Verified.** Documented added→updated→removed semantics (`snapshot.rs:122-130`), atomic validate-all-then-apply retained (136-143), tested (540-558). `baseline_tick` mismatch remains tolerated — necessary for multi-packet plans where later packets share the original baseline. |
| Running byte accounting | **Verified** on all reachable paths: queued (+= at 289, −=/re-+= in the pop/push-front dance 478-484), pending (+= 485, all removals via `remove_pending` 735-739 incl. expiry, give-up, ACK). Probe P1/P2 show counts tracking through drop/latch. Theoretical desync only via `pending.insert` overwrite on sequence wrap (486-498) after 2³² datagrams — see hardening notes. |
| Epoch-limit close *(rekey path removed in wave 21)* | **Verified, historical.** `rotate()` refuses at `u16::MAX` (592-594, no wrap into nonce reuse); `rekey()` at the limit closes locally (613-616). Improvement available: it could seal a `TAG_CLOSE` first (sequence space was reset at the last rotation) instead of relying on the peer's heartbeat timeout — currently the peer learns only via its own `timeout`. |
| Gated-frame liveness | **Verified, one nit.** `meaningful` gate (474-488) no longer refreshes `last_received` for pre-establishment DATA/PING/PONG/REKEY/CLOSE, wrong-role CONFIRM/CONFIRM_ACK, or unknown tags; the committed test now proves the handshake still completes after gated frames and early DATA stays replay-rejected. Nit: `TAG_REKEY` is "meaningful" by tag alone while `Established` (481), so an authenticated *previous-epoch* REKEY refreshes liveness even though dispatch ignores it for rotation (519). Mirror the epoch check in `meaningful`. |

Off-by-one spot checks (all clean): queued datagrams allow exactly the cap
(`>=` pre-push, 277); queued bytes allow exactly the cap (`>` at 283);
pending datagrams/bytes allow exactly the cap (470-479); delta sections
allow exactly `MAX_DELTA_ENTRIES` and reject `+1` (200-204, tested);
`seal()` allows sequence `HW-1` as the last DATA frame and refuses at `HW`
(543); replay window accepts distance 63, rejects 64 (unchanged).

## Hardening ideas (not confirmed bugs)

- **Transport sequence wrap:** `next_sequence` wraps at 2³² (`wrapping_add`,
  487) with no rekey/reset analogue (the session layer rotates at its own
  high-water mark, the transport never does). After wrap, `pending.insert`
  can overwrite a still-pending entry (pending-byte leak, silent payload
  loss) and the receiver's `sequence >= next_expected` test (589) misjudges
  wrapped sequences as ancient duplicates and ACKs undelivered data.
  Reachability needs 2³² datagrams on one channel — impractical today, but
  a hard ceiling worth a documented limit or a fail-latch near wrap.
- **Expiry leaves younger pending entries in the map** when the latch fires
  (371-398 removes only aged entries; the rest expire on later polls).
  Harmless if the channel is discarded as documented, but
  `pending_bytes()` transiently reports bytes on a `failed` channel.
  Clearing all pending at latch time would make the state self-consistent.
- **Planner byte accounting** silently counts 0 for an unencodable packet
  (`replication.rs:120`, `map_or(0, ..)`). Unreachable today (planner
  guarantees per-section caps), but a future planner change would turn a
  loud encoding failure into a quiet accounting lie; a `debug_assert` or
  `expect` fits better.
- **`UdpLink::receive` return-count semantics changed** in round 3: foreign
  datagrams now count toward the returned total (924). Callers using the
  return value as "datagrams processed" (rather than "datagrams read", per
  the new doc) will overcount under foreign flood.
- **Unauthenticated transport headers (pre-existing, amplified neither way):**
  ACK processing now runs before payload validation (575-577), and the
  Occupied-duplicate path ACKs without buffering (593-598). A spoofed-source
  datagram can therefore retire pending packets with a forged ACK, or occupy
  a sequence slot so the legitimate retransmission is ACKed-and-dropped
  while the garbage occupant is delivered upward (session AEAD rejects it —
  but the legitimate payload is permanently lost). `UdpLink` filters only by
  source address. Worth documenting the trusted-network assumption, or
  authenticating transport headers in a future protocol version.
- **`install_next_epoch` still wraps** (`wrapping_add(1)`, `session.rs:584`) *(function removed in wave 21, `e705470`; kept as history)*:
  unreachable today because both callers guard `u16::MAX` (592-594,
  613-616), but the wrap is one future caller away from nonce-domain reuse.
  A `debug_assert!(self.epoch < u16::MAX)` in `install_next_epoch` is cheap
  insurance.

## Bottom line

Round 3 closes the round-2 findings it targeted (latching, reservation,
duplicate ACKs, surfacing, exact sizes, fallible encoders) at their exact
boundaries — with four incomplete edges (F2 give-up sibling, F3 empty
payload, F4 clamp list, F8 PONG bypass) and one high-severity miss (F1
zombie table fill) that predates round 3 but is the cheapest remote wedge
found to date in this crate: 64 forged HELLOs, no tick ever reclaims them.
Fix F1 first.
