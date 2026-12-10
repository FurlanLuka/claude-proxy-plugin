"use strict";

// Renders the map from state.json. Everything goes through textContent and createElement: names,
// paths and prose come from code and models and are never parsed as HTML.

const CELLS_PER_ENTRY = 240;
const FAST_POLL_MS = 1000;
const SLOW_POLL_MS = 5000;
const STALE_RUN_MS = 10 * 60 * 1000;

// What the reader shows: { kind: "entry" | "area", slug }, or null for the map.
let selected = null;
let lastState = null;
let readerKey = null;

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function byId(id) {
  return document.getElementById(id);
}

function clear(node) {
  while (node.firstChild) node.removeChild(node.firstChild);
}

function formatCount(n) {
  if (n >= 1e6) return (n / 1e6).toFixed(1) + "M";
  if (n >= 1e3) return (n / 1e3).toFixed(1) + "k";
  return String(n);
}

function unitsByEntry(state) {
  const groups = new Map();
  for (const unit of Object.values(state.units || {})) {
    const key = unit.entry || "";
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(unit);
  }
  for (const list of groups.values()) list.sort((a, b) => (a.id < b.id ? -1 : 1));
  return groups;
}

function cells(units) {
  const box = el("div", "cells");
  for (const unit of units.slice(0, CELLS_PER_ENTRY)) {
    const cell = el("span", "cell " + unit.state);
    cell.title = unit.qualified + " (" + unit.path + ")";
    box.appendChild(cell);
  }
  if (units.length > CELLS_PER_ENTRY) box.appendChild(el("span", "more", "+" + (units.length - CELLS_PER_ENTRY)));
  return box;
}

function entryCard(entry, units, active) {
  const card = el("button", "entry");
  card.type = "button";
  if (active.has(entry.slug)) card.classList.add("active");
  if (selected && selected.slug === entry.slug) card.classList.add("selected");
  card.appendChild(el("span", "name", entry.name));
  const lines = units.reduce((sum, u) => sum + u.lines, 0);
  const status = entry.doc === "failed" ? "failed" : entry.provisional ? "draft boundaries" : entry.doc;
  card.appendChild(el("span", "sub", units.length + " symbols · " + formatCount(lines) + " lines · " + status));
  card.appendChild(cells(units));
  card.addEventListener("click", () => open("entry", entry.slug));
  return card;
}

function placement(entry) {
  return entry.area ? entry.area + (entry.group ? " › " + entry.group : "") : "";
}

function areaSlug(name) {
  return name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 60).replace(/-+$/, "") || "entry";
}

function areaCard(area, members) {
  const card = el("button", "entry area");
  card.type = "button";
  card.appendChild(el("span", "name", area.name));
  const features = members.filter((e) => (e.kind || "feature") === "feature").length;
  card.appendChild(el("span", "sub", features + " features · " + (members.length - features) + " systems · " + (area.doc === "written" ? "written" : area.doc)));
  if (area.summary) card.appendChild(el("span", "snippet", firstSentence(area.summary)));
  card.addEventListener("click", () => open("area", area.slug));
  return card;
}

function firstSentence(text) {
  const line = text.split("\n").find((l) => l.trim()) || "";
  const end = line.indexOf(". ");
  return end >= 0 ? line.slice(0, end + 1) : line;
}

// The reader's target lives in the URL (#entry/<slug>, #area/<slug>), so a doc can be linked to and
// the browser's back button returns to where the reader was.
function open(kind, slug) {
  location.hash = kind + "/" + encodeURIComponent(slug);
}

function fromHash() {
  const match = location.hash.match(/^#(entry|area)\/(.+)$/);
  selected = match ? { kind: match[1], slug: decodeURIComponent(match[2]) } : null;
  readerKey = null;
  render(lastState);
  window.scrollTo(0, 0);
}

// Markdown the writers produce, rendered without ever parsing it as HTML: paragraphs, "-" and "1."
// lists, `code` and **bold**.
function inline(node, text) {
  const parts = text.split(/(`[^`]+`|\*\*[^*]+\*\*)/);
  for (const part of parts) {
    if (!part) continue;
    if (part.startsWith("`") && part.endsWith("`") && part.length > 1) node.appendChild(el("code", "", part.slice(1, -1)));
    else if (part.startsWith("**") && part.endsWith("**") && part.length > 3) node.appendChild(el("strong", "", part.slice(2, -2)));
    else node.appendChild(document.createTextNode(part));
  }
  return node;
}

function markdown(text) {
  const box = el("div", "prose");
  let list = null;
  let paragraph = [];
  const flush = () => {
    if (paragraph.length) box.appendChild(inline(el("p"), paragraph.join(" ")));
    paragraph = [];
  };
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    const bullet = line.match(/^[-*] (.*)$/);
    const numbered = line.match(/^\d+[.)] (.*)$/);
    if (bullet || numbered) {
      flush();
      const tag = bullet ? "ul" : "ol";
      if (!list || list.tagName.toLowerCase() !== tag) {
        list = el(tag);
        box.appendChild(list);
      }
      list.appendChild(inline(el("li"), (bullet || numbered)[1]));
      continue;
    }
    list = null;
    if (!line) {
      flush();
      continue;
    }
    const heading = line.match(/^#{1,6} (.*)$/);
    if (heading) {
      flush();
      box.appendChild(el("h4", "", heading[1]));
      continue;
    }
    paragraph.push(line);
  }
  flush();
  return box;
}

function section(body, title, content) {
  body.appendChild(el("h2", "", title));
  body.appendChild(content);
}

function entryLinks(slugs, entries) {
  const list = el("ul", "links");
  for (const slug of slugs) {
    const target = entries[slug];
    if (!target) continue;
    const item = el("li");
    const link = el("button", "link", target.name);
    link.type = "button";
    link.addEventListener("click", () => open("entry", slug));
    item.appendChild(link);
    if (target.what_it_does) item.appendChild(el("span", "muted", " — " + firstSentence(target.what_it_does)));
    list.appendChild(item);
  }
  return list;
}

function crumb(node, text, onClick) {
  if (node.childNodes.length) node.appendChild(document.createTextNode(" › "));
  if (!onClick) {
    node.appendChild(document.createTextNode(text));
    return;
  }
  const link = el("button", "link", text);
  link.type = "button";
  link.addEventListener("click", onClick);
  node.appendChild(link);
}

function renderEntryDoc(state, entry, groups) {
  const entries = state.entries || {};
  const body = byId("reader-body");
  const crumbs = byId("reader-crumbs");
  crumb(crumbs, "Map", () => close());
  if (entry.area) crumb(crumbs, entry.area, () => open("area", areaSlug(entry.area)));
  if (entry.group) crumb(crumbs, entry.group);
  crumb(crumbs, entry.name);
  byId("reader-title").textContent = entry.name;
  byId("reader-meta").textContent = [
    entry.kind || "feature",
    "repos: " + (entry.sources || []).join(", "),
    entry.doc === "written" ? (entry.written_at || []).length ? "written for " + entry.written_at.join(", ") : "written" : entry.doc,
  ].join(" · ");
  byId("reader-error").textContent = entry.error || "";

  section(body, "What it does", markdown(entry.what_it_does || "Not written yet."));
  if (entry.walkthrough) section(body, "How it works", markdown(entry.walkthrough));
  section(body, "Technical details", markdown(entry.how_it_works || "Not written yet."));

  const status = el("ul", "status");
  const add = (label, value) => { if (value) status.appendChild(el("li", "", label + ": " + value)); };
  add("Entry points", (entry.entry_points || []).join(", "));
  add("Behind flags", (entry.flags || []).join(", "));
  add("Tests", (entry.test_files || []).length ? entry.test_files.join(", ") : "none found");
  add("Last changed", entry.last_changed);
  add("Marked deprecated", (entry.deprecated || []).join(", "));
  section(body, "Status", status);

  // Mirrors State::leans_on: several calls, or any call into a system.
  const leansOn = (from, to) => {
    const calls = (((entries[from] || {}).calls || {})[to] || {}).count || 0;
    return calls >= 3 || (calls > 0 && (entries[to] || {}).kind === "system");
  };
  const uses = (entry.uses || []).filter((slug) => leansOn(entry.slug, slug));
  const usedBy = (entry.used_by || []).filter((slug) => leansOn(slug, entry.slug));
  const touches = (entry.uses || []).filter((slug) => !uses.includes(slug))
    .concat((entry.used_by || []).filter((slug) => !usedBy.includes(slug)));
  if (uses.length) section(body, "Uses", entryLinks(uses, entries));
  if (usedBy.length) section(body, "Used by", entryLinks(usedBy, entries));
  if (touches.length) section(body, "Also touches", entryLinks([...new Set(touches)], entries));

  const files = el("ul", "files");
  const byFile = new Map();
  for (const unit of groups.get(entry.slug) || []) {
    const key = unit.source + ":" + unit.path;
    if (!byFile.has(key)) byFile.set(key, []);
    if (unit.kind !== "file" && unit.name !== "<top>") byFile.get(key).push(unit.qualified);
  }
  for (const [file, names] of [...byFile.entries()].sort()) {
    const item = el("li");
    item.appendChild(el("code", "", file));
    if (names.length) item.appendChild(el("span", "muted", ": " + names.slice(0, 12).join(", ") + (names.length > 12 ? ", …" : "")));
    files.appendChild(item);
  }
  section(body, "Files", files);
}

function renderAreaDoc(state, area) {
  const entries = state.entries || {};
  const members = Object.values(entries).filter((e) => e.area && areaSlug(e.area) === area.slug).sort((a, b) => a.name.localeCompare(b.name));
  const body = byId("reader-body");
  crumb(byId("reader-crumbs"), "Map", () => close());
  crumb(byId("reader-crumbs"), area.name);
  byId("reader-title").textContent = area.name;
  byId("reader-meta").textContent = "product area · " + members.length + " entries";
  byId("reader-error").textContent = area.doc === "failed" ? "The area page failed to write; the next scan retries." : "";
  section(body, "Summary", markdown(area.summary || "Not written yet."));
  for (const [kind, title] of [["feature", "Features"], ["system", "Systems"]]) {
    const listed = members.filter((e) => (e.kind || "feature") === kind);
    if (!listed.length) continue;
    const groups = [...new Set(listed.map((e) => e.group || ""))].sort((a, b) => (a || "~").localeCompare(b || "~"));
    const box = el("div");
    for (const group of groups) {
      if (groups.length > 1 || group) box.appendChild(el("h3", "", group || "Other"));
      if (group && (area.groups || {})[group]) box.appendChild(markdown(area.groups[group]));
      box.appendChild(entryLinks(listed.filter((e) => (e.group || "") === group).map((e) => e.slug), entries));
    }
    section(body, title, box);
  }
}

function close() {
  history.pushState(null, "", location.pathname);
  fromHash();
}

// Rebuilt only when what it shows changed, so polling never resets a reader's scroll or selection.
function renderReader(state, groups) {
  const reader = byId("reader");
  const target = !selected ? null
    : selected.kind === "area" ? (state.areas || {})[selected.slug]
    : (state.entries || {})[selected.slug];
  reader.hidden = !target;
  byId("bands").hidden = !!target;
  if (!target) {
    readerKey = null;
    return;
  }
  const key = JSON.stringify([selected, target]);
  if (key === readerKey) return;
  readerKey = key;
  clear(byId("reader-body"));
  clear(byId("reader-crumbs"));
  if (selected.kind === "area") renderAreaDoc(state, target);
  else renderEntryDoc(state, target, groups);
}

function renderBand(node, entries, groups, active) {
  clear(node);
  if (entries.length === 0) {
    node.appendChild(el("p", "empty", "none yet"));
    return;
  }
  let heading;
  for (const entry of entries) {
    const label = placement(entry);
    if (label !== heading && entries.some((e) => e.area)) {
      heading = label;
      node.appendChild(el("h3", "group", label || "No area yet"));
    }
    node.appendChild(entryCard(entry, groups.get(entry.slug) || [], active));
  }
}

function renderAreas(state) {
  const areas = Object.values(state.areas || {}).sort((a, b) => a.name.localeCompare(b.name));
  byId("areas-section").hidden = areas.length === 0;
  const node = byId("areas");
  clear(node);
  const entries = Object.values(state.entries || {});
  for (const area of areas) node.appendChild(areaCard(area, entries.filter((e) => e.area && areaSlug(e.area) === area.slug)));
}

function renderUnclaimed(node, units) {
  clear(node);
  if (units.length === 0) {
    node.appendChild(el("p", "empty", "everything is claimed"));
    return;
  }
  const card = el("div", "entry");
  card.appendChild(el("span", "name", "Unclaimed code"));
  card.appendChild(el("span", "sub", units.length + " symbols: dead code, missed entry points or file-level only"));
  card.appendChild(cells(units));
  node.appendChild(card);
}

function renderList(node, slugs, entries, emptyText) {
  clear(node);
  if (slugs.length === 0) {
    node.appendChild(el("li", "empty", emptyText));
    return;
  }
  for (const slug of slugs) node.appendChild(el("li", "", entries[slug] ? entries[slug].name : slug));
}

function render(state) {
  if (!state) return;
  const run = state.run || {};
  const entries = state.entries || {};
  const groups = unitsByEntry(state);
  const active = new Set(run.active || []);
  const all = Object.values(entries).sort((a, b) =>
    (a.area || "~").localeCompare(b.area || "~") || (a.group || "~").localeCompare(b.group || "~") || a.name.localeCompare(b.name));
  const written = all.filter((e) => e.doc === "written").length;
  const today = new Date().toISOString().slice(0, 10);
  const tokens = (state.tokens || {})[today] || { input: 0, output: 0, calls: 0 };

  // A scan saves at least every few seconds while it works; silence means it was stopped.
  const stale = run.running && Date.now() - (run.updated_ms || 0) > STALE_RUN_MS;
  const phase = byId("phase");
  phase.textContent = stale
    ? "stopped mid-run: the next scan picks up where it left off"
    : run.running
      ? run.phase + (run.total ? " " + run.done + "/" + run.total : "")
      : run.phase === "failed" ? "last scan failed" : "idle";
  phase.classList.toggle("running", !!run.running && !stale);
  byId("message").textContent = run.message || "";
  byId("coverage").textContent = state.coverage ? state.coverage.percent.toFixed(1) + "%" : "–";
  byId("docs").textContent = written + " / " + all.length;
  byId("queue-depth").textContent = String((run.queue || []).length);
  byId("tokens").textContent = formatCount(tokens.input + tokens.output) + " · " + tokens.calls + " calls";

  renderAreas(state);
  renderBand(byId("features"), all.filter((e) => (e.kind || "feature") === "feature"), groups, active);
  renderBand(byId("systems"), all.filter((e) => e.kind === "system"), groups, active);
  renderUnclaimed(byId("unclaimed"), groups.get("") || []);
  renderList(byId("active"), run.active || [], entries, "nothing");
  renderList(byId("queue"), run.queue || [], entries, "nothing queued");
  renderReader(state, groups);
}

function minutesAgo(ms) {
  const minutes = Math.max(0, Math.round((Date.now() - ms) / 60000));
  return minutes === 0 ? "just now" : minutes + " min ago";
}

function plural(count, word) {
  return count + " " + word + (count === 1 ? "" : "s");
}

// One line on what the server is doing, from /server.json; hidden for `crew-docs view`.
function serverLine(status) {
  const spend = "$" + status.month_spend.toFixed(2) + " of $" + status.budget_dollars.toFixed(2) + " this month (UTC)";
  if (status.paused) {
    return {
      warn: true,
      text: "Paused: the next update needs about $" + status.paused.needs.toFixed(2) + " and $" + status.paused.left.toFixed(2) +
        " is left this month. Resumes " + status.paused.resumes + " UTC, or restart with a higher limit.",
    };
  }
  if (status.commit_error) return { warn: true, text: "Committing the docs fails: " + status.commit_error };
  if (status.push_error) {
    return { warn: true, text: "Pushing the docs fails, " + plural(status.unpushed, "commit") + " not pushed: " + status.push_error };
  }
  if (status.last_error) return { warn: true, text: status.last_result + ": " + status.last_error };
  if (status.fetch_error) return { warn: true, text: "Some repos could not be fetched, the others still update: " + status.fetch_error };
  const checked = status.checking ? "checking now" : status.last_check_ms ? "checked " + minutesAgo(status.last_check_ms) : null;
  const parts = ["Watching " + plural(status.sources.length, "repo"), checked, status.last_result, spend].filter(Boolean);
  return { warn: false, text: parts.join(" · ") };
}

async function pollServer() {
  const node = byId("server");
  try {
    const response = await fetch("/server.json", { cache: "no-store" });
    if (!response.ok) {
      node.hidden = true;
      return;
    }
    const line = serverLine(await response.json());
    node.textContent = line.text;
    node.classList.toggle("warn", line.warn);
    node.hidden = false;
  } catch (error) {
    node.hidden = true;
  }
}

async function poll() {
  pollServer();
  let running = false;
  try {
    const response = await fetch("/state.json", { cache: "no-store" });
    if (response.ok) {
      lastState = await response.json();
      running = !!(lastState.run && lastState.run.running);
      render(lastState);
    } else {
      byId("phase").textContent = "no map yet: run crew-docs scan";
    }
  } catch (error) {
    byId("phase").textContent = "view server stopped";
  }
  setTimeout(poll, running ? FAST_POLL_MS : SLOW_POLL_MS);
}

byId("reader-back").addEventListener("click", () => close());
window.addEventListener("hashchange", fromHash);
fromHash();
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && selected) close();
});

poll();
