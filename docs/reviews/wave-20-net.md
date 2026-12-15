# Wave 20: three `security-net` items — decided, and #7 now implemented

Items #4, #7 and #8 of [`security-net.md`](security-net.md) were recorded in wave
18 as *needing a design decision*, and wave 19 left them alone for the same
reason: each one is a place where the honest fix changes a protocol property
(cost, wire format, or the threat model the layer claims), so choosing it is a
product decision rather than a bug fix.

**Status: all three were decided by the Lead at the end of wave 20. #7 is now
implemented** (the deletion and its pins, in a later wave); #4 and #8 remain
decided-but-unimplemented. The reasoning, the rejected alternative and the
acceptance criteria for each are recorded below so a future wave starts from a
decision instead of re-litigating one. Wave 20 itself changed no `ow_net` source
file — it recorded the decisions; the #7 implementation is the diff described in
that section and touches only `crates/net/src/session.rs` and
`crates/net/src/secure.rs`.

Scope note: these are properties of `ow_net`'s secure layer and reliable
transport, not of `ferge-prologue::netplay`. `NetplaySession` speaks
`NetMessage` over an **unauthenticated** `ReliableChannel` today (see the module
note in `prologue/tests/netplay_session_tests.rs`), so every item here becomes
reachable for the prologue the moment the session layer is wired into the
netplay loop, and is unreachable for it until then. That is what "deployment"
means in the #4 severity label.

**The three decisions, in one line each.**

1. **#4 — authenticate the transport header.** Take option A: a session-derived
   MAC over the transport header, wire version bump, new error variant.
2. **#7 — delete in-band rekey.** Take option B: rotation becomes a
   caller-driven re-handshake. Revisit only against a measured rotation-latency
   problem, after #4. **Implemented.**
3. **#8 — mix fresh DH into the ratchet.** Take option A. Not a trade-off: the
   current construct does not provide the property its name claims.

---

## #4 — the reliable transport accepts unauthenticated ACKs and sequence numbers

**Evidence.** `crates/net/src/transport.rs:725-781` (`process_ack`) acts on
`header.ack`, `header.ack_bits` and `header.cumulative_ack` from any datagram
that parses as a packet header. There is no key, no tag, no source-address
check and no per-peer secret at this layer — the channel has no notion of "the
peer" beyond a socket address the caller configured. Consequences, all silent:

* A forged `cumulative_ack` retires every pending packet
  (`remove_pending`, `transport.rs:797-802`), so the sender drops payloads the
  peer never received and reports them as delivered (`stats.acked`). This is
  data loss with no error path.
* Forged in-window data consumes a sequence number. The outside-window branch
  deliberately does **not** ACK (`transport.rs:677-682`), so the forged
  in-window case is the one that costs the receiver a slot.
* Forged ACK evidence also feeds `sample_rtt` (`transport.rs:783-795`) and the
  fast-retransmit heuristic (`transport.rs:758-780`).

**Threat.** Off-path with UDP source spoofing, or on-path. The attacker needs to
guess a 32-bit sequence, which is trivial for a range guess when
`cumulative_ack` is used, because any *large* value retires everything.

**Decision (#4): authenticate the transport header.** Option A. Each transport
header carries a MAC keyed from the established session's derived secret, so a
datagram whose `ack`, `ack_bits` or `cumulative_ack` was altered — or invented —
is not parsed at all. The wire format gets a version bump so an old peer fails
visibly instead of being mis-read as a new one, and the rejection surfaces as a
new error variant rather than a generic `Malformed`.

*Why this and not the tunnel.* The tunnel answer is a documentary mitigation,
and Ferge cannot honour it: this is a player-hosted engine with direct host/join,
so there is no deployment owner on the other end of that instruction. A guarantee
that only holds when someone else configures their network is not a guarantee the
code can make. Authenticating the header moves the property into the process that
can actually enforce it.

*Rejected: keep the transport unauthenticated and require a tunnel* (WireGuard,
QUIC's TLS, or the game's own secure session wrapping every datagram at the
application layer). Cheaper, no wire change, and it is what the current
architecture implicitly assumes — but it makes the guarantee a property of the
deployment, not of the code, and a caller that forgets is silently exploitable.

**Acceptance for the future wave.** A mutated header byte **anywhere** in the
header is rejected *before* any session state changes — pinned by a hostile-
datagram test in the same style as the wave-20 `apply_delta` pin (real socket,
real encoder, real code, hostile payload). The version bump must reject
old-version datagrams loudly rather than mis-parsing them; a test asserts the
typed rejection, not a silent drop.


---

## #7 — rekey has no resync: one lost REKEY wedges the channel

**Status: implemented.** The deletion below is in the tree; the two pins are
`a_retired_rekey_frame_ends_the_session_with_a_named_fault`,
`the_retired_rekey_tag_is_reserved_and_no_live_message_takes_it` and
`rotation_is_a_rehandshake_and_the_new_session_carries_traffic`
(`crates/net/src/session.rs`), plus the re-handshake leg of
`secure_handshake_data_replay_and_rehandshake_over_loopback`
(`crates/net/src/secure.rs`).

**Evidence.** `crates/net/src/session.rs:1194-1220` announces a rotation inside
the sealed channel and switches the sender immediately; there is no epoch
acknowledgement of any kind. `install_next_epoch` (`session.rs:1160-1173`) keeps
exactly one grace epoch: `previous_key` / `previous_epoch` / `previous_window`
are wiped on the next rotation (`session.rs:1164`), so after two rotations the
receiver cannot read epoch N-2 at all. The receive path only accepts
`epoch == self.epoch` or `epoch == self.previous_epoch`
(`session.rs:994-997`), and a REKEY frame is only honoured when
`epoch == self.epoch` (`session.rs:1089-1095`). Therefore:

* one lost REKEY: the receiver never rotates, the sender has moved on, and
  every later frame is dropped as an unknown epoch. Nothing tells either side;
  the session is mute in one direction and stays mute.
* two rotations while a frame from N-2 is in flight: that frame is discarded even
  though both peers are healthy.

**Threat.** Not an attacker first — a *lossy* network. The reliable channel
makes REKEY arrival "reliable" only while the channel survives; a channel that
reaches `PeerUnresponsive` and is recreated (`latch_sequence_exhaustion` at
`transport.rs:804-816` is the same class of terminal condition) takes the
announcement with it. An on-path attacker amplifies it by dropping exactly one
frame.

**Decision (#7): delete the in-band rekey; rotation becomes a caller-driven
re-handshake.** Option B. `Session::rekey`, the `TAG_REKEY` frame, the
`previous_epoch` grace window and the high-water announcement all go; a peer that
wants a new key tears down and re-handshakes, which it already knows how to do.

*Why: the measurement decides it.* The control channel is UDP and — until #4
lands — unauthenticated. Option A meant building a reliable sub-protocol inside an
unreliable, unauthenticated channel: three new states, a retry timer and a
two-epoch grace window, i.e. a loss-window to get wrong in the exact layer that
currently has no authentication. All of that to save one re-handshake. The
smaller attack surface wins.

*Revisit only if rotation latency becomes a measured problem after #4* — and then
with the measurement in hand, not with a preference.

*Rejected: `REKEY_ACK` + bounded retry + two grace epochs* (`previous_key` plus a
`previous2_key`, closing the session with a typed error if a rotation goes
unacknowledged for the pending lifetime). It is the conventional answer and it
does fix the wedge, at the cost of the sub-protocol described above.

**Acceptance for the future wave.** The rekey path is *gone*, not gated: no
`TAG_REKEY`, no `rekey()`, and a pin asserts rotation happens by re-handshake —
and that a lost rotation message therefore cannot wedge anything, because no
message is involved.

### Implemented: what a deployment sees, and why the wire version is not bumped

Rotation was an *in-channel* message between two peers that already spoke v3: a
sealed frame inside `KIND_SEALED`, carrying tag 7, framed exactly like DATA, PING
and CLOSE. It was never part of the handshake and never negotiated — the wire
version (`PROTOCOL_VERSION`) is bound into the transcript `T2` and governs the
handshake and the frame layout, and neither one changed — so the version is
**not** bumped, and that follows from the code rather than from convenience: a
bump can only be a bump of the *handshake* version, which fails every v3 peer on
first contact, including the ones that never rotated, which is a strictly larger
compatibility loss than the change itself. What actually changes is one
in-channel message. A peer that still runs the old version and calls `rekey()`
sends tag 7; this end refuses it with
`SessionOutput::Fault(SessionFault::RemovedMessage { tag: 7 })` and closes the
session — reported, never silent — and the frames it sends afterwards carry an
epoch this end never had, so they are dropped as unusable and its own heartbeat
timeout ends it. A peer that never called `rekey()` is byte-for-byte unaffected:
tags 1–6, the frame layout, the nonce/AAD domain and the whole handshake are
unchanged, and the only visible difference is that a session may now seal up to
`u32::MAX` frames instead of being stopped 1024 short of the limit. For a library
user the migration is a compile error rather than a behaviour change —
`Session::rekey` and `REKEY_HIGH_WATER` no longer exist — `SessionOutput` gained a
`Fault` variant that must be treated as terminal exactly like `Closed`, and
rotating a key now means `close()` plus a fresh `Session`, which yields a **new
session id**: anything that caches one (a `SessionTable` entry, a peer address
book) has to be refreshed, because the old id will not resolve any more.


---

## #8 — rekey is a symmetric HKDF ratchet with no post-compromise recovery

**Evidence.** `session.rs:1153-1157`: `next_key = HKDF(key_epoch_N,
epoch_N.to_le_bytes(), "ferge-net-rekey-v1")`. Fresh entropy is never mixed in:
the ephemeral X25519 secret is not re-derived at rotation, and the handshake's
ephemeral is not available to re-derive from either — `install_key` calls
`forget_secret()` on the key exchange as soon as the session key is installed
(`session.rs:594,598,603`, and again on every terminal path via
`forget_secrets` at `:622` and `reset_handshake` at `:630`). The salt is the
public epoch counter and the label is a constant, so the ratchet is a public
hash chain: an attacker who holds key N computes N+1, N+2, ... in
microseconds. Forward secrecy within the session holds only in the sense that
key N does not reveal N-1; backward secrecy (post-compromise recovery) does not
exist.

*A correction to the inherited inventory:* `security-net.md:23` item #13 records
the ephemeral secret as "retained for the session lifetime" with
`session.rs:167-190` as the evidence, and line 167-190 is actually
`SessionOutput`/`State`/`ReplayWindow`. The retention claim is false at HEAD —
the ephemeral is wiped when the key is installed, and again on failure, close,
timeout, rotation and `Drop`. The wiping is real and it does not rescue
post-compromise recovery, because the problem is not that the secret is lying
around; it is that nothing fresh is ever mixed into the ratchet afterwards. That
distinction matters: a reader who trusts item #13 would fix the wrong thing.

**Threat.** An attacker who obtains one epoch key — a core dump, a swapped-out
page, a memory disclosure — reads the whole future of the session, and there is
no rekey cadence that can evict them.

**Decision (#8): mix a fresh DH shared secret into the ratchet.** Option A. On
each rotation a new ephemeral key pair is generated and its shared secret joins
the HKDF input, so the next epoch key is not computable from the current one.

*Note on where this stands after #7:* the ratchet this section analyses no longer
exists in the tree — `next_key` was the only producer of an in-band epoch key and
it went with the rotation that called it, so the `file:line` evidence below is
historical (it describes the code as of wave 20). #8 is therefore a decision about
the key schedule of whatever rotation comes back, not a patch to code that is
present now; that is the "not a trade-off" argument below, and it is what makes
the acceptance criterion a condition on a future implementation rather than a
failing test today.

*Why this is not a trade-off.* `next_key = HKDF(key_N, epoch_N, "…")` with no
fresh entropy means one epoch key reveals every later epoch. That is the direct
opposite of what a ratchet is for, so "document the limitation and set a cadence
by policy" would be documenting that the feature does not do the thing its name
says. The cost of doing it properly is one X25519 per rotation — roughly 50 µs on
a path that fires once per `REKEY_HIGH_WATER` sequences — and it buys real
post-compromise recovery one round trip after the rotation.

*Rejected: document the limitation and fix a rotation cadence by policy.* Zero
code change and honest documentation, and it keeps the handshake's asymmetry (one
DH per session). It also leaves a compromised session compromised for as long as
the attacker keeps up with the cadence, which is forever.

**Acceptance for the future wave.** A test that derives nothing forward: given
epoch N's key alone (and the epoch counter and label, which are public), the
epoch N+1 key must not be reproducible — the test computes the old ratchet itself
and asserts the installed key is *different*, so it fails the instant the DH input
is dropped. Plus: rotation must still work when the DH message is lost, since #7
just deleted the retry machinery — a lost rotation message means a re-handshake,
and that path is asserted rather than assumed.


---

## Status: decided, with no implementation in wave 20

All three are decided (see the one-line summary at the top and the `Decision`
block in each section). None is implemented, by design: they change the wire
format and the crypto, so they need their own wave, a dedicated lane, and an
independent read-only review — a session-layer rewrite does not belong inside a
polish wave.

The acceptance criteria in each section are what that wave has to pin, written in
the same style as the wave-20 netplay pin: a real hostile input, a real code path,
and an assertion that fails the moment the protection is removed. Pinning a
behaviour before it was chosen would have been pinning my own opinion; pinning
these after the decision is the job of the wave that implements them.

The wave-20 netplay deliverable — the pinned `apply_delta` error path in
`NetplaySession::poll` — is independent of all three and ships on its own.

