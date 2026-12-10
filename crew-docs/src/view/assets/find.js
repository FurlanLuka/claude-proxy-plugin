// The crew-docs search page: one search box over the whole map, results as you type, a doc that opens
// at the passage that matched. An area lists its features; a feature page explains one in plain words
// and links the technical parts it is made of. All search happens on the server (/search, /docs/:id,
// /features/:area/:feature, /areas, /meta); this file only asks and draws. Every text is set as text,
// never parsed as HTML.
"use strict";

(function () {
  const $ = (id) => document.getElementById(id);
  const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  const link = (route, cls, text) => { const a = el("a", cls, text); a.href = "#" + route; return a; };
  const plural = (n, one, many) => `${n} ${n === 1 ? one : many}`;
  const cut = (name) => name.split(":")[0].trim();
  // A feature's id is "<area>/<feature>": each segment is encoded on its own.
  const enc = (id) => id.split("/").map(encodeURIComponent).join("/");
  const docRoute = (id) => "doc/" + enc(id);
  const featureRoute = (id) => "feature/" + enc(id);
  const areaRoute = (id) => "area/" + enc(id);
  const pageRoute = (r) => (r.kind === "feature" ? featureRoute(r.id) : docRoute(r.id));
  // The API path behind each page route.
  const PAGES = { doc: "/docs/", feature: "/features/", area: "/areas/" };
  const apiPath = (route) => { const at = route.indexOf("/"), base = PAGES[route.slice(0, at)]; return base && at + 1 < route.length ? base + route.slice(at + 1) : null; };
  const KIND = { feature: "Feature", part: "Part", system: "System" };
  const chip = (kind) => el("span", "chip" + (kind === "feature" ? "" : " is-" + kind), KIND[kind] || kind);
  const PAGE = 15;
  // How much of a feature's description a list row shows.
  const ONE_LINE = 220;
  const QUIET_MS = 60;
  // Answers are kept this long: typing back over a query or reopening a doc needs no round trip.
  const KEEP_MS = 30000;
  const kept = new Map();

  async function fetchJson(path) {
    const response = await fetch(path, { cache: "no-store" });
    let body = null;
    try { body = await response.json(); } catch (_) { /* an empty or broken body is reported below */ }
    if (!response.ok) throw new Error((body && body.error) || `${response.status} from ${path}`);
    return body;
  }

  // The same path asked twice within KEEP_MS shares one request and one answer.
  function get(path) {
    const hit = kept.get(path);
    if (hit && Date.now() - hit.at < KEEP_MS) return hit.answer;
    const answer = fetchJson(path);
    kept.set(path, { at: Date.now(), answer });
    answer.catch(() => kept.delete(path));
    if (kept.size > 200) kept.delete(kept.keys().next().value);
    return answer;
  }
  const prefetch = (path) => { get(path).catch(() => { /* shown when opened */ }); };

  // ---------- text ----------

  // Lights up the searched words. A stemmed hit grows to the end of its word: "resend" lights "resends".
  function lit(text, needles) {
    const span = el("span"), low = text.toLowerCase();
    const list = (needles || []).filter((n) => n && n.length > 1);
    let at = 0;
    while (at < text.length) {
      let next = -1, len = 0;
      for (const n of list) { const i = low.indexOf(n, at); if (i >= 0 && (next < 0 || i < next || (i === next && n.length > len))) { next = i; len = n.length; } }
      if (next < 0) { span.appendChild(document.createTextNode(text.slice(at))); break; }
      let end = next + len, tail = end;
      while (tail < text.length && /[a-z]/i.test(text[tail])) tail++;
      if (tail - end <= 3) end = tail;
      span.append(document.createTextNode(text.slice(at, next)), el("mark", null, text.slice(next, end)));
      at = end;
    }
    return span;
  }

  // Inline Markdown: `code`, **bold**, *emphasis*; a link keeps only its text.
  function inline(parent, text) {
    const pattern = /(`[^`]+`|\*\*[^*]+\*\*|\*[^*\s][^*]*\*|\[[^\]]+\]\([^)]*\))/g;
    let last = 0, m;
    while ((m = pattern.exec(text))) {
      if (m.index > last) parent.appendChild(document.createTextNode(text.slice(last, m.index)));
      const t = m[0];
      if (t[0] === "`") parent.appendChild(el("code", null, t.slice(1, -1)));
      else if (t.startsWith("**")) inline(parent.appendChild(el("strong")), t.slice(2, -2));
      else if (t[0] === "*") inline(parent.appendChild(el("em")), t.slice(1, -1));
      else parent.appendChild(document.createTextNode(t.slice(1, t.indexOf("]"))));
      last = m.index + t.length;
    }
    if (last < text.length) parent.appendChild(document.createTextNode(text.slice(last)));
  }

  // Block Markdown: paragraphs, ### headings, lists and fenced code, built as elements.
  function md(text, cls) {
    const box = el("div", "prose" + (cls ? " " + cls : ""));
    const lines = (text || "").split("\n");
    let para = [], list = null;
    const flush = () => { if (para.length) { const p = el("p"); inline(p, para.join(" ")); box.appendChild(p); para = []; } list = null; };
    for (let i = 0; i < lines.length; i++) {
      const line = lines[i], trimmed = line.trim();
      if (trimmed.startsWith("```")) {
        flush();
        const code = [];
        for (i++; i < lines.length && !lines[i].trim().startsWith("```"); i++) code.push(lines[i]);
        const pre = el("pre"); pre.appendChild(el("code", null, code.join("\n"))); box.appendChild(pre);
        continue;
      }
      const heading = trimmed.match(/^(#{1,6})\s+(.*)$/);
      if (heading) { flush(); const h = el(heading[1].length >= 4 ? "h4" : "h3"); inline(h, heading[2]); box.appendChild(h); continue; }
      const item = trimmed.match(/^([-*]|\d+\.)\s+(.*)$/);
      if (item) {
        if (para.length) { const p = el("p"); inline(p, para.join(" ")); box.appendChild(p); para = []; }
        const ordered = /\d/.test(item[1][0]);
        if (!list || (list.tagName === "OL") !== ordered) { list = el(ordered ? "ol" : "ul"); box.appendChild(list); }
        const li = el("li"); inline(li, item[2]); list.appendChild(li);
        continue;
      }
      if (!trimmed) { flush(); continue; }
      if (list && /^\s{2,}/.test(line)) { inline(list.lastChild, " " + trimmed); continue; }
      list = null;
      para.push(trimmed);
    }
    flush();
    return box;
  }

  function excerpt(text, max) {
    if (!text || text.length <= max) return text || "";
    const cutAt = text.lastIndexOf(" ", max);
    return text.slice(0, cutAt > 0 ? cutAt : max) + " …";
  }

  // ---------- state ----------

  const box = $("search"), q = $("q"), results = $("results"), filters = $("filters"), note = $("note"), hints = $("hints"), view = $("view"), back = $("back-to-search");
  let meta = null, areas = [], area = null, tab = "docs", shown = PAGE, cursor = 0, lastQuery = "", asTyped = "", asked = 0, timer = null;
  let lastNeedles = [], jump = null, onSearch = true, searchScroll = 0, outline = [], spy = null;
  let reader = "engineer";
  let recent = [];
  try { recent = JSON.parse(localStorage.getItem("cd-recent") || "[]").filter((s) => typeof s === "string").slice(0, 6); } catch (_) { /* no storage: no recent searches */ }
  try { reader = localStorage.getItem("cd-reader") || reader; } catch (_) { /* default reading */ }

  function remember(query) {
    if (!query) return;
    recent = [query, ...recent.filter((r) => r !== query)].slice(0, 6);
    try { localStorage.setItem("cd-recent", JSON.stringify(recent)); } catch (_) { /* not kept */ }
  }

  // ---------- search page ----------

  function renderHints() {
    hints.textContent = "";
    const row = (label, list) => {
      if (!list.length) return;
      const r = el("div", "hint-row"); r.appendChild(el("span", null, label));
      list.forEach((s) => { const b = el("button", null, s); b.onclick = () => { q.value = s; onQuery(); q.focus(); }; r.appendChild(b); });
      hints.appendChild(r);
    };
    row("Recent", recent);
    row("Try", meta ? meta.examples.slice(0, 5) : []);
  }

  function renderFilters(counts) {
    filters.textContent = "";
    const add = (label, count, value) => {
      const b = el("button", "filter" + (counts && !count ? " is-dim" : ""), label);
      b.appendChild(el("small", null, String(count)));
      b.setAttribute("aria-pressed", String(area === value));
      b.onclick = () => { area = area === value ? null : value; shown = PAGE; cursor = 0; refresh(); q.focus(); };
      filters.appendChild(b);
    };
    // With nothing typed an area shows what browsing it lists: its features, or its parts while it has none.
    const browsed = (a) => a.features || a.parts + a.systems;
    const total = counts ? counts.reduce((sum, a) => sum + a.docs, 0) : areas.reduce((sum, a) => sum + browsed(a), 0);
    add("Everything", total, null);
    areas.forEach((a) => {
      const found = counts ? (counts.find((c) => c.id === a.id) || { docs: 0 }).docs : browsed(a);
      add(a.name, found, a.id);
    });
  }

  const SECTION = { what: "What it does", how_it_works: "How it works", worth_knowing: "Worth knowing", technical: "Technical details" };
  const CODE_LABEL = { route: "Entry point", function: "Function", file: "File", test: "Test" };
  const CODE_SECTION = { route: "entry", function: "tech", file: "files", test: "tests" };

  function go(route, to) {
    jump = to || null;
    if (q.value.trim()) remember(q.value.trim());
    if (location.hash.slice(1) === route) show(); else location.hash = route;
  }

  function docRow(r, needles) {
    const route = pageRoute(r), a = link(route, "result"), where = el("div", "where");
    where.append(chip(r.kind), el("b", null, r.area.name));
    if (r.kind === "feature") where.appendChild(el("span", null, "· " + plural(r.parts.length, "part", "parts")));
    else if (r.feature_id) where.appendChild(document.createTextNode("› " + r.group));
    if (r.repos.length) where.appendChild(el("span", null, "· " + r.repos.join(", ")));
    const title = el("div", "title"); title.appendChild(lit(r.name, needles)); a.append(where, title);
    const p = r.match && r.match.passage, c = r.match && r.match.code, to = { needles };
    if (p) {
      if (p.section !== "what") a.appendChild(el("div", "from", p.heading ? `${SECTION[p.section]} › ${p.heading}` : SECTION[p.section]));
      const snip = el("div", "snip"); snip.appendChild(lit(p.snippet, needles)); a.appendChild(snip);
      to.section = p.section; to.part = p.part;
    }
    if (c) {
      const f = el("div", "found"), code = el("code"); code.appendChild(lit(c.line, needles));
      f.append(document.createTextNode(CODE_LABEL[c.kind]), code);
      if (c.more > 0) f.appendChild(document.createTextNode(`and ${c.more} more`));
      a.appendChild(f);
      if (!p || p.section === "what") to.code = CODE_SECTION[c.kind];
    }
    a.onclick = (ev) => { if (ev.metaKey || ev.ctrlKey || ev.shiftKey) return; ev.preventDefault(); go(route, to); };
    // Start loading the page as soon as the pointer or the keyboard reaches it.
    a.addEventListener("pointerenter", () => prefetch(apiPath(route)), { once: true });
    a.addEventListener("focus", () => prefetch(apiPath(route)), { once: true });
    return a;
  }

  function codeRow(c, needles) {
    const owner = c.docs[0], row = owner ? link(docRoute(owner.id), "code-row") : el("div", "code-row"), code = el("code");
    const m = c.kind === "route" && c.line.match(/^(GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS|ALL)\s+(.*)$/);
    if (m) code.append(el("span", "verb", m[1]), lit(m[2], needles)); else code.appendChild(lit(c.line, needles));
    const by = el("span");
    if (owner) {
      by.append(document.createTextNode(c.kind === "function" ? "Used in " : "Belongs to "), el("b", null, cut(owner.name)));
      if (c.docs.length > 1) by.appendChild(document.createTextNode(` and ${plural(c.docs.length - 1, "other doc", "other docs")}`));
    } else {
      by.textContent = "Not part of any doc yet";
    }
    if (c.file) by.appendChild(document.createTextNode(` · ${c.file}${c.lines ? ":" + c.lines.start : ""}`));
    row.append(code, by);
    if (owner) row.onclick = (ev) => { if (ev.metaKey || ev.ctrlKey || ev.shiftKey) return; ev.preventDefault(); go(docRoute(owner.id), { needles, code: CODE_SECTION[c.kind] }); };
    return row;
  }

  function renderBrowse(a) {
    results.textContent = "";
    const head = el("div", "results-head"); head.style.padding = "14px 20px";
    const systems = a.parts.filter((p) => p.kind === "system").length, parts = a.parts.length - systems;
    const count = a.features.length ? plural(a.features.length, "feature", "features") : [parts && plural(parts, "part", "parts"), systems && plural(systems, "system", "systems")].filter(Boolean).join(", ");
    head.append(el("span", null, `${count} in ${a.name}`), link(areaRoute(a.id), null, "About this area"));
    results.appendChild(head);
    const row = (r, text) => results.appendChild(docRow({ ...r, area: { id: a.id, name: a.name }, repos: [], match: { passage: { section: "what", snippet: text } } }, []));
    a.features.forEach((f) => row({ id: f.id, name: f.name, kind: "feature", parts: f.parts }, excerpt(f.what_it_is, ONE_LINE)));
    // An area never sorted into features lists its parts; so does one with parts no feature holds yet.
    if (a.features.length && a.parts.length) results.appendChild(el("div", "list-title", "Not in a feature yet"));
    a.parts.forEach((p) => row({ id: p.id, name: p.name, kind: p.kind }, p.description));
    mark();
  }

  function renderResults(res) {
    const query = q.value.trim();
    results.textContent = ""; note.hidden = true; note.textContent = "";
    lastNeedles = res.terms;
    renderFilters(res.areas);

    if (res.corrected.length) {
      note.hidden = false;
      note.append(document.createTextNode("Showing results for "), el("b", null, res.corrected.reduce((s, c) => s.replace(c.from, c.to), query.toLowerCase())), document.createTextNode(". "));
      const asIs = el("button", null, `Search for “${query}” as typed`);
      asIs.onclick = () => { asTyped = query; refresh(); q.focus(); };
      note.appendChild(asIs);
    }
    if (res.match === "some" && tab === "docs") {
      note.hidden = false;
      note.appendChild(document.createTextNode((note.textContent ? " " : "") + "No doc has all of these words. These have some of them."));
    }

    const head = el("div", "results-head"), sw = el("div", "switch");
    [["docs", "Docs"], ["routes", "Routes"], ["functions", "Functions"], ["files", "Files"]].forEach(([key, label]) => {
      const b = el("button", null, label); b.appendChild(el("small", null, String(res.counts[key])));
      b.setAttribute("aria-pressed", String(tab === key)); b.disabled = !res.counts[key] && key !== "docs";
      b.onclick = () => { tab = key; shown = PAGE; cursor = 0; refresh(); q.focus(); };
      sw.appendChild(b);
    });
    head.append(sw, el("span", null, "↑ ↓ to move · Enter to open · Tab for the next kind"));
    results.appendChild(head);

    if (!res.results.length) {
      const n = el("div", "nothing"), everywhere = res.areas.reduce((s, a) => s + a.docs, 0);
      const areaName = area && (areas.find((a) => a.id === area) || {}).name;
      n.append(el("b", null, `Nothing mentions “${query}”`), document.createTextNode(area && everywhere
        ? `Not in ${areaName}, but ${plural(everywhere, "doc mentions", "docs mention")} it elsewhere. Choose Everything above.`
        : "Try fewer words, a feature name, or part of a route, function or file name."));
      results.appendChild(n);
      return;
    }
    res.results.forEach((r) => results.appendChild(res.kind === "docs" ? docRow(r, res.terms) : codeRow(r, res.terms)));
    // The first result is the likeliest to be opened.
    if (res.kind === "docs" && res.results[0]) prefetch(apiPath(pageRoute(res.results[0])));
    if (res.total > res.results.length) {
      const more = el("button", "more", `Show ${Math.min(PAGE, res.total - res.results.length)} more of ${res.total}`);
      more.onclick = () => { shown += PAGE; refresh(); };
      results.appendChild(more);
    }
    mark();
  }

  // Asks the server for what the box and the filters say now. Only the newest answer is drawn.
  async function refresh() {
    const query = q.value.trim(), mine = ++asked;
    box.classList.toggle("is-empty", !query && !area);
    $("clear").hidden = !query;

    if (!query) {
      note.hidden = true; renderFilters(null);
      if (!area) { results.hidden = true; $("foot").hidden = false; renderHints(); return; }
      results.hidden = false; $("foot").hidden = true;
      try { const a = await get("/areas/" + encodeURIComponent(area)); if (mine === asked) renderBrowse(a); } catch (err) { if (mine === asked) failed(err); }
      return;
    }

    results.hidden = false; $("foot").hidden = true;
    const params = new URLSearchParams({ q: query, kind: tab, limit: String(shown) });
    if (area) params.set("area", area);
    if (asTyped === query) params.set("as_typed", "1");
    try {
      const res = await get("/search?" + params);
      if (mine !== asked) return;
      // A kind with nothing left falls back to docs, as the counts say.
      if (tab !== "docs" && !res.counts[tab]) { tab = "docs"; refresh(); return; }
      renderResults(res);
    } catch (err) { if (mine === asked) failed(err); }
  }

  function failed(err) {
    results.hidden = false; results.textContent = "";
    const n = el("div", "nothing"); n.append(el("b", null, "Search is not available"), document.createTextNode(err.message));
    results.appendChild(n);
  }

  const rows = () => results.querySelectorAll(".result, .code-row");
  function mark(scroll) {
    const all = rows(); cursor = Math.max(0, Math.min(all.length - 1, cursor));
    all.forEach((r, i) => r.classList.toggle("is-on", i === cursor && !!q.value.trim()));
    if (scroll && all[cursor]) {
      all[cursor].scrollIntoView({ block: "nearest" });
      const path = apiPath((all[cursor].getAttribute("href") || "").slice(1));
      if (path) prefetch(path);
    }
  }
  function onQuery() {
    shown = PAGE; cursor = 0; lastQuery = q.value.trim();
    try { sessionStorage.setItem("cd-q", lastQuery); } catch (_) { /* not kept */ }
    clearTimeout(timer); timer = setTimeout(refresh, QUIET_MS);
    if (scrollY > 0) scrollTo(0, 0);
  }
  q.addEventListener("input", onQuery);
  q.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); cursor += e.key === "ArrowDown" ? 1 : -1; mark(true); }
    else if (e.key === "Enter") { const row = rows()[cursor]; if (row) row.click(); }
    else if (e.key === "Tab" && q.value.trim() && !e.shiftKey) {
      const live = [...results.querySelectorAll(".results-head .switch button:not(:disabled)")];
      if (live.length > 1) { e.preventDefault(); const at = live.findIndex((b) => b.getAttribute("aria-pressed") === "true"); live[(at + 1) % live.length].click(); }
    }
    else if (e.key === "Escape") { if (q.value) { q.value = ""; onQuery(); } else if (area) { area = null; refresh(); } }
  });
  $("clear").onclick = () => { q.value = ""; onQuery(); q.focus(); };

  // ---------- area, feature and part pages ----------

  function setReader(mode, save) {
    reader = mode; document.body.dataset.reader = mode;
    document.querySelectorAll("button[data-reader]").forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.reader === mode)));
    if (save) try { localStorage.setItem("cd-reader", mode); } catch (_) { /* not kept */ }
  }

  function tocColumn(withReader) {
    const toc = el("nav", "toc"); toc.setAttribute("aria-label", "On this page");
    if (outline.length > 1) {
      toc.appendChild(el("div", "nav-title", "On this page"));
      const links = new Map();
      outline.forEach((o) => {
        const a = el("a", o.sub ? "is-sub" : null, o.title); a.href = "#" + location.hash.slice(1);
        if (o.eng) a.classList.add("eng");
        a.onclick = (ev) => { ev.preventDefault(); const t = document.getElementById(o.id); if (t) t.scrollIntoView({ behavior: "smooth", block: "start" }); };
        toc.appendChild(a); links.set(o.id, a);
      });
      if ("IntersectionObserver" in window) {
        spy = new IntersectionObserver((seen) => seen.forEach((s) => {
          if (!s.isIntersecting) return;
          links.forEach((a) => a.removeAttribute("aria-current"));
          const a = links.get(s.target.id); if (a) a.setAttribute("aria-current", "true");
        }), { rootMargin: "0px 0px -70% 0px" });
        setTimeout(() => outline.forEach((o) => { const t = document.getElementById(o.id); if (t && spy) spy.observe(t); }), 0);
      }
    }
    if (withReader) {
      const r = el("div", "reader"), sw = el("div", "switch"); r.appendChild(el("div", "nav-title", "Reading as"));
      [["product", "Product"], ["engineer", "Engineer"]].forEach(([mode, label]) => { const b = el("button", null, label); b.dataset.reader = mode; b.onclick = () => setReader(mode, true); sw.appendChild(b); });
      r.appendChild(sw); toc.appendChild(r);
    }
    return toc;
  }

  function h2(parent, id, title, eng) { const h = el("h2", "h2", title); h.id = id; parent.appendChild(h); outline.push({ id, title, eng }); return h; }

  // A table that shows `limit` rows and opens in full when a hidden row holds what was searched for.
  function table(heads, list, render, limit, keep) {
    const wrap = el("div", "table-wrap"), t = el("table", "table"), head = el("tr"), body = el("tbody"), thead = el("thead");
    heads.forEach((h) => head.appendChild(el("th", typeof h === "string" ? null : h[1], typeof h === "string" ? h : h[0])));
    thead.appendChild(head); t.append(thead, body); wrap.appendChild(t);
    const fill = (all) => {
      body.textContent = "";
      (all || !limit ? list : list.slice(0, limit)).forEach((r) => { const tr = el("tr"); render(tr, r); body.appendChild(tr); });
      if (!all && limit && list.length > limit) {
        const tr = el("tr", "is-more"), td = el("td"), b = el("button", null, `Show all ${list.length}`);
        td.colSpan = heads.length; b.onclick = () => fill(true); td.appendChild(b); tr.appendChild(td); body.appendChild(tr);
      }
    };
    fill(!!(keep && list.slice(limit).some(keep)));
    return wrap;
  }
  const cell = (tr, cls, child) => { const td = el("td", cls); if (typeof child === "string") td.textContent = child; else if (child) td.appendChild(child); tr.appendChild(td); return td; };

  // A list of pages to open: a name, a line about it, and a small note.
  function pageList(items) {
    const ul = el("ul", "links");
    items.forEach((i) => { const li = el("li"); li.append(link(i.route, null, i.name), el("span", null, i.text), el("span", "count", i.note)); ul.appendChild(li); });
    return ul;
  }
  const partItem = (p) => ({ route: docRoute(p.id), name: cut(p.name), text: p.description, note: KIND[p.kind] });

  function renderArea(a) {
    const info = areas.find((x) => x.id === a.id) || { features: 0, parts: 0, systems: 0 };
    const layout = el("div", "layout"), main = el("main", "main"), art = el("article", "card article");
    const head = el("div", "article-head"), crumb = el("div", "small muted");
    crumb.append(document.createTextNode("Area / "), el("b", null, a.name)); head.appendChild(crumb); art.appendChild(head);
    art.appendChild(el("h1", null, a.name));
    const facts = el("div", "facts");
    facts.append(el("span", "pkg", [info.features && plural(info.features, "feature", "features"), info.parts && plural(info.parts, "part", "parts"), info.systems && plural(info.systems, "system", "systems")].filter(Boolean).join(", ")));
    art.appendChild(facts);
    if (a.summary) art.appendChild(md(a.summary, "is-intro"));
    if (a.features.length) {
      const s = el("section"); h2(s, "features", "Features");
      s.appendChild(pageList(a.features.map((f) => ({ route: featureRoute(f.id), name: f.name, text: excerpt(f.what_it_is, ONE_LINE), note: plural(f.parts.length, "part", "parts") }))));
      art.appendChild(s);
    }
    if (a.parts.length) {
      const s = el("section"); h2(s, "parts", a.features.length ? "Not in a feature yet" : "Parts");
      s.appendChild(pageList(a.parts.map(partItem)));
      art.appendChild(s);
    }
    main.appendChild(art); layout.append(main, tocColumn(false)); view.appendChild(layout);
  }

  // The plain walkthrough, each headed part a place a search result can land on.
  function walkthrough(art, parts) {
    if (!parts.length) return;
    const s = el("section"); h2(s, "how", "How it works");
    parts.forEach((p) => {
      if (p.heading != null) { const h = el("h3", "h3", p.heading); h.id = "h-" + p.part; s.appendChild(h); outline.push({ id: h.id, title: p.heading, sub: true }); }
      if (p.text) s.appendChild(md(p.text));
    });
    art.appendChild(s);
  }

  // Lights up what was searched for on a drawn page and returns where to land, if anywhere.
  function land(art, head, needles, to) {
    if (!needles.length) return null;
    const has = (s) => needles.some((n) => n.length > 1 && s.toLowerCase().includes(n));
    const walker = document.createTreeWalker(art, NodeFilter.SHOW_TEXT), nodes = [];
    while (walker.nextNode()) { const n = walker.currentNode; if (n.parentElement.closest(".prose, .table, .h3") && has(n.nodeValue)) nodes.push(n); }
    nodes.forEach((n) => n.parentNode.replaceChild(lit(n.nodeValue, needles), n));
    const marks = [...art.querySelectorAll("mark")];
    if (marks.length) {
      const pill = el("div", "lit"), off = el("button", null, "Clear");
      pill.append(el("span", null, `${plural(marks.length, "match", "matches")} for “${lastQuery}”`), off);
      off.onclick = () => { marks.forEach((m) => m.replaceWith(document.createTextNode(m.textContent))); pill.remove(); };
      head.appendChild(pill);
    }
    const visible = (m) => m && m.offsetParent !== null;
    const at = (prefix, whole) => (to.part != null && document.getElementById(prefix + to.part)) || document.getElementById(whole);
    let target = null;
    if (to.section === "how_it_works") target = at("h-", "how");
    else if (to.section === "worth_knowing") target = at("w-", "worth");
    else if (to.section === "technical") target = at("t-", "sec-tech");
    else if (to.code) { const sec = document.getElementById("sec-" + to.code); target = sec && (sec.querySelector("mark") || sec); }
    if (!visible(target)) target = to.section || to.code ? marks.find(visible) || null : null;
    return target;
  }

  function renderFeature(f, to) {
    const layout = el("div", "layout"), main = el("main", "main"), art = el("article", "card article");
    const head = el("div", "article-head"), crumb = el("div", "small muted");
    crumb.append(link(areaRoute(f.area.id), "crumb", f.area.name), document.createTextNode(" / "), el("b", null, f.name));
    head.appendChild(crumb); art.appendChild(head);
    art.appendChild(el("h1", null, f.name));
    const facts = el("div", "facts");
    facts.append(chip("feature"), el("span", "pkg", plural(f.parts.length, "part", "parts")));
    f.repos.forEach((s) => facts.appendChild(el("span", "pkg", s)));
    art.appendChild(facts);
    art.appendChild(md(f.what_it_is || "Not written yet.", "is-intro"));
    walkthrough(art, f.how_it_works_parts);
    if (f.worth_knowing.length) {
      const s = el("section"), box = el("div", "prose"), ul = el("ul"); h2(s, "worth", "Worth knowing");
      f.worth_knowing.forEach((rule, i) => { const li = el("li"); li.id = "w-" + i; inline(li, rule); ul.appendChild(li); });
      box.appendChild(ul); s.appendChild(box); art.appendChild(s);
    }
    const s = el("section"); h2(s, "parts", "Technical parts");
    s.appendChild(pageList(f.parts.map(partItem)));
    art.appendChild(s);
    main.appendChild(art); layout.append(main, tocColumn(false)); view.appendChild(layout);
    return land(art, head, to && to.needles ? to.needles : [], to);
  }

  function renderDoc(d, to) {
    const needles = to && to.needles ? to.needles : [];
    const has = (s) => needles.some((n) => n.length > 1 && s.toLowerCase().includes(n));
    const layout = el("div", "layout"), main = el("main", "main"), art = el("article", "card article");
    const head = el("div", "article-head"), crumb = el("div", "small muted");
    crumb.append(link(areaRoute(d.area.id), "crumb", d.area.name), document.createTextNode(" / "));
    if (d.feature_id) crumb.append(link(featureRoute(d.feature_id), "crumb", d.group), document.createTextNode(" / "));
    crumb.appendChild(el("b", null, cut(d.name)));
    head.appendChild(crumb); art.appendChild(head);
    art.appendChild(el("h1", null, d.name));
    const facts = el("div", "facts");
    facts.appendChild(chip(d.kind));
    d.repos.forEach((s) => facts.appendChild(el("span", "pkg", s)));
    facts.appendChild(el("span", "pkg eng", d.lines.toLocaleString("en-US") + " lines"));
    if (d.last_changed) facts.appendChild(el("span", "pkg eng", "changed " + d.last_changed));
    art.appendChild(facts);
    art.appendChild(md(d.what_it_does || "Not written yet.", "is-intro"));

    walkthrough(art, d.walkthrough_parts);
    if (d.technical_parts.length) {
      const s = el("section", "eng"); s.id = "sec-tech"; h2(s, "tech", "Technical details", true);
      d.technical_parts.forEach((p) => { const part = md(p.text); part.id = "t-" + p.part; s.appendChild(part); });
      art.appendChild(s);
    }

    const cs = el("section"); h2(cs, "conn", "Connections");
    const conn = (title, items, empty) => {
      cs.appendChild(el("h3", "h3", title));
      if (!items.length) { const p = el("div", "prose"); p.appendChild(el("p", null, empty)); cs.appendChild(p); return; }
      cs.appendChild(table(["Doc", "Kind", "References", ["Through", "eng"]], items.slice().sort((a, b) => b.count - a.count), (tr, l) => {
        cell(tr, null, link(docRoute(l.id), null, cut(l.name))); cell(tr, "num", KIND[l.kind]);
        cell(tr, "num", String(l.count)); cell(tr, "fn eng", l.names.join(", "));
      }, 8, (l) => has(l.names.join(" "))));
    };
    conn("Leans on", d.uses, "It stands on its own: it calls into no other mapped part or system.");
    conn("Used by", d.used_by, "No other mapped part or system calls into it.");
    art.appendChild(cs);

    const routes = d.entry_points.flatMap((ep) => (ep.full_paths.length ? ep.full_paths : [ep.label]));
    if (routes.length) {
      const s = el("section", "eng"); s.id = "sec-entry"; h2(s, "entry", "Entry points", true);
      s.appendChild(table(["Kind", "Where it starts"], routes, (tr, ep) => {
        const m = ep.match(/^(GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS|ALL)\s+(.*)$/);
        cell(tr, null, el("span", "verb", m ? m[1] : "—")); cell(tr, "path", m ? m[2] : ep);
      }, 10, has));
      art.appendChild(s);
    }
    if (d.files.length) {
      const s = el("section", "eng"); s.id = "sec-files"; h2(s, "files", "Files", true);
      s.appendChild(table(["Repo", "Path"], d.files, (tr, f) => { const i = f.indexOf(":"); cell(tr, "num", i > 0 ? f.slice(0, i) : ""); cell(tr, "path", i > 0 ? f.slice(i + 1) : f); }, 8, has));
      art.appendChild(s);
    }
    if (d.tests.length) {
      const s = el("section", "eng"); s.id = "sec-tests"; h2(s, "tests", "Tests", true);
      s.appendChild(table(["Test file"], d.tests, (tr, t) => cell(tr, "path", t), 8, has));
      art.appendChild(s);
    }
    main.appendChild(art); layout.append(main, tocColumn(true)); view.appendChild(layout);
    return land(art, head, needles, to);
  }

  // ---------- routing ----------

  async function show() {
    let route = "";
    try { route = decodeURIComponent(location.hash.slice(1)); } catch (_) { /* a broken link shows search */ }
    const to = jump; jump = null;
    if (spy) { spy.disconnect(); spy = null; }
    if (onSearch) searchScroll = scrollY;
    const [kind, ...rest] = route.split("/"), id = rest.join("/");
    onSearch = !(id && PAGES[kind]);
    box.hidden = !onSearch; view.hidden = onSearch; back.hidden = onSearch;

    if (onSearch) {
      view.textContent = "";
      const keep = cursor; await refresh(); cursor = keep; mark();
      scrollTo(0, searchScroll);
      if (matchMedia("(pointer: fine)").matches) q.focus({ preventScroll: true });
      return;
    }

    const areaName = area && (areas.find((a) => a.id === area) || {}).name;
    $("back-text").textContent = lastQuery || areaName || "Search";
    back.classList.toggle("has-query", !!(lastQuery || area));
    try {
      const data = await get(apiPath(kind + "/" + enc(id)));
      view.textContent = ""; outline = [];
      setReader(reader, false);
      const from = to || { needles: lastQuery ? lastNeedles : [] };
      const target = kind === "doc" ? renderDoc(data, from) : kind === "feature" ? renderFeature(data, from) : (renderArea(data), null);
      setReader(reader, false);
      scrollTo(0, 0);
      if (target) setTimeout(() => scrollTo(0, Math.max(0, target.getBoundingClientRect().top + scrollY - 96)), 0);
    } catch (err) {
      view.textContent = "";
      const n = el("div", "card nothing"); n.append(el("b", null, "This page could not be loaded"), document.createTextNode(err.message));
      view.appendChild(n);
    }
  }
  addEventListener("hashchange", show);
  back.onclick = () => { location.hash = ""; };
  addEventListener("keydown", (e) => {
    if ((e.key === "/" || (e.key === "k" && (e.metaKey || e.ctrlKey))) && document.activeElement !== q) {
      e.preventDefault(); if (!onSearch) location.hash = ""; setTimeout(() => { q.focus(); q.select(); }, 0);
    } else if (e.key === "Escape" && !onSearch) location.hash = "";
  });

  // ---------- start ----------

  async function start() {
    try {
      // The page arrives with the map's meta and areas inlined; only without them is there a request.
      const boot = document.getElementById("boot");
      const inlined = boot ? JSON.parse(boot.textContent) : null;
      [meta, areas] = inlined ? [inlined.meta, inlined.areas] : await Promise.all([get("/meta"), get("/areas")]);
      const mapped = [meta.features && plural(meta.features, "feature", "features"), meta.parts && plural(meta.parts, "part", "parts"), meta.systems && plural(meta.systems, "system", "systems")].filter(Boolean).join(", ");
      $("ask-sub").textContent = `${mapped} mapped across ${plural(meta.repos.length, "repo", "repos")}. Search what they do, how they work, and the routes, functions and files behind them.`;
      $("foot").textContent = "Searching " + meta.repos.join(", ");
    } catch (err) {
      $("ask-sub").textContent = "The map could not be loaded: " + err.message;
    }
    // A link can carry a search (/find?q=resend+invitations); otherwise the last one comes back.
    const linked = new URLSearchParams(location.search).get("q");
    try { q.value = linked != null ? linked : sessionStorage.getItem("cd-q") || ""; } catch (_) { q.value = linked || ""; }
    lastQuery = q.value.trim();
    show();
  }
  start();
})();
