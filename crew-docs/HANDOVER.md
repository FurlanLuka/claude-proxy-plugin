# crew-docs: handover

Written 2026-12-10, updated the same day after a second session on another machine. Delete this file before the pull request.

## What this is

`crew-docs/` is a Rust CLI that maps one or more repos into features and systems and writes one Markdown doc for each, kept current by re-running it. `README.md` in this folder describes the commands, the config and the pipeline. Read that first.

Branch: `claude/crew-docs`. No pull request is open. The developer has not asked for one yet.

## State of the code

- `cargo test` passes (149 unit, 5 CLI, 26 scan tests) and `cargo clippy --all-targets` is clean.
- `cargo test` rebuilds `target/debug/crew-docs` (the CLI tests need it), so do not run it while a scan is using that binary.
- Live model calls need `ANTHROPIC_API_KEY`. It is not in the repo and must not be added to it.

## Checked against the model on 2026-12-10

All ten eval cases pass (`crew-docs eval`, last run with the final code). Everything the first handover listed as unchecked has now run live, on the evals and on real repos: the join step, smaller parts, size and forgotten groups, no docs for drafts, product names, very small features, connections, preview files.

Real runs, in order (about $33 of model calls in all, evals included):

1. iOS only, two libraries, 21,000 lines: 12 docs, $2.17. Then again with the fixes below: 11 docs, $2.08.
2. Three repos on one feature (backend, iOS, dashboard): 13 docs, $1.50.
3. Four repos, 199,000 lines: 89 docs, $18.98, no failed doc, no folder-style title, every entry named in the product's words. One boundary part failed in the first pass and was redrawn by a second scan, as designed.

## What changed in the second session

Script:

- A job word inside an import path or a field access (`'./schedule/schedule.controller'`, `goal.schedule.start`) is no longer read as a scheduled job.
- A file that only registers routes, jobs or commands, or mounts such files, is wiring: never a group of its own, attached to the entry most of its handlers belong to (`entry_points::wiring_files`, `catchup::attach_deterministic`).
- A route whose handler is not in the scanned code starts nothing (`entry_points::drop_unscanned_handlers`). This removed the "API endpoints" systems of partial scans.
- A Swift `extension Foo` is a container named `Foo` (`UnitKind::Extension`). Before, the grammar's query named it after its first function.
- Facts ("Uses", "Used by", "Tests") in languages without name imports count a member found by its bare name only when the calling file names the one type that owns it (`NameIndex::is_fact`). Before, every doc listed unrelated tests and connections.
- Folder groups ("code in … that nothing scanned calls") are no longer shown as entry points. Long test and entry-point lists are cut with a count. A file's line no longer lists stored fields. Shared routes and names are one line per entry.
- A SwiftUI `body` follows its file, like other code a framework calls.
- Draft entries are left out of area sorting and the overview, which notes how much code is still a draft.
- The writer reads up to 300,000 characters of code (was 150,000), so an entry at the size limit is read whole.

Prompts:

- Lead and join step: no two entries may read as the same thing; parts of one capability are named for the part each covers.
- Lead retry asks for the whole decision again. A first answer that fit the map and was only sent back over a small entry is kept when the second answer is worse (`scan::ask_lead`). This was the cause of the failed part in run 3. It has no test of its own yet: the scripted model cannot give a good answer followed by a bad one.
- Writer: never mention what it was or was not shown; cover each repo's users when an entry spans repos. Swift argument labels in a name (`usage(for:locale:)`) pass the name check.
- Overview: short paragraphs, and only connections that are more than a stray call.

Evals: a case can borrow another case's fixtures (`"fixtures"`) and decide them in small parts (`"part_chars"`). Two such cases exercise the join step.

## After the review (same day)

Four proxy advisors audited the whole tool (product, architecture and security, clean code, testing). Fixed from their reports:

- The keep-or-retry decision for writers and for the lead is a pure function with tests (`write::judge_doc`, `boundaries::judge_lead`). A good first answer is kept when the second is worse or never arrives. A rejected key stops the run during boundaries too.
- `scan.rs` is split: `pipeline/run.rs` (options, snapshot, saving), `pipeline/boundaries.rs` (lead and join step), `pipeline/lock.rs`, `map/evidence.rs`. The join-step types live in `map::decisions`, so `map` no longer imports `agents`.
- The lock is held by the operating system (`File::try_lock`), not by a pid in a file.
- A scan whose `include` or `exclude` is narrower than the map's is refused: it would have deleted the docs of everything left out.
- Prompts, comments and tests no longer use words from a real product. Examples are invented ("Pocket Coach", a table-booking product).
- More secret shapes are caught; names from a model are cleaned before they are printed as a title or link; a stored commit id must be a full hex id; chained file renames no longer overwrite a record.
- A renamed entry's slug follows its name (join step only, before the first doc).
- Job detection: a method named `schedule` is not a job, `schedule.every(…)` is. A route file with a handler type alias is still wiring. A route file's owner is counted from what it registers, which also works where plain JavaScript has no imports.
- All plain text (descriptions, walkthroughs, area pages, overview summary) follows one product voice (`agents/voice.rs`): say what it is first, tell it as a story, keep it short. Walkthroughs are capped near 220 words and the technical section carries every exact rule. `DOC_FORMAT` is 3, so existing maps rewrite their docs on the next scan (about $10 for the 89-doc map; not done yet). A doc in an old format is written in full, not as a small update.

Evals were not re-run after these changes: the run was interrupted. Run `crew-docs eval` before trusting the prompt changes.

Reported and left for a decision:

- The spend gate asks per step (each source, then writing), not once per run.
- The overview prompt must name every entry, which makes "How it connects" long on a large map.
- Truncated and refused calls are not counted in the token totals.
- `write.rs` (about 700 lines) and `decisions.rs` (about 1,000) mix concerns and could be split like `scan.rs` was.
- The log has no run id, and the live view words a few things differently from the Markdown docs ("repos" and "sources").
- `crew-docs eval` is a contributor command shown in the user-facing help.

## Still open

- 22 of 89 docs in run 3 say "Tests: none found": the worker's tests sat outside `include`. Same deferred item as before.
- The dashboard halves of two features stayed separate entries next to the backend ones (assessments, subscription management). One was over the size limit; the other was the lead's call.
- A route file that serves several entries lands whole in one of them. On a partial scan that entry's writer reads routes of features that were not scanned.
- Deferred from before and not started: the size of `state.json`, per-source `exclude`, request methods on route links, a stronger model for the lead only.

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
- Server (`crew-docs serve`): `src/serve/` (`run.rs` loop and check, `next.rs` when to run, `publish.rs` commit and push, `status.rs`), MCP search in `src/view/mcp.rs` and `search.rs`, the budget mode of the spend gate in `pipeline/cost.rs`. README section "Run it as a server".
- Free inspection without model calls: `crew-docs inspect [--unit <part of id>]` and `crew-docs scan --map-only --no-view`.
