# Security review: `crates/net/src/`

Reviewer: Muse Ember subagent (read-only), 2026-12-09.
Evidence: `cargo test -p ow-net` -> 57 passed.
Status: findings recorded; the critical one is assigned to the net builder for a fix.

## Confirmed findings

| # | Severity | Finding | Locations |
| --- | --- | --- | --- |
| 1 | Critical | Empty X25519 shared secret fails open: `shared_secret()` returns an empty Vec for invalid/low-order peer keys, `derive_key()` still runs HKDF and installs a predictable key, so the handshake completes. Attacker knows both nonces and the label and can forge CONFIRM/data. | `rustcrypto.rs:129-143`, `session.rs:292-295,346-365,371-392` |
| 2 | High | Ephemeral DH is unauthenticated (no pinned identity, signature or PAKE); on-path attacker can impersonate either peer. | `session.rs:336-392`, `secure.rs:29-36`, `session.rs:71-79` |
| 3 | High | Unauthenticated HELLO triggers X25519 generation + DH before session-table cap/collision checks; CPU/slot exhaustion, half-open slots held until timeout. | `session.rs:621-657,357-365,572-573,640-652` |
| 4 | High (deployment) | Reliable transport accepts unauthenticated ACKs/sequence numbers; forged ACKs retire pending packets and forged in-window data can consume a sequence. — **resolved in wave 22**: the header carries a 16-byte HMAC-SHA256 tag under an HKDF-derived, direction-separated session key (`FGT2`, `PROTOCOL_VERSION = 4`, v3 peers refused); design/decision: `docs/design/net-transport-auth.md`. Scope limit stated there: pre-session frames remain end-to-end-but-not-per-frame protected, and no production code composes a session over the transport yet. | `transport.rs:18,252-289,322-348,365-371,526-537` (as of 2026-12-09) |
| 5 | Medium | Weak transcript/session-id binding; transmitted nonces are not verified against public keys; session id is a custom 32-bit construction. | `session.rs:277-295,346-359,371-388,723-746` |
| 6 | Medium | DATA/PING/PONG/CLOSE are accepted before establishment (receive path not gated on state). | `session.rs:394-467,447-465,475-482` |
| 7 | Medium (conditional) | ~~Rekey has no resync: a lost REKEY wedges later epochs; second rotation drops grace for epoch N-1; no epoch ACK.~~ — **resolved by removal in wave 21** (`e705470`). There is no in-band REKEY frame to lose, no two-epoch grace window and no epoch ACK, because the whole rotation path was deleted; rotation is a caller-driven re-handshake, so a lost rotation message cannot wedge an epoch the receiver never had. The finding was true of the code this review examined and is kept as the history it is (`wave-20-net.md` #7 records the decision). | `session.rs:407-413,455-460,509-531` (as of 2026-12-09) |
| 8 | Medium | ~~Rekey is a symmetric HKDF ratchet over the current key with a predictable epoch salt - no fresh DH, no post-compromise recovery.~~ — **resolved by removal in wave 21** (`e705470`). `next_key` was the only producer of an in-band epoch key and it went with the rotation that called it; nothing in the tree can advance a session to another epoch, so there is no ratchet and no epoch key to recover. The fresh-DH requirement is not dropped, it is re-homed: `wave-20-net.md` #8 and `docs/design/net-authentication.md` §6 carry it as the key schedule any future rotation must adopt. | `session.rs:500-518` (as of 2026-12-09) |
| 9 | Medium | `Delta::from_bytes` preallocates up to 65,536 entries from a tiny attacker-controlled count without checking remaining bytes. | `snapshot.rs:182-207` |
| 10 | Medium | Transport/session queues lack byte/count caps and backpressure (queued, pending, delivered, incoming payload size, datagrams per receive). | `transport.rs:151-161,189-209,365-371,401-413`, `session.rs:326-334` |
| 11 | Low-Med | ~~Sequence exhaustion wedges a session; `rekey()` at `u32::MAX` cannot rotate.~~ — **resolved by removal in wave 21.** `rekey()` no longer exists, so nothing can attempt a rotation at the sequence limit. Sequence exhaustion is now terminal for the session by design: `seal()` returns `None` at `u32::MAX` and `tick()` ends the session there, with the ceiling documented as terminal rather than as "until the next rekey". | `session.rs` (`seal`, `tick`) |
| 12 | Low | 32-bit transport sequence/ACK arithmetic breaks at wrap. | `transport.rs:197-198,264-266,322-348,365-383` |
| 13 | Low | ~~Session keys / DH secrets are not zeroized; ephemeral secret retained for the session lifetime~~ — **corrected in wave 20.** The ephemeral is wiped as soon as the session key is installed and again on every terminal path (`session.rs:594,598,603,622,630`), and `wipe_secret` clears the stored key (`:601,623`). What is still true is that there is no post-compromise recovery, for a different reason: the ratchet mixes in no fresh entropy (see item #8 above and `wave-20-net.md` §#8). The `session.rs:167-190` citation in this row pointed at `SessionOutput`/`State`/`ReplayWindow`, not at any secret. | `Cargo.toml:8-14`, `session.rs:592-605,617-624`, `rustcrypto.rs:92-126` |
| 14 | Low | Production crypto wrappers panic on RNG/key/input errors instead of failing the frame. | `rustcrypto.rs:37-63,119-121` |
| 15 | Low | Trailing bytes accepted by several decoders; delta application is non-atomic. | `snapshot.rs:91-105,170-217`, `messages.rs:34-46`, `session.rs:336-392` |

## Timing side channels

- No hand-rolled production secret comparison: AEAD verification is delegated to
  RustCrypto ChaCha20-Poly1305 (`rustcrypto.rs:66-83`). Public-value comparisons
  (session id, epoch) are not secret-dependent. The test-only `TestAead` uses
  variable-time equality but is `#[cfg(test)]`.
- Speculative/low: the replay `would_accept()` pre-check runs before AEAD, a
  timing difference between window hits and misses; no response is emitted, so
  leakage is marginal.

## Conditional / speculative

- A. Low: public generic `Session::client/server` and `SessionTable::new` let
  downstream code pick test primitives; consider `pub(crate)` plus the secure
  aliases.
- B. Low: no fuzz targets for the binary parsers (`Reader`, `Delta`, transport,
  session).
- C. Low: direct session use without the reliable channel can reorder or deliver
  stale previous-epoch payloads. *(The previous-epoch key and window were deleted
  in wave 21, `e705470`: only the handshake epoch exists, so the "stale
  previous-epoch payload" case is gone. Reordering under direct session use
  remains the point of the note.)*

## Positive observations (verified)

- AEAD construction (ChaCha20-Poly1305 + HKDF-SHA256) is sound in outline.
- Nonce binds direction + sequence + epoch; AAD binds session id + epoch +
  sequence.
- Replay window algorithm is correct and marks only after successful AEAD.
- Sequence exhaustion fails stop rather than reusing a nonce.
- `Reader` is bounds-checked; HELLO/WELCOME key length cannot force a large
  allocation before bounds validation.
- X25519 contributory check exists; OS randomness is used for ephemeral keys.

## Remediation order

1. Fix finding 1 immediately (assigned to the net builder) with invalid/low-order
   key tests in both directions.
2. Decide the authentication threat model; add signed/pinned identity and
   transcript binding (2, 5) or document the mode as opportunistic encryption.
3. Stateless cookie + rate limiting before HELLO crypto/state (3).
4. Authenticate reliable-transport control/data or nest it under the session
   AEAD (4).
5. Gate pre-establishment tags, harden rekey (7–8: since wave 21 there is nothing
   to harden — the rekey was deleted, `e705470`), cap preallocation and queues,
   proactive sequence exhaustion (6-11).
6. Zeroization, fallible crypto traits, exact-consumption parsing, atomic delta
   apply, fuzz targets (13-15, A-C).
