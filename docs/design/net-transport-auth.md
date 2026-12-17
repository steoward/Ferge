# Authenticating the transport header (`security-net` #4) — design and decision

**Status: implemented (§4's recommendation was taken as option 1: new magic
`FGT2` plus `PROTOCOL_VERSION = 4`, old peers refused loudly).** §§1–3 below are
the stage-1 design record, kept as written; §4 records the decisions and what
shipped. The questions this document was written to answer: what is unprotected
today, what "MAC the header" would mean in this codebase, and what each of the
three wire-version strategies costs.

Scope: `crates/net/src/transport.rs` (the reliable channel and its datagram
framing), `crates/net/src/session.rs` (the sealed session frame and the
handshake), `crates/net/src/auth.rs` (the transcript), and the one in-tree
consumer of the transport, `prologue/src/netplay.rs`.

Not in scope, and unchanged by this document: `PROTOCOL_VERSION`, the transport
magic, the session frame layout, and every production send/receive path. The
spike that accompanies this design (stage 2) is confined to a test-only module.

---

## 1. Byte inventory: what is outside the AEAD today

### 1.1 The unit on the wire

One datagram is `transport header || payload`, and the payload is either a sealed
session frame or, on the unauthenticated netplay path, a plain `NetMessage`:

```text
datagram =  [13 magic] [14 sequence] [15 ack] [16 ack_bits] [17 cumulative_ack] [ payload ]
             \______________________ 20 bytes, unauthenticated ______________/

payload (authenticated path) = [6 KIND] [8 session_id] [9 epoch] [10 sequence] [ ciphertext+tag ]
payload (netplay path)       = [ NetMessage bytes — nothing authenticates these ]

ciphertext = AEAD( session_key, nonce_for(role, epoch, sequence), plaintext = [ tag || body ] )
AAD        = session_id || epoch || sequence          (auth.rs / session.rs, 10 bytes)
```

Cite-able anchors: `transport.rs:25-27` (`PROTOCOL_MAGIC`, `NO_ACK`,
`HEADER_BYTES = 20`), `transport.rs:853-877` (`encode_datagram` /
`decode_datagram` — every field of the header is written and read in the clear),
`session.rs:677-709` (`seal_frame`: `kind` is written in the clear, then
`session_id`, `epoch`, `sequence`, then the AEAD ciphertext),
`session.rs:1035` (`aad_for(session_id, epoch, sequence)`), `session.rs`'s
`nonce_for(role, epoch, sequence)`.

Frame sizes, for the cost estimates later: HELLO 70 bytes (87 with the cookie),
HELLO_CHALLENGE 19, WELCOME 170, CONFIRM and CONFIRM_ACK 60 each (sealed), a
sealed data frame `27 + body`, and every one of them travels inside a 20-byte
transport header.

### 1.2 The inventory

| # | bytes | field | written by | protected by today |
|---|---|---|---|---|
| 1 | 0..4 | magic `FGT1` | `encode_datagram` | nothing — it is a constant, not a credential. A wrong value produces `TransportError::ProtocolMismatch` (`transport.rs:866-868`). |
| 2 | 4..8 | `sequence` | `datagram()` (`transport.rs:836-850`) | **nothing** |
| 3 | 8..12 | `ack` | `datagram()` | **nothing** |
| 4 | 12..16 | `ack_bits` | `datagram()` | **nothing** |
| 5 | 16..20 | `cumulative_ack` | `datagram()` | **nothing** |
| 6 | 20.. | payload | the layer above | on the authenticated path: the session AEAD (tag + body) with `session_id`/`epoch`/`sequence` bound as AAD. **On the netplay path: nothing at all.** |
| 7 | payload+0 | `KIND_*` | `seal_frame`, `build_hello`, `build_welcome`, `build_hello_challenge` | nothing — it is a dispatch byte and is *not* in the AAD |
| 8 | payload+1..5 | `session_id` | `seal_frame` | AAD, plus an equality check before decryption (`session.rs:1013`) |
| 9 | payload+5..7 | `epoch` | `seal_frame` | AAD, plus an equality check (`session.rs` receive path) |
| 10 | payload+7..11 | session `sequence` | `seal_frame` | AAD plus the replay window |
| 11 | payload+11.. | ciphertext + tag | the AEAD | the AEAD itself |

The asymmetry is the whole finding: rows 8–11 are the session's *own* header, and
the session already authenticates it (explicit checks plus AAD). Rows 1–5 are the
transport's header, and the transport authenticates **none of it**. Row 6 is the
scope boundary: this item can only protect the payload where a session exists.

### 1.3 What an attacker gains, field by field

Attacker model: anyone who can deliver one datagram with the peer's source
address. `UdpLink::receive` does compare the source address against the configured
peer (`transport.rs:1046-1050`) and drops everything else, so the requirement is
"spoof the 4-tuple" — trivial on-path, cheap off-path for a fixed port pair, and
not a cryptographic guarantee either way. There is no keyed source binding today.

| field | concrete effect |
|---|---|
| `sequence` (4..8) | Three distinct gains. (a) **Forced retransmit**: rewrite to a value outside `next_expected + receive_window` and the payload is dropped silently and *not* acknowledged, so the sender retransmits it up to `max_retransmits` (a self-inflicted amplification of one forged frame into N datagrams). (b) **Stall**: renumber to sit *inside* the window but ahead of a hole, and in-order delivery waits for the RTO. (c) **Replay-window poisoning / silent replacement**: the receiver buffers whatever payload arrives *at* that sequence (`transport.rs:648-676`). An attacker who injects a forged datagram at a future sequence makes the real datagram — when it actually arrives — look like a duplicate (`Occupied` → acknowledged, discarded, `stats.duplicates += 1`), and the sender retires the real one because the forged header also carried a matching `ack`. The application never sees the real payload and no error is raised. |
| `ack` (8..12) | `process_ack` removes every `pending` entry the value names (`transport.rs:725-756`). Those payloads are then **never retransmitted**: an attacker who deletes one datagram and acknowledges a later one has produced silent, permanent loss of a "reliable" payload. Secondary: `remove_pending` is immediately followed by an RTT sample when `attempts == 1` (`transport.rs:746-751`), so the forged value also poisons `srtt`/RTO — biased small it produces spurious retransmit storms, biased large it stalls recovery. |
| `ack_bits` (12..16) | The selective-ack bitfield: retire individual packets (silent loss, as above) and/or drive `sack_evidence` to the fast-retransmit threshold on the oldest outstanding packet (`transport.rs:758-780`), which halves `cwnd` per window (`on_fast_retransmit_loss`). One forged frame per round trip is a throughput collapse. |
| `cumulative_ack` (16..20) | The strongest single 4-byte edit: `sequence <= cumulative` (`transport.rs:734`) retires **the entire in-flight window** at once, and `pending_byte_count` drops to zero so the channel believes everything arrived. Up to `max_pending_datagrams` payloads vanish with no error and no retransmission. |
| magic (0..4) | Only `ProtocolMismatch` — a drop. Useful to an attacker only as an injection enabler, never as damage. |
| payload (netplay path) | An injected datagram with the next sequence and a hand-built `NetMessage` is delivered to the application as if the peer had sent it (`messages.rs` has no authentication of its own). That is **state corruption**, not loss — and a header MAC *cannot* help here, because there is no key: netplay runs no session (see §2.4). |

Two claims worth stating plainly, because they are what the severity rests on:

* **The channel's central promise is unenforceable while the header is
  unauthenticated.** "Every queued payload is delivered in order exactly once, or
  the channel reports itself dead" is the contract in the module docs
  (`transport.rs:1-18`) and in `TransportStats`. A forged `ack`/`cumulative_ack`
  breaks it silently, and the channel keeps reporting success. The failure is
  indistinguishable from a healthy channel that delivered everything.
* **On a Session-over-transport composition the attack is misattributed to the
  peer.** A retired sealed frame never reaches the peer, so the peer's session
  stops refreshing `last_received` and reports `SessionOutput::TimedOut` after
  `config.timeout`. The operator sees a peer that went quiet, not a network
  attacker. (No production code composes the two layers today — see §2.4 — but
  this is exactly the shape the layer is meant to be used in.)

### 1.4 What a header rewrite cannot do (checked, not assumed)

* **Reset or evict an established session.** `SessionTable::admit_hello`
  (`session.rs:1658-1722`) inserts only a session that reached `WelcomeSent`,
  refuses an id collision instead of replacing the occupant, and evicts only a
  session that is already closed. A spoofed HELLO therefore cannot displace a
  live session. It can spend the source's HELLO token budget
  (`allow_hello_from`) and, when the table is full of half-open handshakes,
  refuse *new* sessions for up to `handshake_timeout` — a denial of new sessions,
  not a reset.
* **Impersonate the server, or forge a session key.** The transcript chain
  (`transcript_t0`/`t1`/`t2`, `welcome_signature_message`, `confirm_body`;
  `auth.rs:390-465`) binds version, suites, both ephemerals, both nonces and the
  server identity key; a rewritten HELLO or WELCOME changes `T2` and the
  handshake fails at the signature or the CONFIRM. What an attacker who rewrites
  handshake fields gets is a **failed handshake** — a denial, at the same cost as
  deleting a frame.
* **Forge or undetectably alter an authenticated payload.** Rows 8–11 above.
* **Replay a sealed frame into a fresh session.** The replay window plus the
  AAD-bound session id.

### 1.5 The handshake frames, named

| frame | size | integrity today |
|---|---|---|
| HELLO | 70 (87 with cookie) | none on the frame; `version`, suites, `e_client`, `n_client` feed `T0`/`T1`, so any rewrite changes the derived key and is caught at CONFIRM |
| HELLO_CHALLENGE | 19 | the cookie is a server-secret PRF over `(nonce, public, bucket)` (`session.rs:1884-1900`), and it is verified before any key pair is generated — but the frame itself is unauthenticated: an injected or replayed challenge makes the client echo a bogus cookie and be refused (denial) |
| WELCOME | 170 | signed over `T2` by the server identity (`build_welcome`), session id derived from `T2` and compared — rewrite is caught, loudly |
| CONFIRM / CONFIRM_ACK | 60 each | sealed frames: AEAD over `confirm_body(T2, session_id, role)` — this is the first moment a shared key exists |
| SEALED (data, PING, PONG, CLOSE) | 27 + body | AEAD + AAD |

So the handshake is *end-to-end authenticated* but **not per-frame protected**:
between HELLO and CONFIRM there is no key, and the only integrity evidence is
computed at the end. Everything an attacker does in that window is a denial
(delete, replay, inject garbage) — it cannot produce a session with the wrong
peer unless the trust policy is `Ephemeral`.

---

## 2. What "MAC the header" means concretely here

### 2.1 The key: a purpose- and direction-separated session key

The session key is the only secret both ends share post-handshake, but **it must
not be used directly as a header-MAC key**, for a reason that is specific to this
codebase:

* the AEAD nonce is a deterministic function of `(role, epoch, sequence)` —
  `nonce_for` packs the role tag, the epoch and the sequence into 12 bytes and
  nothing else;
* the transport **reuses sequence numbers**. A retransmission re-emits the same
  `sequence` with different `ack`/`ack_bits`/`cumulative_ack`
  (`transport.rs:447-503`), and an ACK-only datagram is emitted with
  `self.next_sequence` *without* consuming it (`transport.rs:565-567`), so the
  same sequence value is used repeatedly for different plaintexts;
* both directions start at sequence 0, so the two directions collide as well
  unless the role is separated.

A nonce-based AEAD tag over the header under the session key would therefore
repeat `(key, nonce)` pairs with different plaintexts — Poly1305 nonce reuse,
i.e. authentication-key recovery. Two consequences for the design:

1. **A distinct key per direction:**
   `K_h(dir) = HKDF-Expand(session_key, "ferge-net-transport-header-v1" || dir || session_id, 32)`,
   derived once per session and dropped with it. Direction separation is
   mandatory for a second reason too: with one key, a datagram reflected back at
   its sender verifies as genuine.
2. **A MAC that needs no nonce**, or a transmitted per-datagram nonce. The
   nonce-free option is HMAC-SHA256 truncated to 16 bytes over the authenticated
   bytes (WireGuard's shape, and QUIC's tag size). `ow-net` already depends on
   `sha2` and `hkdf` (whose `extract` *is* HMAC-SHA256), so this may need no new
   dependency at all — but that must be proved against a published test vector
   (RFC 4231) in the spike before anyone relies on it, and adding the `hmac`
   crate stays the conservative alternative (a dependency decision, not a lane
   decision).

Deriving the header key from `session_key` (rather than from the transcript
directly) keeps the header MAC tied to the session that owns the datagram: a key
for session A cannot authenticate a datagram claimed by session B, which is what
replaces the address comparison in `UdpLink::receive` with a cryptographic check.

### 2.2 The bytes the tag covers

`magic || sequence || ack || ack_bits || cumulative_ack || payload_len`, i.e. the
20 header bytes plus a 4-byte length — 24 bytes of input, 16 bytes of output, on
every datagram. The payload itself is *not* covered:

* on the authenticated path the AEAD already covers it, and re-covering it would
  mean re-MACing the payload on every retransmission for no gain;
* the length is included so the framing cannot be shortened or padded.

The tag does not need to be recomputed-then-cached: it *cannot* be cached,
because the header changes on every transmission of the same payload. That is a
cost, not a problem — the input is 24 bytes.

### 2.3 Where the key would have to live (the layering cost)

The transport builds the header (`ReliableChannel::datagram`, `encode_datagram`)
and knows nothing about keys; the session knows nothing about datagrams. So
"MAC the header" means the transport must gain a way to be handed a key and a
direction, e.g. `ReliableChannel::set_header_authenticator(Option<...>)` invoked
by whoever owns the session after the handshake establishes, and re-invoked on
every re-handshake (rotation is a re-handshake since #7, so the header key
changes exactly when the session key does). This introduction of state is the
real architectural price: today a `ReliableChannel` is key-independent and can be
composed either way; afterwards it has a mode ("authenticated" / "plain") and a
lifecycle ("key installed" / "not yet").

That mode is also what makes the version question in §3 unavoidable rather than
cosmetic: an authenticated datagram has 16 bytes an old peer will read as
payload.

### 2.4 The pre-session guarantee, stated plainly

**The guarantee is post-handshake only. Pre-session frames cannot be MACed
without a pre-shared key, and this design does not pretend otherwise.**

HELLO, HELLO_CHALLENGE and WELCOME are the first bytes on the wire; no key
exists when they are written. What protects them today is the transcript chain
evaluated *at the end* of the handshake (§1.5), which turns an active attacker's
rewrites into a failed handshake rather than a wrong session — a denial, not an
integrity break, and only when the trust policy is `Pinned` or `Tofu`. A
deployment that wants per-frame integrity before the handshake must have a
pre-shared key (out of scope for this item, and not currently expressible).

Therefore the honest one-line statement of what shipping #4 buys:

> After a session is established, a datagram whose header was modified is
> rejected before it can retire, retransmit or reorder anything. Before that,
> the handshake is protected end-to-end but not per frame, and an attacker can
> only cause the handshake to fail.

And the scope boundary that follows from it: **`ferge-prologue::netplay` gets
nothing from this item.** It puts `NetMessage` bytes straight into a
`ReliableChannel` over `UdpLink` (`prologue/src/netplay.rs:45-50`) with no
session, so it has no key to MAC with; its exposure is worse than the header
problem (a forged payload is delivered as a peer message) and is fixed only by
running a session, which is a different item. Nothing in production composes
`Session` over `ReliableChannel` today — `ReliableChannel` has no in-tree
consumer outside `transport.rs`'s own tests — so #4's severity label stays
*conditional* until that composition exists.

---

## 3. The wire-version options

### 3.1 Why a bump is unavoidable

The transport has **no version field**. Its only self-identification is the
4-byte magic `FGT1` (`transport.rs:25`), and the session's `PROTOCOL_VERSION`
lives in the handshake, not in the datagram. If a 16-byte tag is inserted after
the header, an old peer will read the first 20 bytes as the header (correct) and
the following 16 tag bytes as the **payload prefix** — and then:

* on the authenticated path, the payload is a sealed frame whose first byte is
  the `KIND` byte, which would now be a tag byte: an unknown kind is dropped
  **silently** (`handle_message`, `session.rs:1582-1636`, returns nothing);
* on the netplay path, `NetMessage::decode` reads the tag byte as a message kind
  and fails to `NetError`, so the payload is dropped (silently, per the
  `UdpLink` behaviour of keeping the error in `receive_error`).

Neither is a version error. So the new format must be distinguishable *before*
the payload is interpreted, which means the magic — the only pre-payload constant
— has to change (`FGT2`), and `PROTOCOL_VERSION` has to change if the handshake
is to say which framing the peer intends.

### 3.2 Option 1 — bump and break (new magic + `PROTOCOL_VERSION` 4)

Old peers: every datagram is answered with `TransportError::ProtocolMismatch`
(byte 0, immediate), and a v3 HELLO is refused with
`HandshakeError::UnsupportedVersion` (`session.rs:740-742`; the client refuses a
mismatched WELCOME the same way at `session.rs:895-900`). Both are loud, typed and
at the first exchange.

* Cost: **no interoperability at all.** Every peer must upgrade together. This is
  free for the in-tree deployment (`ferge-prologue` is one binary carrying both
  ends) and expensive for the crate as a library: an external embedder mixing
  versions across a fleet gets a hard cutover with no migration path.
* States: none new. The transport keeps one framing mode; the session keeps one
  version. Tests: existing transport tests keep passing unchanged (they use the
  crate's own encoder), plus new pins for the loud rejection of the old magic and
  the old version.
* Risk: a peer that upgrades one side first is offline, not degraded. That is the
  honest trade: it fails at the first datagram instead of mis-parsing.

### 3.3 Option 2 — dual-acceptance window

Accept both `FGT1` and `FGT2` for a release window; *send* one or the other. Two
sub-variants, and they are not equivalent:

* **2a, configured sender.** A local flag chooses the outgoing framing. There is
  no negotiation, so deployment is a manual matrix, and the flag is a permanent
  downgrade switch in the API.
* **2b, peer-learned sender.** Send `FGT2` once the peer is known to speak it —
  which requires the handshake to say so, i.e. it *is* option 3 with a fallback.

The decisive cost of any dual-acceptance window: **the hole stays open for the
whole window, on purpose.** A receiver in dual mode accepts an `FGT1` datagram
with an unprotected header, so an attacker does not have to defeat the MAC — they
strip it: take an `FGT2` datagram, rewrite the magic to `FGT1`, drop the 16 tag
bytes, and re-emit the header with any `ack`/`cumulative_ack` they like. The
receiver accepts the header as v3 and the payload still decrypts, because the
payload bytes were not touched. Downgrade is not a subtle attack here; it is a
rewrite of one constant plus a 16-byte deletion.

Also, the existing legacy mechanism is a poor template for this: the v3 legacy
path (`LEGACY_PROTOCOL_VERSION = 2`) is accepted *without a cookie*
(`session.rs:772`: `cookie_required = self.hello_cookie && version !=
LEGACY_PROTOCOL_VERSION`). Extending that list to v3 would silently disable the
stateless cookie for every v3 peer unless new code keeps the cookie on for v3 —
a second behaviour to write, test and keep correct.

* Cost: two framings, two test matrices, one permanent downgrade surface, and one
  more interaction with the cookie policy. States: transport framing mode × 2,
  plus (for 2b) a per-peer "authenticated transport" flag.
* Where it is honest: when the fleet cannot be upgraded atomically and the
  operator accepts that old peers are exactly as exposed as today.

### 3.4 Option 3 — handshake-negotiated framing

`PROTOCOL_VERSION = 4` means "I authenticate the transport header". Evidence that
the negotiation is *sound* here, from the code: the version is bound into the
transcript — `transcript_t0(version, suite_a, suite_b)` (`auth.rs:390-396`) feeds
`T1` and `T2`, the WELCOME is signed over `T2`, and both sides derive the session
key from the full transcript. Therefore an attacker who rewrites the version
field in flight changes `T2` and the handshake fails at the signature or the
CONFIRM — a **downgrade attack is detectable**, it cannot silently produce a v3
session. (This is exactly the property #7's version argument could not rely on,
and it is what makes negotiation viable here where the argument did not
transfer.)

The switch point has to be defined by session state, not by a timer: the framing
becomes `FGT2` on the side that receives CONFIRM_ACK (client) and on the side that
sends it (server), i.e. at `Established`. Everything before that is
unauthenticated-by-necessity anyway.

* Cost: the transport carries two framing modes for the life of the protocol; the
  session carries one bit ("transport auth active"); the composition point gains
  the key-injection step from §2.3, tied to establishment *and* to every
  re-handshake. The switch has a one-RTO seam: a v3-framed datagram still in
  flight when the peer switches must be dropped (the receiver refuses unauthenticated
  headers), and the transport retransmits it under the new framing because it was
  never acknowledged — self-healing, at the cost of one timeout.
* Tests: both modes × {control leg, single-bit mutation, old-version rejection} ×
  the switch boundary, plus a transcript-downgrade test, plus a test that a
  `FGT1` datagram arriving on an established v4 session is a **hard error** rather
  than a tolerated downgrade.
* The unresolved part of this option is policy, not code: does a v4 endpoint
  accept a v3 *peer* (keeping the hole open for it, with the cookie problem from
  §3.3) or refuse it (making option 3 behave like option 1 for old peers)? There
  is no version of this that both interoperates with v3 peers and closes the hole
  for them.

### 3.5 Option 4 (recorded for completeness, not requested) — fold the header into the session AAD

The session already authenticates its own header via AAD. Extending
`aad_for(session_id, epoch, sequence)` to include the 20 transport header bytes
would add **zero bytes on the wire and no new key**: the tag is already there.

It fails on structure, not on cryptography: the transport header carries
per-transmission state (the `ack` fields change on every retransmission) while the
session nonce is fixed per message sequence, so the sealed payload would have to
be *re-sealed per transmission*, and a pure ACK datagram (`transport.rs:565-567`)
carries no session frame at all and therefore nothing to authenticate it. This
option therefore forces one sequence space for both layers — the WireGuard/QUIC
shape, where the packet number *is* the AEAD nonce and there is no separate
reliable-channel header. It is the cleanest end state and the largest change:
it deletes the layering, and the layering is what makes `Session` testable over
`Loopback` today.

---

## 4. Recommendation and open questions

**Recommendation (evidence-based, not a decision): option 1 — bump the magic and
`PROTOCOL_VERSION`, refuse old peers loudly.**

Reasons, in order of weight:

1. Options 2 and 3 both end up at the same policy question — whether v3 peers are
   accepted — and if they are, the bug this item exists to fix stays open for
   exactly the peers it is meant to protect (§3.3). Accepting a datagram without
   a header MAC is accepting the attack.
2. The cost of a hard bump is at its lifetime minimum *now*: the only in-tree
   consumer is one binary that ships both ends, `ReliableChannel` has no external
   consumer in this tree, and #4 was recorded as *conditional* precisely because
   no production code composes a session over the transport yet. Waiting does not
   make the bump cheaper; it makes the fleet larger.
3. Option 3's extra machinery (two framing modes, key injection tied to session
   state, a downgrade-refusal rule) is real work that buys interoperability only
   with peers that remain exposed. It becomes worth it the day an operator
   actually runs a mixed fleet, and that is a measurement, not a preference.

If the Lead prefers to keep a migration window despite that, option 3 is the
sound way to do it (the transcript binding makes downgrade detectable, §3.4), and
option 2a is the *unsound* way (a stripped tag still verifies as v3).

**Open questions for the Lead to decide before stage 2:**

1. **Which option** (§3), and if it is not 1: does a v4 endpoint accept v3 peers,
   and does the v3 path keep the cookie?
2. **The MAC primitive**: HMAC-SHA256 truncated to 16 bytes via the existing
   `sha2`/`hkdf` dependencies (proved against RFC 4231 in the spike), or add the
   `hmac` crate. The first needs no dependency decision; the second is more
   obviously correct to a reviewer.
3. **Tag size**: 16 bytes (recommended, WireGuard/QUIC-shaped) versus 8 bytes
   (cheaper on ACK-only datagrams, 2⁻⁶⁴ forgery bound per attempt). The byte cost
   in §5 makes the difference concrete.
4. **Does the header tag cover the payload length** (recommended, §2.2) and does
   it cover the payload on any keyed path without an AEAD above it (today: none)?
5. **Where the key is injected** (§2.3): a `set_header_authenticator` on
   `ReliableChannel`, or a new composition type that owns both layers. The first
   is smaller; the second is the honest home for "the transport is authenticated
   by the session that owns it".

### 4.1 Decisions taken, and what shipped

1. **Option 1.** New magic `FGT2` (`PROTOCOL_MAGIC`), the old `FGT1` kept as
   `PLAIN_PROTOCOL_MAGIC` for keyless channels, and `PROTOCOL_VERSION = 4`.
   A v3 peer is refused with `HandshakeError::UnsupportedVersion`; v2 remains
   the documented legacy path and never receives tagged datagrams because a v2
   session exposes no header key.
2. **The `hmac` crate** was added to `ow-net` (it is already in the graph as
   `hkdf`'s MAC, so no second digest stack). The tag is HMAC-SHA256 and the
   primitive is pinned against RFC 4231 case 2 and case 6, not against itself.
3. **16-byte tag.** Measured in `header_tag_cost_is_measured`: overhead is
   exactly `HEADER_TAG_BYTES` per datagram, on payload and ACK-only datagrams
   alike.
4. **The payload length is covered** (`u32` little-endian after the 20 header
   bytes); the payload is not, because the AEAD above owns it.
5. **`ReliableChannel::set_header_auth` / `clear_header_auth` /
   `header_auth_state`**, fed by `Session::local_header_key` /
   `peer_header_key` (both `None` unless the session is established at
   `PROTOCOL_VERSION`). The direction split is `HeaderDirection`, and the key
   is `HKDF-SHA256(session_key, salt = "ferge-net-thdr-salt-v1",
   info = "ferge-net-thdr-<c2s|s2c>-v1")`.

The acceptance pins of §6 are `header_auth_tests` in `crates/net/src/transport.rs`:
mutation of every header byte with no state change, the forged
`cumulative_ack`, a reflected datagram, the named refusal of `FGT1` on a keyed
channel, the plain-path control, and the byte/CPU cost. The pre-session limit
of §2.4 is unchanged and remains the honest scope boundary: HELLO, challenge
and WELCOME are protected end-to-end by the transcript, not per frame.

---

## 5. Cost preview (to be measured in stage 2)

Arithmetic only, no measurement yet:

| datagram | today | with a 16-byte tag | with an 8-byte tag |
|---|---|---|---|
| full payload (`max_payload` 1200) | 1220 | 1236 (+1.3 %) | 1228 (+0.7 %) |
| small payload (64) | 84 | 100 (+19 %) | 92 (+9.5 %) |
| ACK-only | 20 | 36 (+80 %) | 28 (+40 %) |

The ACK-only row matters: an ACK-only datagram is emitted whenever
`ack_dirty` and nothing else leaves (`transport.rs:565-567`), so on a
request/response pattern it is the most common frame type. The per-frame CPU cost
of a 24-byte HMAC-SHA256 is the second measurement; stage 2 will report both, with
the same numbers for a 1200-byte ChaCha20-Poly1305 seal as the yardstick, since
the session already pays that per frame.

---

## 6. Acceptance pins this item would carry (stage 2)

Written in the style this wave already uses — each pin fails when its production
half is reverted:

1. **A mutated header byte is rejected before any state changes.** For every byte
   of the authenticated header: flip one bit, feed the datagram, assert a typed
   rejection *and* that the receiver's state is untouched (`stats().received`,
   `pending_count()`, `next_expected()`, `cwnd()` all unchanged). Reverting the
   check makes a forged `cumulative_ack` retire the in-flight window — the pin
   must assert *that*, not just "an error came back".
2. **A forged ACK cannot retire in-flight data.** The positive identification of
   the attack: queue payloads, leave them unacknowledged, deliver a forged
   ACK-only datagram, assert every payload is still pending and still
   retransmittable. Failing-first is a one-line removal of the check.
3. **An old-version datagram is rejected loudly, not mis-parsed.** An `FGT1`
   datagram (or a v3 HELLO, per option 3) produces a typed error naming the
   version/magic; the control leg proves a current-version datagram is accepted
   and its payload delivered, so the pin cannot pass by rejecting everything.
4. **A valid datagram still works end to end**, including a retransmission path
   (the same payload under a changed `ack` must verify, because the tag is per
   transmission, §2.2).
5. **The tag is direction-bound**: replaying one direction's datagram into the
   other direction's receiver is rejected.
