# Local Coder Learning Log

Canonical DB: `~/.local-coder/learning.db` (schema v3)
Scoped policy: `supervised-experimental-0.10` (`profile='SUPERVISED'`, workspace containing `localdictate`, `complexity='low'`, `wilson_lower >= 0.10`; global policy `0.50` unchanged).
Final Consolidation Packet: `lp-20261207T162804-4f595b2d` ([learning-review-packet-snapshot.json](learning-review-packet-snapshot.json), [learning-db-summary.json](learning-db-summary.json)).

## Quantitative Final Snapshot (Episodes 571–620)

- **Total LocalDictate episodes:** `50` (`min_id=571`, `max_id=620`)
- **By Outcome:**
  - `verified_success`: `9` (distinct verified assignments: `9` — `LD-AUD-001`, `LD-AUD-002`, `LD-AUD-004`, `LD-STA-001`, `LD-TXT-001`, `LD-TXT-004`, `LD-TXT-005`, `LD-TXT-008`, `LD-TXT-009`)
  - `verification_failed`: `19`
  - `model_failure`: `2`
  - `resource_blocked`: `18` (`11` `EXPERIMENTAL` + `7` `DEFER`)
  - `infrastructure_error`: `1`
  - `declined`: `1`
- **Feedback Coverage & Operational Separation:**
  - Completed coding executions (`9 + 19 + 2 = 30`): **`30/30` (`100.0%`)** (`9 ACCEPTED_UNCHANGED`, `21 REJECTED`).
  - Operational failures (`resource_blocked`, `defer`, `infrastructure_error`, `declined`): **`0` `REJECTED` entries** (`18` `NONE` / `null`, `2` `FEEDBACK_UNAVAILABLE` on ep `574` and ep `582`).
- **Baseline Protection:** Historical `lfm3:latest` rows preserved intact (`165` episodes).

## Hypothesis Evaluation (H1–H5)

- **H1 (Right-sized decomposition increases first-attempt verification and lowers tokens):** **SUPPORTED.**
  - `1`-function targets (`LD-AUD-001`, `LD-TXT-005`) and <=`4`-function positively anchored files (`LD-AUD-002`, `LD-AUD-004`, `LD-STA-001`, `LD-TXT-001`, `LD-TXT-004`, `LD-TXT-008`, `LD-TXT-009`) yielded all `9` verified patches (`6` first-attempt successes total in `function_implementation`).
  - Conversely, `LD-AUD-007` (the 5th function added to `audio/buffer.py`) failed twice with `MODEL_FAILURE` (`candidate_extraction`, ~`289` output token ceiling), empirically confirming backlog **H-09** (localized symbol editing needed instead of `direct-whole-file`).
- **H2 (Contract precision — explicit positive anchors, no stub traps, no negative priming):** **SUPPORTED.**
  - `raise NotImplementedError` and `return False` stubs acted as echo traps (`LD-CFG-001`, `LD-CFG-002`). Switching to `pass` stubs with explicit `"Keep <existing> intact. In <fn>, replace 'pass' with: <positive code>"` eliminated echo failures on `LD-AUD-004`, `LD-TXT-001`, `LD-TXT-004`, `LD-TXT-008`, and `LD-TXT-009`.
  - Negative instructions (`"Do NOT use text.replace('  ', ' ')"` in `LD-TXT-002`) primed the `0.5B` model to emit the forbidden expression.
- **H3 (Diagnostic feedback & scoped contract revision raise recovery rates):** **SUPPORTED (domain-dependent).**
  - When failure stemmed from ambiguous specification or stub structure (`LD-STA-001` ep `597` `8/8`, `LD-AUD-004` ep `599` `4/4`), a single positive contract revision converted `VERIFICATION_FAILED` into `VERIFIED_SUCCESS` integrated unchanged.
  - When failure stemmed from Python semantic subtleties (`bool` subclass of `int` in `validate_*`), contract revision did not overcome the model's weight prior (confirming a real capability boundary).
- **H4 (Memory-aware scheduling prevents `RESOURCE_BLOCKED` churn):** **SUPPORTED.**
  - Root-caused `scheduling.probe('qwen2.5-coder:0.5b')` spawning two `powershell.exe` processes + `wsl -d Ubuntu -- free -b`, dropping host RAM by `0.683 GiB` (`1.895 -> 1.212 GiB`) right before the `1.5 GiB` admission check. Adding `lightweight=True` to `select_mode()` cut probe RAM delta from **`0.683 GiB` -> `0.023 GiB`** (`102/102` targeted tests and `246 passed` full suite) while keeping the `1.5 GiB` RAM guard intact. Periodic `wsl --shutdown` between idle WSL cycles also restored host free RAM above `3.0 GiB`.
- **H5 (Empirical capability progression inside guarded envelope):** **SUPPORTED (with mapped boundaries).**
  - `qwen2.5-coder:0.5b` (`function_implementation`, `python`) progressed from baseline `n=8, successes=3, wilson_lower=0.1368 (moderate)` to **`n=23, successes=12, wilson_lower=0.3296, wilson_upper=0.7076 (strong), median_exec=8.1155 s, acceptance_rate=0.6471`**, including Level 2 finite-state transition logic (`LD-STA-001` `8/8` on ep `597`).
  - `configuration` (`python`) remained `n=4, successes=0, wilson_lower=0.0 (sparse)` due to early pre-fix `RESOURCE_BLOCKED` churn and `bool`-vs-`int` validation failures.

## Reusable Contract Templates & Failure Patterns

### Verified Positive Anchor Template (`direct-whole-file`, <=4 short functions)
```text
Goal: Implement <function_name>(<signature>) in <module_path>.
Existing file uses `pass` stubs in <function_name>; keep all other functions verbatim.
Instructions:
1. No new imports unless listed explicitly.
2. In <function_name>, replace `pass` with:
   <exact 1-4 line Python implementation>
Verification: pytest tests/<suite>.py::test_<fn>
```

### Observed Failure Anti-Patterns
1. `raise NotImplementedError` / `return False` stubs -> model copies stub body verbatim (`0.5B` `temperature=0`).
2. Negative constraints (`"Do NOT call str.replace"`) -> model attends to the mentioned call and emits it (`LD-TXT-002`).
3. >4 functions in a `direct-whole-file` target -> output hits token ceiling (~289 tokens) and truncates trailing function (`LD-AUD-007`, H-09).
4. Python `isinstance(True, int) == True` trap in `0.5B` validators -> use `type(x) is int` in primary fallback whenever strict `bool` exclusion is security/correctness-critical.

## Proposed Lessons & Open Backlog (Honest Accounting)

> **IMPORTANT (Backlog H-16):** The items below are **PROPOSED LESSONS ONLY**. `learn_review.py` already defines `request_learning_review`, `submit_learning_review`, `validate_lesson`, `promote_lesson`, and `retract_lesson`, while `gateway.learning_review()` still looks for `run_review`/`review`/`main` (plus CLI wiring) — so `lessons`, `skills`, `packets`, and `reviews` remain at `0` rows in `learning.db` and **no proposed lessons are claimed promoted**.

- **PL-1 (Positive Anchor Contracts):** Use `pass` stubs + positive replacement instructions; ban `NotImplementedError` stubs and negative prohibitions in `0.5B` prompts.
- **PL-2 (File-Size Envelope):** Cap `direct-whole-file` delegation targets at <=4 short functions (~25–30 lines) until localized symbol patching (`H-09`) lands.
- **PL-3 (Empirical `bool`-in-`int` Capability Boundary):** Route strict `type(x) is int` / `bool`-excluding numeric validators directly to higher-tier models or primary architect until stronger local models are benchmarked.
- **Open Local-Coder Backlog Items Confirmed During LocalDictate:**
  - **H-09:** Localized symbol/block patching to eliminate whole-file regeneration limits on >=5-function files (`LD-AUD-007`).
  - **H-16:** Wire `gateway.learning_review()` and CLI commands to `learn_review.py`'s existing review/validation/promotion functions.
