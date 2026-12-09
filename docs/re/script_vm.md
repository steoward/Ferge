# GTA5 script VM — static investigation of `GTA5.exe`

Read-only explorer report. No game files, no `.rea-analysis/` files, and no
source files were modified. The only file written is this report.

## Target identity

| Item | Value |
|---|---|
| Path supplied by user | `D:\Games\Grand Theft Auto V\GTA5.exe` |
| File size | 54,386,152 bytes |
| SHA-256 | `bcb728432e0c15af3d77bf322f52d57236e6920f4d04a914e344741aa5a31f69` |
| PE version resource | Product/File version `1.0.3411.0` (Rockstar Games) |
| Architecture | PE x86-64, image base `0x140000000`, entry RVA `0x185d160` |

The SHA-256 above was reproduced locally three ways: the supplied
`.rea-analysis/gta5_overview.json`, the REA `open_binary` result in this
session, and a direct local hash of the file. All three agree.

## Method and evidence base

Sources used, in order of authority:

1. **REA snapshot** `.rea-analysis/gta5.snapshot` (2,194,630 bytes).
   Local inspection shows it contains exactly two retained Evidence records
   and zero primitive query entries:
   - `ev_ddffb22f5daf16644852ffe872ce6a5759ce7e4bf90bdab5c13e81cac759c106`
     — operation `binary_overview`, confidence `derived`, 13 segments,
     93,768 procedures, 19,816 strings. Identical to `gta5_overview.json`.
   - `ev_404523e5a9c52359bf743db7d06ef271a4db5bb0206c1a8fc87937cdfb3316a1`
     — operation `search_strings` (`.*`, case-insensitive), confidence
     `observed`, authority `shipped-artifact`, 19,816 address/value string
     records. Identical to `gta5_strings.json`.
   REA limitation carried by that record (paraphrased): only Ghidra-defined
   string data is observed; packed or undefined bytes may be absent, so an
   empty search does not prove text is absent from the artifact.
2. **Live REA MCP in this session.** `open_binary` succeeded (path, `pe`,
   x86_64, SHA-256 as above). Three subsequent provider queries —
   `binary_overview`, `search_strings` for `scrThread`, and `xrefs` to a
   script-thread diagnostic string — each failed with
   `provider_timeout` after 330 s. No pseudocode was obtained. The REA
   session was closed afterwards without writing a snapshot.
3. **Local read-only PE/string scans** (Python + `pefile`, run 2026-12-09
   against the file above; no writes). These are analyst observations, not
   REA Evidence records, and are labelled as such below.

**Critical limitation:** the executable code sections are packed/encrypted
on disk (see Observations §1). Static decompilation of the file bytes
therefore cannot reveal the VM interpreter, opcode handlers, or native
dispatch in this pass. Findings about threads/programs below rest on the
plaintext string inventory and plaintext PE structures, and are
correspondingly partial. Anything beyond that is marked as inference.

Strings are paraphrased in this report; only short identifiers (class,
function, store, and archive names) and format-field types are reproduced.

## Observations

### 1. PE layout and packing (local scan; overview corroborates segments)

Evidence: `ev_ddffb22f…` (segments/counts); local `pefile` scan (entropy,
raw-vs-virtual sizes, `.pdata` parse).

- 11 sections. Two executable `.text` sections:
  `0x140001000`–`0x141a15200` (27,345,408 bytes) and
  `0x143225000`–`0x1444bc400` (19,493,888 bytes). Both have Shannon entropy
  ≈ 8.0 in every sampled 64 KiB window (min ≥ 7.986) — i.e. ciphertext-like,
  not plain x86 code. A RIP-relative LEA scan of both sections found only
  346 + 144 candidate patterns total and zero that resolve to any script
  anchor string, consistent with encrypted code bytes rather than a
  scanner fault (the same scan does find patterns in principle; there is
  simply no plaintext code to find).
- `.rdata` (`0x141a18000`, 3,611,136 bytes, entropy ≈ 5.3) is plaintext and
  holds all 19,816 inventoried strings, including every script anchor
  below.
- `.data` virtual size is 19,777,672 bytes but only 2,105,344 bytes are
  present raw — most of it is zero-fill/BSS-like space in the file image.
- `.pdata` contains 91,221 twelve-byte entries; 91,171 have begin
  addresses inside the first `.text` range. REA's derived procedure count
  is 93,768. Both counts describe the packed image's metadata, not
  verified plaintext functions.
- No direct pointer constants (64-bit VA or 32-bit RVA) to any of nine
  tested script anchor strings exist in the raw `.rdata`/`.data` bytes
  (local scan). Registration structures that reference those names are
  therefore built at runtime from code, not stored as plaintext pointers.

### 2. String census around the VM (snapshot string Evidence)

Evidence: `ev_404523e5…` (19,816 records). Counts are substring matches
over that inventory unless stated.

| Anchor | Hits |
|---|---|
| `scrThread` | 5 |
| `scrProgram` | 0 |
| `opcode` (any case) | 0 |
| `bytecode`, `interpreter`/`virtual machine` | 0 |
| `CGameScriptHandler` family | 3 |
| `StreamedScripts` | 1 |
| `stacktrace`/`callstack` variants | 1 diagnostic (below) |
| `static variable` phrasing | 1 diagnostic (below) |

There is no opcode vocabulary, no native-command vocabulary, and no
`scrProgram` identifier anywhere in the defined-string inventory. The
script-related strings that do exist cluster into three groups (§3–§5).

### 3. Thread diagnostics cluster — `.rdata` `0x141a2cd10`–`0x141a2cdc0`

Evidence: `ev_404523e5…`. A contiguous block of debug-dump format strings
supports a "script thread info" section in a larger debug-info dump
(neighbouring sections cover entities, pools, Scaleform, network events):

- A count line printing an active-thread count and a maximum
  (`%d / %d`, at `0x141a2cd40`). The numeric maximum is a runtime value;
  no constant appears in the string.
- A per-thread line printing, at `0x141a2cd68`: thread name (`%s`),
  program counter (`PC=` with `%d`), a handler pointer (`0x%p`), and a
  state integer (`%d`).
- A stack-trace heading (`0x141a2cda0`) and a "no active thread" line
  (`0x141a2cdc0`).

### 4. Thread reset / stack-trace cluster — `.rdata` `0x141be73d8`–`0x141be7538`

Evidence: `ev_404523e5…`. A second, separate cluster of diagnostics,
all prefixed as belonging to a thread "Reset" path plus trace formatting:

- Validation failures for: an invalid program identifier
  (`0x141be73d8`); an argument-size mismatch between calling code
  (`%u`) and what the script expects (`%u`) (`0x141be7400`); and too many
  static variables for a named program, expressed as a comparison of two
  integers (`%d > %d`) against a required stack size (`0x141be7450`).
- Trace lines identifying a thread by index (`Thr(%d)`), its program by
  a 32-bit hex identifier (`0x%08x`) and name (`%s`), optionally a script
  name plus numeric script index (`scr: %s(%u)`), and a trailing
  tick/time field (`[t:%u]`) (`0x141be74a8`, `0x141be74e0`).
- Call-stack frame formatting combining a function/name string, an
  offset (`+%d`), an optional bracketed qualifier, and `(pc = %d)`
  (`0x141be7508`, `0x141be7520`).
- A self-termination message naming a `scrThread` kill operation
  (`0x141be7538`).
- A minor corroborating field name, `programCounter`, appears among
  network-session JSON/telemetry keys next to `scriptHash`
  (`0x141b80c80`); weak evidence only.

### 5. Handler, pool, store, and archive identifiers

Evidence: `ev_404523e5…`. Short identifiers only:

- Pool-name block adjacent to a pool-info dump heading
  (`0x141a2c1e8`): `CScriptEntityExtension` (`0x141a2c210`),
  `CGameScriptHandler` (`0x141a2c228`), `CGameScriptHandlerNetComponent`
  (`0x141a2c240`), `CGameScriptHandlerNetwork` (`0x141a2c260`), and
  `CGameScriptResource` (`0x141a2c280`).
- Asset-store name block: `StreamedScripts` (`0x141a2c310`) listed among
  named stores; a second store identifier, `ScriptStore`
  (`0x141af2aa0`), appears in a different (network/session) string block.
- Script archives by filename: `script.rpf` (`0x141ade700`),
  `script_install.rpf` and `script_release.rpf` (classified inventory),
  a platform path for the main level script archive
  (`0x141b7f2c0`), and background-script archives under a `bgscripts/`
  prefix (`0x141a9dd50`–`0x141a9ddc0`).
- A large amount of additional "script" vocabulary concerns the
  networked script-session layer (host token, participant/slot ids,
  entity reservations, join/leave and migration messages around
  `0x141af2b08`–`0x141bf1740`, and rejection diagnostics such as
  "no handler for this script" at `0x141be7e88`). This is handler/network
  plumbing, not VM-core evidence. The keyword-classified bucket in
  `classified.txt` (`### script`, 420 matches) is mostly this network
  layer plus unrelated OS-thread API names and is not used as VM evidence.

### 6. Negative results (bounded)

- `maxthreads` (`0x141bb77f8`) sits among job-scheduler/affinity strings
  (neighbouring `disableHyperthreading`, processor-information APIs) —
  it is not a script-thread limit (local adjacency check).
- No string in the inventory states a numeric maximum thread count or
  stack size; both would be runtime values behind `%d`/`%u` fields.
- `classified.txt` corroborates the census counts above and adds nothing
  script-VM-specific beyond §5 and the OS-thread noise noted there.

## Inferences (not observations)

Confidence here is analyst inference from the observations above; none of
this was observed executing, and none of it is in the packed code bytes.

1. **Thread record (medium confidence).** A script thread carries at
   least: a name, an integer program counter (`PC=%d` — consistent with
   an index/offset into a program's code array rather than a host
   pointer), a pointer to a handler object, and an integer state. A
   stack trace can be produced for a thread, which implies return/call
   information is recoverable from its stack plus program metadata.
2. **Stack sizing includes program statics (medium confidence).** The
   reset-time check comparing a program's static-variable count against
   a stack capacity ("need bigger stack", §4) suggests a thread's stack
   allocation must accommodate the program's static variables — i.e.
   statics are not purely program-global storage checked independently
   of the thread stack. The exact layout (statics at stack base vs.
   reserved region) cannot be determined from strings.
3. **Entry protocol (low–medium confidence).** Thread reset/start
   validates three things: program identifier, caller-vs-script argument
   size, and static-count-vs-stack fit. The argument check wording
   ("calling code" vs "script expects") suggests native/host code
   launching a script thread supplies an argument block whose size the
   script's entry point declares.
4. **Program identity and loading (medium confidence).** Programs are
   identified by a 32-bit hex id plus a name, and are associated with a
   named script and numeric script index in traces. Script content is
   streamed from RPF archives (§5) through a streamed-scripts store,
   with pool-allocated handler/resource objects (`CGameScriptHandler`
   family, `CGameScriptResource`). Code size, static-pool size, and
   global-pool layout are **not** observable in this evidence.
5. **Opcode dispatch and natives (unresolved).** No handler table, opcode
   names, or native-registration strings exist in the plaintext
   inventory, and the interpreter code is packed (§1). How opcodes
   dispatch (switch, table, threaded code) and how natives are
   registered/looked up (hash, name, index) cannot be established from
   this artifact statically. Any of the usual designs remain possible;
   this report does not guess between them.
6. **Limits (unresolved).** Maximum concurrent threads exists as a
   runtime value (active/max count, §3) and stack capacity is checked at
   reset (§4), but neither numeric limit is present in the available
   evidence.

## Mission checklist

| Question | Status |
|---|---|
| Program storage (code size, static/global pools) | Partial — identity, streaming source, and statics-vs-stack check only; sizes/layout unresolved |
| Thread PC/stack/state | Partial — PC, handler pointer, state, name, and stack trace existence observed via diagnostics; struct layout unresolved |
| Opcode dispatch / handler table | Unresolved — packed code, no plaintext table or vocabulary |
| Native registration/lookup | Unresolved — no plaintext evidence |
| Limits (max threads, stack size) | Unresolved — runtime-filled fields only; `maxthreads` string is unrelated |

## What would be needed next (out of scope here)

The interpreter, handler table, and native registry live in code that is
encrypted in the file (§1). Resolving the open items requires evidence
from an unpacked/runtime image or equivalent runtime observation, which
was excluded by the read-only static scope of this task. A live REA/Ghidra
session on the packed file would not change that conclusion — even if the
provider timeouts in §Method were resolved, decompilation would operate
on ciphertext. The retained snapshot records cited above
(`ev_ddffb22f…`, `ev_404523e5…`) remain reusable for the string-level
facts in §2–§5.
