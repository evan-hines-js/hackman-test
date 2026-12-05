"use strict";
const byId = (id) => document.getElementById(id);
const query = new URLSearchParams(location.search);
const runId = location.pathname.match(/^\/runs\/([^/]+)$/)?.[1];
const date = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });

let org, role, endpoint, lastResponse;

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
function runsPath(id = "", before = "") {
  const q = new URLSearchParams({org});
  if (before) q.set("before", before);
  return "/runs" + (id ? "/" + encodeURIComponent(id) : "") + "?" + q;
}
async function request(path, options) {
  const response = await fetch(path, { cache: "no-store", ...options });
  if (response.status === 401) location.replace("/sign-in");
  if (!response.ok) { const body = await response.json().catch(() => ({})); throw Error(body.error || response.statusText || "Request failed"); }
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
    for (const label of ["Workflow", "Repository", "Status", "Submitted"]) headings.append(el("th", label));
    const body = table.createTBody();
    for (const run of page.runs) {
      const row = body.insertRow();
      row.insertCell().append(link(run.workflow || run.id, path(run.id)));
      row.insertCell().textContent = run.repository || "—";
      row.insertCell().append(badge(run.conclusion || run.status));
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
function runView(run, bpmn = endpoint + "/bpmn") {
  const open = new Set(Array.from(document.querySelectorAll("details[open]"), node => node.id));
  const area = el("div");
  byId("title").textContent = run.workflow || run.id;
  document.title = byId("title").textContent + " · Brokkr";
  const meta = el("div", undefined, "meta");
  meta.append(badge(run.conclusion || run.status));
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
    head.append(el("h2", job.name), badge(job.conclusion || job.status));
    card.append(head);
    if (job.runner) card.append(el("p", "Runner · " + job.runner, "meta"));
    job.steps.forEach((step, i) => {
      const detail = el("details");
      detail.id = "log-" + j + "-" + i;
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
  const serialized = JSON.stringify(data);
  if (serialized !== lastResponse) {
    const view = runId ? runView(data) : historyView(data);
    byId("content").replaceChildren(view);
    lastResponse = serialized;
  }
  byId("message").textContent = "";
}
function follow() {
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
  const page = location.pathname === "/" ? "repositories" : location.pathname.split("/")[1];
  for (const tab of ["repositories","runs","runners"]) {
    const nav = byId("nav-"+tab);
    nav.href = orgPage("/"+tab);
    if (page===tab) nav.setAttribute("aria-current","page");
  }
  byId("message").textContent="";
  if (page==="repositories") return repositoriesPage();
  if (page==="runners") return runnersPage();
  titled("Workflow runs");
  endpoint = "/api/orgs/" + encodeURIComponent(org) + "/runs";
  if (runId) {
    byId("back").hidden = false;
    byId("back-link").href = runsPath();
    endpoint += "/" + encodeURIComponent(runId);
  } else if (query.has("before")) {
    endpoint += "?" + new URLSearchParams({before:query.get("before")});
  }
  follow();
}
if (!byId("preview-data")) init().catch(err => { byId("message").textContent = err.message; });
