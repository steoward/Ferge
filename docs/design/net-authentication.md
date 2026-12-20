# Net authentication design — findings 2 & 5

Status: **design only, awaiting human decisions (§9).** No code changes proposed
by this document itself. Inputs: `docs/reviews/security-net.md` findings 2
(unauthenticated ephemeral DH → impersonation either way) and 5 (weak
transcript/session-id binding), read against `crates/net/src/{session,secure,
crypto,rustcrypto}.rs` at time of writing.

Out of scope (dependencies, not solved here): finding 3 (stateless cookie
before HELLO crypto), 4 (transport ACK auth), 6 (pre-establishment gating,
partly landed), 7–8 (rekey resync / post-compromise recovery — see §6).

**Status at HEAD `617164f`:** findings 2 and 5 are implemented, and the
finding-3 cookie that this document treats as an external dependency has since
landed too. Handshake v3 binds the version, cipher/identity suites, both
ephemeral public keys, both nonces and the server identity key into `T2`,
derives the session id and the HKDF salt from it, and uses role-labelled
CONFIRM transcript digests (`crates/net/src/session.rs:19-27`); a version-1
peer is never accepted. The HELLO cookie is enforced by default for every
server (`session.rs:421`) with `without_hello_cookie` as the documented
opt-out (`:390`, `:1464`). Everything below in §1–§5 is the pre-implementation
record and describes the v1 wire layout, not HEAD.

---

## 1. Where the current handshake stands

Wire today (`session.rs:260-278, 432, 494`):

```
HELLO   { kind, version:u16=1, nonce[16], len, e_client }
WELCOME { kind, session_id:u32, nonce[16], len, e_server }          // no version, no auth
CONFIRM / CONFIRM_ACK: sealed, empty body                          // key possession only
key = HKDF(shared_secret, salt = nonce_c‖nonce_s, "ferge-net-session-v1")
```

Defects this design must remove *(all five were removed by the v2 rewrite: the
citations below point at the pre-v2 code as it stood when this was written and
no longer resolve to it. The `nonce_from_public` FNV-1a derivation this list
opens with is gone; `session.rs` mentions it once, at the test that records the
removal. Kept as the design's own history — see §6 for the wave-21 rekey
deletion.)*:

1. **No identity at all (finding 2).** Nothing proves either ephemeral belongs
   to the intended peer; an on-path attacker terminates two DHs and relays.
2. **Nonces are not nonces.** `nonce_from_public` (`session.rs:834-844`) derives
   each 16-byte "nonce" by FNV-1a over the public key (receivers never even
   check the transmitted nonce matches its public key, `session.rs:386,421`).
3. **Transcript is almost empty (finding 5).** HKDF salt is nonce‖nonce in
   role order (`session.rs:280-293`); version, roles-as-such, cipher/auth
   suite, and both ephemeral *public keys* are not bound. WELCOME carries no
   version, yet its `session_id` is trusted as transmitted (`session.rs:423`).
4. **Session id is a custom 32-bit fold** of the two FNV hashes
   (`session.rs:846-857`) — collision-searchable, and identical key material
   deterministically collides (there is a shipped test for exactly that).
5. **CONFIRM proves only “same derived key”** (empty body, AAD =
   session_id‖epoch‖seq, `session.rs:826-832`) — not agreement on the
   transcript that produced the key.

Primitives already in the tree and kept: X25519 + contributory check
(`X25519KeyExchange` in `rustcrypto.rs`), HKDF-SHA256, ChaCha20-Poly1305
(`rustcrypto.rs:39-89`), OS randomness for ephemerals, sealed-frame
nonce/AAD/replay machinery (`ReplayWindow`, `nonce_for` and `aad_for` in `session.rs`). Finding 1's fix
(empty-δIKM rejection, `derive_key` in `install_key`, `session.rs`) is retained as-is.

## 2. Options compared

| | **A. Pinned server key + signed ephemeral** | **B. Noise IK / XX** | **C. PAKE (SPAKE2 / OPAQUE)** |
|---|---|---|---|
| Authenticates | Server→client (pinned Ed25519 signs `e_server`+transcript). Client→server: key possession only (any client may connect; app-layer authz still needed) | IK: server→client via static X25519 known in advance. XX: neither side until fingerprints compared out-of-band (TOFU). Neither gives client identity by itself | Both sides, by shared *password/room code* |
| Forward secrecy | Yes (ephemeral X25519, if secrets dropped after derive — §6) | Yes (ephemeral in pattern) | Yes for session key if composed with ephemeral DH (OPAQUE does; SPAKE2 alone: FS w.r.t. password file depends on construction) |
| Pre-shared material | Server identity public key pinned on client (build/config) | IK: server static public key pre-distributed. XX: none, but fingerprint UX mandatory | Password/code per room/session; OPAQUE: server stores verifier, never password |
| Offline-guess resistance | N/A (public-key) | N/A | OPAQUE: strong (asymmetric). SPAKE2: server file compromise ⇒ offline dictionary attack |
| New dependencies | `ed25519-dalek` — same RustCrypto family/audit posture as `x25519-dalek`, `sha2`, `hkdf` already used | `snow` (Noise) — capable, test vectors exist, but a new, non-RustCrypto dependency whose maintenance status must be verified (D4) | Rust PAKE crates are immature/sparse; any choice needs an audit decision (D4). **Hand-rolling SPAKE2/OPAQUE over our X25519/SHA-2 is explicitly ruled out** |
| Code delta vs today | Small: +sign/verify in WELCOME, transcript hash, CONFIRM bodies; HELLO/WELCOME gains ~100 B; `Session` keeps its AEAD/replay/epoch machinery | Large: Noise handshake replaces HELLO/WELCOME/CONFIRM and the transport-state ownership (or is tunnelled through them, which keeps both state machines) | Medium–large: PAKE exchange + composition with existing DH/HKDF transcript must be designed and proven not to downgrade either; password UX + server-side online-guess rate limiting are new subsystems |
| Clean-room posture | Clean: signatures from a vetted crate (as with all current primitives); no hand-rolled crypto | Clean *if* using a vetted Noise implementation; unacceptable if hand-rolled from the spec under time pressure | Clean only via a vetted crate; highest temptation to hand-roll ⇒ highest risk |
| Main failure mode | Pin distribution/rotation (D2, D5) | XX-without-fingerprint-check = silent TOFU; IK static-key distribution same as pinning | Weak/human room codes ⇒ online guessing; provisioning UX |

**Recommendation: A, as `PROTOCOL_VERSION = 2`**, because the deployed shape
is one server (`SessionTable`, in `session.rs`) facing many ephemeral
clients — exactly A's model — with the smallest delta to tested machinery.
*(The recommendation was taken and the constant has moved since: 3 added the
HELLO cookie, and it is 4 since `security-net` #4 authenticated the transport
header — see `docs/design/net-transport-auth.md`; v2 stays accepted as
`LEGACY_PROTOCOL_VERSION`.)*
Choose **B-IK** instead if the human decision (D1) is “no signatures, static
X25519 identity, and we accept replacing the handshake state machine.”
Choose **C (OPAQUE-preferred)** only if the product requirement becomes
password/room-code joining with mutual authentication and no pinnable keys.
The transcript/CONFIRM/error/test specification in §3–§8 is written for A;
§2's table and the test list note where B/C substitute equivalents (Noise's
built-in transcript hash and payload authentication replace §3–§4 wholesale;
a PAKE must export a key bound into the *same* §3 transcript).

Mutual client identity is **not** in A-by-default. If D1 requires it, A
extends cleanly: client long-term Ed25519 key signs its HELLO transcript
half (§3 — note that no `client_identity_pk` field is reserved in T0 as shipped:
`transcript_t0` hashes domain, version, both suite ids and both roles only, so
client identity needs a new transcript field and therefore a version bump, not
an already-empty slot),
server verifies against an allowlist — or take B-IK-pattern static keys for
both sides. Do not pretend CONFIRM key-possession is client authentication.

## 3. Transcript binding (v2, option A)

All hashing is SHA-256 over public values, computed in `session.rs` directly
with the already-present `sha2` crate (not via the generic `Aead` trait, so
the test doubles keep working — §8). Integers are little-endian (matching
`aad_for`). Fields are fixed-order, fixed-length except where noted; the
transcript binds the *decoded field values*, never their wire encodings.

```
T0 = SHA256( "ferge-net-auth-v2"
           ‖ u16le PROTOCOL_VERSION (=4 since `security-net` #4; 3 at `e705470`, 2 when this design was written)
           ‖ u8  auth_suite        (1 = A/ed25519-pinned; reserved: 2 = Noise-IK, 3 = PAKE)
           ‖ u8  cipher_suite      (1 = ChaCha20Poly1305+HKDF-SHA256, as today)
           ‖ u8  role_initiator    (1 = Client)
           ‖ u8  role_responder    (2 = Server) )
     -- appended as handshake proceeds, each step re-hashed:
T1 = SHA256( T0 ‖ e_client[32] ‖ n_client[32] )                      // after HELLO
T2 = SHA256( T1 ‖ e_server[32] ‖ n_server[32] ‖ server_identity_pk[32] )
session_id = u32le(SHA256("ferge-net-session-id-v2" ‖ T2)[0..4])     // ≠ 0, as today
salt    = T2                        // replaces nonce‖nonce salt()
info    = "ferge-net-session-v2" ‖ u8 auth_suite ‖ u8 cipher_suite
key     = Aead::derive_key(shared_secret, salt, info)               // existing trait call
sig     = server_sign( SHA256("ferge-net-welcome-sig-v2" ‖ T2) )    // Ed25519, RFC 8032
```

Rules:

- **Nonces become real nonces:** 32 OS-random bytes each side (production:
  `getrandom`, already a dependency), transmitted, included in T2. Delete
  `nonce_from_public`. Reject all-zero or peer-equal nonces. (Keeping 16-byte
  nonces is acceptable — D7 — but they must be independent randomness, and a
  test double must draw distinct per-endpoint values; see §8 seam note.)
- **Both ephemeral public keys, both nonces, version, both roles, both suite
  ids, and the server identity public key are inside T2.** Any tamper in
  HELLO or WELCOME changes T2, the session id, the HKDF salt and the
  signature — one mechanism, no field left trusted-as-transmitted.
- **Session id is derived, never trusted.** Server computes it from T2 when
  building WELCOME; client recomputes from received fields and rejects on
  mismatch *before* trusting the header value. `SessionTable` routing by the
  (now verified-on-the-client, server-derived) id is unchanged.
- **WELCOME v2** = `{ kind, version:u16, auth_suite:u8, cipher_suite:u8,
  session_id:u32, n_server[32], len, e_server, server_identity_pk[32],
  sig[64] }`, exact-consumption parsed (finding 15 discipline), length-checked
  before any allocation. HELLO v2 additionally echoes `auth_suite` it requires
  (no negotiation in v2: the field exists for binding/future use; mismatch ⇒
  reject, §5). Version is present in *both* messages (today WELCOME has none).
- **Verify before derive on the client:** parse → `valid_peer_public` →
  recompute T2/session_id → verify `sig` against the pinned/TOFU key (§4) →
  only then `shared_secret`/`derive_key`/CONFIRM. On the server: `valid_peer_
  public` + contributory check (finding 1) before *signing* — never sign for
  a handshake that cannot derive a key.
- AAD for sealed frames is unchanged (session_id‖epoch‖seq): version/suite/
  transcript binding is achieved through the derived key + CONFIRM (§4),
  which is equivalent and avoids touching the hot path.

## 4. CONFIRM contents

CONFIRM/CONFIRM_ACK stop being empty (today `session.rs:432, 494`):

```
CONFIRM      body = SHA256("ferge-net-confirm-client-v2" ‖ T2 ‖ u32le session_id)   [32 B]
CONFIRM_ACK  body = SHA256("ferge-net-confirm-server-v2" ‖ T2 ‖ u32le session_id)   [32 B]
```

(sent as the body of the existing sealed `TAG_CONFIRM`/`TAG_CONFIRM_ACK`
frames, sequence 0 of epoch 0 in each direction).

Semantics: AEAD-open success proves possession of the T2-derived key;
body equality proves *agreement on the transcript* (catches field-ordering or
suite divergences between implementations that mere key agreement would
mask). Distinct labels prevent reflecting a client's CONFIRM back as the
server's ACK. Neither side emits `SessionOutput::Established` or `Payload`
before the peer's CONFIRM body verifies — the existing state gating
(`session.rs:472-505`) is the hook; a body mismatch aborts the handshake
(§5) and consumes nothing beyond the frame's sequence. CONFIRM_ACK loss
behaviour is unchanged from today (client waits for `handshake_timeout`,
`session.rs:1252-1258`); retransmission policy is out of scope here.

For B (Noise) the equivalent is already inside the pattern's payload
authentication — do not add a second CONFIRM. For C, the PAKE's own
key-confirmation must be bound to the same T2 or it does not count.

## 5. Errors, downgrade, mismatch

New internal error taxonomy (names are today's working titles; exact API is
D9). **Wire behaviour for every pre-auth failure is silent drop** (today's
style, `session.rs:402-404` etc.) — no plaintext alerts to oracle against;
failures surface locally (new `SessionOutput::Failed`-style variant or a
returned error — D9) and the handshake then dies by the existing timeout.

| Error | Trigger | Wire effect |
|---|---|---|
| `UnsupportedVersion` | HELLO/WELCOME version ≠ 2 | server: no WELCOME; client: abort, no CONFIRM |
| `SuiteMismatch` | suite byte missing/≠ local suite, either direction | drop/abort; **never negotiate down** |
| `BadServerSignature` | §3 verify fails | client abort; no key installed, no CONFIRM |
| `PinnedKeyMismatch` | TOFU store ≠ presented identity (§4→§5 trust rules) | client abort; store **not** overwritten |
| `IdentityRequired` | production client/server constructed without pin/identity | fail at construction/handshake start — no opportunistic fallback |
| `TranscriptMismatch` | session_id ≠ derived, or CONFIRM body ≠ expected | abort; no `Established` |
| `InvalidPeerPublicKey` | wrong length / non-contributory (finding 1) | abort before sign/derive, both directions (existing tests) |

Anti-downgrade invariants: v1 has no authentication, so **v2 never accepts
v1 in either direction** (D10 decides flag-day vs dual-stack; dual-stack
would mean the listener deliberately offers an unauthenticated mode and
must be labelled as such). Suite confusion is impossible because both suite
ids sit inside T0/T2, the signature, the HKDF info, and (via the key) every
sealed frame. A missing pin is an error, not a fallback (§5 policy enum has
no silent path from `Pinned` to `Tofu`).

Residual: authentication does not fix finding 3 — an attacker HELLO still
costs the server a sign+DH until a stateless cookie/cap pre-check exists.
**Landed at HEAD `617164f`:** that pre-check now exists. The v3 HELLO carries a
stateless cookie and no key pair is generated until it verifies
(`crates/net/src/session.rs:44-60`), enforced by default for every server
(`hello_cookie: role == SessionRole::Server`, `session.rs:421`), with
`without_hello_cookie` as the documented opt-out (`session.rs:390`,
`session.rs:1464`). The residual above therefore applies only to a server that
opts out of the cookie or to the legacy v2 handshake, which is never challenged.
Sequence the remaining work accordingly (D11): do not sign before the §5
pre-checks in the eventual implementation, and keep `SessionTable`'s
cap-before-insert behaviour (`session.rs:1719-1738`) intact.

## 6. Rekey vs key rotation (do not conflate)

- **Rekey (in-session) — REMOVED in wave 21.** This document promised an epoch
  ratchet `HKDF(key, epoch, REKEY_LABEL)` announced by a sealed control frame.
  That mechanism no longer exists: `security-net` #7 decided to delete it rather
  than repair it, because the control channel is UDP and — until #4 lands —
  unauthenticated, so a reliable rekey sub-protocol (ACK, retry, a two-epoch
  grace window) would have been built inside the one layer with no
  authentication, to save one re-handshake. What is in the tree now:
  `TAG_REKEY`, `rekey()`, `rotate()`, `install_next_epoch()`, `next_key()`,
  `REKEY_HIGH_WATER` and the previous-epoch key/window are all gone; tag 7 is
  reserved forever as `TAG_RETIRED_REKEY` and a peer that sends it gets a typed
  terminal `SessionOutput::Fault(SessionFault::RemovedMessage { tag: 7 })`
  instead of being silently ignored; and rotation means `close()` plus a fresh
  handshake, which yields a new session id. The wire version is **not** bumped —
  the removed frame was in-channel and never negotiated — and the reasoning is
  recorded in `docs/reviews/wave-20-net.md` §#7. Authentication adds nothing
  per-epoch, and there is no per-epoch anything any more. Post-compromise
  recovery is a re-handshake, and that is the shipped answer: the caller closes
  the session and runs a fresh handshake, which generates new ephemerals and
  derives the new key from a fresh DH shared secret
  (`crates/net/src/session.rs:526-541`, `:867,893-894`, `:1021,1027`; pinned at
  `session.rs:2995-3036` and, over the lossy loopback with the real
  ChaCha20-Poly1305/X25519 stack, at `crates/net/src/secure.rs:326,393-458`).
  In-band rotation does not exist: tag 7 is reserved and refused
  (`session.rs:113-123,1148-1160`), and `SessionTransport::rehandshake` is the
  caller-driven path (`crates/net/src/session_transport.rs:303-314`, pinned at
  `:740-822`). #8 is therefore narrowed, not open: it applies only **if in-band
  rotation ever returns**, and then the ratchet must mix a fresh DH shared
  secret; the acceptance criteria are in `wave-20-net.md` §#8, where the
  `next_key` construction is kept as the thing to fix, not as code. *(Wave 28
  note: this paragraph previously said post-compromise recovery "is still
  absent and is still the open decision", which contradicted D13 below and the
  shipped rotation path; that sentence is superseded. #8 survives only as the
  trigger above.)*
- **Ephemeral rotation (exists, per handshake):** both X25519 ephemerals are
  fresh per session. For the forward-secrecy claim to be real, each side must
  **drop its ephemeral secret immediately after `derive_key`** — today
  `X25519KeyExchange` held it for the session (`rustcrypto.rs:92-126`; the session layer now wipes it on key install — see `security-net.md` #13, corrected in wave 20;
  also finding 13). Spec: clear on derive (test doubles exempt, §8); past
  sessions then survive a later identity-key compromise.
- **Identity rotation (new):** rotating the server's long-term Ed25519 key
  invalidates every pin simultaneously. Options: (i) manual — redeploy pins
  with the app/config (simplest; downtime = pin-update propagation); (ii)
  grace cross-signing — during a window WELCOME carries the new identity key
  with `sig_new(T2)` and `sig_old("rotate" ‖ new_pk ‖ T2)`, pinned clients
  accept and then re-pin. (ii) is specified only if D5 chooses it; without
  it, rotation = (i) and the test in §7.12 reduces to “old pin rejects new
  key”. Session keys are never derived from the identity key, so identity
  compromise does not decrypt past sessions (given ephemeral deletion
  above) — but it *does* allow impersonation until pins are updated.

## 7. Exact test cases the implementation must pass

New tests (option A names; B/C translate per §2). “Reject” = no `Established`,
no `Payload`, no key installed where observable, no CONFIRM/WELCOME emitted
beyond the specified point.

1. **Pinned happy path:** generated server identity, client pinned to its
   public key → both `Established`, equal derived session ids, data
   round-trips (extends `secure_handshake_…` in `secure.rs:138-250`).
2. **Wrong signer:** valid ephemeral DH but WELCOME signed by a different key
   → client rejects (`BadServerSignature`), sends no CONFIRM, real server
   times out unestablished.
3. **Field tampering:** flip one byte in turn in WELCOME's version, suite,
   `e_server`, `n_server`, `server_identity_pk`, `session_id`, signature →
   each rejected; flip `e_client`/`n_client` in HELLO → server signs a
   different T2 and the client rejects (transcript mismatch surfaces there).
4. **Relay/cross-session:** capture a genuine WELCOME, deliver to a *different*
   client session (different `e_client`/`n_client`) → signature/transcript
   reject. Capture genuine HELLO, replay to a fresh server session with a
   different server ephemeral → client rejects the resulting WELCOME.
5. **Reflection/roles:** deliver the server's ACK-shaped frame to the server
   and vice-versa; replay client CONFIRM body as CONFIRM_ACK (validly sealed
   under the attacker's own leg) → role-label mismatch reject.
6. **Forged session id:** correctly-signed WELCOME whose `session_id` is not
   the derived value (test signs it with the real test identity) →
   `TranscriptMismatch`, no CONFIRM.
7. **Nonce independence:** honest nonce that is *not* `FNV(pubkey)` works;
   zero nonce and nonce equal to peer's are rejected. (Kills
   `nonce_from_public` regression.)
8. **CONFIRM body:** flip one body byte but keep AEAD valid (re-seal with the
   session key in-test) → server does not establish, sends no ACK; symmetric
   test for ACK body on the client.
9. **Downgrade:** v1 HELLO → v2 server sends nothing; v1-shaped WELCOME →
   v2 client aborts; suite byte flipped in HELLO and in WELCOME → reject;
   truncated signature / trailing bytes / wrong-length identity key → reject
   (exact-consumption).
10. **Trust policy:** TOFU first-connect stores the pin and succeeds; second
    connect same key succeeds; changed key for the same server name hard-
    fails and does not overwrite the store; explicit configured pin overrides
    the store; corrupt/missing store behaves per policy (error, not silent
    accept) — *only the cases D3 elects to support are mandatory; the
    “mismatch never overwrites” case is mandatory if TOFU exists at all.*
11. **Fail-closed construction:** production client without a pin (and server
    without an identity) cannot reach `Established`.
12. **Rotation:** per D5 — either cross-signed grace accept-then-repin +
    post-grace old-key reject, or old-pin/new-key reject (see §6).
13. **Retained regressions, adapted not deleted:** low-order/empty peer keys
    both directions (`forged_handshake_keys_never_advance_the_handshake`),
    lossy-loopback handshake + replay/tamper/cross-session sealed frames,
    heartbeat/timeout, close, sequence exhaustion
    (`sequence_exhaustion_stops_sealing_until_a_rehandshake` — the in-band rekey
    epoch flow that this line used to name was deleted in wave 21, `e705470`; see
    §6),
    `SessionTable` multi-client routing, capacity cap, duplicate-session-id
    protection, real-UDP loopback — all still green (§8).
14. **Test-double honesty:** the fake-signer test path passes 1–9 in
    state-machine-analogous form *or* is `#[cfg(test)]`-only and unreachable
    from `secure.rs` constructors (type-level: `SecureSession`'s identity
    parameter cannot be the no-auth/fake type in non-test builds).
15. **Golden vectors:** fixed T0/T1/T2, session id, CONFIRM and ACK digests
    for fixed test inputs are pinned in-repo, so any field reordering breaks
    a test loudly.
16. **Ephemeral hygiene:** after `derive_key`, the production
    `X25519KeyExchange` reports no retained secret (accessor/debug assert,
    following the existing no-secret-in-`Debug` pattern, `rustcrypto.rs:146-153`).

## 8. Migration plan (keeping current tests meaningful)

Current callers are internal only (grep: `secure.rs` constructors + tests in
`session.rs`/`secure.rs`; no prologue/app call sites), so a clean API break
is cheap and preferred over a defaulted generic:

1. **Trait seam.** Add an identity trait to `crypto.rs`, e.g.
   `trait Identity { fn public_key(&self)->[u8;32]; fn sign(&self,msg)->[u8;64]; }`
   and a verifier side on the client trust type (§5 policy enum:
   `Pinned([u8;32])` / `Tofu{store}` / test-only ephemeral). Production impls
   in `rustcrypto.rs` over `ed25519-dalek` (`SigningKey`/`VerifyingKey`,
   secret never `Debug`-printed, cloned only behind the existing patterns).
   Test impl in `session.rs` tests: deterministic fake (seeded, e.g.
   SHA-256-based MAC labelled INSECURE/`#[cfg(test)]`) — it must be able to
   produce *wrong-key* signatures so tests 2–9 exercise rejection logic, and
   must not be constructible from `secure.rs`.
2. **Constructors.** `SecureSession::client_secure(config, trust)`,
   `server_secure(config, server_identity)`,
   `SecureSessionTable::secure(config, server_identity)` (one identity
   shared by the table; sessions created per-HELLO at `session.rs:1639-1646`
   receive a clone/Arc of the *signing capability*, never a serialisable
   copy). Decide whether the generic `Session::client/server` become
   `pub(crate)` (security review conditional A) — recommended once nothing
   external uses them.
3. **Nonce seam.** Production nonces from `getrandom`; for the generic test
   path, draw nonces through a small `KeyExchange`-adjacent hook or derive
   from the test exchange's seed+counter **inside the test double** (distinct
   per endpoint because seeds differ). What must not survive is
   `nonce_from_public` in production code.
4. **Wire v2.** Bump `PROTOCOL_VERSION` to 2 and `KEY_LABEL` to
   `ferge-net-session-v2`; rewrite `build_hello`/`build_welcome`/`salt()` per
   §3; delete `nonce_from_public`/`derive_session_id` (FNV versions);
   update test helpers (`hello_with_key` @ `session.rs:2438`) to the v2 layout.
5. **CONFIRM bodies** per §4; keep all existing state gating.
6. **Tests:** same test names/flows with builders updated to inject a
   generated test identity + pin (§7.13), plus the §7.1–12, 15–16 additions
   in `session.rs`/`secure.rs`/`rustcrypto.rs` test modules as appropriate.
   The full `cargo test -p ow-net` suite (57 today) must stay green; the
   insecure `TestAead`/`TestKeyExchange` remain state-machine doubles and
   are never promoted by this change.
7. **Dependency:** add `ed25519-dalek` pinned to a version compatible with the
   existing RustCrypto set (D4 confirms); `cargo test -p ow-net` + clippy.

Rollback is a revert (v2 is wire-incompatible by design, §5/D10).

## 9. Human decisions required

- **D1 — Authentication goal:** server-only (option A as specified), mutual
  client identity (A+client signing, or B), or password/room-code (C)?
  This gates everything below.
- **D2 — Pin distribution:** embedded in the binary, config file, pushed by a
  server admin, per-server-name pins? Who rotates them (D5)?
- **D3 — TOFU:** permitted in any shipped profile? If yes: first-use MITM
  window accepted?, trust-store location/format, fingerprint display +
  user-confirmation UX. If no: `Pinned` only, and dev/LAN story is
  ephemeral-pinned-by-flag.
- **D4 — Dependency approvals:** `ed25519-dalek` (A) / `snow` (B) / named PAKE
  crate (C) — versions, maintenance audit. Hand-rolled protocol crypto is
  not an option under any branch.
- **D5 — Identity custody & rotation:** operator-generated key file (path,
  permissions) vs app-generated on first run; cross-signed grace rotation
  (§6.ii) or manual re-pin (§6.i); compromise runbook.
- **D6 — Session-id width:** keep derived `u32` (API-stable; collision
  handling already exists) or widen to `u64` (touches `SessionTable` keys,
  headers, and every `session_id` call site)?
- **D7 — Wire details:** nonce size 16 vs 32, or drop nonces entirely
  (ephemeral keys already carry the entropy)? Any answer must keep §3's
  binding; v2 is breaking regardless.
- **D8 — Client identity timing:** reserve-only now (A-default) vs sign-HELLO
  mutual auth in v2; if later, what stable client identifier do signatures
  bind to?
- **D9 — Error observability:** add `Failed(reason)` outputs? Which reasons
  are user-facing (fingerprint mismatch) vs telemetry-only? (Wire stays
  silent regardless, §5.)
- **D10 — Downgrade policy:** flag-day v2-only (recommended) vs dual-stack
  v1 listener (explicitly unauthenticated mode)?
- **D11 — Sequencing with findings 3/4:** land stateless-cookie (3) and/or
  transport auth (4) before, with, or after v2? (§5 residual.)
- **D12 — If B or C:** Noise pattern IK vs XX (+ fingerprint UX), or PAKE
  choice, password/room-code provisioning, and server-side online-guessing
  rate limits.
- **D13 — Rekey assurance: resolved by removal (wave 21); #8 narrowed (wave
  28).** The question was whether to accept the HKDF ratchet with no
  post-compromise recovery, or to require a fresh-DH rekey. Neither: the
  in-band rekey itself was deleted (`security-net` #7, `e705470`), so there is
  no epoch ratchet to assure, and rotation is a re-handshake with fresh
  ephemerals (`crates/net/src/session.rs:526-541`, `:1216-1226`) that derives
  the new key from a fresh DH shared secret (`session.rs:867,893-894`,
  `:1021,1027`; pinned at `:2995-3036` and at
  `crates/net/src/secure.rs:326,393-458`). #8 is therefore narrowed, not open:
  it applies only **if in-band rotation ever returns**, and then the ratchet
  must mix a fresh DH shared secret; the acceptance criteria are written in
  `docs/reviews/wave-20-net.md` §#8.

## 10. Threat model the shipped code actually assumes (wave 18)

Written down because the security-net review asked for it and no crate doc states
it. Two layers exist and they make **different** promises:

- **Session layer (`crates/net/src/session.rs`)** — authenticated. Every
  `DATA`/`PING`/`CLOSE` frame is AEAD-sealed under the established key, the
  replay window is only advanced *after* a successful open (`mark` runs
  post-`open`, `session.rs:1063-1071`), the transcript binds both ephemerals and
  every `WELCOME` field, and a v3 `HELLO` without a cookie is challenged by
  default (`session.rs:390,421`; opt-out `without_hello_cookie`, legacy v2 peers
  exempt). A forged in-window frame therefore **cannot consume a sequence
  number**, which is the property that matters against an off-path attacker.
- **Transport layer (`crates/net/src/transport.rs`)** — **not** authenticated.
  The reliable channel's control frames (ACK, sequence counters, retransmit
  bookkeeping) are plaintext and carry no MAC. Anyone who can inject packets on
  the path can forge them.

Consequences, stated plainly rather than implied:

1. The engine's usable deployment assumption today is a network where the path
   is not hostile — LAN, loopback, a trusted host. There is no NAT-punching or
   relay story that would change that.
2. An **on-path** attacker can disturb the reliable channel (spoof ACKs to
   force retransmits or a give-up latch, drop/duplicate datagrams). It cannot
   forge application data, because that requires the session key.
3. An **off-path** attacker can send anything to the port. Two classes have been
   closed: oversized datagrams no longer kill the link (a third-party
   `WSAEMSGSIZE` used to abort the drain loop and tear down netplay,
   `transport.rs:1277-1304,1419-1431`), and unauthenticated `HELLO` floods are
   bounded by the cookie plus a per-source bucket.
4. **Still open by design decision:** authenticating transport control frames
   needs a MAC over the header keyed by the session key *and* a framing bump.
   That is a protocol change, not a patch — it is `D11`/finding 4 territory and
   is deferred until those decisions are taken. Until it lands, documentation
   and any server-browser UI must not describe the connection as
   "encrypted and authenticated" without the trusted-path qualifier.
