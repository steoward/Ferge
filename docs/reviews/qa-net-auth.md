# Adversarial crypto QA — authenticated handshake v2 (`ow-net`)

Scope reviewed read-only: `docs/design/net-authentication.md` against
`crates/net/src/{auth,session,crypto,rustcrypto,secure,serialize}.rs` and
`crates/net/Cargo.toml` at the merged v2 state. No source was modified.

Method: full read of the four named modules plus `secure.rs`/`serialize.rs`
(callers/parsing), line-level ordering audit of HELLO/WELCOME/CONFIRM, and an
external probe crate built in `%TEMP%\qa-net-auth-probe` against the
production `SecureSession` types (real ChaCha20-Poly1305 + X25519).
`cargo test -p ow-net`: **132 passed, 0 failed**.

## Verdict

The v2 *state machine* is largely faithful to the design: verify-before-derive
on the client, contributory-check-before-sign on the server, full T2 binding,
role-labelled CONFIRM bodies, downgrade/trailing/truncation rejection, and no
panic under fuzzing all hold (see "Verified good"). Two load-bearing gaps sit
one layer out, in the trust/identity plumbing: **there is no production
Ed25519 implementation to plug in (F1)**, and **TOFU pins cannot actually be
retained, shared, or persisted by a real caller, so its continuity guarantee
does not survive a reconnect/restart (F2)**. F3 (silent unauthenticated
policies in the public API) compounds both.

| # | Severity | Finding |
|---|---|---|
| F1 | **High** | No production Ed25519 `Identity`; `client_secure`/`server_secure` accept any caller-rolled (incl. forgeable) signer |
| F2 | **High** | TOFU store is by-value, single-slot, in-memory, session-inaccessible and cloneable → split-brain pins, no persistence, pin lost per session |
| F3 | Medium | `TrustPolicy::Ephemeral` is a production variant and `TrustPolicy::default()` silently selects empty TOFU |
| F4 | Medium | Ephemeral secret is not dropped on handshake-failure paths; orphaned secret retained in Idle re-usable server sessions (and `X25519KeyExchange: Clone` copies the secret) |
| F5 | Low–Med | T1/T2 concatenate variable-length ephemeral keys with no length prefix (mitigated in production by fixed 32-byte length check) |
| F6 | Low | Parse failures (truncation/trailing/bad varint) silently drop with no `Failed` and `failure() == None`; `SessionTable` also swallows `Failed` for HELLO |
| F7 | Low | Overlong (non-canonical) varints are accepted despite `serialize.rs` claiming rejection; the named test only exercises overflow |
| F8 | Low | Session/ephemeral key material is `clear()`ed, never zeroized, and retained in `Closed` sessions after `close()`/timeout; no `zeroize` feature, no `Drop` |
| F9 | Low (accepted residual) | Server performs generate+DH+sign+install before `SessionTable` cap/duplicate checks — valid-point HELLO flood still forces signing (design finding 3, out of scope) |
| F10 | Info | By-design limits: no client authentication, no channel binding, 32-bit session id |

---

## F1 — High: no production Ed25519 identity exists; "secure" constructors accept any caller-rolled signer

Evidence:

- `crates/net/Cargo.toml:8-14` — dependencies are `chacha20poly1305`, `getrandom`,
  `hkdf`, `sha2`, `x25519-dalek`. No `ed25519-dalek` (design §8.7 required it).
- `crates/net/src/rustcrypto.rs:1-18,36-160` — production impls are only
  `ChaCha20Poly1305Aead` and `X25519KeyExchange`. There is no `Identity` impl.
- `crates/net/src/crypto.rs:29-32` — admits this: "The production implementation
  is Ed25519 … it is pending the dependency decision D4." But that means the
  merged v2 handshake cannot be run authenticated in production at all.
- `crates/net/src/lib.rs:27-30` — re-exports the `Identity` *trait* and the
  AEAD/KX types, but no concrete identity type.
- The only `Identity` impls in-tree are `#[cfg(test)]`:
  `auth.rs:235-298` (`TestIdentity`, `pub(crate)`) and the test-only
  `WrongSigner` (`session.rs:2276-2295`). `TestIdentity`'s "signature" is
  `SHA256("ferge-test-signature-v1" ‖ public_key ‖ message)`-based
  (`auth.rs:268-283`) — computable by **anyone who knows the public key**, and
  the public key is transmitted in plaintext in every WELCOME
  (`session.rs:371`). It is correctly test-gated, but there is no real
  replacement.
- `crates/net/src/secure.rs:39-62` — `client_secure`/`server_secure` take
  `Arc<dyn Identity>` with no sealed/concrete restriction. Design §7.14/§8.1
  required the fake type to be unconstructible from `secure.rs` in non-test
  builds at the *type* level. Gating the one shipped fake does not achieve
  that: `Identity` is a public trait (`crypto.rs:33`), so any downstream crate
  can implement a forgeable MAC-style `Identity` and pass it to the "secure"
  constructors indistinguishably.
- Probe evidence: the external `%TEMP%` probe implemented exactly such a
  forgeable hash-MAC `Identity` (sign = hash of pk+msg) and completed a full
  "pinned" handshake over `SecureSession` (probe case 1: `client_est=true
  server_est=true`). A MITM who knows the pinned pk can forge that signature
  offline. Nothing in the type system prevents this in production.
- Consequence for the wire label: suite byte `1` claims
  `AUTH_SUITE_ED25519_PINNED` (`auth.rs:27-28`), but the implementation accepts
  any trait impl, so the suite id does not actually attest Ed25519.

Fix: add `ed25519-dalek` and concrete `SigningKey`/`VerifyingKey` `Identity`
impls in `rustcrypto.rs` (secret never `Debug`-printed, per design §8.1); make
`secure.rs` constructors take the concrete production identity types (or a
sealed trait) instead of `Arc<dyn Identity>`; add real-Ed25519 test vectors
including a forged-signature negative test against the production verifier.
Until D4 lands, document loudly that v2 authentication is **not deployable**
and `secure.rs`'s "backed by vetted RustCrypto primitives" header
(`secure.rs:3-5`) overstates the identity half.

## F2 — High: TOFU pin continuity is unenforceable by real callers (split-brain, unpersistable)

Evidence:

- `auth.rs:112-120,128-166` — `TrustPolicy::Tofu(TofuStore)` holds one
  `[u8;32]` slot by value, in-memory only, not keyed by server name. There is
  no load/save/persist API at all (design §7.10/D3 left format open, but the
  shipped type makes even caller-managed persistence impossible — see next).
- `session.rs:211-214,236-247` — `Session` owns `trust: Option<TrustPolicy>`
  by value, set from the constructor argument. **There is no `Session`
  accessor for the trust policy/store** (public methods are enumerated at
  `session.rs:301-348,468,806-902`; none returns it). The only code that ever
  reads back a stored pin is in-crate tests reaching into the private field
  (`session.rs:2706-2710,2744-2747`). An external caller therefore cannot
  retrieve the pin the session just stored in order to persist it.
- `auth.rs:112` derives `Clone` for `TrustPolicy`/`TofuStore`. The natural
  caller pattern — clone one empty store into each new session — copies by
  value, so each session updates its private copy and the updates are lost.
  Probe case 6 demonstrated this against production types: two clients built
  from clones of the same empty store established with **different** server
  keys (seed 2 and seed 3), and the caller's original store remained `None`.
- The in-session write is correctly gated — store only after signature
  verification *and* successful key derivation (`session.rs:647-663`) — and
  `TofuStore::{check,store}` never overwrites a mismatch
  (`auth.rs:152-165`, unit-tested at `auth.rs:398-413`). The defect is purely
  continuity: every new `SecureSession` with a fresh/default store re-opens
  the first-use MITM window. Restart = first use again.

Fix: make the store shared and durable — e.g. `Arc<Mutex<TofuStore>>` keyed by
server name, a `Session` accessor or store-callback so the stored pin is
observable, and load/save (atomic write) helpers; or remove `Tofu` from the
production enum until D3 is decided and keep `Pinned` only. At minimum,
document that shipped TOFU protects only within a single `Session` object's
lifetime, which is effectively no protection across reconnects.

## F3 — Medium: unauthenticated policies are one obvious expression away in the production API

Evidence:

- `auth.rs:118-120` — `TrustPolicy::Ephemeral` ("accept any correctly-signed
  identity") is a normal public variant, usable from `client_secure`
  (`secure.rs:39-51`). Design §8.1 specified the ephemeral option as
  **test-only**; §5 required "no silent path from `Pinned` to `Tofu`" and
  fail-closed construction (§7.11). Here `Ephemeral` reaches `Established`
  with a completely different self-consistent MITM signer — probe case 3:
  Ephemeral client + seed-99 MITM server ⇒ `client_est=true`.
- `auth.rs:122-126` — `impl Default for TrustPolicy` returns
  `Tofu(TofuStore::new())`. Anyone writing `TrustPolicy::default()` silently
  opts into first-use trust. Probe case 4: default-policy client established
  with the seed-99 MITM on first use. (There is an in-tree unit test
  asserting this default, `auth.rs:415-418`, so it is intentional — but it
  contradicts the design's fail-closed stance.)

Fix: remove the `Default` impl (callers must choose explicitly); gate
`Ephemeral` behind `#[cfg(test)]` or a separate explicitly-named insecure
constructor not reachable from `secure.rs`; if Ephemeral must ship, make
`client_secure` reject it with a distinct insecure constructor name.

## F4 — Medium: ephemeral secret survives handshake-failure paths; `Clone` copies it

Good half first: on the success path, `install_key` calls
`forget_secret()` on every outcome (`session.rs:391-403`), satisfying design
§6/§7.16 for established sessions, and `X25519KeyExchange::forget_secret`
drops the `StaticSecret` (`rustcrypto.rs:155-159`).

Evidence for the failure half:

- `fail()` (`session.rs:406-413`) clears only `self.key`; it never calls
  `forget_secret()`. `reset_handshake()` (`session.rs:417-426`) likewise
  clears publics/nonces/transcript but not the key-exchange secret.
- Server forged-HELLO path: after `generate()` (`session.rs:524`), a
  low-order peer key fails at `shared_secret` (`session.rs:534-537`) →
  `reset_handshake()` + `fail(..., false)`. State stays `Idle` (re-usable),
  `started` stays true — and the just-generated ephemeral secret remains
  inside `key_exchange` until the *next* `generate()` overwrites it. The
  local-nonce-equality failure (`session.rs:526-531`) has the same shape.
  An orphaned secret whose public half was just discarded is retained in a
  live, re-usable session object.
- Client pre-derivation failures — bad pin (`session.rs:632`), transcript
  mismatch (`session.rs:641`), bad signature (`session.rs:645`), invalid
  peer key (`session.rs:608,650,656`) — all go through `fail()` without
  forgetting. The secret then lives in the `Closed` session until the caller
  drops it. (No session key exists yet in these paths, so impact is memory-
  disclosure of the ephemeral only — hence Medium, not High.)
- `start()` zero-nonce path (`session.rs:326-331`): `generate()` has already
  run, then failure sets `failed` but leaves state `Idle`, the generated
  secret/public in place, and `started=false`. Retrying `start()` overwrites,
  but the failure itself does not clean up.
- `rustcrypto.rs:96` — `#[derive(Default, Clone)]` on `X25519KeyExchange`
  clones the `StaticSecret` along with the public key.
  `SessionTable` legitimately clones a *template* per session
  (`session.rs:1047-1057`), but the type permits cloning a *generated*
  exchange, yielding two live copies of one ephemeral secret (double-derive /
  nonce-domain reuse if both are used). `forget_secret` also leaves
  `pubkey` populated (`rustcrypto.rs:155-159` vs `108-110`) — harmless
  (public), but `retains_secret()` is the only post-hoc check and there is no
  `Session`-level accessor for it.
- There is no `Drop` impl anywhere in `session.rs`/`rustcrypto.rs` to
  guarantee erasure.

Fix: call `forget_secret()` inside `fail()` and `reset_handshake()` (and the
`start()` error branch); add a `Drop` impl for `X25519KeyExchange` that
forgets; drop the derived `Clone` on `X25519KeyExchange` in favour of an
explicit template-clone that asserts no secret is held (or clone-with-secret
only via a clearly-named internal helper); add a session-level test asserting
`!retains_secret()` after representative failure inputs.

## F5 — Low–Medium: T1/T2 hash variable-length keys without length prefixes

Evidence:

- `auth.rs:187-200` — `transcript_t1(t0, e_client: &[u8], …)` and
  `transcript_t2(t1, e_server: &[u8], …)` feed slices into a concatenating
  SHA-256 (`auth.rs:168-174`) with no length prefix. Design §3 wrote these
  fields as fixed `[32]`; with variable lengths, different
  `(e_server, n_server)` splits can hash identically.
- Mitigation in production: `valid_peer_public` (`session.rs:429-437`)
  requires `public.len() == 32` whenever `public_key_len()` returns `Some`
  (X25519 does, `rustcrypto.rs:151-153`), and both call sites check before
  hashing (`session.rs:512-519,607-638`). So the shipped production types are
  not exploitable this way. But the trait default is `None` = "any length"
  (`crypto.rs:89-91`), and the transcript functions themselves accept any
  slice — a future/custom `KeyExchange` silently re-opens split ambiguity.

Fix: type the transcript parameters as `&[u8; 32]` (or take an explicit
expected length and assert), or length-prefix each variable field. Defence at
the transcript layer, not only at the call sites.

## F6 — Low: malformed-input failures are wire-silent *and* locally silent; table swallows HELLO failures

Evidence:

- HELLO parse errors return the empty `out` vec with no `Failed`:
  `session.rs:482-508` (short version/suites/nonce/varint/public, trailing
  bytes). WELCOME likewise: `session.rs:571-606`. Semantic failures in the
  same handlers *do* return `Failed(...)` (e.g. `UnsupportedVersion`,
  `SuiteMismatch`), so the taxonomy in design §5 is only half-surfaced.
- Probe case 10/10b: trailing-byte and truncated WELCOMEs ⇒
  `out_len=0, failure=None`, state stays `HelloSent`. Probe fuzz counted
  hundreds of such silent client drops. Retry-after-truncation is arguably
  good lossy-link behaviour, but a caller cannot distinguish "peer sent
  garbage" from "nothing happened", and `failure()` gives no signal.
- `SessionTable::handle` (`session.rs:1059-1064`) drops the `Failed` outputs
  of a non-`WelcomeSent` HELLO session entirely (returns empty `out`), so
  table callers see nothing even where `Session` would have reported.

Fix: emit `Failed(HandshakeError::TranscriptMismatch)` (or a dedicated parse
error) on truncation/trailing/invalid-varint for both endpoints, and propagate
HELLO `Failed` outputs through `SessionTable` (tagged with a placeholder/0 id
or a table-level output). Wire behaviour must stay silent either way.

## F7 — Low: non-canonical varints accepted; doc and test overclaim

Evidence: `serialize.rs:168` claims the reader rejects "overlong encodings",
but `serialize.rs:169-186` accepts e.g. `0x80 0x00` (value 0 in two bytes) —
the only rejection is value overflow at shift 28. The test named
`overlong_varint_is_rejected` (`serialize.rs:227-232`) actually feeds an
overflowing encoding. Auth impact is nil (transcripts bind decoded values per
design §3, and the ephemeral length is equality-checked afterwards), but the
canonical-encoding guarantee that other parsers might rely on does not exist,
and HELLO/WELCOME byte-layout malleability remains.

Fix: reject non-minimal encodings (terminating byte `0x00` with shift > 0), or
correct the doc comment and rename/add tests to match reality.

## F8 — Low: key material cleared, never zeroized; retained in closed sessions

Evidence:

- `fail()` does `key.clear()` (`session.rs:408`) — `Vec::clear` keeps the
  buffer capacity with old bytes intact. `close()` (`session.rs:820-832`)
  does not clear the key at all, and timeout paths set `Closed` without
  clearing (`session.rs:911-913,934-943`). A retained closed/timed-out
  `Session` (or the table entry awaiting tick-eviction) still holds the
  session key (and `previous_key` after a rekey, `session.rs:848-857` — that
  second half describes code deleted in wave 21, `e705470`: there is no
  previous-epoch key any more; the concern for the session key itself stands).
- `rustcrypto.rs:155-159` acknowledges the limitation ("best available
  erasure without the zeroize feature"); `Cargo.toml:14` enables only
  `static_secrets` on `x25519-dalek`, and no `zeroize` dependency exists in
  the crate. The shared-secret `Vec<u8>` returned by
  `shared_secret` (`rustcrypto.rs:139-149`) is likewise dropped unzeroized in
  `session.rs` after `install_key`.

Fix: enable `zeroize` on `x25519-dalek`/`chacha20poly1305` or add the crate;
store keys as `Zeroizing<Vec<u8>>`; zero-and-clear key material in `close()`,
timeout, `fail()`, and rotation (rotation is a fresh handshake since wave 21,
`e705470`, so it clears key material by building a new session rather than
through an in-band rekey path); add `Drop` clearing for `Session`.

## F9 — Low (accepted residual, design finding 3): signing cost before table admission

`SessionTable::handle` builds a session and runs the full HELLO handler —
`generate()`, DH, HKDF install, *signing* (`session.rs:524-565`) — before the
duplicate-id check (`session.rs:1068-1071`) and capacity check
(`session.rs:1072-1084`) at insertion. A flood of structurally valid HELLOs
with contributory keys therefore forces one Ed25519 sign + DH per attempt
even when the table is full. Low-order-key floods are cheaply rejected before
signing (and the regression test at `session.rs:2137-2189` still passes), so
this is exactly the residual the design declares out of scope (§5, D11) — not
a v2 regression. Recorded so it is not mistaken for "solved by v2".

## F10 — Info: confirmed design limits (not defects)

- **No client authentication.** Server emits `Established` on a valid CONFIRM
  body alone (`session.rs:736-737`); any client that performs DH and returns
  the right body is "established". CONFIRM proves key possession + transcript
  agreement, never client identity (design §2, option A). Callers must not
  treat server-side `Established` as authenticated-client evidence.
- **No channel binding.** The WELCOME signature binds the transcript, not the
  underlying transport. A transparent byte-relay of HELLO/WELCOME between two
  connections still establishes (attacker learns nothing sealed), which is
  inherent to option A without finding 4.
- **32-bit session id.** Grinding a collision with a live id costs the
  attacker ~2³² server-side DH+sign operations (the server pays per attempt,
  F9), and `SessionTable` refuses to replace the incumbent on collision
  (`session.rs:1069-1071`). The 0→1 mapping in `derive_session_id`
  (`auth.rs:203-211`) adds a negligible extra collision class. D6 pending.

---

## Verified good (hunt list, no defect found)

- **Signature verification order (client).** Parse → length/contributory
  shape check → nonce checks → pin/TOFU decision → transcript & session-id
  re-derivation → **signature verify** → `shared_secret` → `derive_key` →
  CONFIRM. No key is derived or used before verification:
  `session.rs:604-671` (verify at 643-646 precedes DH at 649 and
  `install_key` at 655). Probe case 2/5 confirm no CONFIRM and no `seal()`
  after pin/signature failure.
- **Server sign order.** Contributory check via `shared_secret`
  (`session.rs:534-537`) precedes T2 construction and signing
  (`session.rs:548-563`, `build_welcome` signs at `session.rs:361`). Never
  signs a handshake that cannot derive a key, per design §3.
- **Domain separation.** Distinct labels for auth transcript, session id,
  welcome signature, and both CONFIRM roles (`auth.rs:42-46`); welcome signs
  `SHA256("ferge-net-welcome-sig-v2" ‖ T2)` (`auth.rs:223-225`); HKDF info is
  label‖auth‖cipher (`auth.rs:213-220`); salt is T2 (`session.rs:377-379`).
  Golden vectors pin T0/T1/T2, session id, signature message and both CONFIRM
  bodies (`auth.rs:323-351`) and pass.
- **Transcript completeness.** T0 binds version, both suites, both roles
  (`auth.rs:177-183`); T1 binds `e_client‖n_client`; T2 binds
  `e_server‖n_server‖server_identity_pk` (`auth.rs:187-200`). Suites are
  equality-checked against constants before use on both sides
  (`session.rs:491-494,580-583`), so constants-in-T0 is equivalent to
  echoing peer values. Every-field tamper tests pass
  (`session.rs:2405-2441`).
- **Session-id derivation/re-verification.** Server derives
  (`session.rs:554`); client recomputes and rejects mismatch *before*
  signature verification and any key use (`session.rs:638-642`); forged-id
  with valid signature still rejected (`session.rs:2513-2526`).
- **CONFIRM/ACK binding & reflection.** Bodies are
  `SHA256(role-domain ‖ T2 ‖ u32le session_id)` (`auth.rs:231-233`), sent in
  sealed seq-0 frames; receivers check role+state *and* exact body before
  `Established` (`session.rs:727-746,750-761`). Role reflection, self-ACK,
  resealed-forged and flipped bodies all rejected (tests
  `session.rs:2490-2513,2587-2613`).
- **Nonce independence & checks (production).** `X25519KeyExchange` does not
  override `handshake_nonce`, so production nonces come from the trait
  default `getrandom` (`crypto.rs:98-102`; `rustcrypto.rs:128-160` has no
  override). `nonce_from_public` is gone. Zero nonces rejected both sides
  (`session.rs:328-331,515-517,526-531,610-612`); peer-equal rejected both
  sides (`session.rs:527,610`). Length is fixed 32 by `read_raw(32)`
  (`session.rs:496,588`).
- **Downgrade resistance.** v1 HELLO → `UnsupportedVersion`, no WELCOME
  (`session.rs:485-487`; probe case 9). v1-shaped WELCOME → abort, no CONFIRM
  (`session.rs:574-576`). Suite flips rejected both directions, never
  negotiated (`session.rs:491-494,580-583`). Truncation and trailing bytes
  rejected by exact-consumption parsing (`session.rs:506-508,604-606`; probe
  case 10). Identity key is fixed-width `read_raw(32)` and signature
  `read_raw(64)` (`session.rs:598-603`) — a short identity key shifts the
  signature and fails (test `session.rs:2673-2685`). Ephemeral length is
  equality-checked (`session.rs:429-437,512,607`) *and* contributory-checked
  before use/signing.
- **TOFU in-session semantics.** Mismatch errors and never overwrites
  (`auth.rs:152-165`); pinning decision is taken before verification but the
  store is written only after signature verification *and* successful key
  installation (`session.rs:618-663`); wrong-signer test confirms nothing is
  stored (`session.rs:2389-2393`). (Continuity across sessions is F2.)
- **Fail-closed construction (partial).** Plain `Session::client`/`server`
  exist (`session.rs:230,253`) but cannot establish: server without identity
  → `IdentityRequired`, no WELCOME (`session.rs:509-511`); client without
  trust/verifier → `IdentityRequired`, closed, no CONFIRM
  (`session.rs:615-617,634-636`; test `session.rs:2764-2789`). The gap is
  only that `start()` still emits HELLO before the check (probe case 7) and
  that the secure constructors accept `Ephemeral`/caller-forged identities
  (F1/F3).
- **Replay / relay / cross-server.** Cross-session WELCOME relay fails the
  transcript check (probe case 11; test `session.rs:2464-2488`); HELLO replay
  to a fresh server session changes T2 and fails at the client; MITM with a
  different pinned key fails `PinnedKeyMismatch` before any DH; sealed-frame
  replay/tamper/cross-session rejection via AAD + 64-bit window retained and
  green. CONFIRM replay across sessions fails AEAD (T2-derived key) and body.
- **Ephemeral hygiene (success path) & secret-in-Debug.** `install_key`
  always forgets (`session.rs:393-401`); `X25519KeyExchange`'s manual
  `Debug` prints only a boolean (`rustcrypto.rs:119-126`); `Session` has no
  `Debug` derive. (Failure-path gaps are F4/F8.)
- **Panic resistance.** All peer-controlled indexing is bounds-checked:
  the four `expect("32/64 bytes")` (`session.rs:499,591,613-614`) are
  guaranteed by the immediately preceding `read_raw(32/64)`;
  `Reader::read_raw` uses `checked_add` (`serialize.rs:134-142`); huge varint
  lengths truncate-error without allocating (`serialize.rs:134-142,169-186`);
  replay-window shifts are guarded (`session.rs:160-182`); epoch/sequence
  exhaustion is guarded (`session.rs:445-449,849-872`; the rekey half of that
  guard was deleted in wave 21, `e705470`, and exhaustion is now terminal).
  The remaining `expect`s are internal/environmental invariants, not
  peer-controlled: AEAD key length from `derive_key`'s own 32-byte output
  (`rustcrypto.rs:57-58`), OS randomness failure (`crypto.rs:100`,
  `rustcrypto.rs:131`). Probe fuzz: **651 cases** (every truncation and every
  single-byte flip of genuine HELLO/WELCOME, plus trailing-byte and
  `u32::MAX`-varint cases) fed to production-typed client and server —
  **zero panics**.
- **Test-double honesty (in-tree).** `TestIdentity` is `#[cfg(test)]` +
  `pub(crate)` (`auth.rs:235-246`) and cannot be named by production code;
  golden vectors exist. The hole is at the trait boundary (F1), not in the
  test double itself.

## Evidence summary

- `cargo test -p ow-net` — 132 passed, 0 failed (includes all §7 tests cited
  above: pinned happy path, wrong signer, per-field tampering, HELLO
  tampering, cross-session relay, CONFIRM reflection, forged session id,
  nonce independence/zero/reflection, CONFIRM/ACK body mismatch, v1/suite
  downgrade, truncation, TOFU never-overwrite, fail-closed construction,
  rotation rejection).
- `%TEMP%\qa-net-auth-probe` (external crate over production types) —
  pinned baseline establishes; pinned mismatch ⇒ `Failed(PinnedKeyMismatch)`
  with no CONFIRM; **Ephemeral + MITM seed-99 establishes**; **default
  (TOFU-empty) + MITM seed-99 establishes**; wrong-signer ⇒
  `Failed(BadServerSignature)`; **cloned TOFU split-brain accepts two
  different first keys, original store stays `None`**; no-trust `start()`
  emits HELLO then fails closed at WELCOME; 651-case fuzz with zero panics;
  v1 HELLO ⇒ `Failed(UnsupportedVersion)`; trailing/truncated WELCOME ⇒
  empty output, `failure()=None`; cross-session WELCOME ⇒
  `Failed(TranscriptMismatch)`.

## Recommended fix order

1. **F1** — ship a real Ed25519 identity and seal the secure constructors
   around concrete types (blocks any production authenticated deployment).
2. **F2/F3** — decide D3 honestly: either shared+persisted+keyed TOFU with a
   readable store, or `Pinned`-only; remove `Default`/production `Ephemeral`
   unauthenticated paths.
3. **F4/F8** — `forget_secret` + zeroize on every exit path (fail/reset/close/
   timeout/drop), remove secret-cloning `Clone`.
4. **F5/F6/F7** — fixed-size transcript params, surfaced parse failures,
   canonical varints.
