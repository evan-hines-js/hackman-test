"use strict";
const byId = (id) => document.getElementById(id);
const query = new URLSearchParams(location.search);
const runId = location.pathname.match(/^\/runs\/([^/]+)$/)?.[1];
const date = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });

let org, role, endpoint, lastResponse, runComplete = false;

function el(tag, text, className) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  if (className) node.className = className;
  return node;
}
function link(label, href) {
  const a = el("a", label);
  a.href = href;
  return a;
}
function runsPath(id = "", before = "", repository = query.get("repository")) {
  const q = new URLSearchParams({org});
  if (before) q.set("before", before);
  if (repository) q.set("repository", repository);
  return "/runs" + (id ? "/" + encodeURIComponent(id) : "") + "?" + q;
}
async function request(path, options) {
  const response = await fetch(path, { cache: "no-store", ...options });
  if (response.status === 401) location.replace("/sign-in");
  if (!response.ok) {
    const type = response.headers.get("content-type") || "";
    const detail = type.includes("application/json")
      ? (await response.json().catch(() => ({}))).error
      : type.startsWith("text/plain") ? await response.text() : "";
    throw Object.assign(Error(detail || response.statusText || "Request failed"), {status:response.status});
  }
  return response;
}
function badge(state) {
  const code = ({succeeded:"success", failed:"failure", inProgress:"running", canceled:"cancelled"})[state] || state || "pending";
  const b = el("span", code.replaceAll("_"," "), "status");
  b.dataset.state = code;
  return b;
}
function historyView(page, path = runsPath) {
  const area = el("div");
  if (!page.runs.length) {
    area.append(el("p", "No workflow runs on this page."));
  } else {
    const panel = el("div", undefined, "panel");
    const table = el("table");
    const headings = table.createTHead().insertRow();
    for (const label of ["Workflow", "Repository", "Revision", "Status", "Submitted"]) headings.append(el("th", label));
    const body = table.createTBody();
    for (const run of page.runs) {
      const row = body.insertRow();
      row.insertCell().append(link(run.workflow || run.id, path(run.id)));
      const repoCell = row.insertCell();
      if (run.repository) repoCell.append(link(run.repository, path("", "", run.repository)));
      else repoCell.textContent = "—";
      const gitRef = run.git_ref?.replace(/^refs\/(heads|tags)\//, "");
      const revision = row.insertCell();
      revision.textContent = [gitRef, run.sha?.slice(0, 8)].filter(Boolean).join(" · ") || "—";
      if (run.sha) revision.title = run.sha;
      row.insertCell().append(badge(run.search_outcome || run.conclusion || run.status));
      const when = el("time", date.format(new Date(run.submitted_ms)));
      when.dateTime = new Date(run.submitted_ms).toISOString();
      row.insertCell().append(when);
    }
    panel.append(table);
    area.append(panel);
  }
  const nav = el("nav", undefined, "actions");
  if (query.has("before")) nav.append(link("Latest runs", path()));
  if (page.next) nav.append(link("Older runs →", path("", page.next)));
  area.append(nav);
  return area;
}
function updateElapsed() {
  for (const clock of document.querySelectorAll("time[data-started]")) {
    const seconds = Math.max(0, Math.floor((Date.now() - Number(clock.dataset.started)) / 1000));
    clock.textContent = Math.floor(seconds / 60) + "m " + (seconds % 60) + "s elapsed";
  }
}
function searchArtifacts(outputs, parent) {
  if (!outputs) return;
  if (outputs.tool_call_limit !== undefined) parent.append(el("p", "Tool calls used: " + outputs.tool_calls_used + " of " + outputs.tool_call_limit + "."));
  const notes = JSON.parse(outputs.limitations || "[]");
  if (notes.length) {
    const list = el("ul");
    for (const note of notes) list.append(el("li", note));
    parent.append(el("h3", "Evidence gaps"), list);
  }
  if (outputs.draft) {
    const draft = el("details", undefined, "knowledge-record");
    draft.append(el("summary", "Unverified model draft"), el("pre", outputs.draft));
    parent.append(draft);
  }
  const reads = JSON.parse(outputs.source_reads || "[]");
  if (!reads.length && !outputs.omitted_reads) {
    if (outputs.source_reads) parent.append(el("p", "No completed tool reads were recorded."));
    return;
  }
  const section = el("section", undefined, "sheet");
  section.append(el("h2", "Records read by the agent"));
  for (const read of reads) {
    const entry = el("details");
    let output = read.output;
    try { output = JSON.stringify(JSON.parse(output), null, 2); } catch { /* Plain-text tool output. */ }
    entry.append(el("summary", read.tool), el("pre", output));
    section.append(entry);
  }
  if (outputs.omitted_reads) section.append(el("p", outputs.omitted_reads + " tool responses exceeded the evidence storage limit."));
  parent.append(section);
}
function runView(run, bpmn = endpoint + "/bpmn") {
  const open = new Set(Array.from(document.querySelectorAll("details[open]"), node => node.id));
  const area = el("div");
  byId("title").textContent = run.workflow || run.id;
  document.title = byId("title").textContent + " · Hackman";
  const meta = el("div", undefined, "meta");
  const searchOutcome = run.jobs.length === 1 && run.jobs[0].outputs?.search_outcome;
  meta.append(badge(searchOutcome || run.conclusion || run.status));
  for (const value of [run.repository, run.ref, run.sha?.slice(0, 12)]) {
    if (value) meta.append(el("span", value));
  }
  const download = link("Download BPMN", bpmn);
  download.download = "workflow.bpmn";
  meta.append(download);
  if (!run.conclusion && ["owner", "admin", "maintainer"].includes(role)) {
    const cancel = el("button", "Cancel run");
    cancel.onclick = async () => {
      cancel.disabled = true;
      try {
        await request(endpoint + "/cancel", {method:"POST"});
        await refresh();
      } catch (err) { byId("message").textContent = err.message; }
      finally { cancel.disabled = false; }
    };
    meta.append(cancel);
  }
  area.append(meta);
  run.jobs.forEach((job, j) => {
    const card = el("article");
    const head = el("div", undefined, "job");
    head.append(el("h2", job.name), badge(job.outputs?.search_outcome || job.conclusion || job.status));
    card.append(head);
    if (job.environment) {
      const info = el("div", undefined, "meta");
      info.append(el("span", "Environment · " + job.environment.target.name));
      const approved = job.environment.review?.approved;
      if (approved) info.append(el("span", "Approved by " + approved.by));
      if (job.status === "waiting_for_approval" && ["owner", "admin"].includes(role)) {
        const approve = el("button", "Approve job");
        approve.onclick = async () => {
          approve.disabled = true;
          try {
            await request(endpoint + "/jobs/" + j + "/approve-environment", {method:"POST"});
            await refresh();
          } catch (err) { byId("message").textContent = err.message; }
          finally { approve.disabled = false; }
        };
        info.append(approve);
      }
      card.append(info);
    }
    if (job.runner) card.append(el("p", "Runner · " + job.runner, "meta"));
    if (job.agent && job.status === "running" && job.started_ms) {
      const timing = el("p", undefined, "meta");
      const clock = el("time");
      clock.dataset.started = job.started_ms;
      clock.dateTime = new Date(job.started_ms).toISOString();
      timing.append(clock, el("span", Math.ceil(job.timeout_ms / 60000) + " min limit"));
      card.append(timing);
    }
    if (job.log) card.append(el("pre", job.log));
    for (const issue of job.issues || []) {
      if (issue.message) card.append(el("p", issue.message));
    }
    if (job.conclusion && ["failure","timed_out","cancelled"].includes(job.conclusion)) {
      const label = {failure:"Job failed.", timed_out:"Job reached its time limit.", cancelled:"Job was cancelled."};
      card.append(el("p", label[job.conclusion] + (job.log || job.steps.length || job.issues?.length ? "" : " No diagnostic log was recorded.")));
    }
    if (job.agent && job.outputs?.result) {
      card.append(el("h3", "Agent response"), el("pre", job.outputs.result));
    }
    if (job.agent) searchArtifacts(job.outputs, card);
    const timeline = [...job.steps, ...(job.runner_steps || [])];
    timeline.sort((a, b) => (a.order ?? Infinity) - (b.order ?? Infinity));
    timeline.forEach((step, i) => {
      const detail = el("details");
      detail.id = "log-" + j + "-" + (step.id || i);
      detail.open = open.has(detail.id);
      const summary = el("summary", step.name || "Step " + (i + 1));
      summary.append(badge(step.conclusion || step.status || (job.conclusion === "skipped" ? "skipped" : undefined)));
      detail.append(summary, el("pre", step.log || "No log output."));
      card.append(detail);
    });
    area.append(card);
  });
  return area;
}
async function refresh() {
  const data = await (await request(endpoint)).json();
  runComplete = Boolean(runId && data.conclusion);
  const serialized = JSON.stringify(data);
  if (serialized !== lastResponse) {
    const view = runId ? runView(data) : historyView(data);
    byId("content").replaceChildren(view);
    lastResponse = serialized;
  }
  byId("message").textContent = "";
}
function follow() {
  if (runId) window.setInterval(updateElapsed, 1000);
  const stream = new EventSource("/api/orgs/" + encodeURIComponent(org) + "/events");
  let active = false, pending = false;
  async function update() {
    if (document.hidden) return;
    pending = true;
    if (active) return;
    active = true;
    try {
      while (pending) {
        pending = false;
        await refresh();
      }
    } catch (err) { byId("message").textContent = err.message; }
    finally { active = false; }
  }
  if (runId) window.setInterval(() => { if (!runComplete) update(); }, 5000);
  stream.onmessage = update;
  stream.onerror = update;
  document.addEventListener("visibilitychange", update);
  update();
}
async function init() {
  const account = await (await request("/api/account")).json();
  const groups = Object.keys(account.organizations).sort();
  const selected = query.get("org") || sessionStorage.getItem("brokkr.org");
  org = groups.includes(selected) ? selected : groups[0];
  if (!org || (query.has("org") && org !== selected)) throw Error("Organization access denied.");
  role = account.organizations[org].role;
  sessionStorage.setItem("brokkr.org", org);
  byId("account").textContent = account.login;
  for (const g of groups) byId("org").add(new Option(g, g, false, g === org));
  byId("org").onchange = () => location.assign("/switch/" + encodeURIComponent(byId("org").value));
  const page = location.pathname.split("/")[1] || "agents";
  const manages = ["owner","admin","maintainer"].includes(role);
  const areas = [
    {home:"agents", pages:[["agents","Agents"]]},
    {home:"search", pages:[["search","Knowledge base"],["reviews","Pull requests"]]},
    {home:"knowledge", pages:[["knowledge","Knowledge catalog"],["profiles","Agent profiles"],["repositories","Connections"],["runners","Workers"],["runs","Run history"]]},
    {home:"policies", pages:[["policies","Sandbox policies"]]}
  ];
  const area = areas.find(a=>a.pages.some(([route])=>route===page));
  for (const entry of areas) {
    const nav = byId("personas").querySelector('[data-home="'+entry.home+'"]');
    nav.href = orgPage("/"+entry.home);
    nav.hidden = !["agents","search"].includes(entry.home) && !manages;
    if (entry === area) nav.setAttribute("aria-current","location");
  }
  if (area && area.pages.length > 1 && (area.home === "search" || manages)) {
    for (const [route,label] of area.pages) {
      const section=link(label,orgPage("/"+route));
      if (route === page) section.setAttribute("aria-current","page");
      byId("sections").append(section);
    }
  }
  byId("message").textContent="";
  if (page==="agents") return agentsPage();
  if (page==="search") return searchPage();
  if (page==="knowledge") return knowledgePage();
  if (page==="profiles") return policiesPage("platform");
  if (page==="reviews") return reviewsPage();
  if (page==="repositories") return repositoriesPage();
  if (page==="runners") return runnersPage();
  if (page==="policies") return policiesPage();
  const repository = query.get("repository");
  titled(repository ? repository + " runs" : "Workflow runs");
  endpoint = "/api/orgs/" + encodeURIComponent(org) + "/runs";
  if (runId) {
    byId("back").hidden = false;
    byId("back-link").href = runsPath();
    if (repository) byId("back-link").textContent = "← " + repository + " runs";
    endpoint += "/" + encodeURIComponent(runId);
  } else {
    const filters = new URLSearchParams();
    if (repository) {
      filters.set("repository", repository);
      byId("back").hidden = false;
      byId("back-link").href = runsPath("", "", null);
      byId("back-link").textContent = "← All workflow runs";
    }
    if (query.has("before")) filters.set("before", query.get("before"));
    if (filters.size) endpoint += "?" + filters;
  }
  follow();
}
if (!byId("preview-data")) init().catch(err => { byId("message").textContent = err.message; });
