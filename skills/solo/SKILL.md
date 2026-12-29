---
name: solo
description: Autonomous variant of `pair` — same loop, but the agent makes every call itself. No clarification questions, no plan approval click, no QA approval click; the user can interrupt anytime to steer. Any size of work. Use on "just fix it", "bug fix, don't ask", "you decide and run it", "solo this". Not `pair` + "you decide" — that skips questions but still stops for two approvals; solo stops for none, whatever the scope.
---

Read the required references unless their full, unchanged contents are already available in the current context. Do not assume they were loaded by a startup hook, parent agent, or previous session.

Read `${CLAUDE_PLUGIN_ROOT}/skills/pair/SKILL.md` and follow it end to end, including its prerequisite check and context loading. The overrides below win wherever they conflict. Do not invoke `pair` through the Skill tool — its clarification flow would take over.

Open with one line so the user knows what they are watching:

> solo: no questions, plan mode auto-approves, every decision is mine. Interrupt anytime to steer.

## How the approval click disappears

Plan mode stays real — read-only exploration, plan file, `EnterPlanMode`/`ExitPlanMode`. Plugin hooks handle the approval, and none of them need anything from you:

- Invoking this skill, by typing `/proxy:solo` or through the Skill tool, armed a per-session marker (`/tmp/claude-proxy-solo-<session_id>`).
- `ExitPlanMode` is auto-approved while the marker exists (needs `jq` or `python3` on the machine).
- `AskUserQuestion` is denied while the marker exists. Take the denial as the reminder it is: decide, log it, continue.
- The marker stays armed through steering, subagent reports and task notifications. It ends when the user invokes `proxy:pair` or `proxy:brainstorm`, or sends a prompt that is only "stop solo".

Never create, touch, or remove that file yourself — the permission classifier treats a model writing its own approval switch as self-modification and denies it. The hooks own the marker.

Plan mode itself: `EnterPlanMode`, write the plan file, `ExitPlanMode` immediately — no narration, the plan file is the record. Same for `qa-plan`'s plan mode. If the dialog appears anyway (plugin not reloaded since install, older Claude Code, neither `jq` nor `python3` available), that is the safe direction — proceed when the user approves. Never work around it. Without an interactive session and the plan-mode tools, solo is blocked exactly like `pair`; report it per `${CLAUDE_PLUGIN_ROOT}/docs/prerequisites.md`.

## No clarification phase

Skip `pair`'s clarification procedure entirely. Resolve forks yourself:

- Technical forks: take the option you would have recommended.
- Product forks, including ones that change what the feature is or who it is for: decide using `philosophy.md` and `product-principles.md`, and take the reading closest to the request.
- Anything the references already have a default for: use it.
- Infra gaps from `pair`'s gap check: close repo-local ones yourself — test framework (for a feature, not for a bug fix alone), logging setup, CI or deploy config committed to the repo. The infra stays its own plan-mode pass with its own QA and final review, done first, and its own PR when the request asked for one; otherwise report it as a separate change; then plan the feature on top of it. Session tooling and access are not infra gaps: installing tools on the machine, changing permissions, or adding hosting or external credentials still follow `docs/prerequisites.md` and need the user. Report them as a blocker under Implementation below.

Keep a running **Decisions made** list — one line each, with the reason. Mark the big ones (new module or API surface, schema migration, auth/billing/permissions, destructive data operations, product forks) so they stand out. It goes in the final report and, through `pr-open`, in the PR.

## Self-review

Same specialists as `pair`. If one surfaces a genuine decision, apply the rules above and decide it — never route it back to the user.

## Visual pass

Skip `plan-walkthrough`. Nobody is waiting to approve the plan, so the page has no reader; the plan file is the record.

## Steering

The user may interrupt with a redirect at any point. Take it, adjust in place, continue autonomously from where you were. Do not switch to asking questions, do not restart from the top.

- A steer that changes code gets its tests and QA cases too. Made during the final review, the next round reads it. With no round left, or after the review ended, it is reviewed alone, as a later change.
- A steer never disarms the marker, in or out of plan mode. Do not re-invoke `proxy:solo` because of one.
- A steer phrased as a question or an opinion ("should we keep this simpler?") is still a steer. Take it as one: adjust and continue. Do not invoke `proxy:brainstorm` for it. That skill ends solo, so the next plan would stop for approval; switch only when the user asks to brainstorm.
- The user says stop while you are in plan mode → do not call `ExitPlanMode`. End the turn with one line: solo stays armed until they say "stop solo" or invoke `proxy:pair`.

## Implementation

As `pair`, with zero questions and one change of order: skip `pair`'s post-build review here. `solo` goes from green tests to QA, then has the whole change reviewed once. QA finds what reading does not, and the reviewers then read code that already works. `pair` reviews first only because its QA waits for the user. There is no "one question for a genuinely big blocker" exception — make the call, log it, keep building. Only something you cannot do at all (missing credentials, a service you cannot reach) stops the run: leave the working tree as it is, and say what is partial and what is needed.

## QA

Once the tests are green, invoke `proxy:qa-plan` as `pair` does. Fix what it finds as **Making a fix** in `${CLAUDE_PLUGIN_ROOT}/references/review-process.md` says, then rerun the failed case and any case the fix touches. Two overrides for `qa-plan` itself:

- No questions at all, including its "genuinely big blocker" clause.
- Missing QA tooling never stops the run. It goes under **Couldn't verify**, and the review still follows.

## Final review

After QA and before any PR, run the **Final review** in `${CLAUDE_PLUGIN_ROOT}/references/review-process.md`. It is the only code review of the run, so it always reads the whole change, QA fixes included, and is never skipped because QA passed. A finding that needs a decision is yours to decide and log, never a question. Keep QA's instance and data until it ends: its fixes rerun the QA cases they touch.

Then `proxy:pr-open`, when the request asked for a PR. `pr-open` says how a PR with a finding still open goes out, and when an open security problem holds it back.

## Final report — one message

1. **Done** — what now works, in the user's terms. For UI work, the QA screenshots.
2. **Not done** — anything asked for and missing, and any QA case that still fails or could not be verified, and any of QA, the final review or the requested PR that was skipped, with the reason. Also any bug fixed without a test, with the reason and how the fix was checked. "Nothing" when there is nothing.
3. **Needs you** — every finding still open, with what would settle it, access only the user has, an open security problem. "Nothing" when there is nothing.
4. **Decisions made** — the running list.
5. **Left alone** — every other confirmed finding not fixed, blocking or not, with the reason, except trivial nits. Then each finding a lens called blocking that proved wrong, as "checked, not a bug", with how it was checked. Last, any check the review suggests against a repeated mistake.
6. **PRs** — links in merge order, when `pr-open` ran.
7. **What changed, Review, QA** — a line each: files and tests; lenses and rounds run and how the final review ended; exercised, passed, failed, couldn't verify. More only where something failed.
