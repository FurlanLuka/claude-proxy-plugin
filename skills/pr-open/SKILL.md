---
name: pr-open
description: Opens pull requests for finished work, one per repo touched, with a description checked against the code, the right target, and sibling PRs linked in rollout order. Use when asked to open, create or put up a PR, or at the end of `pair` or `solo` when the request asked for one. Not for reviewing a PR (`pr-review`) or working an open one (`pr-check`).
---

Runs in the main session. Invoking this skill is the go-ahead to commit the work, push its branch and open the PR. It is not a go-ahead to merge, to mark a draft ready, or to post anywhere else.

Read `${CLAUDE_PLUGIN_ROOT}/docs/prerequisites.md` and check its **PR open and PR check** requirements.

## 1. Find the work

- List every repo the work touched, from the build that just ran or from the working tree. One PR per repo, not one per stage.
- Never open a PR from the default branch: branch first, following the repo's naming.
- Commit only what belongs to the work. Do not sweep in untracked or unrelated files; name anything left behind.

## 2. Follow the repo's way

Before anything else, read what the repo already says about PRs: its own PR skill under `.claude/skills/`, its PR template, CONTRIBUTING, CLAUDE.md. Target branch, title format, labels, draft policy, required sections and preview setup come from there. A repo PR skill does the opening; this skill supplies the checks around it. The defaults below apply only where the repo is silent.

## 3. Make sure it is ready

In this order, because each step can change the code the next one vouches for:

1. **Merges into the target as it is now.** Fetch the target and check the merge. Resolve conflicts the repo's way before anything else.
2. **Reviewed at this revision.** Work that came straight out of `pair` or `solo` in this session, with nothing changed since, already is, even when its final review ended with open findings: do not start that review again. Anything else goes through `${CLAUDE_PLUGIN_ROOT}/references/review-process.md` first, with its fix loop. A conflict resolution is a change: it goes through the lenses that apply to it, on its own. A PR is not where blocking findings get discovered.
3. **Green locally, at the revision being pushed.** Run the checks CI will run, where the repo makes that possible, after the last edit.

4. **Still merges, at the head being pushed.** A review fix can touch a line the target also changed, and the target can move while you work. Immediately before pushing, fetch the target again and check the final head against it. If the target moved and still merges cleanly, no review is needed: rerun the checks, on the merged result where the repo makes that possible. If it conflicts, resolve it and take the resolution back through steps 2 and 3, once. If that review finds something blocking, or the target conflicts again, stop before pushing and report.

Nothing is pushed on evidence gathered for an earlier revision. If step 1, 3 or 4 changes the code, that change goes back through step 2 on its own, then every later step runs again, and step 4 is always the last thing before the push.

## 4. Target and stacks

- Target what the repo's policy says. Stacked work targets its immediate base.
- A PR carries only its own change. If a sibling's commits show up in the diff, the base is wrong; fix the base.
- In a stack or a multi-repo change, every description lists the whole set in merge order.

## 5. Write the description from the diff

Write it from the code at the head commit, not from memory of the plan.

- **What and why**, in the user's terms.
- **How it works**, briefly. Link the plan walkthrough page only after checking it against the final change: if the design moved, update the page per `walkthrough-principles.md` or leave the link out. A page showing a design that did not ship is worse than no page.
- **How it was verified**: tests added, what QA exercised, and what could not be verified. Take this from the QA report; do not upgrade it.
- **Rollout**: flags, order across repos, what older clients do — from the plan's integration map.
- **Decisions and known issues**, as described below.
- **Links**: the ticket if one exists, and the sibling PRs.

### Decisions and known issues

Always this title, as its own heading, because later reviewers look for it: `pr-review` and `pr-check` read it so they do not raise the same points again. Put it where the repo's template allows, otherwise at the end. Add it even when the repo's own PR skill opened the PR. Leave it out only when it would be empty.

- **Decisions:** the ones a reviewer might question, each with its reason. From the build's decisions list; leave out the small ones. Include risks the user accepted, and a finding that proved wrong when a reviewer is likely to raise it again, with the evidence.
- **Known issues:** every finding still open, first, including one that could not be tested, with what would settle it; then every other confirmed finding not fixed, blocking or not, except trivial nits. Start each with "Known, not fixed:", then what happens, when, and why it was left. A reviewer will check the reason against the code, so give the real one.

Write for someone who was not in the session. **Never describe a security problem here**, in this PR or already in the product: tell the user separately, under what needs them. A security risk the user accepted gets one neutral line, that a risk was accepted and whom to ask, with nothing about how to use it.

Then check every claim against the code or the evidence: "no behavior change", "already live", "behind a flag", any number. A claim that cannot be backed is cut or marked unverified. No secrets and no real person's content, per `security-principles.md`.

## 6. Open

- Push the branch, straight after the final merge check in section 3 passes for this head. Force-push only with lease, only to the work's own branch, only when its history was rewritten.
- Open as a draft unless the repo's convention or the user says ready. With a blocking finding still open, always a draft.
- With an open security problem that this change introduces or exposes, do not push or open anything: report it as what needs the user. Only the user's own word that they accept that risk lifts this.
- Request the reviewers the user named, or the ones the repo's convention assigns. Do not choose people.
- Apply the repo's labels, including any that trigger a preview.
- Once every PR in the set exists, edit the descriptions so they link each other.

Create a ticket, post to chat or update a doc only when the user asked for it.

## 7. Report

PR links in merge order, each with draft or ready, reviewers requested, any finding still open, and anything left unverified. Name `pr-check` as the way to follow them up.
