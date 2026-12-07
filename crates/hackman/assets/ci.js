import {showRun} from "./ci-run.js";
import {stepSecurity} from "./step-security.js";
const content = document.querySelector("#ci-content");
function el(tag, text, href) {
  const element = document.createElement(tag);
  if (text != null) element.textContent = text;
  if (href) element.href = href;
  return element;
}
async function json(path,body,method="POST") {
  const response = await fetch(path, body===undefined ? {cache:"no-store"} : {method,headers:{"Content-Type":"application/json"},body:JSON.stringify(body)});
  if (!response.ok) throw Error((await response.json().catch(()=>({}))).error || "Request failed (HTTP " + response.status + ").");
  return response.json();
}
function heading(title) {
  document.querySelector("#heading").textContent = title;
  document.title = title + " · Hackman CI";
}
function card(title) {
  const item = el("article");
  item.append(el("h2", title));
  return item;
}
async function builds() {
  const workflowId = new URLSearchParams(location.search).get("workflow");
  const [runs, workflows] = await Promise.all([json("/api/ci/builds"), json("/api/ci/workflows")]);
  const workflow = workflows.find(item => item.id === workflowId);
  const choices = new Map(workflows.map(item => [item.id, item.name]));
  for (const run of runs) {
    if (!choices.has(run.model_id)) choices.set(run.model_id, run.name);
  }
  heading(workflowId && choices.has(workflowId) ? choices.get(workflowId) + " runs" : "Workflow runs");
  const picker = el("select");
  picker.setAttribute("aria-label", "Select workflow");
  picker.add(new Option("All workflows", ""));
  for (const [id, name] of [...choices].sort((a,b) => a[1].localeCompare(b[1]))) {
    picker.add(new Option(name, id));
  }
  picker.value = workflowId || "";
  picker.onchange = () => location.assign(picker.value ? "/ci/?workflow=" + encodeURIComponent(picker.value) : "/ci/");
  const filter = el("input"); filter.type = "search"; filter.placeholder = "Filter workflow runs";
  filter.setAttribute("aria-label","Filter workflow runs");
  const list = el("div"); list.className = "ci-runs";
  function render() {
    const term = filter.value.toLowerCase().trim();
    const rows = runs.filter(run => (!workflowId || run.model_id === workflowId) &&
      [run.name, run.ci_status, run.id].join(" ").toLowerCase().includes(term)).map(run => {
      const row = el("a",null,"/ci/builds/" + encodeURIComponent(run.id));
      const state = el("span",run.ci_status); state.className = "ci-state"; state.dataset.state = run.ci_status;
      const name = el("div"); name.append(el("strong",run.name),el("small","Run " + run.id.slice(0,8) + " · Published v" + run.version));
      row.append(state,name,el("time",new Date(run.started).toLocaleString())); return row;
    });
    list.replaceChildren(...(rows.length ? rows : [el("p",term ? "No matching runs." : "No workflows have run yet.")]));
  }
  filter.oninput = render;
  render();
  const controls = el("div");
  controls.className = "ci-run-links";
  controls.append(picker, filter);
  if (workflow) controls.append(el("a", "Open workflow", "/ci/workflows/" + encodeURIComponent(workflow.id)));
  content.replaceChildren(controls, list);
}
function jobs(model) {
  const xml = typeof model.xml==="string"?new DOMParser().parseFromString(model.xml,"application/xml"):model.xml;
  return [...xml.getElementsByTagNameNS("*", "serviceTask")].filter(task =>
    task.getAttributeNS("urn:niro:bpmn:1", "jobType") === "gha-job" ||
    [...task.children].some(child => child.getAttribute("textFormat") === "application/vnd.hackman.actions"));
}
async function workflows() {
  heading("Workflows");
  const list=await json("/api/ci/workflows");
  content.replaceChildren(...list.map(w=>{const item=card(w.name);item.append(el("p",w.version?"Published v"+w.version:"Draft"),el("a","Open workflow","/ci/workflows/"+encodeURIComponent(w.id)));return item;}));
  if(!list.length)content.append(el("p","Upload a GitHub Actions YAML file to create your first workflow."));
}
async function workflow(id) {
  const path="/api/models/"+encodeURIComponent(id), d=await json(path);
  const xml=new DOMParser().parseFromString(d.model.xml,"application/xml");
  const tasks=jobs({xml});
  if(!tasks.length)throw Error("This model contains no CI jobs.");
  heading(d.model.name);
  const actions=el("article"),message=el("p"),publish=el("button","Publish draft"),run=el("button","Run published workflow");
  const variables=el("textarea");variables.value="{}";variables.setAttribute("aria-label","Workflow inputs (JSON)");
  function button(fn){return async()=>{publish.disabled=run.disabled=true;try{await fn();}catch(e){message.textContent=e.message;publish.disabled=false;run.disabled=!d.version;}};}
  publish.onclick=button(async()=>{await json(path+"/publish",{edit:d.edit,model:d.model});await workflow(id);});
  run.disabled=!d.version;run.onclick=button(async()=>{const r=await json("/api/runs",{model_id:id,version:d.version,variables:JSON.parse(variables.value)});location.assign("/ci/builds/"+encodeURIComponent(r.id));});
  const details=el("details");details.append(el("summary","Workflow inputs (JSON)"),variables);
  const save=el("button","Save step requests");save.hidden=true;
  save.onclick=button(async()=>{await json(path,{edit:d.edit,model:d.model},"PUT");await workflow(id);});
  actions.append(save,el("p",d.version?"Published v"+d.version:"Draft"),details,publish," ",run," · ",el("a","Workflow runs","/ci/?workflow="+encodeURIComponent(id))," · ",el("a","Open BPMN model","/models/"+encodeURIComponent(id)),message);
  content.replaceChildren(actions);
  for(const t of tasks){
    const item=card(t.getAttribute("name")||t.id);
    const doc=[...t.children].find(n=>n.localName==="documentation"&&(!n.getAttribute("textFormat")||n.getAttribute("textFormat")==="application/vnd.hackman.actions"));
    const plan=JSON.parse(doc.textContent),list=el("ol");
    for(const s of plan.steps){
      const row=el("li",s.name||s.uses||s.run);
      const req=JSON.parse(s.env?.HACKMAN_SECURITY||"{}");
      row.append(stepSecurity(req,r=>{
        s.env??={};s.env.HACKMAN_SECURITY=JSON.stringify(r);
        doc.textContent=JSON.stringify(plan);d.model.xml=new XMLSerializer().serializeToString(xml);
        save.hidden=false;run.disabled=true;message.textContent="Publish this draft to run with the updated requests.";
      }));list.append(row);
    }
    item.append(list);content.append(item);
  }
}
const dialog=document.querySelector("#import"),form=dialog.querySelector("form");
document.querySelector("#upload").onclick=()=>dialog.showModal();
document.querySelector("#cancel-import").onclick=()=>dialog.close();
form.onsubmit=async event=>{
  event.preventDefault();const f=form.querySelector("input").files[0],b=form.querySelector("button:last-child");
  b.disabled=true;
  try{if(!f||!/[.]ya?ml$/i.test(f.name))throw Error("Choose a .yml or .yaml file.");const d=await json("/api/import/gha",{yaml:await f.text()});location.assign("/ci/workflows/"+encodeURIComponent(d.id));}
  catch(e){form.querySelector("[role=alert]").textContent=e.message;b.disabled=false;}
};
function duration(seconds) {
  if (!Number.isFinite(seconds)) return "—";
  if (seconds < 60) return Math.max(0, seconds).toFixed(1) + " s";
  return Math.floor(seconds / 60) + "m " + Math.floor(seconds % 60) + "s";
}
function conformance() {
  heading("Runner conformance");
  const trigger = document.querySelector("#upload");
  trigger.textContent = "Run conformance";
  const info = el("p"), error = el("p"), table = el("table");
  info.setAttribute("role", "status");
  error.setAttribute("role", "alert");
  content.removeAttribute("aria-live");
  table.className = "qualification";
  const head = table.createTHead().insertRow();
  for (const title of ["Fixture", "GitHub stock runner", "Elapsed", "Playlet runner", "Elapsed"]) {
    const th = el("th", title);
    th.scope = "col";
    head.append(th);
  }
  const body = table.createTBody();
  const footer = table.createTFoot();
  function timingRow(label) {
    const row = footer.insertRow();
    const title = el("th", label);
    title.scope = "row";
    row.append(title);
    return [0, 1].map(() => ({count: row.insertCell(), time: row.insertCell()}));
  }
  const parallel = timingRow("Parallel fixtures");
  const sequential = timingRow("Sequential fixtures");
  const totals = timingRow("First fixture to last");
  function phaseSummary(cells, rows, now) {
    const started = rows.filter(c => Number.isFinite(c.started));
    if (!started.length) {
      cells.count.textContent = "—";
      cells.time.textContent = "—";
      return;
    }
    const end = Math.max(...started.map(c => c.finished ?? now));
    cells.count.textContent = started.filter(c => Number.isFinite(c.finished)).length + " finished";
    cells.time.textContent = duration(end - Math.min(...started.map(c => c.started)));
  }
  const failuresOnly = el("input");
  failuresOnly.type = "checkbox";
  const filter = el("label");
  filter.className = "qualification-filter";
  filter.append(failuresOnly, "Show failures only");
  const empty = el("p", "No failures recorded in either pool.");
  empty.hidden = true;
  function filterRows() {
    let visible = 0;
    for (const row of body.rows) {
      row.hidden = failuresOnly.checked && row.dataset.failed !== "true";
      if (!row.hidden) visible++;
    }
    empty.hidden = !failuresOnly.checked || visible > 0;
  }
  failuresOnly.onchange = filterRows;
  const timingNote = el("p", "Fixture times include waiting for a runner, sandbox setup, and job execution.");
  content.replaceChildren(info, error, timingNote, filter, table, empty);
  let timer;
  async function load(start = false) {
    clearTimeout(timer);
    trigger.disabled = true;
    try {
      const run = await json("/ci/qualification", start ? {} : undefined);
      const running = run.status === "Running";
      const now = run.finished || Date.now() / 1000;
      const pools = ["stock", "playlet"].map(k => run.pools[k] || {});
      const cases = pools.map(p => new Map((p.cases || []).map(c => [c.name, c])));
      const summaries = cases.map((m, i) => {
        const rows = [...m.values()];
        const passed = rows.filter(c => c.state === "Passed").length;
        const failed = rows.filter(c => c.state === "Failed").length;
        const done = passed + failed;
        const started = rows.filter(c => Number.isFinite(c.started)).map(c => c.started);
        const finished = rows.filter(c => Number.isFinite(c.finished)).map(c => c.finished);
        const end = done === run.inventory.length ? Math.max(...finished) : now;
        phaseSummary(parallel[i], rows.filter(c => c.phase === "parallel"), now);
        phaseSummary(sequential[i], rows.filter(c => c.phase === "sequential"), now);
        totals[i].count.textContent = done + " / " + run.inventory.length + " finished";
        totals[i].time.textContent = duration(started.length ? end - Math.min(...started) : NaN);
        return (i ? "Playlet " : "Stock ") + passed + " passed, " + failed + " failed" +
          (running && !started.length ? ", " + (pools[i].ready || 0) + " ready" : "");
      });
      const allFinished = cases.every(m => m.size === run.inventory.length &&
        [...m.values()].every(c => c.finished));
      const begun = cases.some(m => [...m.values()].some(c => c.started));
      const phase = running ? (allFinished ? "Releasing runners" : begun ? "Running fixtures" : "Starting runners") : run.status;
      info.textContent = run.id ? [phase, "Started " + new Date(run.started * 1000).toLocaleTimeString(),
        duration(now - run.started), ...summaries, run.message].filter(Boolean).join(" · ") :
        run.inventory.length + " fixtures";
      error.textContent = "";
      body.replaceChildren();
      for (const name of run.inventory) {
        const row = body.insertRow(), label = el("th", name.replaceAll("_", " "));
        label.scope = "row";
        if (cases.some(pool => pool.get(name)?.phase === "sequential")) {
          label.append(el("small", "Sequential"));
        }
        row.append(label);
        for (const map of cases) {
          const c = map.get(name) || {};
          const unfinished = !c.state || ["Queued", "Running"].includes(c.state);
          const state = run.status === "Interrupted" && unfinished ? "Interrupted" : c.state || (running ? "Queued" : "Ready");
          const cell = row.insertCell();
          cell.dataset.state = state;
          cell.textContent = state;
          if (c.reason) cell.append(el("small", c.reason));
          if (state === "Failed") {
            row.dataset.failed = "true";
            for (const job of c.jobs || []) {
              if (["queued", "running", "pending"].includes(job.status)) continue;
              for (const step of job.steps || []) {
                const mismatches = (step.checks || []).filter(check => !check.matched).map(check => check.check);
                if (step.expected && step.expected !== step.status)
                  mismatches.unshift("Expected " + step.expected + ", got " + step.status);
                if (mismatches.length)
                  cell.append(el("small", job.name + " / " + step.name + " · " + mismatches.join(" · ")));
              }
            }
          }
          row.insertCell().textContent = duration(c.started ? (c.finished || now) - c.started : NaN);
        }
      }
      filterRows();
      trigger.disabled = running;
      if (running) timer = setTimeout(load, 2000);
    } catch (e) {
      error.textContent = "Could not reach the suite controller. " + e.message;
      trigger.disabled = false;
      timer = setTimeout(load, 5000);
    }
  }
  trigger.onclick = () => load(true);
  return load();
}
async function refresh() {
  try {
    const [, , page, id] = location.pathname.split("/");
    if (page === "workflows") { if(id) await workflow(id); else await workflows(); }
    else if (page === "conformance") await conformance();
    else if (page === "builds" && id) await showRun(id,{content,json,jobs,heading});
    else await builds();
  } catch (error) { content.replaceChildren(el("p",error.message)); }
}
refresh();
