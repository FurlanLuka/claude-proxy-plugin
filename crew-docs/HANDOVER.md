# crew-docs: handover

Written 2026-12-10 for the session that continues this work. Delete this file before the pull request.

## What this is

`crew-docs/` is a Rust CLI that maps one or more repos into features and systems and writes one Markdown doc for each, kept current by re-running it. `README.md` in this folder describes the commands, the config and the pipeline. Read that first.

Branch: `claude/crew-docs`. No pull request is open. The developer has not asked for one yet.

## State of the code

- `cargo test` passes (128 unit, 5 CLI, 22 scan tests) and `cargo clippy --all-targets` is clean, as of the commit that adds this file.
- `cargo test` does not rebuild `target/debug/crew-docs`. Run `cargo build` before using the binary.
- Live model calls need `ANTHROPIC_API_KEY`. The key used so far is not in the repo and must not be added to it. Ask the developer for one. The earlier key hit its spending limit once during this work.

## Changes not yet checked against the model

Everything below is built and covered by offline tests only. The prompt evals (`crew-docs eval --runs 3`, eight cases under `evals/`) have not been run since these changes:

1. **Join step** (`src/agents/reconcile.rs`, `decisions::reconcile`, `scan.rs` `reconcile`). A source's boundary parts run side by side and cannot see each other. One call afterwards merges entries two parts named differently, folds tiny ones and replaces placeholder names. Its prompt has never run live and may need tuning.
2. **Smaller boundary parts**: `lead::CHUNK_CHARS` went from 120,000 to 45,000.
3. **Size and forgotten groups** (`decisions::fit`): a second lead answer whose only faults are an oversized entry or a few forgotten groups is kept. Overflow becomes its own entry named "(part N)", which the join step should rename.
4. **No docs for draft entries** (`State::ready_to_write`): when the lead fails for a part, the script's draft is kept, no writer runs for it, and the next scan redraws it.
5. **Product names** (`lead::product_names`): multi-word folder names the code uses widely are passed to the lead and the join step as the product's own names. New eval case `evals/product-name`, new check `named` in `case.json`.
6. **Very small features** (`decisions::very_small`): a new feature far smaller than its neighbours is sent back to the lead once.
7. **Connections** (`Entry.calls`, `State::leans_on`, `render.rs` `connections`): "Uses" and "Used by" list only entries with three or more calls or a system on the other end, with the names called. The rest go on one "Also calls into / Also called from" line. The view mirrors the rule in `app.js`.
8. **Preview files** (`is_test_path`): Swift previews and Storybook stories are treated like tests. Side effect: they count toward a doc's "Tests" line.
9. **Merge rule** in the lead prompt ("One doc or two") and eval case `evals/satellites` with `max_features`. This one passed live, three runs of three, before items 1 to 8 were added.

## What to do next, in order

1. Run `crew-docs eval --runs 3` and fix what fails. Expect about $2 to $3.
2. Re-run a real multi-repo scan and compare with the last one. Ask the developer before any run that costs more than a few dollars: they want a cost estimate and a go-ahead first, and want to watch the live view.
3. Known problems from the last four-repo run (speak-api, ai-tutor-api, speak-ios, speak-partner; 133 docs, about $17):
   - 24 iOS docs had folder-style or "code in … that nothing scanned calls" titles, because one lead part was rejected twice. Items 1, 3 and 4 target this.
   - The feature the code calls Phone Speak was named "Phone tutor" in 11 titles. Item 5 targets this.
   - Routes whose handler code is outside the included folders were bundled into large "API endpoints" systems under Platform. Not fixed. Proposed: on a partial scan, list such routes as outside the map and create no entry for them.
   - 24 docs said some code "is not shown": five entries were larger than a writer can read, mostly entries spanning repos.
4. Deferred, discussed with the developer and not started:
   - `state.json` is one large file (about 13 MB for 15,000 functions). Plan: group functions by file, drop derived fields, keep doc text only in the Markdown, split per source, move run-time data out.
   - `exclude` is one list for all sources. Per-source excludes were asked about.
   - Route links ignore the request method.
   - Tests outside `include` give "Tests: none found".
   - Trying a stronger model for the lead only, compared on the evals.

## Decisions the developer made

- Sources are placed one at a time, in config order. Do not run different sources' boundaries in parallel.
- Rules must be general. Nothing may name the developer's own projects or repos.
- Cross-repo joining rests on hard evidence first (same route, same event name, same type or flag), then the lead's judgement.
- When unsure between two small docs and one, merge.
- The docs are for agents first and product people second: plain walkthrough on top, technical details below.

## Where things are

- Pipeline: `src/pipeline/scan.rs` (orchestration), `write.rs` (writers, areas, overview), `workers.rs` (adaptive worker count).
- Script side: `src/graph/` (entry points, routes, reach, candidates, links), `src/parse/`.
- Decisions and state: `src/map/decisions.rs`, `model.rs`, `assemble.rs`, `render.rs`.
- Prompts: `src/agents/` (`lead`, `reconcile`, `writer`, `taxonomy`, `area`, `overview`, `rename`).
- Evals: `src/eval.rs`, cases in `evals/<case>/case.json`.
- Free inspection without model calls: `crew-docs inspect [--unit <part of id>]` and `crew-docs scan --map-only --no-view`.
