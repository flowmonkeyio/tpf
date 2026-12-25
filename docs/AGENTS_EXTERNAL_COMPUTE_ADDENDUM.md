## External Compute Delegation Gate (3-Tier Cloud-VM Policy)

This section replaces any broad `EXTERNAL_COMPUTE_ONLY` delegation prose for `FormABrick` and reusable hardened v2 repositories.

Cloud-VM subagents are untrusted compute workers with no implicit access to the local Mac workspace, Hoplon sandbox, or TPF state store. All delegated work must be classified into exactly one tier before dispatch. If a task spans multiple tiers, split it or escalate it to Tier 1.

### Tier 1: Local Only on Mac

The following work must never be delegated to a cloud VM:

- Repository discovery, directory traversal, grep/search, and file I/O.
- Multi-file refactors or edits touching shared interfaces across files.
- 3D rotation math, frame transformations, and connector index math.
- LDraw `.dat` parsing/emission or C/Python verifier-coupled code.

Execution requirement:

- Must run locally on the Mac through Hoplon + TPF.
- Must pass `tools/tool_guard.py` (including `check_quarantine_store`, `check_binary_integrity`, and `check_a4_packet_text` where applicable).

### Tier 2: Staged `file_references` + Runnable In-VM Verifier

Delegation to a cloud VM is allowed for separable, self-contained compute modules ONLY when `Self` satisfies all four preconditions before dispatch:

1. **Staged inputs via `file_references`**: Attach exact read-only API stubs, exact fixture subsets, and a runnable minimal `python3` or `node` assertion script using `file_references`.
2. **Inline excerpt cap**: Keep inline prompt excerpts at `<= 150` lines total. Move anything larger into staged `file_references` or keep the task in Tier 1.
3. **`A4` negative-check logged**: Run `ops_guard_check.check_a4_packet_text()` on the outgoing brief and log an explicit negative check confirming `0` matches for quarantined paths and symbols (`brickbuilder-ai`, `bild-fg-01`, `models.zip`).
4. **No secret or live-state leakage**: Never stage `.tpf-quarantine-domain` stores, credentials, or unredacted local paths outside the staged subset.

### Tier 3: Plain-Text Briefs

Delegation via plain-text briefs (without staged code fixtures) is allowed ONLY for:

- Independent adversarial reviews.
- Architectural audits and failure-mode analyses.
- External research and standards lookups.

Hard boundary:

- Tier 3 outputs must emit zero exact-index or geometry code. Any exact index, rotation matrix, connector mapping, or LDraw primitive claim from Tier 3 is unverified until confirmed locally in Tier 1.

### Mandatory Fail-Closed Mandate

Workers in Tier 2 and Tier 3 must fail closed whenever required ground truth is missing, ambiguous, or contradictory.

- Return `MISSING_GROUND_TRUTH: <exact item>` and stop work on the affected path.
- Do NOT invent pseudo-APIs or undocumented helper signatures.
- Do NOT guess rotated 3D indices, stud coordinates, or connector orientations.
- Do NOT substitute curve surrogates (for example, `t ** k`) or synthetic approximations for missing real logic or fixtures.

### Mandatory Untrusted Return Schema

Every Tier 2 cloud-VM return payload is treated as untrusted input and must include:

1. **Patch or data payload**: Exact unified diff or structured JSON output.
2. **In-VM verifier record**: Exact verifier command executed, exit code, and runtime version (`python3 --version` or `node --version`).
3. **`ASSUMED_SYMBOLS_AND_INDICES`**: Explicit list of every assumed symbol, constant, API signature, or index used (write `NONE` if zero assumptions were made).

Returns missing any required field are rejected without merging.

### Local Acceptance Gate

No cloud-VM output may be committed directly to the repository.

- `Self` must inspect the diff/JSON against the `ASSUMED_SYMBOLS_AND_INDICES` list and verify zero `A4`-quarantined strings were introduced.
- `Self` must run the real local repository verifier through TPF on the Mac and confirm a passing exit code before committing.
- Failed local verification invalidates the cloud-VM return; re-run locally in Tier 1 or restage exact missing fixtures under Tier 2.
