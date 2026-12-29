---
name: pr-review
description: Review a GitHub pull request, a teammate's or your own, with proxy's advisors and a correctness review. On a teammate's PR it drafts a main review and inline comments and posts only after explicit approval. On your own it shows the findings, then fixes and pushes on your go-ahead. Use when asked to review a PR, "review my PR", prepare a review for a PR link, or draft comments. Not for a branch or diff with no PR (use /code-review), for comments, CI or conflicts on your open PR (`pr-check`), or for opening one (`pr-open`).
---

# Review a PR

Gather → review → present → post. On someone else's PR, no GitHub writes, including pending reviews, replies or resolutions, until the user explicitly says to post. Approval of wording alone is not permission to post.

When the PR's author is the account `gh api user --jq .login` returns, gather as below and then follow **Your own PR** in place of sections 2 to 4.

Invoking this skill requests the proxy advisors listed below. The main session gathers, verifies and posts; advisors remain read-only. First check the PR review requirements in `${CLAUDE_PLUGIN_ROOT}/docs/prerequisites.md`.

## 1. Gather

Resolve owner/repo and PR number from the URL; a bare number uses the current repository. Ask which repo when a parent-workspace request is ambiguous. Use its clone in the cwd or a child whose `origin` matches; otherwise stop and suggest a session in that repo.

Run Git as `git -C <clone>`, `gh pr` with `--repo <owner/repo>`, and APIs with literal owner/repo endpoints or variables. Read the clone's CLAUDE.md and applicable `.claude/skills/`; check CONTRIBUTING.md and README for target-branch policy. Preserve the branch, worktrees and staged, unstaged and untracked files: no pull, checkout or stash, and no worktree except the scratch ones this skill describes, removed afterwards. Fetch metadata, Git objects and scratch files may be written.

Read `${CLAUDE_PLUGIN_ROOT}/skills/pr-review/references/github-review.md` for snapshot commands and thread retrieval. Reuse a reference only when its full, unchanged contents are in the current context, never from an assumed hook, parent read or previous session.

- **Pin the snapshot.** Capture the PR head and target branch, fetch both, and record the actual fetched target as `targetTipOid`. GitHub’s `baseRefOid` can be stale; it is not the live tip. Set `reviewBaseOid` to the merge base of `targetTipOid` and `headRefOid`, and save `reviewBaseOid...headRefOid` as the diff. Recheck head, target name and live tip together, and compare the saved changes with GitHub’s PR diff. Refresh on movement; report persistent instability or an unexplained diff mismatch and do not post. Read code with `git -C <clone> show "<headRefOid>:<path>"`; the checkout is not pinned-head evidence.
- **Read existing discussions.** Fetch every thread and all replies before classifying them. Resolved threads, author-confirmed fixes and reasoned declines are settled, even when a bot thread remains unresolved; don't re-raise them without new evidence. The description's **Decisions and known issues** section follows Known issues in `review-process.md`.
- **Check target policy.** Flag conflicts with documented contribution rules, respecting exceptions. The actual target still defines the diff and merge check.
- **Check integration.** Test the merge of `targetTipOid` and `headRefOid` as the reference describes. Report conflicts; on success inspect the merged files. Bound target-only history (`<headRefOid>..<targetTipOid>`) to PR files, direct callers/dependencies and applicable shared schemas, dependency manifests and configuration. Follow concrete compatibility evidence deeper. Confirmed code incompatibilities are a must-fix; distinguish them from companion-PR sequencing under Review. A clean text merge is not proof of passing checks. Disclose uncertainty and recommend combined CI verification where needed.
- **Re-review.** Use `gh api user --jq .login`, unless the user names another reviewer. Select that account's latest substantive submitted review by submission time, using the reference’s baseline rules. Exclude reply-only records, while retaining empty-body approvals, dismissed reviews and reviews with top-level inline comments. Try fetching a missing reviewed commit by SHA before declaring it unavailable. If its commit is available and an ancestor of the head, save its delta alongside the full pinned diff. Otherwise review the full diff and disclose the unavailable or non-ancestor baseline; don't infer a rebased copy. Pass settled threads to reviewers and distinguish new findings from misses last round when the baseline supports that distinction.

## 2. Review

Verify factual premises before briefing reviewers, using pinned code and authorized read-only data at the layer the application consumes. Stored values alone don't establish what an ORM or validator receives. Label unverified premises as hypotheses; if disproven after dispatch, promptly correct every affected reviewer and revalidate their findings.

Invoke `proxy:context` to load the plugin's references unless their full, unchanged contents are already in context. For TypeScript, JavaScript or React, also read `${CLAUDE_PLUGIN_ROOT}/skills/typescript-style/SKILL.md` and its applicable references; pass them to the clean-code and test advisors. Established repo conventions take precedence over proxy defaults.

Run the review in `${CLAUDE_PLUGIN_ROOT}/references/review-process.md` against the pinned snapshot. What a PR review adds to it:

- **Lenses.** Always all four advisors and correctness, whatever the size of the PR. The architecture advisor applies the security standard when the reference's trigger is met.
- **Brief.** Add the absolute clone and diff paths, `reviewBaseOid`, `headRefOid`, `targetTipOid`, the `git show` instruction, any re-review delta, the settled threads and the description's Decisions and known issues section.
- **Correctness.** The target is `<reviewBaseOid>...<headRefOid>`, and the re-review delta when there is one. Supply the absolute clone and saved diff paths, requiring `git -C` inspection. Inspect its tool trace when accessible; a forked report must stand on its own. Checkout files or an upstream diff do not establish that scope.
- **Other standards.** Check applicable philosophy, walkthrough and data-analysis standards outside the advisors' scope and include any findings.
- **No fix loop, waiving or final review.** Nothing is edited. Blocking findings become the must-address bullets of the draft; non-blocking ones become `Nit:` comments or suggestions, or are left out.

Triage for this audience, on top of the reference's rules:

- Check data claims against authorized read-only sources at the application's consumption layer. Keep credentials, PII, customer content and raw sensitive records out of drafts and posts; summarize evidence appropriate for the PR audience.
- The author owns merge and deployment sequencing across companion PRs, including across repositories. This overrides the reference's blocking label for rollout order. Review the request/response contracts as evidence and judge this PR on its code's merits against the intended combined contract. An unmerged or unreviewed companion, or breakage caused solely by shipping in the wrong order, does not warrant a must-fix, a comment or a downgraded filing. Contract defects that remain with the companion changes in place are still findings. Keep sequencing out of the main review, the comments and the filing rationale; at most, note it in one local-only Coverage line, excluded from posting.
- Code the PR leaves unused, and docs or agent instructions it made false, are the author's to tidy. This overrides the reference's blocking label for both, which is written for work the reviewer can fix itself. Raise each as a comment with the search that shows it; they count as cleanup under the filing rule, so they are not must-address bullets and do not change the filing. Code that was already unused and docs that were already wrong before the PR stay out of the review. Docs outside the repository go in one local-only Coverage line.
- That exception is for drift, not for breakage. When following a stale instruction demonstrably fails — a shipped skill still runs, as a required step, a command the PR renamed or removed — the workflow is broken, and it is a defect under the filing rule for wrong core behavior: a must-address bullet, and it affects the filing.
- Sound new behavior or a correct bug fix that arrives without a test, and without a sound reason for having none, gets one comment asking for it, not a must-address bullet, and does not change the filing. A test deleted, skipped or loosened to hide a failure is a must-address bullet and does change it.
- Keep evidenced defects, understated impact and unresolved actionable risks, including analytics issues. Mentioning a bug in the description does not settle it, unless it is listed as a known issue with a reason that holds under `review-process.md`; then it gets no comment, not even a nit. Leave unrelated ticket-level decisions out.

## 3. Present locally

Show the draft in chat:

- **Main review:** lead with what needs fixing; praise in a short clause or omit it. Use bullets for must-address items only, with one direct ask per bullet and no alternatives, precedent lists or unnecessary justification. Refer to the inline comment for details. On Approve, optional asks are suggestions, not conditions.
- **Comments:** numbered inline comments with `path:line`, side and exact text; include any file-level comments explicitly.
- **Coverage:** what you checked, what you couldn't verify and why, and what you left out, including each known issue you accepted as listed. For re-reviews with a usable baseline, identify new findings and misses last round here. A security problem that was already in the product before this PR belongs here and in a direct word to the user, never in the main review or the comments: the PR may be public. Sibling-only findings belong here, naming the owning PR and offering to raise them separately; posting there needs separate authorization. Keep defects affecting this PR's integration in its review.
- **Proposed filing:** finish with `Proposed filing: Approve` or `Proposed filing: Reviewed with comment`, plus one sentence explaining why. Approve sound logic with only tests, cleanup or nits remaining, which a test loosened to hide a failure is not; say plainly when there is nothing to fix. Comment for wrong/unproven core behavior, assessed against the intended combined contract when companion PRs are involved. Companion merge/deployment sequencing does not affect the filing. Never use `REQUEST_CHANGES` unless asked.

Comment style:

- Cut prose, not facts or context needed to act.
- `Nit: ` for naming, wording or test tidiness, including wording-only factual corrections. Behavioral defects get no label.
- Problem → concrete case or impact → fix. Use blank lines between parts when longer than two sentences.
- Write for someone outside this session: name the function/test, quote stale wording, avoid session shorthand.
- Cite evidence when it makes a claim credible, including non-numeric claims. Every production-data number names its source; figures and attribution must suit the PR audience.
- Suggested code is a short signature or expression, not a patch.

Before presenting, silently check each inline and file-level comment against every style rule. Check the main review for duplicates, settled points, evidence and consistency with the filing. Iterate on wording with the user; keep posting permission separate.

## 4. Post (explicit go-ahead only)

Read `${CLAUDE_PLUGIN_ROOT}/skills/pr-review/references/github-review.md` for anchors, payloads and verification unless its full, unchanged contents are already in context.

Recheck `headRefOid`, `baseRefName` and the live target ref’s OID before **each** posting operation, including separate file-level comments; do not use `baseRefOid` to detect tip movement:

- **Head or target branch changed:** refresh the snapshot, diff, integration assessment and findings; present the updated draft and filing for a new explicit go-ahead. Remapping anchors alone is insufficient.
- **Only target tip changed:** follow these steps:
  1. Fetch and pin it as `targetTipOid`, recompute `reviewBaseOid`, refresh the diff/merge check and affected review coverage, and inspect relevant changes from the previous tip within Gather’s integration scope.
  2. Revalidate findings, anchors, filing and coverage. If the draft or recommendation changes, present it for renewed approval; otherwise authorization for the unchanged draft remains valid.
  3. Recheck before posting; stop and report a blocker if repeated movement prevents a reliable assessment.

Post only the approved text and filing against the checked head. Validate every inline path, side and line against `github-pr.diff` for the checked snapshot, include file-level comments in the approved draft, build JSON with a script and verify every posted comment as described in the reference. Report the review link and any re-anchoring.

## Your own PR

The user is the author, so the result is fixes, not comments. Post no review, no comments and no approval.

1. **Review.** Load the standards as section 2 does, then run round 1 of the **Final review** in `${CLAUDE_PLUGIN_ROOT}/references/review-process.md` on `<reviewBaseOid>...<headRefOid>`, with all four advisors and correctness whatever the size. Nothing is edited yet: a conflict with the target is a blocking finding, resolved in step 3 for round 2 to read.
2. **Show the findings**, blocking ones first: what goes wrong, when, and the fix you propose. Then the rest in a line each, the known issues you accepted as listed, and what you could not verify. Ask for one go-ahead that covers fixing the blocking ones, pushing and updating the description, then end the turn. With nothing blocking, say so, and ask only when the description needs a change. "Review and fix" already gave the go-ahead: show the findings and carry on. "Just review" means stop here. A `solo` run earlier in the session never gives it: if a hook denies the question, ask in plain text and wait.
3. **Fix**, in a scratch worktree at the PR's head unless its branch is checked out here at exactly `headRefOid` with nothing uncommitted. Resolve a conflict by merging the pinned target into the branch; when the repo requires a rebase, leave the conflict and name `pr-check` for it. Carry on with the final review's rounds and its limit.
4. **Push** to the PR's own branch only, in the repository its head lives in, which for a fork is not `origin`. Never force, and never push a commit that introduces an open security problem. Fetch the branch first: when it has commits this review did not read, stop. Whenever a push does not happen, keep the fixes on a local branch and name it in the report.
5. **Update the description's** Decisions and known issues section to match the PR's head on GitHub: after the push when there were fixes, on the go-ahead alone when there was nothing to fix, and not at all when a push was needed and did not happen. Write it in the form `${CLAUDE_PLUGIN_ROOT}/skills/pr-open/SKILL.md` gives, with what was left open, and remove any issue that is now fixed. A security problem stays out of it and goes to the user.
6. **Report** what was fixed, what is open or left alone and why, how the review ended, and the pushed commit. Name `pr-check` for CI and reviewers' comments. Never merge.
