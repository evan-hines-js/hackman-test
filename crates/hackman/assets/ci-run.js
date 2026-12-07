// The graph supplies job names and step definitions. Runtime events describe what actually ran.
const terminal = state => ["Completed", "Failed", "Ended"].includes(state);
function node(tag, text, cls) {
  const n = document.createElement(tag);
  if (text != null) n.textContent = text;
  if (cls) n.className = cls;
  return n;
}
function link(text, href) {
  const a = node("a", text); a.href = href; return a;
}
function badge(state) {
  const n = node("span", state, "ci-state"); n.dataset.state = state; return n;
}
function timestamp(value) { return new Date(value).toLocaleString(); }
function elapsed(ms) {
  if (!Number.isFinite(ms) || ms < 0) return "";
  const s = Math.floor(ms / 1000);
  return s >= 60 ? Math.floor(s / 60) + "m " + s % 60 + "s" : s + "s";
}
function plan(task) {
  const docs = [...task.children].filter(c => c.localName === "documentation");
  const entry = docs.find(c => c.getAttribute("textFormat") === "application/vnd.hackman.actions") ||
    docs.find(c => !c.getAttribute("textFormat"));
  try { return JSON.parse(entry?.textContent); } catch { return {}; }
}
function resultOf(run, id) {
  const raw = run.variables[id + "_result"];
  return typeof raw === "string" ? JSON.parse(raw) : raw;
}
function jobState(run, id, calls) {
  const result = resultOf(run,id);
  if (result) return result.status === "success" ? "Succeeded" : "Failed";
  if (run.active.includes(id) || calls.length) {
    if (run.status === "Incident" || run.status === "Failed") return "Failed";
    if (!terminal(run.status)) return "Running";
    return "Ended";
  }
  return terminal(run.status) ? "Skipped" : "Queued";
}
export async function showRun(id, context) {
  const {content, json, jobs, heading} = context;
  const path = "/api/runs/" + encodeURIComponent(id);
  const first = await json(path);
  const tasks = jobs(first.model);
  if (!tasks.length) throw Error("This workflow contains no CI jobs.");
  let run = first.run;
  const ordered = new Set();
  const visiting = new Set();
  function add(task) {
    if (!task || visiting.has(task) || ordered.has(task)) return;
    visiting.add(task);
    for (const dependency of plan(task).needs || []) add(tasks.find(t => t.id === "job" + dependency));
    ordered.add(task);
  }
  tasks.forEach(add);
  heading(run.name);
  content.removeAttribute("aria-live");
  const meta = node("div",null,"ci-run-meta"), links = node("div",null,"ci-run-links");
  links.append(link("Workflow runs", "/ci/?workflow=" + encodeURIComponent(run.model_id)),
    link("Workflow", "/ci/workflows/" + encodeURIComponent(run.model_id)),
    link("BPMN execution", "/executions/" + encodeURIComponent(id)),
    link("Download execution log", path + "/log"));
  const rawInput = run.variables[tasks[0].id + "_input"];
  const trigger = typeof rawInput === "string" ? JSON.parse(rawInput).event : rawInput?.event;
  if (trigger && typeof trigger === "object" && !Array.isArray(trigger)) {
    const rerun = node("button","Run again");
    rerun.addEventListener("click",async () => {
      rerun.disabled = true;
      try {
        const next = await json("/api/runs",{model_id:run.model_id,version:run.version,variables:trigger});
        location.assign("/ci/builds/" + encodeURIComponent(next.id));
      } catch (error) {
        rerun.disabled=false; connection.textContent=error.message;
      }
    });
    links.append(rerun);
  }
  const layout = node("div",null,"ci-run-layout"), side = node("nav",null,"ci-jobs");
  side.setAttribute("aria-label","Run jobs"); side.append(node("h2","Jobs"));
  const panel = node("section",null,"ci-job-panel"), connection = node("p", "", "ci-connection");
  connection.setAttribute("role","status");
  layout.append(side,panel); content.replaceChildren(meta,links,layout,connection);
  const entries = new Map();
  for (const task of ordered) {
    const name = task.getAttribute("name") || task.id;
    const select = link(name, "#" + encodeURIComponent(task.id));
    side.append(select);
    entries.set(task.id, {name,select,steps:plan(task).steps || [],attempts:new Map()});
  }
  let selected, currentBody, snapshotTimer, stream, liveEnd = false;
  const stepLabel = (step,i) => step.name || step.uses || step.run?.split("\n")[0] || "Step " + (i+1);
  function stepRow(title, step, attempt, index) {
    const row = node("details",null,"ci-step"), summary = node("summary");
    const mark = badge(step.state), time = node("small");
    if (step.start) time.textContent = elapsed((step.end || Date.now()) - step.start);
    const anchor = link("Permalink", "#" + encodeURIComponent(selected) + "/attempt/" + (attempt + 1) + "/step/" + (index + 1));
    anchor.className = "ci-step-link";
    anchor.setAttribute("aria-label", "Permalink to " + title + ", attempt " + (attempt + 1));
    summary.append(mark,node("span",title),time,anchor);
    const output = node("pre",step.text || "", "ci-console");
    output.setAttribute("aria-label","Step output");
    row.append(summary,output);
    row.open = step.open ?? ["Running","Failed"].includes(step.state);
    row.ontoggle = () => { step.open = row.open; };
    step.view = {row,mark,time,output};
    return row;
  }
  function paintStep(step) {
    if (!step.view) return;
    const {row,mark,time} = step.view;
    mark.textContent = mark.dataset.state = step.state;
    if (step.start) time.textContent = elapsed((step.end || Date.now()) - step.start);
    if (step.open === undefined && ["Running","Failed"].includes(step.state)) row.open = true;
  }
  function showJob() {
    const [fragment, attemptPart, attemptNumber, stepPart, stepNumber] = location.hash.slice(1).split("/");
    let key;
    try { key = decodeURIComponent(fragment); } catch { key = ""; }
    const targetAttempt = attemptPart === "attempt" ? Number(attemptNumber) - 1 : -1;
    const targetStep = stepPart === "step" ? Number(stepNumber) - 1 : -1;
    const firstFailed = [...ordered].find(task =>
      jobState(run,task.id,run.worker_calls.filter(call => call.node === task.id)) === "Failed");
    selected = entries.has(key) ? key : (firstFailed || ordered.values().next().value).id;
    const entry = entries.get(selected);
    for (const [id,v] of entries) {
      if (id === selected) v.select.setAttribute("aria-current","true");
      else v.select.removeAttribute("aria-current");
      for (const values of v.attempts.values()) for (const s of values) s.view = null;
    }
    const title = node("h2",entry.name), steps = node("div");
    currentBody = {title,steps, phase:node("p",null,"ci-phase"), archive:node("div")};
    panel.replaceChildren(title,currentBody.phase,steps,currentBody.archive);
    for (const [attempt,values] of entry.attempts) {
      if (entry.attempts.size > 1) steps.append(node("h3","Attempt " + (attempt+1)));
      values.forEach((step, index) => {
        const targeted = selected === key && attempt === targetAttempt && index === targetStep;
        if (targeted) step.open = true;
        const row = stepRow(stepLabel(entry.steps[index] || {},index),step,attempt,index);
        steps.append(row);
        if (targeted) row.scrollIntoView({block:"nearest"});
      });
    }
    showPhase(); showArchive();
  }
  function showPhase() {
    const latest = run.worker_calls.findLast(call => call.node === selected);
    const text = run.status === "Incident" && run.active.includes(selected) ? run.detail :
      !terminal(run.status) && latest && latest.event !== "Worker finished" ? latest.event : "";
    currentBody.phase.textContent = text || "";
  }
  function showArchive() {
    const report = resultOf(run,selected), fields = report?.outputs || {};
    const n = currentBody.archive;
    if (n.childNodes.length || !report) return;
    for (const [label,value] of [["Job output",fields.stdout],["Standard error",fields.stderr],["Failure",report.message]]) {
      if (!value) continue;
      const details = node("details",null,"ci-step"), pre = node("pre",value,"ci-console");
      details.append(node("summary",label),pre); n.append(details);
    }
  }
  function makeAttempt(entry,attempt) {
    const steps = entry.steps.map(() => ({text:"",state:"Queued"}));
    entry.attempts.set(attempt,steps);
    return steps;
  }
  let checkedArtifacts = false;
  async function showArtifacts() {
    if (checkedArtifacts || !terminal(run.status)) return;
    checkedArtifacts = true;
    const url = "/build-artifacts/" + encodeURIComponent(run.id) + "/";
    try {
      const response = await fetch(url,{headers:{Accept:"application/json"},cache:"no-store"});
      if (response.status === 404) return;
      if (!response.ok) throw Error("Artifact storage returned HTTP " + response.status);
      // Older artifact browsers serve their run listing as HTML at the same URL.
      const isManifest = response.headers.get("content-type")?.includes("application/json");
      const files = isManifest ? Object.entries((await response.json()).files) : [];
      const listing = link("Published artifacts",url);
      links.append(listing);
      if (!files.length) return;
      const section = node("section",null,"ci-job-panel"), list = node("ul");
      section.setAttribute("aria-label","Published artifacts");
      section.append(node("h2","Artifacts"),list);
      for (const [name,metadata] of files) {
        const item = node("li");
        item.append(link(name,url + encodeURIComponent(name)), " · " + Number(metadata.bytes).toLocaleString() + " bytes");
        list.append(item);
      }
      layout.after(section);
    } catch {
      const retry = node("button","Retry artifact lookup");
      retry.onclick = () => {retry.remove();checkedArtifacts = false;showArtifacts();};
      links.append(retry);
    }
  }
  function updateSnapshot() {
    for (const [id,entry] of entries) {
      const calls = run.worker_calls.filter(c => c.node === id);
      const state = jobState(run,id,calls);
      const age = calls.findLast(c => Number.isFinite(c.elapsed_ms));
      entry.select.replaceChildren(node("span",entry.name),badge(state),node("small",age ? elapsed(age.elapsed_ms) : ""));
      for (const batch of entry.attempts.values()) batch.forEach(s => {
        if (!s.received) {
          s.state = state === "Skipped" ? "Skipped" : terminal(run.status) ? "Unreported" : "Queued";
        } else if (liveEnd && s.state === "Running") {
          s.state = "Interrupted";
        }
        paintStep(s);
      });
    }
    meta.replaceChildren(badge(run.ci_status),node("strong","Run " + run.id.slice(0,8)),
      node("span","Published v" + run.version),node("time",timestamp(run.started)));
    showArtifacts();
    if (selected) { showPhase(); showArchive(); }
  }
  for (const entry of entries.values()) makeAttempt(entry,0);
  showJob(); updateSnapshot();
  window.addEventListener("hashchange",showJob);
  function accept(event) {
    const data = JSON.parse(event.data), entry = entries.get(data.node);
    if (!entry || !entry.steps[data.step]) return;
    let values = entry.attempts.get(data.attempt);
    if (!values) {
      values = makeAttempt(entry,data.attempt);
      if (selected === data.node) showJob();
    }
    const step = values[data.step];
    step.received = true;
    if (data.type === "log") {
      step.text += data.text;
      const output = step.view?.output;
      if (output) {
        const follow = output.scrollHeight - output.scrollTop - output.clientHeight < 8;
        output.append(document.createTextNode(data.text));
        if (follow) output.scrollTop = output.scrollHeight;
      }
    } else if (data.type === "started") {
      step.start = data.time; step.state = "Running";
    } else if (data.type === "finished") {
      step.end = data.time; step.state = data.state;
    }
    paintStep(step);
  }
  async function reload() {
    try {
      run = (await json(path)).run; updateSnapshot();
    } catch (e) { connection.textContent = e.message; }
    if (!liveEnd && !terminal(run.status)) snapshotTimer = setTimeout(reload,2500);
  }
  stream = new EventSource("/api/ci/builds/" + encodeURIComponent(id) + "/events");
  stream.onmessage = accept;
  stream.onopen = () => { connection.textContent = terminal(run.status) ? "" : "Following live output"; };
  stream.onerror = () => { connection.textContent = "Reconnecting to run output…"; };
  stream.addEventListener("complete",() => {
    liveEnd = true; stream.close(); connection.textContent = "";
    clearTimeout(snapshotTimer); reload();
  });
  if (!terminal(run.status)) snapshotTimer = setTimeout(reload,2500);
  window.addEventListener("pagehide",()=>{stream.close();clearTimeout(snapshotTimer);},{once:true});
}
