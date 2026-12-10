# crew-docs

Maps your repos into features and shared systems, writes one Markdown doc for each, and keeps the docs current as the code changes. The docs are written for agents planning work, and for people asking what already exists and what can be reused.

The map has three levels. A product area holds features, the things a product person would list ("Table booking", "Waitlist"). A feature holds parts: the docs sized so one writer can read all their code, such as the booking form, the confirmation emails and the nightly clean-up. Shared systems sit beside the parts. A feature page explains the feature in plain words and links its parts.

Each part's doc says what that part of the product does and how it works, in product words. A script adds the parts that can't be made up: the files and functions the doc covers, what it uses and what uses it, feature flags, tests, last change, and likely-deprecated code. Every function is claimed by exactly one doc, so coverage is a counted number, not a guess.

## Install and run

```text
cargo install --path crew-docs   # from a clone of this repo; needs Rust 1.91 or later
cd your-repo
export ANTHROPIC_API_KEY=...
crew-docs scan
```

What it costs depends on how much code there is: in our runs, about $2 of model calls for 21,000 lines and about $19 for 199,000 lines across four repos. A scan prints its own estimate before spending.

With no config, it maps the git repo you're in, follows `main` (or `master`), and writes to `docs-map/` in that repo. The first run maps everything. Every later run catches up from the last commit it covered and rewrites only the docs whose code changed. Committing `docs-map/` is up to you. Its `.gitignore` keeps the log out.

While a scan runs, it serves the map's app at `http://127.0.0.1:4777/`, in two tabs.

- **Sync** (`/`) follows the sync as it runs: a status, what it is doing, and its six steps. The steps are read the code, draw boundaries, write docs, sort into areas and features, write feature and area pages, and write the overview.
  - It shows docs written, code covered, docs waiting or failed, and what this sync spent in dollars, model calls and tokens.
  - Each repo is listed as mapped, mapping (part N of M) or waiting, and each doc as writing now, waiting, written or failed, with the error.
  - A side column shows what is being written and what comes next, failed docs, and code nothing claims.
  - When idle, it shows the map's health and when the last sync finished.
  - A run that has saved nothing for ten minutes is reported as stopped.
- **Search** (`/find`) is described under "Search API".

`crew-docs view` serves the same app for a finished map, with an MCP endpoint at `/mcp` for agents (see "Search for agents"). Both pages read small JSON answers (`/sync`, `/search` …), never the whole `state.json`.

Other commands and flags:

- `crew-docs scan --map-only` maps without any model call: the script's draft boundaries and no prose. The next scan with credentials redraws the boundaries properly.
- `crew-docs scan --no-view` skips the app while scanning. `--port` picks another port.
- `crew-docs scan --include 'src/modules/billing/**'` maps only matching files (repeatable). Use it to try one module of a large repo before paying for all of it. Give a partial scan its own output folder: a map made from more of a repo refuses a narrower scan, which would otherwise delete the docs of everything left out.
- `crew-docs scan --yes` spends without asking. Without it, a run estimated above $1 prints the estimate and asks first, before any model call. With no terminal to ask in, it stops there. A yes covers the run's total so far: each further repo to map asks again with its own estimate and the new total, and the docs of boundaries already approved are not asked about twice. It also asks before checking renamed code and before grouping features or rewriting feature pages, area pages and the overview when no doc is pending. The estimate counts new docs and existing docs that will be rewritten because they gain code. It is an upper bound: the lead usually merges groups.
- `crew-docs inspect` shows what the script alone found, for free: entry points, how much code they reach, what nothing reaches, and the links between sources with examples. `--unit <text>` shows one function's callers and callees. Use it to see why code went unmapped or why two repos did not connect.
- `crew-docs second-look` takes the scan's second look (step 5 below) at a finished map, over every entry. It prints what it would change and changes nothing without `--apply`; the docs of entries that change are written again on the next scan.
- `crew-docs eval` runs the prompt evals in `evals/` against the real model (see below).
- `crew-docs serve` runs it as a server for a team (see "Run it as a server").

Credentials come from `ANTHROPIC_API_KEY`, then `ANTHROPIC_AUTH_TOKEN`, then `ant auth print-credentials`.

`TYPESAFE_API_KEY` is optional. When it is set, `scan`, `serve` and `second-look` ask TypeSafe's decision model (api.typesafe.ai) about new boundaries, and say so when they start. It is sent repo names, file and folder paths, definition names, entry names and the first sentence of docs already written. It is never sent code. Without the key nothing leaves the machine for this step (see step 5 of "How a scan works").

## Config

A `crew-docs.json` next to where you run it, or passed with `--config`, overrides the defaults. Paths are relative to the config file. Every field is optional except `sources`, and each source needs a `path` (or a `url`, which `serve` clones). The `server` block is read by `serve` (see "Run it as a server"); `view` also honours its `hosts`.

```json
{
  "output": "map",
  "sources": [
    { "name": "backend", "path": "../backend", "branch": "main" },
    { "name": "ios", "path": "../ios", "include": ["App/**"] }
  ],
  "exclude": ["legacy/**"],
  "entry_points": [{ "source": "backend", "file": "src/workers/*.ts" }],
  "models": { "lead": "claude-opus-5-5", "writer": "claude-sonnet-5-5", "small": "claude-haiku-5-5", "overview": "claude-opus-5-5" },
  "workers": 8,
  "max_workers": 24
}
```

`workers` is how many model calls run side by side to start with. While docs are being written the count climbs toward `max_workers` (three times `workers` unless set, 32 at most) for as long as the service does not push back, and halves when it answers with a rate limit or overload. Tokens and cost are the same at any count. With `workers` set to 1 it stays at 1.

Sources are mapped in order, and the first one's boundaries win. A later source attaches its code to existing entries wherever the evidence says it belongs. The rest of its code becomes entries of its own. Each cross-repo link records why it was made.

The script finds these links between sources, strongest first:

- **Same route.** One side serves a route and the other calls it. Served routes get their full path from nested routers (`app.use('/v1', router)`, `include_router(..., prefix=)`). Called paths are read where they are written: in the request itself, in a table of named endpoints (a Swift enum's `case .invoiceSend: "invoices/…"`, a constants object) wherever such a name is used for a request, or on top of a base-URL constant. Paths match on whole segments, so a client that leaves out `/v1` still matches.
- **Same event or message name.** A distinctive string such as `kitchen.ticket.bumped` that both sides use in only a few places: websocket events, queue topics, push types.
- **Same flag, same model name.** Hints that the lead weighs with the names and files.

A link also speaks for the code a few calls above it: a screen that calls a data hook that calls an API function is linked to the route that function requests. Code that everything calls (a session lookup) passes nothing on.

Paths assembled at runtime or generated from a schema that is not scanned are not seen. The lead then decides from names and behaviour alone, and the link says so.

A source's `include` globs limit it to matching files, the same as `--include` on the command line.

Add `entry_points` when the coverage numbers show a large unclaimed cluster that your framework starts in a way the script doesn't recognise.

## Run it as a server

`crew-docs serve` keeps the docs current for a team without anyone running a scan. Start it in a folder that holds a `crew-docs.json` like this:

```json
{
  "output": "map",
  "sources": [
    { "name": "backend", "url": "git@github.com:acme/backend.git", "branch": "main" },
    { "name": "ios", "url": "git@github.com:acme/ios.git" }
  ],
  "server": {
    "listen": "100.101.102.103:4777",
    "hosts": ["docs-box.your-tailnet.ts.net"],
    "check_minutes": 5,
    "monthly_budget_dollars": 100
  }
}
```

- **Its own clones.** Every source needs a `url`, and no `path`. Before cloning anything, the server checks the config, the budget and the API key. It then clones each source into `repos/<name>` next to the config, without checking files out. Every check fetches the branch and moves the clone's local branch to match the remote, force-pushes included. That is why a source with a `path` is refused: the server never touches a checkout someone works in. If the config folder is itself in git, add `repos/` to its `.gitignore`.
- **Credentials.** They come from git's own setup, never from the config: an SSH deploy key (`GIT_SSH_COMMAND="ssh -i /path/to/key -o BatchMode=yes"` or `core.sshCommand`), or a credential helper for https. A url with a password or token in it is refused. Git never prompts: an unknown SSH host key or a missing key fails the fetch instead of hanging. Clone, fetch and push are stopped after 5 minutes.
- **Checks.** Every `check_minutes` (5 by default), the server fetches every source. It runs a catch-up scan when a branch moved since the commit the map covers. One run covers every commit that arrived since. It also runs when a source's `include` or the config's `exclude` changed since the map covered it, so widening the scope and restarting the server maps the new code with no new commit (a narrower scope is refused, as with `scan`). It also runs when docs, areas or the overview are left to write, and then retries only while runs keep writing something, or once a day. A new crew-docs version can bring such work for a map that already exists (grouping its entries into features, writing feature pages), and the server does it within the budget without waiting for a commit. A doc the model fails on every time is not paid for every five minutes. A run that fails is tried again after an hour, or as soon as new code arrives. A source that cannot be fetched keeps its last head while the others still update. Failed fetches and failed runs are logged and shown on the page, and the server keeps going.
- **Budget.** `monthly_budget_dollars` is required. Before each paid step, a run checks the step's estimate against what is left of the calendar month (UTC), counting what the run itself already spent. If it doesn't fit, the run stops before spending. The check is against estimates, which lean high, so a step's real cost can come out above or below its estimate. The server pauses until the month turns, and the page says how much the next update needs and how much is left. A restart with a higher limit resumes sooner. Spend is priced from each call's tokens at list price. A run that is still going when the month turns is held to the new month. Calls to the second look's decision model are billed by its vendor and are not counted here.
- **Commits.** After every check that changed the map, the server commits the whole output folder, docs and `state.json`, as `crew-docs`: "Update docs: backend@1a2b3c4, ios@5d6e7f8". If the folder is in no git repo, it becomes one. If it sits inside a bigger repo, only the map's files are committed, and nothing is pushed, because that branch also carries other people's commits. Work a killed run left uncommitted is saved at the next check. When the map's own repo has an `origin` remote, the server pushes after committing and retries a failed push every check. The page shows how many commits are waiting. A push the remote rejects (someone else pushed to it) keeps failing until that branch is sorted out by hand. The docs and `state.json` lay out the code's structure, so keep that remote as private as the source repos.
- **Network.** The server listens on exactly `listen` (`127.0.0.1:4777` by default) and fails to start if the port is taken. Agents' MCP URL depends on this address, so keep it fixed. There are no logins: anyone who can reach the address can read the map. Bind it to the machine's Tailscale address, not `0.0.0.0` on a machine with a public interface. Requests must use the listen address or a name in `hosts` as their Host, and browser pages from other sites cannot post to it. A request under another name gets a 403 saying which name to add.
- **Running it.** Run it under launchd or systemd, so it restarts with the machine. `ANTHROPIC_API_KEY` and `GIT_SSH_COMMAND`, if you use it, must be set in that service's environment: a service does not read your shell profile. If `listen` is the Tailscale address, start the service after Tailscale is up, or let the service manager restart it until the address exists. The sync page shows the server's line in its status card: repos watched, last check, spend this month, and any pause or failure. `crew-docs.log` in the output folder has every step.

## Search for agents

`crew-docs serve` and `crew-docs view` answer MCP at `/mcp`, over plain HTTP. To add it to Claude Code:

```text
claude mcp add --transport http crew-docs http://docs-box.your-tailnet.ts.net:4777/mcp
```

It has two tools. `search_docs` finds written docs (features, their parts, systems, product areas and the overview) with the same search as the API below, and returns each match's path, kind, summary and the passage that matched. A feature match lists the paths of its parts, and a part match names its feature. `read_doc` returns one doc: `overview.md`, or a path from a search such as `areas/bookings/waitlist.md` (a feature page) or `features/waitlist-offers.md` (a part). The tool descriptions tell an agent to read the feature page first and open its parts for code-level detail. A path that is not a doc of the map is refused. Every search is logged with its query and result count.

## Search API

`crew-docs serve` and `crew-docs view` also answer JSON for a search page. Everything comes from `state.json`, through an index that is rebuilt when the file changes (checked at most once a second). Draft entries, whose boundaries are still the script's, never appear.

- `GET /search?q=&area=&kind=docs|routes|functions|files&limit=&offset=&as_typed=1` returns the results for one kind, best first. It also returns counts for all four kinds, the doc count per area, and the terms actually searched. A doc result has a `kind` of `feature`, `part` or `system`, and a `route` saying where the API serves it in full. A feature lists its `parts` (id, name, kind). A part carries its feature's id in `feature_id` and its name in `group`. A doc result names the passage that matched best: the section (`what`, `how_it_works`, `worth_knowing` or `technical`), its heading and part number, and a snippet. It also gives the best matching route, function or file line, with how many more matched. A route, function or file result lists the docs it belongs to. Every function the scan found is listed, including code no doc claims.
- `GET /features/:area/:feature` returns one feature page: what it is, how it works (also split at its headings), what is worth knowing, and its parts with a one-line description each. The id is the one a search result or an area gives, such as `bookings/waitlist`. A feature whose page is not written yet is still served, with its parts.
- `GET /docs/:id` returns one part or system in full, with the feature it belongs to. The walkthrough and technical details also come split into parts the same way search splits them, so a part number from a search opens the right part. It also lists entry points with their full paths, files, tests, and connections both ways with call counts and the names called.
- `GET /areas` returns product areas with their summaries and how many features, parts and systems each holds. `GET /areas/:id` returns one area's `features`, each with what it is and its parts, and under `parts` the entries no feature holds. An area that has not been grouped into features yet lists everything under `parts`. Entries with no area are listed under `other`.
- `GET /meta` returns the repos, the counts of features, parts, systems and areas, and a few example searches.

The search page at `/find` is built on these. With nothing typed, choosing an area lists its features. A feature page shows what it is, how it works and what is worth knowing, then links its technical parts. A part's page names its area and feature above its title.

How a query is read:
- Every word must match. If no doc has them all, the docs with some of them come back and `match` says `some`.
- Question words are dropped ("how do admins resend invitations" searches admins, resend and invitations).
- Word forms meet: resend, resends and resending match each other.
- A word found nowhere is corrected to the map's most common word one or two typos away. `corrected` says so, and `as_typed=1` turns this off.
- Identifiers match their words: "onboarding key" finds `onboardingKey`.
- Quoted phrases match exactly.
- Results rank by where the words appear: the name, then the description, routes, functions, the walkthrough, files and technical text. Whole words and the words together rank higher.
- A feature page is searched like any doc. When a feature and one of its parts both match, the feature takes its best part's score if that is higher and is listed first on a tie, so the page to read first is never below its own parts.

Routes are listed as a client calls them, with the prefixes of the routers they are mounted under (`GET /v1/tasks/:id` for a router's `GET /:id`).

Errors come back as JSON: 404 when there is no map or no such doc, feature or area, 409 for a map from another crew-docs version, and 400 for a bad query or a feature id that is not two plain names.

## What ends up on disk

- `areas/<slug>.md`: one page per product area, the product lines you would name when describing the whole product ("B2B / Organizations", "Subscriptions & billing"). Plain language for product people, listing the area's features with a line about each and their parts under them. After the docs are written, one call sorts the entries into areas from their plain text; it runs again only when entries are added, removed or renamed. A page is rewritten only when its features or their plain text change.
- `areas/<area slug>/<feature slug>.md`: one page per feature, in the folder named after its area. "What it is", "How it works" and "Worth knowing" (the rules a user would notice) in plain language, then links to its parts. It is written from its parts' plain text, never from code, and rewritten only when that text or the list of parts changes. A feature no part belongs to any more loses its page.
- `features/<slug>.md` and `systems/<slug>.md`: one doc per entry, in two levels. A doc in `features/` is a part of a feature and its header links the feature's page; the folder kept its name so links to existing docs still work. "What it does" and "How it works" are plain product language with no code names: a walkthrough of the feature with the rules that matter. "Technical details" names the functions, for agents planning code. When the doc format changes in a new version of crew-docs, existing docs are rewritten on the next scan. Each doc is regenerated from `state.json` on every run, so hand edits don't survive. The `<!-- crew-docs:generated -->` markers separate the script's facts from the writer's prose. The header says which commit the prose was written for.
- `overview.md`: what the product is made of and how the parts connect. Agents should read this first. A line like this in your `CLAUDE.md` or `AGENTS.md` does it: "Before planning, read docs-map/overview.md: what exists, how it works, what to reuse."
- `state.json`: claims, per-function fingerprints, coverage, tokens and dollars per day, and the last run: its step, start and finish, and what it spent. The app reads this file and sends the pages only what they show.
- `crew-docs.log`: structured JSON logs of every step and model call, without any credentials.

Under `serve`, the folder is a git repo, or part of one, with a commit per update.

## How a scan works

1. Read each source at the head of its branch, skipping vendored, generated, binary and secret-shaped files. Parse every file into functions, methods, classes and constants with tree-sitter (Rust, Python, JavaScript, TypeScript, Go, Java, Swift). Files in other languages are mapped as whole files.
2. Find entry points: routes, screens, jobs, CLI commands and mains. Build the call graph and see what each entry point reaches. Calls follow the file's imports in TypeScript, JavaScript and Python and the package folder in Go; elsewhere a name is matched only when few definitions carry it. Entry points that reach mostly the same code, weighed by lines, form a feature candidate; handlers in different folders need more in common to be joined. Code many reach becomes a system candidate. Code that nothing scanned calls is kept as a group per folder when it does real work, and is otherwise listed as likely dead or as a missed entry point. A group too large for one doc (3,000 lines) is cut along its folders. A file that only registers routes, jobs or commands, or mounts such files, is wiring and never an entry of its own: it goes to the entry most of its handlers belong to. A route whose handler is not in the scanned code (left out by `include`) is outside the map and starts nothing.
3. On a catch-up, carry file renames over, ask the small model whether a vanished function reappeared under a new name, and attach new code without a model call when the graph leaves no doubt.
4. The lead model (Opus) decides the final entries: it merges, splits, names in the product's own words, and attaches to existing entries. Sources are placed one at a time, in order, so a later source attaches to what earlier ones drew. Inside one source the lead decides in small parts, up to `workers` side by side, and one short call afterwards looks over the entries they created: it joins what two parts named differently, folds tiny entries into their neighbours and replaces placeholder names. The script validates each answer. A first answer that breaks a rule gets one retry with the reason. A second answer whose only faults are size (more than 4,500 lines of one source in an entry, more than one writer can read) or a few forgotten groups is kept: the overflow becomes an entry of its own and the forgotten groups are placed alone. The size limit counts each source on its own, so a backend feature and its client screens share an entry. A first answer that fit and was only sent back over a very small entry is kept when the second is worse. If a part still fails, the script's draft is kept for it, no writer is asked about a draft entry (its file says so and lists its code), the overview counts it as not mapped yet, and the next scan redraws it. A key that stops working stops the run.
5. A second look at every entry that has not had one and has no doc yet, before any doc is written for them. Which entries are owed a look is kept on the entries themselves, so a scan stopped after step 4 takes it when it is run again. Code is grouped by who calls it, so a file can land in the feature that uses it and not with its own. With `TYPESAFE_API_KEY` set, a decision model (TypeSafe's Jev) is asked where each file of 40 lines or more belongs and whether two nearby entries are one: a file moves on a very sure answer (90%), or a fairly sure one (60%) when the folder it sits in mostly belongs to the entry named; two entries merge on a very sure answer (80%). Without the key the scan goes by folders alone, and more carefully: a file moves only when its folder holds at least 400 lines, one entry holds 85% of them, and the entry holding the file has a tenth or less. Either way a file moves once, no move grows an entry past what one doc can describe or takes most of an entry away, and entries already looked at or written are never changed. The model is sent repo names, file and folder paths, definition names, entry names and the first sentence of any doc already written; never code. It costs cents. A question that fails is skipped, and a refused key or ten failures in a row stop the asking and keep what was answered. A look that stopped this way does not count as taken: the scan goes on and writes the docs, and the next scan looks again at the entries that still have no doc. An entry whose doc was written in the meantime keeps its boundaries.
6. Writers (Sonnet, or Haiku for small edits) start `workers` at a time and climb toward `max_workers`: systems first, then the features that use them. A writer whose code exceeds its budget gets every source's fair share in full and the signatures of the rest. A function a doc names must exist: a name that belongs to another entry is kept as plain text, and an invented name or a walkthrough that runs long gets the doc one retry. The second answer is kept, with any name the entry does not own as plain text. When the second answer is unusable the first one is kept, and a doc is marked failed only when no answer could be read.
7. Entries are sorted into product areas. Then each area's entries are grouped into features: one call to the lead model per area whose entries changed, areas side by side. An entry is sized for a writer, so one feature usually comes back as several entries, and this step names the few features a product person would list and makes each entry a part of exactly one. The script checks that every part of the area is placed once and that no part is invented. A rejected answer gets one retry. If that fails too, the area keeps the features it had and is asked again on the next scan.
8. Each feature gets a page from the writer model, written from its parts' plain text. A page is rewritten only when that text or its list of parts changes, so a scan that changed nothing makes no call.
9. Each area gets a page that lists its features, and the overview (the front page: what the product is, how its parts connect, every feature with its parts under it) is rewritten when any doc was written or removed since it was last written, or when an area page is written in this run. Area pages and the overview are written side by side. The cost check before writing counts grouping and feature pages too, so a map made before features existed is priced before it is upgraded.

The "uses", "used by" and test lists only count calls that resolve to exactly one definition, so a common function name never invents a connection. Where files do not import each other by name (Swift, Java), a member found by its bare name counts only when the calling file names the one type it belongs to: `.hidden` or `Constants.width` alone proves nothing. Long lists are cut short with a count, and a file's line names its types and functions, not every stored field. A file's top level and methods the language calls on its own (destructors, defaults, formatting) go to the entry that owns most of the file. Files that contain a private key or a well-known token shape are never read, and model text is stripped of HTML, images and non-web links before it reaches a doc.

Each function's fingerprint is a hash of its code without comments or formatting. So a comment-only commit, a reformat or a moved file costs no model calls.

## Prompt evals

`evals/<case>/` holds a small fixture repo per source and a `case.json` with expectations that are checked by plain code, no model judge. They cover which functions share an entry, which stay apart, what is a system, what each doc mentions, rename handling, and whether the overview names every entry. Cases:

- `task-tracker`: one TypeScript backend with task routes, a reminder job and a CSV export on shared database, mail and logging code.
- `ios-backend`: a Python backend mapped first, then an iOS app that must attach to its sync and profile features and add its own onboarding.
- `rename-with-edit`: a function renamed and edited in a second commit must keep its entry.
- `nested-routers`: an Express backend whose routes get their path from nested routers, then an iOS app that names endpoints in an enum. Invoices and payments must each span both repos; device-only settings stay apart.
- `product-name`: a feature the code calls by a name of its own everywhere ("Pocket Coach"), next to another word the code uses for the model behind it ("tutor"). The entries must carry the product's name.
- `satellites`: one capability with four small pieces around it (a reminder job, a picture for emails, a staff list, a sync to a messaging tool) and one unrelated capability. The pieces must not each become a feature of their own.
- `client-layer`: a backend and a dashboard whose requests all sit in one folder of API functions and data hooks with inline callbacks. Its reports and goals screens must join the backend's features through that layer; the theme switch joins neither.
- `satellites-in-parts` and `product-name-in-parts`: the same two fixtures, decided in several small parts that cannot see each other, as a large repo is. The join step must fold the pieces back together and keep the product's name.
- `go-react`: a Go server and a React app that reaches it through a table of named paths, a base-URL constant and a shared websocket event name. A tip calculator that calls nothing stays apart.

A case can borrow another case's source folders with `"fixtures": "<case>"`, and set `"part_chars"` low to have its boundaries decided in several parts.

Run them from `crew-docs/`, or point `--dir` at the cases:

```text
crew-docs eval --runs 3
crew-docs eval --case ios-backend
```

`cargo test` runs the same harness against a scripted stand-in for the model, so the harness itself is tested without credentials.
