# Client identity and session-id width (`security-net` item 8) — design and decision

**Status: design only, awaiting the decisions in §5.** No code or test changes are
proposed by this document itself. Everything in §1 is current behaviour at HEAD
`617164f`, cited `file:line`; everything in §2.2/§3.4 marked *proposed* is a
design, not code.

Package: `net-identity-design` (wave 22). Owner file: this document only.

Inputs read for this design: `docs/design/net-authentication.md` (§2, §3, §6,
§9 D6/D8, §10), `docs/reviews/security-net.md`, `docs/reviews/qa-net-auth.md`
(F10), and `crates/net/src/{auth,session,transport,secure,crypto,rustcrypto}.rs`
at HEAD.

**Numbering note.** `docs/reviews/security-net.md` row 8 at HEAD is the
rekey/post-compromise finding, resolved by deletion in wave 21
(`security-net.md:18`). The label this package shortens to "`security-net` #8
(client identity, session-id width)" is the roadmap's, at
`docs/ROADMAP.md:1331-1332`. This document treats the roadmap label as the
package definition and the review row as history: there is no rekey work left
here.

---

## 0. Recommendations at a glance

| Question | Recommendation | Why, in one line |
|---|---|---|
| Client identity now (v4)? | **A — no change.** Server-only authentication stays; client identity stays an application-layer concern. | No product requirement, no client-key custody and no server-side client policy exist; an unverifiable client key would be a claimed name, not an identity (§2.3). |
| Client identity later? | **C — CONFIRM-attested identity at protocol v5**, when a product feature (allowlist/ban/persistent player state) and a custody decision exist. **B** only if refusal *before* the server does DH is required; **E** only if room codes/accounts replace pins. | C binds the full transcript (server identity included), keeps the identity off the wire in clear, and adds one decision point at the existing CONFIRM handler (§2.3). |
| Session-id width? | **Keep `u32`.** Record the bound and a revisit trigger; change nothing. | The id is a routing label, not a credential. Against the default 64-session table a collision is 1.49e-8 per handshake, is refused safely, and costs one retry; widening to `u64` buys no security and costs +4 B on every sealed frame (§3.5). |
| Trust policies? | `Pinned`/`Tofu`/`Ephemeral` are **server-trust only** and stay as they are. If client identity lands, add a *separate* server-side `ClientTrust` with no `Ephemeral`-as-authentication. | `TrustPolicy` is consumed by the client on WELCOME; the server has no client-trust field at all (§2.4). |

---

## 1. What exists at HEAD (evidence)

### 1.1 The server has a long-term Ed25519 identity

- `Ed25519Identity` is the production `Identity` implementation
  (`rustcrypto.rs:215-220,307-328`). It can be generated from OS randomness
  (`rustcrypto.rs:227-233`), built from a seed (`:240-247`), or built
  verifier-only from a public key (`:249-260`).
- The server signs `SHA256("ferge-net-welcome-sig-v2" || T2)` and sends the
  public key plus the 64-byte signature in WELCOME
  (`session.rs:618-634`, digest at `auth.rs:461-463`).
- The client parses that key and signature (`session.rs:954-959`), makes a
  trust decision on the presented key (`session.rs:976-995`), re-derives the
  transcript and session id (`session.rs:999-1003`), and only then verifies
  the signature under the **presented** key (`session.rs:1005-1008`;
  `rustcrypto.rs:317-327` verifies under `public_key`, not under the verifier's
  own key).
- What the transcript binds: T0 binds domain, wire version, both suite ids and
  both roles (`auth.rs:396-402`); T1 binds the client ephemeral key and nonce
  (`auth.rs:422-424`); T2 binds the server ephemeral key, nonce and the server
  identity key (`auth.rs:431-438`).

### 1.2 The client has no long-term identity on this protocol

- HELLO carries only `kind`, `version`, both suite bytes, the client nonce,
  the client ephemeral key and an optional cookie suffix
  (`session.rs:565-581`); the parser's complete field set is
  `Hello { auth_suite, cipher_suite, nonce, public, cookie }`
  (`session.rs:1783-1835`). There is no client identity key and no client
  signature anywhere in it.
- The client `Session`'s `identity` field is documented as "Server signing
  identity, or the client's signature verifier" (`session.rs:303-304`), and a
  client only ever calls `verify` on it (`session.rs:996-1008`).
  `client_secure` takes that verifier as an argument (`secure.rs:119-131`).
- The production-path test makes the point concretely: it generates a
  "client identity" Ed25519 key (`prologue/tests/netplay_session_tests.rs:467`)
  and passes it as the *verifier* (`:470-474`). The server never sees it, and
  the same test would pass with the server's own key as verifier.
- The only client-to-server proof is the sealed CONFIRM body,
  `SHA256("ferge-net-confirm-client-v2" || T2 || u32le session_id)`
  (`auth.rs:465-471`), sent at `session.rs:1035-1039` and checked at
  `session.rs:1091-1112`. It proves possession of the T2-derived key and
  agreement on the transcript; it does not name who the client is. That is
  recorded as a by-design limit in `qa-net-auth.md:288-294` ("CONFIRM proves
  key possession + transcript agreement, never client identity") and
  `qa-net-auth.md:36` (F10).
- The primitive seam is already role-neutral: `Identity` has
  `public_key`/`sign`/`verify` and `sign` is fallible so a verifier cannot
  pretend to sign (`crypto.rs:35-44`); a clone of `Ed25519Identity` is a
  verifier template that cannot sign (`rustcrypto.rs:278-287`), and
  `forget_secret` drops the signing half (`:273-275`). What is missing is the
  wire fields, the transcript binding and a server-side trust decision — not
  a crypto type.

### 1.2.1 What a client identity would and would not fix

With `Ed25519Identity` in hand, a client could sign today, but nothing in the
protocol asks it to and nothing on the server could judge the answer: the
server's only identity is the one it signs WELCOME with (`session.rs:1311,
1360-1370`), and `SessionTable` has no client-trust field
(`session.rs:1307-1327`). A signature without a policy is a self-asserted
name.

### 1.3 The v4 transcript has no reserved client-identity slot

- T0 is exactly `SHA256(domain || u16le version || auth || cipher || initiator
  || responder)` (`auth.rs:396-402`). There is no unused or reserved field, and
  every field is fixed-width by construction (`auth.rs:9-22` documents the
  injectivity argument).
- T1 = `SHA256(T0 || e_client || n_client)` (`auth.rs:422-424`).
- T2 = `SHA256(T1 || e_server || n_server || server_identity_pk)`
  (`auth.rs:431-438`).
- Everything downstream consumes T2: session id (`auth.rs:441-449`), HKDF salt
  (`session.rs:636-639`), HKDF info (`auth.rs:452-458`), WELCOME signature
  (`auth.rs:461-463`), both CONFIRM bodies (`auth.rs:465-471`).
- Golden vectors pin the field order and every digest (`auth.rs:566-606`).
  Any inserted field changes all of them.
- Both message parsers are exact-consumption: HELLO rejects a cookie of the
  wrong length and any trailing bytes (`session.rs:1809-1824`); WELCOME checks
  `reader.is_empty()` (`session.rs:960-962`). An old peer therefore cannot
  ignore a new field, and a new peer cannot accept an old layout.
- The accepted version set is exactly `{PROTOCOL_VERSION = 4,
  LEGACY_PROTOCOL_VERSION = 2}` (`auth.rs:49`, `:58`; checked at
  `session.rs:773-775` and `:1838-1846`). A v5 bump is therefore also a
  decision about the legacy slot: either v2 support is dropped, or the
  two-constant scheme becomes a version set. Note that the legacy path is
  never cookie-challenged (`session.rs:805`, `:1627`), so every version kept
  as "legacy" keeps a cookie-less HELLO path; that is today's documented
  trade-off for v2 (`session.rs:64-67`, `:1299-1301`).

### 1.4 Session id: derivation, carriage, admission

**Derivation** (`auth.rs:441-449`):

```text
session_id = u32le( SHA256("ferge-net-session-id-v2" || T2)[0..4] )
           = 1 if that value is 0 (0 is the "no session" sentinel)
```

- The server derives it from its own T2 (`session.rs:882`).
- The client recomputes it from the received WELCOME fields and rejects a
  mismatch *before* trusting the header (`session.rs:999-1003`); it stores the
  id only after the signature verified (`session.rs:1022`).
- A forged transmitted id is rejected even with a genuine signature
  (`session.rs:3811-3824`, `a_forged_session_id_is_rejected_even_with_a_valid_signature`).
- `0` is reserved as "no session": `session_id()` returns `None` for it
  (`session.rs:479-481`), and admission refuses it (`session.rs:1703-1711`).

**Carriage:**

| Where | Width | Evidence |
|---|---|---|
| WELCOME | 4 B | write `session.rs:627`, read `session.rs:941` |
| Sealed frame header | 4 B | write `session.rs:737`, read `session.rs:1042` |
| AEAD associated data | 4 B of a 10-byte AAD | `aad_for` `session.rs:1957-1963` |
| CONFIRM / CONFIRM_ACK body | 4 B inside the 32-byte digest | `auth.rs:469-471` |
| Transport header | **absent** | `PacketHeader` is `sequence/ack/ack_bits/cumulative_ack` (`transport.rs:151-159`); header is 20 B (`transport.rs:39`) |

**Admission** (`SessionTable::admit_hello`, `session.rs:1680-1742`):

- Only a session that reached `WelcomeSent` can occupy a slot
  (`session.rs:1687-1704`).
- A zero id is refused (`session.rs:1703-1711`).
- An id already in the table is **refused, never replaced**
  (`session.rs:1712-1718`); the shipped test for it is
  `duplicate_session_id_does_not_replace_the_established_session`
  (`session.rs:2749-2779`).
- The table is capped at `DEFAULT_MAX_SESSIONS = 64` (`session.rs:1339`);
  a full table evicts only an already-closed session and otherwise refuses the
  new one (`session.rs:1719-1738`).
- The table is a `BTreeMap<u32, Session<..>>` (`session.rs:1312`), and sealed
  frames are routed by the 4-byte header field (`session.rs:1656-1670`).

**Public API is `u32` throughout:** `session_id() -> Option<u32>`
(`session.rs:479-481`), `session_ids() -> Vec<u32>` (`:1539-1541`),
`is_established(u32)` (`:1543-1548`), `seal(u32, ..)`/`close(u32, ..)`
(`:1762-1778`), and every `SessionOutput` is tagged with a `u32` session id in
`SessionTable` results (`session.rs:1565-1602`).

---

## 2. Client identity

### 2.1 What mutual identity requires

"Mutual identity" means each side proves possession of a long-term key and the
other side decides whether to trust it. Five things are needed. The
server→client direction has all five today; the client→server direction has
none of them, except the key-possession proof CONFIRM already gives (which
names no identity):

1. **A long-term key pair per side** (server: `Ed25519Identity`,
   `rustcrypto.rs:215-220,307-328`; client: none on the wire, §1.2).
2. **A possession proof on the wire** (server: WELCOME signature,
   `session.rs:618-634`; client: none).
3. **A trust decision by the peer** (client: `TrustPolicy`,
   `auth.rs:171-181`; server: none, `session.rs:1307-1327`).
4. **Transcript binding** so the proof cannot be stripped, relayed or
   downgraded. The client identity field must enter T1 or T2, and the client's
   signature must cover a digest that includes the server's fresh contribution
   (or at least the server identity the client trusts) to prevent replay to
   another server.
5. **A wire version** because the transcript and the exact-consumption
   parsers both change (§1.3).

The good property to exploit: if a client identity key enters **T1**, the
server's existing WELCOME signature automatically covers it, because T2
includes T1 (`auth.rs:422-438`). No second server signature is needed.

### 2.2 Options

Sizes are exact for the current X25519/32-byte-nonce layout: HELLO 70 B
(87 B with cookie), WELCOME 170 B, CONFIRM 60 B, sealed data frame `27 + body`
B (`docs/design/net-transport-auth.md:47-48`, matching
`session.rs:565-581`, `:618-634`, `:710-742`).

#### A — Server-only authentication (status quo, v4)

No wire change. Client→server remains "whoever completed DH with the server",
with application-layer authorization as the only client identity. Nothing is
proven about the client (`qa-net-auth.md:288-294`). Cost: zero. Risk: any caller
that reads `Established` as "authenticated client" is wrong; the docs already
say so.

#### B — HELLO-signed client identity (proposed, v5)

```text
HELLO v5B = kind(1) version(2)=5 auth(1) cipher(1)
            n_client(32) len(1) e_client(32)
            client_identity_pk(32) client_sig(64)
            [cookie_len(1) cookie(16)]                       -- proposed
          = 166 B, 183 B with cookie (was 70/87)

T0     = SHA256(domain || u16le 5 || auth || cipher || roles)      -- unchanged shape
T1_B   = SHA256(T0 || e_client || n_client || client_identity_pk)  -- +32 B field
client_sig = Sign_client( SHA256("ferge-net-client-hello-v5" || T1_B) )
T2     = SHA256(T1_B || e_server || n_server || server_identity_pk) -- unchanged shape
```

The server would: parse, validate the peer key, check the cookie, look up
`client_identity_pk` in its client policy, verify `client_sig`, and only then
generate its ephemeral/do DH (`session.rs:843` is today's first expensive
step). WELCOME stays 170 B; CONFIRM stays 60 B.

- **Proves:** the client holds the key it names, before server DH. The server
  identity is bound because T2 includes T1_B and the server signs T2.
- **Replay limit:** the signature covers T1_B, which does not contain the
  server identity. A malicious server can replay a client's HELLO to a
  different server; that server does the work and holds a half-open slot but
  cannot establish (the attacker lacks the client ephemeral secret). A
  `Pinned` client could additionally sign the pinned server key to close this;
  a `Tofu` client does not know the server key until WELCOME. State the
  residual rather than pretending it is gone.
- **Privacy:** the client's long-term public key travels in clear in every
  HELLO, linkable across servers.
- **Cost:** +96 B HELLO, a new HELLO field and parser branch, a reorder of the
  server path (verify before `generate`), a client trust policy on the server
  side, a v5 bump, new golden vectors and error variants.

#### C — CONFIRM-attested client identity (proposed, v5) — recommended later

```text
HELLO v5C : same shape as today's HELLO, version = 5
T0/T1/T2  : exactly today's formulas (auth.rs:396-438), version 5 in T0
CONFIRM body =  SHA256("ferge-net-confirm-client-v2" || T2 || u32le session_id)  (32 B)
             || client_identity_pk(32) || client_sig(64)                        -- proposed
client_sig   = Sign_client( SHA256("ferge-net-client-confirm-v5"
                                   || T2 || u32le session_id) )
sealed CONFIRM frame = 11 + 1 + 128 + 16 = 156 B (was 60)
```

The server would open the AEAD (already proves session-key possession), check
the 32-byte digest as today (`session.rs:1091-1112`), then check the policy and
verify `client_sig` before emitting `Established`.

- **Proves:** the holder of the named client key agreed to *this exact*
  transcript, including the server identity and both ephemerals, because both
  are inside T2.
- **Replay:** a signature captured on server S1 cannot be reused on S2 (T2
  differs). This is the property B lacks.
- **Privacy:** the identity and signature are inside the sealed frame; only
  the server sees them.
- **Limits:** the server cannot refuse before doing DH (the cookie already
  bounds that work: `session.rs:805-835`), and it learns the identity only at
  the end. A client must not send its long-term identity to a server it only
  trusts `Ephemeral`ly (§2.4).
- **Cost:** +96 B CONFIRM, an extended CONFIRM body and parser, server-side
  policy plumbing, v5 bump, golden vectors.

#### D — Claimed in HELLO, proven in CONFIRM (proposed, v5)

```text
HELLO v5D  = today's HELLO + client_identity_pk(32)          = 102 B / 119 B
T1_D       = SHA256(T0 || e_client || n_client || client_identity_pk)
CONFIRM     = 32-byte digest || client_sig(64)               = 124 B sealed
client_sig = Sign_client( SHA256("ferge-net-client-confirm-v5"
                                 || T2 || u32le session_id) )
```

Splits the 96 bytes across both messages and makes the claimed key visible to
admission (the server's WELCOME signature covers it through T1_D), but the
claim is unverified until CONFIRM, so it buys nothing admission can safely use.
Choose it only if a future feature needs the key early *and* accepts that it is
untrusted there.

#### E — Static client key / Noise / PAKE (reference)

This is the larger redesign compared in `docs/design/net-authentication.md`
§2 (`:68-102`): Noise IK/XX or a PAKE. In short: IK pins a client static
X25519 key at the server; XX is TOFU-by-fingerprint; PAKE authenticates both
sides from a shared room code or password and hides the identity from
eavesdroppers. It replaces or tunnels the HELLO/WELCOME/CONFIRM state machine,
so it is only justified if room-code/account joining is the product. The
mutual-identity primitive is stronger (PAKE in particular), but the cost is a
new protocol, not a field.

| | A (today) | B | C | D | E |
|---|---|---|---|---|---|
| Wire growth | 0 | +96 HELLO | +96 CONFIRM | +32 HELLO, +64 CONFIRM | handshake replacement |
| Client key in T1/T2 | no | T1 | not needed (sig binds T2) | T1 | pattern-defined |
| Server identity covered by client proof | n/a | only if pinned and signed | **yes, by T2** | yes, by T2 | pattern-defined |
| Identity visible to network | n/a | **cleartext** | sealed | cleartext | IK/XX: key; PAKE: no |
| Server can refuse before DH | n/a | **yes** | no | no (claim only) | IK: yes |
| New server-side policy | no | yes | yes | yes | yes (or shared code) |
| Version bump | none | v5 | v5 | v5 | new handshake |
| Main risk | false sense of client auth | identity leak + cross-server replay residual | late refusal | unverified early claim | new protocol/UX |

### 2.3 Recommendation

- **Now (v4): A.** The repository has no client-identity requirement, no
  client key custody (the only persistence story in the net area is a text
  server pin in platform settings, `auth.rs:219-231`,
  `crates/platform/src/settings.rs:200-240`), and no server-side client policy.
  Adding a client key now would produce a name anyone can regenerate.
- **When a feature needs it (v5): C.** It binds the complete transcript
  including the server identity, keeps the identity confidential, and adds a
  single check at the existing CONFIRM decision point. Choose **B** only if the
  product needs the server to refuse a client *before* DH (for example a
  pre-paid allowlist where the key is a stable ban target and custody is
  solved); choose **E** only if joining becomes room-code/account based.
- **Trigger:** an account, allowlist, ban or persistent-player-state feature,
  plus a decision on where the client key lives (settings file, OS key store,
  account). Until both exist, "mutual identity" would be ceremony.
- **What this does not change:** the threat model recorded in
  `docs/design/net-authentication.md` §10 (`:420-456`). Client identity
  answers *who the client is*; it does not authenticate the path, change the
  trusted-network assumption the shipped code makes, or fix the pre-session
  frames that are not per-frame protected (`security-net.md:14`). A client
  identity is not a substitute for the transport work already recorded there.

### 2.4 What the trust policies mean for each option

The existing `TrustPolicy` is a **client-side decision about the server key**
(`auth.rs:151-181`), enforced while handling WELCOME
(`session.rs:976-995`). It says nothing about the client's identity and no
option changes that. Today:

- `Pinned([u8;32])`: only that exact server key is accepted
  (`auth.rs:173-175`, `session.rs:982-989`).
- `Tofu(TofuStore)`: first server key is stored, later ones must match, and a
  mismatch never overwrites (`auth.rs:175-176`, `:283-324`,
  `session.rs:1026-1032`).
- `Ephemeral`: any correctly signed server key is accepted; explicitly the only
  unauthenticated policy (`auth.rs:157-164`, `:183-191`) and excluded from
  `AuthenticatedTrust` so the secure client constructor cannot select it
  (`secure.rs:44-61`, `:87-97`).

Per option:

| Policy | A (today) | B / C / D | E |
|---|---|---|---|
| `Pinned` (client judges server) | unchanged | unchanged; C's signature is bound to that server's T2 | IK: server's static key is pinned on the client too |
| `Tofu` | unchanged | unchanged; note a client under TOFU should still verify the server before disclosing a long-term identity in C | XX: this *is* the fingerprint model |
| `Ephemeral` | unchanged: no server auth | unchanged, but the client should **not** send a long-term identity by default, because it has not authenticated who receives it; gate C on `trust.is_unauthenticated()` | same |

Client identity additionally needs a **server-side** policy that does not exist
today:

- Pinned analog = an **allowlist** of client keys (a set, not one `[u8;32]`).
- TOFU = only for a closed group; `TofuStore` holds a single `Option<[u8;32]>`
  shared by clones (`auth.rs:232-235`), so a multi-client server needs a keyed
  map, and "first key wins" on an open server is an impersonation window.
- Ephemeral = "accept any self-asserted key", which is exactly A with a
  claimed name. It must not be presented as client authentication. If it is
  kept, call it `Unverified` and surface that in the session state/`SessionOutput`.
- For E: IK = pinned client static keys; XX = TOFU by fingerprint; PAKE = the
  shared code is the policy.

---

## 3. Session-id width

### 3.1 Effective space and distribution

`derive_session_id` is a SHA-256-based extraction of 4 bytes, with 0 mapped to
1 (`auth.rs:441-449`). Under the random-oracle assumption for SHA-256:

- 0 is impossible; every other value in `1..=2^32-1` is reachable.
- `P(id = 1) = 2/2^32` (the preimages 0 and 1), `P(id = x) = 1/2^32` otherwise.
  The effective space is `2^32 - 1` values; the bias is negligible and only
  ever doubles the collision chance of id 1.
- T2 includes fresh ephemeral keys and independent nonces from both sides
  (`auth.rs:431-438`; generation at `session.rs:523`, `:531`, `:843`, `:848`;
  OS randomness in `crypto.rs:128-136`), so two honest handshakes do not share
  an id. A repeated T2 (and therefore a guaranteed collision) requires reused
  key material; the shipped test forces exactly that with the deterministic
  test key exchange (`session.rs:2749-2779`, comment at `:2769`).

### 3.2 Collision exposure in `SessionTable`

Against `n` sessions already admitted, the chance a new handshake's id hits one
of them is

```text
P_collision(n) = 1 - Π(1 - p_i)  ≈  n / (2^32 - 1)
```

| n (sessions held) | P per new handshake | Mean attempts per collision |
|---|---|---|
| 1 | 2.33e-10 | 4.29e9 |
| 64 (`DEFAULT_MAX_SESSIONS`) | 1.49e-8 | 67.1e6 |
| 65,536 | 1.53e-5 | 65,535 |
| 1,048,576 | 2.44e-4 | 4,095 |

What a collision costs, from the code: the new session is **not** inserted and
its WELCOME `Send` output is discarded (`session.rs:1712-1718` returns before
the `out.extend` at `:1739`); the incumbent is untouched (test at
`session.rs:2749-2779`). The client gets no WELCOME, times out after
`handshake_timeout` (default 5 s, `session.rs:170-177`, timeout path
`:1252-1258`), and a retry builds a new session with a fresh ephemeral and a
new id. So the expected cost is one 5-second retry, not a lost session.

At the default cap and a sustained 128 HELLOs/s (the default per-source rate,
`session.rs:1345`) against a permanently full table, a collision occurs about
once per 524,000 s (~6 days). It scales linearly with the rate and with `n`.

**Deliberate grinding.** To force a collision an attacker must complete
HELLO→WELCOME, because the id depends on the server ephemeral (`T2` contains
`e_server`, `auth.rs:431-438`). The server does generate + DH + sign + install
before admission (`session.rs:843-896`; recorded as the F9 residual in
`qa-net-auth.md:276-286`), so a collision with any of `n` live ids costs the
attacker ~`2^32/n` server handshakes (67.1e6 at `n = 64`). The payoff is a
refused WELCOME for one new session. A full table already refuses new sessions
(`session.rs:1719-1738`), so grinding adds no capability the attacker does not
already have by filling slots; the cookie and token bucket bound the work
(`session.rs:805-835`, `:1481-1510`).

### 3.3 Guessing exposure

The id is public (clear in WELCOME and in every sealed header) and is **not a
bearer token**. An attacker who knows or guesses the id of a live session:

- can route a frame to it: `handle_message` reads the id and looks the session
  up (`session.rs:1656-1670`);
- then must pass the id equality check (`session.rs:1042-1047`), the epoch
  check (`:1048-1059`), the replay window (`:1060-1062`) and finally the AEAD
  open under the session key (`:1063-1070`). The key is 32 bytes of HKDF output
  from a T2-bound X25519 secret; a wrong tag is a silent drop, and the replay
  window is marked only after a successful open (`:1071`). No sequence number
  is consumed, no response is emitted, and no state changes.
- cannot make a client accept a WELCOME: the client re-derives the id and
  compares (`session.rs:999-1003`).
- cannot touch the transport header: the session id is not in it
  (`transport.rs:151-159`).

The AAD binds the id (`session.rs:1957-1963`) and the key is per-transcript, so
a frame from session X cannot be replayed into session Y even if their ids
collide. The only measurable effect of a guess is a `BTreeMap` lookup and, on a
hit, one Poly1305 verification under a key the attacker does not know. The
"32-bit id" therefore limits nothing an attacker can authenticate; it only
bounds accidental demultiplexing collisions.

### 3.4 If it is widened: exact impact

Proposed `u32 -> u64`:

- **Wire:** WELCOME 170 → 174 B (`session.rs:627`, `:941`); every sealed frame
  header 11 → 15 B, so a data frame `27 + body` → `31 + body`, PING/PONG
  27 → 31 B, and CONFIRM/ACK 60 → 68 B (4 B in the header plus 4 B in the
  digest, `session.rs:737`, `:1042`); AAD 10 → 14 B
  (`session.rs:1957-1963`); CONFIRM digest input 4 → 8 bytes of session id
  (`auth.rs:469-471`). HELLO unchanged.
- **Code/API:** `derive_session_id` return type (`auth.rs:441`), the `Session`
  field (`session.rs:283`), `session_id()` (`:479-481`), `session_ids()`
  (`:1539`), `is_established` (`:1543`), `seal`/`close` (`:1763`, `:1768`),
  `SessionTable`'s map key (`:1312`), every `(u32, SessionOutput)` tuple
  (`:1565-1602`), `aad_for` (`:1957`), and the golden id vector
  (`auth.rs:593`). Prologue's test only compares client and server ids
  (`prologue/tests/netplay_session_tests.rs:501-505`) and would compile
  unchanged.
- **Version:** the WELCOME and sealed-frame layouts change, so it needs a v5
  bump with the legacy-slot decision from §1.3.
- **Benefit:** `P_collision(64)` becomes 3.47e-18. That is a reliability
  improvement, not a security boundary: §3.3's attacker gains nothing from the
  extra 32 bits.

### 3.5 Recommendation: keep `u32`

Arguments, all from the code above:

1. The id is a routing label. Authentication is the AEAD key bound to T2, and
   the id is already inside the AAD. Widening it does not strengthen any check.
2. Collisions are handled safely by design: refused, incumbent preserved,
   client retries (§3.2). Against the shipped 64-session cap the rate is
   1.49e-8 per handshake; even at a million sessions it is 2.4e-4.
3. The cost is real: +4 B on every sealed frame forever, a wire break and a
   public API break.

**Revisit trigger:** if a deployment raises `max_sessions` above ~2^16
(collision 1.5e-5 per attempt), or if session ids ever become a *global*
namespace shared across servers/relays where an attacker can grind ids
cheaply. Neither is true today (`DEFAULT_MAX_SESSIONS = 64`,
`session.rs:1339`).

**Cheap hardening that needs no width change:** document `session_id` as a
routing label (not a credential) next to `session_id()` (`session.rs:480`), and
add a unit pin for the `0→1` mapping (it has no direct test today: the golden
vector picks a nonzero id, `auth.rs:593`, so a regression that let 0 through
would only surface as an admission refusal later, `session.rs:1703-1711`).
Factoring the map step out of the hash makes it testable without grinding a
SHA-256 prefix.

---

## 4. Acceptance pins a later implementation would carry

### 4.1 If client identity C is implemented (v5)

1. **Golden v5 vectors:** T0/T1/T2, session id, WELCOME signature message, both
   CONFIRM digests, client signature message, for fixed inputs. Any field or
   domain reorder breaks loudly (pattern: `auth.rs:566-606`).
2. **Allowlisted client establishes:** data round-trips; `client_identity_pk`
   is associated with the session on the server.
3. **Unlisted client:** no `Established`, no payload, no ACK, existing sessions
   untouched; the server table never holds the unverified session.
4. **Wrong client signature with valid AEAD:** reseal the CONFIRM in-test with
   the session key but a signature from another key → rejected before
   `Established`; symmetric check that a valid signature with a tampered
   digest is rejected.
5. **Cross-server replay:** a client signature captured on server S1 is
   rejected by S2 (T2 binds the server identity). This is the pin that
   distinguishes C from B and must fail if the signature message drops T2.
6. **Reflection:** client signature/domain cannot be accepted as a server
   signature or CONFIRM_ACK (role-labelled domains, `auth.rs:78-79`,
   `:465-471`).
7. **Identity is sealed:** the client public key does not appear in the HELLO
   or WELCOME bytes; assert by scanning the sent handshake messages before the
   CONFIRM.
8. **Policy semantics:** allowlist match accepted; non-match rejected; TOFU
   mismatch never overwrites (patterns: `session.rs:2749-2779`,
   `auth.rs:671-685`); a corrupt persisted entry fails closed
   (`auth.rs:341-349`); no `Ephemeral` path exists in the secure server
   constructor.
9. **Ephemeral interaction:** a client configured with `TrustPolicy::Ephemeral`
   does not send a long-term identity unless explicitly opted in.
10. **Downgrade:** a v4 HELLO/WELCOME is refused (or v4 is a documented legacy
    path with its cookie caveat); suite/version tamper tests stay green
    (pattern `session.rs:3703-3739`).
11. **Custody:** client identity follows the `Ed25519Identity` rules already
    pinned - clone cannot sign (`rustcrypto.rs:278-287`), `sign` is `None`
    after `forget_secret` (`:273-275`, tests `:605-616`), `Debug` never prints
    the secret (`:297-305`).

### 4.2 If the session id is widened (only if the §3.5 trigger fires)

Golden u64 id vector; WELCOME/sealed-frame length pins; AAD round-trip;
collision refusal and cap/eviction tests adapted to `u64`; routing by the
8-byte header; a compile-level pin that the public API changed (it is a breaking
change, so a changelog entry is part of the work).

### 4.3 Pins that must stay green whatever is decided

`duplicate_session_id_does_not_replace_the_established_session`
(`session.rs:2749`), `a_forged_session_id_is_rejected_even_with_a_valid_signature`
(`:3811`), the per-field WELCOME tamper table (`:3703-3739`), cross-session
sealed-frame rejection, replay/tamper rejection, table routing and cap
(`:2674-2747`) with the code's closed-only eviction (`:1719-1738`),
pinned/TOFU mismatch tests (`secure.rs:626-704`), and
the v4 golden vectors until a version bump replaces them.

---

## 5. Decisions required

| # | Decision | Recommendation | Consequence if deferred |
|---|---|---|---|
| I1 | Add client identity at all? | **No for v4**; yes only with a product feature and key custody | Netplay keeps a documented no-client-auth limit; do not describe `Established` as authenticated-client |
| I2 | Which extension? | **C** at v5; **B** if pre-DH refusal is required; **E** only for room-code/account joining | Without a choice, no wire field is designed |
| I3 | Server-side client trust | Allowlist first; TOFU closed-group only; no `Ephemeral`-as-auth | A client signature alone is not authorization |
| I4 | Client key custody | Platform settings/OS key store, decided with I1 | A per-run key is not an identity |
| S1 | Session-id width | **Keep `u32`** | No wire/API break |
| S2 | Revisit trigger | `max_sessions > 2^16` or a global id namespace | Recorded so the argument can be re-opened with evidence |

---

## 6. Implementation ownership (out of scope for this package)

If the Lead later routes an implementation, the files it owns are:

- `crates/net/src/auth.rs` — v5 transcript/digest, CONFIRM body extension,
  session-id width if S2 fires.
- `crates/net/src/session.rs` — HELLO/WELCOME/CONFIRM layout and parsing,
  policy checks, `SessionTable` keys/admission, tests.
- `crates/net/src/secure.rs` — new constructors and the server-side client
  trust type.
- `crates/net/src/crypto.rs` and `crates/net/src/rustcrypto.rs` — only if a new
  seam or persisted client identity is required.
- `crates/net/src/lib.rs` — exports.
- `crates/platform/src/settings.rs` — only if client identity or allowlists are
  persisted next to the existing server pins.
- `prologue/tests/netplay_session_tests.rs` (and any other public-API caller) —
  only if the public session API changes.
- `docs/design/net-authentication.md` §9 (D6/D8) and `docs/ROADMAP.md` — the
  decision record; the Lead owns the roadmap edit.
