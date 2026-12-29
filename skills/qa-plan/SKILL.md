---
name: qa-plan
description: Researches what's actually available to test with, drafts a live QA plan for what was just built, gets approval via plan mode, then executes it live in this conversation. Use after implementation finishes, or whenever a feature needs live verification beyond unit tests.
---

Read the required references unless their full, unchanged contents are already available in the current context. Do not assume they were loaded by a startup hook, parent agent, or previous session.

Runs in the main session, same shape as `pair`: research → draft → approve (real plan mode) → execute. The reason QA scope gets its own approval step rather than being folded into implementation: it's its own decision worth a quick look, not something to blindly execute right after building.

Read `${CLAUDE_PLUGIN_ROOT}/docs/prerequisites.md` and check its **Planning and implementation** requirements. Artifact publishing is not a prerequisite for QA.

## Research first — before drafting anything

Read `${CLAUDE_PLUGIN_ROOT}/references/philosophy.md` and `${CLAUDE_PLUGIN_ROOT}/references/architecture-principles.md`. Then actually investigate what's available to test with — don't assume:

- Can you start your own instance of what was built (local server, dev app), with its own data? Check, don't guess.
- What's curl-able — real endpoints, real payloads.
- Is browser automation already set up (check for a `run`-style skill or existing tooling)?
- What logs exist to watch while exercising the feature?
- For a library or CLI, can the existing runtime exercise its public entry points with representative inputs? For copy/config changes, what existing viewer, parser, or inspection tools can verify the result?

Match QA to the change's actual interface. A missing server or UI narrows the scope; it does not waive QA planning. Keep small changes small, and name any behavior that available tools cannot verify.

**Same hard constraint as the execution step below: only plan around tools that already exist.** Don't propose a QA plan that needs something to be installed first (a browser driver, a new client) — if the tooling genuinely isn't there, that's an infra gap, flag it the same way `pair`'s infra-gap-check does, don't paper over it with a plan that can't actually execute.

## Draft the plan

A QA plan is concrete, not aspirational — each item is a specific action with an expected outcome:

- "POST /api/foo with {x, y} → expect 200, {z}" not "test the API."
- "Click through signup flow with valid input → expect redirect to dashboard" not "test signup."
- "Call the exported filter with a mixed-case query → expect the matching items in their original order."
- "Inspect the README heading → expect the approved wording and the surrounding content unchanged."

Cover what unit tests miss, as far as the change reaches it:

- **Layout:** a change to how a screen is laid out gets a screenshot at phone, tablet and laptop width. Look at each one for overflow, clipping, overlap and controls that cannot be reached. A smaller UI edit needs only the screen it touches.
- **State that should last:** reload the page and restart the app. Where the change touches something that can be renamed or deleted, do both and check what depended on it.

**Only throwaway data, on an instance QA started.** Never the user's real data, running app or accounts, and stop or restart only what QA started. Stop it and remove its data once no later step needs them; `solo` still needs them in its final review. No safe copy → **Couldn't verify**.

Plain, short, no ceremony — matches how every other plan in this pipeline gets written. Pull from what was actually implemented (the plan/diff/summary from the build that just happened) so the QA plan tests the real feature, not a guess at what it might do.

## Enter plan mode

Call `EnterPlanMode` with the draft. Support the same live iteration as `pair` — let the user redirect, add cases, or cut ones that don't matter.

## On approval — execute directly, right here

Once approved, exercise the implementation immediately in this conversation — don't ask again, that's what approving means.

- Hit the instance's real endpoints with curl (or whatever HTTP client is already set up in the project) — real requests, real responses, not mocked.
- If browser automation is already available, drive the UI through the actual flow: click, fill, submit, observe the result.
- For a library or CLI, exercise real public entry points through the existing runtime. For copy/config, use the available viewer, parser, or inspection tools and report exactly what that verifies.
- Save the screenshots where the user can open them, with nobody's personal data in view.
- Check logs while doing this — confirm they actually fire and are useful, not just present.
- **Same hard constraint as anywhere else in this plugin: only use tools already available.** Never install a browser driver, a new HTTP client, or anything else to make something testable. If something needed genuinely isn't there, that's an infra gap — report it, don't route around it.
- **Stay unblocked through to the end**, same rule as `pair`'s implementation phase — don't ask the user questions mid-QA unless something is a genuinely big blocker.

## Report

1. **Exercised** — what was actually run/clicked/hit, one line each, with real inputs and real observed outputs, and the screenshots taken.
2. **Passed** — behavior confirmed working as expected, live.
3. **Failed** — behavior that didn't match expectations, with the actual output/error observed.
4. **Couldn't verify** — anything that couldn't be exercised live and why (missing tooling, no instance QA could start safely, etc.) — name these, don't silently skip them.
