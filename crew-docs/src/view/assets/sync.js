// The crew-docs sync page: how a sync is going while it runs, and the map's health when idle. It polls
// /sync (every second while running, every five seconds otherwise) and draws what comes back. Every
// text is set as text, never parsed as HTML.
"use strict";

(function () {
  const $ = (id) => document.getElementById(id);
  const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  const plural = (n, one, many) => `${n} ${n === 1 ? one : many}`;
  const big = (n) => (n >= 1e6 ? (n / 1e6).toFixed(1) + "M" : n >= 1e4 ? Math.round(n / 1e3) + "k" : n >= 1e3 ? (n / 1e3).toFixed(1) + "k" : String(n));
  const full = (n) => n.toLocaleString("en-US");
  const money = (n) => "$" + n.toFixed(2);
  const chip = (cls, text, live) => { const c = el("span", "chip " + cls); if (live) c.appendChild(el("span", "dot")); c.appendChild(document.createTextNode(text)); return c; };
  const bar = (share, cls) => { const b = el("div", "bar" + (cls ? " " + cls : "")), f = el("div"); f.style.width = Math.max(0, Math.min(100, share * 100)) + "%"; b.appendChild(f); return b; };
  const docLink = (id) => "/find#doc/" + encodeURIComponent(id);
  const FAST_MS = 1000, SLOW_MS = 5000;

  const STEPS = [
    ["Read the code", "Every file parsed into functions"],
    ["Draw boundaries", "Features and systems decided, repo by repo"],
    ["Write docs", "One doc per feature and system"],
    ["Sort into areas and features", "Docs grouped by product area, then into the features of each"],
    ["Write feature and area pages", "A page for each feature and each area"],
    ["Write overview", "The front page of the map"],
  ];
  const DOING = ["Reading the code", "Drawing boundaries", "Writing docs", "Sorting into areas and features", "Writing feature and area pages", "Writing the overview"];

  function ago(ms) {
    const s = Math.max(0, Math.round(ms / 1000));
    if (s < 10) return "a moment";
    if (s < 60) return plural(s, "second", "seconds");
    const m = Math.round(s / 60);
    if (m < 60) return plural(m, "minute", "minutes");
    const h = Math.round(m / 60);
    return h < 48 ? plural(h, "hour", "hours") : plural(Math.round(h / 24), "day", "days");
  }

  let sync = null, server = null, filter = "all", showAll = false;
  const by = (status) => sync.docs.filter((d) => d.status === status);
  const byId = () => new Map(sync.docs.map((d) => [d.id, d]));

  // ---------- the run ----------

  function headline() {
    const run = sync.run, written = by("written").length, failed = by("failed").length;
    if (sync.status === "paused") return ["Paused for the monthly budget", "The next step would cost more than this month has left. Docs that were not written stay queued, and the sync goes on when the month turns or the limit is raised."];
    if (sync.status === "up_to_date" && run.map_only) return ["Boundaries drawn, no docs written", `This sync only mapped the code into ${plural(sync.docs.length, "feature or system", "features and systems")}, without writing docs. A sync with an API key writes them.`];
    if (sync.status === "failed") {
      const why = run.message ? run.message.charAt(0).toUpperCase() + run.message.slice(1).replace(/\.?$/, ".") : "It ended with an error.";
      return ["The sync stopped", `${why} Docs that were not written stay queued, and the next sync picks up where this one stopped.`];
    }
    if (sync.status === "stopped") return ["The sync stopped without finishing", "Nothing has been saved for over ten minutes, so the process that ran it has ended. The next sync picks up where this one stopped."];
    if (sync.status === "up_to_date") {
      return failed
        ? [`${plural(failed, "doc", "docs")} need attention`, `${plural(written, "doc", "docs")} written, ${failed} failed. The next sync tries the failed ones again.`]
        : ["Everything is up to date", `${plural(written, "doc", "docs")} written, none failed. Every repo is mapped at its latest commit.`];
    }
    const mapping = sync.repos.find((r) => r.status === "mapping");
    if (run.step === 1 && mapping) return [DOING[1], `Deciding which code belongs to which feature in ${mapping.name}${mapping.parts > 1 ? `, part ${mapping.part} of ${mapping.parts}` : ""}. Docs are written once every repo is mapped.`];
    if (run.step === 2) {
      const waiting = sync.queue.length, now = sync.active.length;
      if (!run.total) return [DOING[2], "Starting to write docs."];
      return [DOING[2], `${run.done} of ${run.total} written. ${now} ${now === 1 ? "is" : "are"} being written now, ${waiting} ${waiting === 1 ? "is" : "are"} waiting.`];
    }
    return [DOING[run.step] || "Syncing", run.phase ? run.phase.charAt(0).toUpperCase() + run.phase.slice(1) + "." : ""];
  }

  function renderRun() {
    const box = $("run"), run = sync.run; box.textContent = "";
    const top = el("div", "run-top");
    const status = sync.status;
    top.appendChild(status === "failed" || status === "stopped" ? chip("is-bad", status === "failed" ? "Failed" : "Stopped") : status === "paused" ? chip("", "Paused") : status === "syncing" ? chip("is-now", "Syncing", true) : chip("is-good", "Up to date"));
    let when = "";
    if (status === "syncing") when = `Updated ${ago(sync.now - run.updated_at)} ago`;
    else if (status === "stopped") when = `Last saved ${ago(sync.now - run.updated_at)} ago`;
    else if (run.finished_at) when = `${status === "up_to_date" ? "Last sync finished" : "Stopped"} ${ago(sync.now - run.finished_at)} ago`;
    else when = "When the last sync ran was not recorded";
    top.appendChild(el("span", "small muted", when));
    const [title, text] = headline();
    box.append(top, el("h1", null, title), el("p", null, text));

    if (server) box.appendChild(server);

    if (status !== "up_to_date" && !(status === "syncing" && run.step === 2 && !run.total)) {
      const done = run.step === 2 && run.total ? (2 + run.done / run.total) / STEPS.length : run.step / STEPS.length;
      const m = el("div", "meter");
      m.append(bar(done, "is-tall" + (status === "syncing" || status === "paused" ? "" : " is-bad")), el("span", "num", Math.round(done * 100) + "%"));
      box.appendChild(m);
    }

    const steps = el("ol", "steps");
    STEPS.forEach(([name, about], i) => {
      // A map-only sync draws boundaries and stops: the writing steps did not happen.
      const finished = status === "up_to_date" ? !(run.map_only && i > 1) : i < run.step;
      const now = !finished && i === run.step;
      const li = el("li", finished ? "is-done" : now ? (status === "syncing" ? "is-now" : status === "paused" ? "" : "is-bad") : ""), b = el("b");
      if (finished) {
        const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg"); svg.setAttribute("viewBox", "0 0 14 14"); svg.setAttribute("class", "tick");
        const p = document.createElementNS("http://www.w3.org/2000/svg", "path"); p.setAttribute("d", "m3 7.4 2.6 2.6L11 4.6"); p.setAttribute("fill", "none"); p.setAttribute("stroke", "currentColor"); p.setAttribute("stroke-width", "1.8"); p.setAttribute("stroke-linecap", "round"); p.setAttribute("stroke-linejoin", "round");
        svg.appendChild(p); b.appendChild(svg);
      }
      b.appendChild(document.createTextNode(name)); li.append(b, el("span", null, about)); steps.appendChild(li);
    });
    box.appendChild(steps);
  }

  // ---------- figures ----------

  function renderStats() {
    const box = $("stats"); box.textContent = "";
    const card = (label, value, unit, extra) => {
      const c = el("div", "card stat-card"); c.appendChild(el("div", "small muted", label));
      const v = el("div", "stat", value); if (unit) { v.appendChild(document.createTextNode(" ")); v.appendChild(el("span", null, unit)); }
      c.appendChild(v); if (extra) c.appendChild(extra); box.appendChild(c);
    };
    const total = sync.docs.length, written = by("written").length, failed = by("failed").length;
    card("Docs written", String(written), `of ${total}`, bar(written / Math.max(1, total), written === total ? "is-good" : ""));
    const cov = sync.coverage;
    card("Code covered", cov.total_lines ? cov.percent.toFixed(1) + "%" : "–", cov.total_lines ? `of ${big(cov.total_lines)} lines` : "", bar(cov.total_lines ? cov.claimed_lines / cov.total_lines : 0, "is-good"));
    card(failed ? "Failed" : "Waiting", String(failed || by("waiting").length), failed === 1 ? "doc" : "docs", null);
    const spend = sync.spend, label = sync.status === "syncing" ? "Spent so far" : "Spent on this sync";
    if (sync.recorded) {
      card(label, money(spend.dollars), plural(spend.calls, "model call", "model calls"), el("div", "small muted", `${big(spend.input + spend.output)} tokens: ${big(spend.input)} read, ${big(spend.output)} written`));
    } else {
      card(label, "–", null, el("div", "small muted", "Not recorded for this sync. The next one counts it."));
    }
  }

  // ---------- repos ----------

  function renderRepos() {
    const box = $("repos"); box.textContent = "";
    const head = el("div", "card-head"); head.append(el("h2", null, "Repos"), el("span", "small muted", plural(sync.repos.length, "repo", "repos"))); box.appendChild(head);
    const wrap = el("div", "scroll"), t = el("table", "table"), hr = el("tr");
    [["Repo"], ["Commit", "hide-s"], ["Covered"], ["Lines", "r hide-s"], ["Status"]].forEach(([h, c]) => hr.appendChild(el("th", c, h)));
    const thead = el("thead"); thead.appendChild(hr); const body = el("tbody"); t.append(thead, body); wrap.appendChild(t); box.appendChild(wrap);
    sync.repos.forEach((r) => {
      const tr = el("tr", r.status === "mapping" ? "is-now" : ""), name = el("td"); name.append(el("b", null, r.name), el("small", null, r.branch));
      const commit = el("td", "hide-s"); commit.appendChild(el("span", "code", r.commit ? r.commit.slice(0, 7) : "–"));
      const cov = el("td"), m = el("div", "meter");
      if (r.status === "mapped" && r.total_lines) m.append(bar(r.claimed_lines / r.total_lines, "is-good"), el("span", "num", ((r.claimed_lines / r.total_lines) * 100).toFixed(1) + "%"));
      else m.append(bar(r.status === "mapping" && r.parts ? (r.part - 1) / r.parts : 0), el("span", "num muted", "–"));
      cov.appendChild(m);
      const status = el("td");
      status.appendChild(r.status === "mapped" ? chip("is-good", "Mapped") : r.status === "mapping" ? chip("is-now", r.parts > 1 ? `Mapping, part ${r.part} of ${r.parts}` : "Mapping", true) : chip("", "Waiting"));
      tr.append(name, commit, cov, el("td", "r num hide-s", r.total_lines ? full(r.total_lines) : "–"), status); body.appendChild(tr);
    });
  }

  // ---------- docs ----------

  function renderDocs() {
    const box = $("docs"); box.textContent = "";
    const head = el("div", "card-head"), sw = el("div", "switch is-small");
    [["all", "All", sync.docs.length], ["writing", "Writing", by("writing").length], ["waiting", "Waiting", by("waiting").length], ["written", "Written", by("written").length], ["failed", "Failed", by("failed").length]].forEach(([key, label, n]) => {
      if (!n && key !== "all" && key !== filter) return;
      const b = el("button", null, label); b.appendChild(el("small", null, String(n))); b.setAttribute("aria-pressed", String(filter === key));
      b.onclick = () => { filter = key; showAll = false; renderDocs(); }; sw.appendChild(b);
    });
    head.append(el("h2", null, "Docs"), sw); box.appendChild(head);
    if (sync.status === "syncing" && sync.run.step <= 1) { const n = el("p", "small muted", "More docs appear here as each repo is mapped."); n.style.padding = "0 20px 14px"; box.appendChild(n); }

    const list = sync.docs.filter((d) => filter === "all" || d.status === filter);
    if (!list.length) { box.appendChild(el("div", "empty", filter === "failed" ? "No doc has failed." : "Nothing here right now.")); return; }
    const wrap = el("div", "scroll"), t = el("table", "table"), hr = el("tr");
    [["Doc"], ["Repos", "hide-s"], ["Lines", "r hide-s"], ["Status"]].forEach(([h, c]) => hr.appendChild(el("th", c, h)));
    const thead = el("thead"); thead.appendChild(hr); const body = el("tbody"); t.append(thead, body); wrap.appendChild(t); box.appendChild(wrap);
    const limit = showAll ? list.length : 10;
    list.slice(0, limit).forEach((d) => {
      const tr = el("tr", d.status === "writing" ? "is-now" : ""), name = el("td"), a = el("a");
      a.href = docLink(d.id); a.appendChild(el("b", null, d.name)); name.appendChild(a);
      name.appendChild(el("small", null, `${d.kind === "system" ? "System" : "Feature"}${d.area ? " · " + d.area : ""}`));
      if (d.error) name.appendChild(el("span", "err", d.error));
      const status = el("td");
      status.appendChild(d.status === "written" ? chip("is-good", "Written") : d.status === "writing" ? chip("is-now", "Writing now", true) : d.status === "failed" ? chip("is-bad", "Failed") : chip("", "Waiting"));
      tr.append(name, el("td", "muted small hide-s", d.repos.join(", ")), el("td", "r num hide-s", full(d.lines)), status); body.appendChild(tr);
    });
    if (list.length > limit) { const m = el("button", "more", `Show all ${list.length}`); m.onclick = () => { showAll = true; renderDocs(); }; box.appendChild(m); }
  }

  // ---------- side column ----------

  function renderSide() {
    const box = $("side"), docs = byId(); box.textContent = "";
    const pane = (cls, title, right) => {
      const p = el("section", "pane" + (cls ? " " + cls : "")), h = el("div", "pane-head");
      h.appendChild(el("h2", null, title)); if (right != null) h.appendChild(el("span", null, String(right)));
      p.appendChild(h); box.appendChild(p); return p;
    };

    const failed = by("failed");
    if (failed.length) {
      const p = pane("is-bad", "Needs attention", failed.length), ul = el("ul", "list");
      failed.forEach((d) => { const li = el("li"), s = el("span"), a = el("a"); a.href = docLink(d.id); a.appendChild(el("b", null, d.name)); s.append(a, el("small", null, d.error || "Failed without a message.")); li.appendChild(s); ul.appendChild(li); });
      p.appendChild(ul);
    }

    if (sync.status === "syncing") {
      const mapping = sync.repos.find((r) => r.status === "mapping");
      if (sync.run.step <= 1) {
        const p = pane("is-active", "Mapping now", null), ul = el("ul", "list live"), li = el("li"), s = el("span");
        s.append(el("b", null, mapping ? mapping.name : DOING[sync.run.step]), el("small", null, mapping && mapping.parts > 1 ? `Part ${mapping.part} of ${mapping.parts}, deciding features and systems` : sync.run.phase));
        li.append(el("span", "dot"), s); ul.appendChild(li); p.appendChild(ul);
      } else if (sync.active.length) {
        const p = pane("is-active", "Writing now", sync.active.length), ul = el("ul", "list live");
        sync.active.forEach((id) => {
          const d = docs.get(id); if (!d) return;
          const li = el("li"), s = el("span"); s.append(el("b", null, d.name), el("small", null, `${d.kind === "system" ? "System" : "Feature"} · ${full(d.lines)} lines`));
          li.append(el("span", "dot"), s); ul.appendChild(li);
        });
        p.appendChild(ul);
      }
    }

    const queue = sync.queue.map((id) => docs.get(id)).filter(Boolean);
    if (queue.length) {
      const p = pane("", "Up next", queue.length), ul = el("ul", "list");
      queue.slice(0, 5).forEach((d) => { const li = el("li"); li.append(el("span", null, d.name), el("span", "n", big(d.lines))); ul.appendChild(li); });
      p.appendChild(ul); if (queue.length > 5) p.appendChild(el("p", null, `and ${queue.length - 5} more`));
    }

    if (!(sync.status === "syncing" && sync.run.step <= 1) && sync.unclaimed.count) {
      const u = sync.unclaimed, p = pane("", "Not claimed", null), n = el("div", "big", full(u.count));
      n.appendChild(document.createTextNode(" ")); n.appendChild(el("span", null, "symbols"));
      p.append(n, el("p", null, `Code no feature or system owns: ${(100 - sync.coverage.percent).toFixed(1)}% of all lines.`));
      const ul = el("ul", "list");
      [["dead", "Likely dead code", "Nothing calls it and it calls nothing"], ["missed_entry", "Missed starting points", "Connected code the map found no way into"], ["file_level", "Whole files", `${plural(u.files, "file", "files")} in languages the map cannot read inside`], ["other", "Not placed yet", "Waiting for the next sync to decide"]].forEach(([k, label, about]) => {
        if (!u[k]) return;
        const li = el("li"), s = el("span"); s.append(el("b", null, label), el("small", null, about)); li.append(s, el("span", "n", full(u[k]))); ul.appendChild(li);
      });
      p.appendChild(ul);
    }

    if (sync.status !== "syncing") {
      const p = pane("", "Next sync", null);
      p.appendChild(el("p", null, server ? "The server checks the repos every few minutes and syncs when a branch moves. A sync only rewrites docs whose code changed." : "A sync only rewrites docs whose code changed since the last one. Start it with crew-docs scan."));
    }
  }

  // ---------- the server, under crew-docs serve ----------

  async function loadServer() {
    try {
      const response = await fetch("/server.json", { cache: "no-store" });
      if (!response.ok) { server = null; return; }
      const s = await response.json();
      const problem = s.paused
        ? `Paused: the next update needs about $${s.paused.needs.toFixed(2)} and $${s.paused.left.toFixed(2)} is left this month. Resumes ${s.paused.resumes} UTC, or restart with a higher limit.`
        : s.commit_error ? "Committing the docs fails: " + s.commit_error
        : s.push_error ? `Pushing the docs fails, ${plural(s.unpushed, "commit", "commits")} not pushed: ${s.push_error}`
        : s.last_error ? `${s.last_result}: ${s.last_error}`
        : s.fetch_error ? "Some repos could not be fetched, the others still update: " + s.fetch_error
        : null;
      const line = problem || `Watching ${plural(s.sources.length, "repo", "repos")} · ${s.last_check_ms ? "checked " + ago(Date.now() - s.last_check_ms) + " ago" : "first check running"} · $${s.month_spend.toFixed(2)} of $${s.budget_dollars.toFixed(2)} this month (UTC)`;
      server = el("p", "small server-line" + (problem ? " is-bad" : " muted"), line);
    } catch (_) {
      server = null;
    }
  }

  // ---------- polling ----------

  function render() { renderRun(); renderStats(); renderRepos(); renderDocs(); renderSide(); }

  function failedToLoad(message) {
    const box = $("run"); box.textContent = "";
    const top = el("div", "run-top"); top.appendChild(chip("", "No map"));
    box.append(top, el("h1", null, "Nothing synced yet"), el("p", null, message));
    ["stats", "repos", "docs", "side"].forEach((id) => { $(id).textContent = ""; });
  }

  async function fetchSync() {
    const response = await fetch("/sync", { cache: "no-store" });
    const body = await response.json();
    if (!response.ok) throw new Error(body && body.error ? body.error : `${response.status} from /sync`);
    return body;
  }

  async function poll() {
    let next = SLOW_MS;
    try {
      // The sync and the server's line are asked for together: one round trip, not two.
      const [body] = await Promise.all([fetchSync(), loadServer()]);
      sync = body;
      render();
      if (sync.status === "syncing") next = FAST_MS;
    } catch (err) {
      failedToLoad(err.message === "no map yet: run crew-docs scan" ? "Run crew-docs scan to map the repos. This page follows it as it runs." : err.message);
    }
    setTimeout(poll, next);
  }

  // The page arrives with the sync's state inlined, so it draws before its first request.
  const boot = document.getElementById("boot");
  if (boot) {
    try { sync = JSON.parse(boot.textContent); render(); } catch (_) { sync = null; }
  }
  setTimeout(poll, sync ? (sync.status === "syncing" ? FAST_MS : 0) : 0);
})();
