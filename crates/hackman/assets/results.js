import { el, btn } from "./diagram.js";

const title = (key) => key.replace(/_/g, " ").replace(/^./, c => c.toUpperCase());
const time = (ms) => ms == null ? "" : new Date(ms).toLocaleTimeString();

function duration(ms) {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  return seconds < 60 ? seconds + "s" : Math.floor(seconds / 60) + "m " + seconds % 60 + "s";
}

export function executionProgress(run, name) {
  const calls = run.worker_calls || [];
  const open = new Map();
  let completed = 0;
  for (const call of calls) {
    const key = JSON.stringify([call.task, call.attempt]);
    if (call.event === "Worker started") open.set(key, {start: call, latest: call});
    else if (call.event === "Worker finished") {
      open.delete(key);
      if (call.outcome === "completed") completed++;
    } else if (open.has(key)) open.get(key).latest = call;
  }
  const strip = el("div", null, {className:"run-progress"});
  const terminal = ["Completed", "Failed", "Ended", "Incident"].includes(run.status);
  if (!terminal) for (const {start, latest} of open.values()) {
    const line = el("div", null, {className:"live-step"});
    line.append(el("strong", start.node ? name(start.node) : start.service),
      el("span", latest.event === "Worker started" ? "Worker accepted task" : latest.event),
      el("small", duration(Date.now() - start.timestamp_ms) + " elapsed"));
    strip.append(line);
  }
  if (completed) strip.append(el("small", completed + (completed === 1 ? " worker call completed" : " worker calls completed")));
  return strip;
}

function valueView(value) {
  if (value === null) return el("span", "null");
  if (Array.isArray(value)) {
    if (!value.length) return el("span", "None");
    const list = el("ul", null, { className: "value-list" });
    for (const entry of value) {
      const item = el("li");
      item.append(valueView(entry));
      list.append(item);
    }
    return list;
  }
  if (typeof value !== "object") return el("span", String(value));
  if (typeof value.recipient === "string" && typeof value.message === "string") {
    const {recipient, message, channel, address, delivery, post_url, ...extra} = value;
    const receipt = el("div", null, {className: "delivery-result"});
    receipt.append(el("strong", recipient), el("small", [channel, address, delivery].filter(Boolean).join(" · ")),
      el("p", message));
    if (typeof post_url === "string" && /^https:\/\/mattermost\.demo\.faultdomain\.io\/payroll\/pl\/[a-z0-9]+$/.test(post_url))
      receipt.append(el("a", "Open message in Mattermost", {href:post_url, target:"_blank", rel:"noopener noreferrer"}));
    if (Object.keys(extra).length) receipt.append(valueView(extra));
    return receipt;
  }
  const fields = el("dl", null, { className: "result-fields" });
  for (const [key, val] of Object.entries(value)) {
    const dd = el("dd");
    dd.append(valueView(val));
    fields.append(el("dt", title(key)), dd);
  }
  return fields;
}

function outputCard(event, name) {
  const card = el("article", null, {className: "task-output"});
  const header = el("header", null, {className: "output-heading"});
  header.append(el("small", "Result " + event.sequence), el("h3", name(event.node)));
  if (event.timestamp_ms != null)
    header.append(el("time", time(event.timestamp_ms), {dateTime: new Date(event.timestamp_ms).toISOString()}));
  card.append(header);
  if (event.failure) card.append(el("p", event.failure, { className: "worker-note" }));
  const {log, ...fields} = event.outputs || {};
  if (Object.keys(fields).length) card.append(valueView(fields));
  if (log !== undefined) {
    const logs = el("details");
    logs.append(el("summary", "Task log"), valueView(log));
    card.append(logs);
  }
  return card;
}

export function resultsPane(board, run, download) {
  const byId = id => document.getElementById(id);
  const content = byId("result-content"), step = byId("result-step");
  let current = run, view = "Output", outcomes = [];
  const buttons = new Map();
  function render() {
    for (const [key, button] of buttons)
      button.setAttribute("aria-pressed", String(key === view));
    step.parentElement.hidden = view !== "Output";
    const items = [];
    if (view === "Output") {
      const routes = step.value ? board.routes(step.value) : [];
      if (routes.length) {
        const taken = new Set(current.events.filter(e => e.node === step.value && e.flow).map(e => e.flow));
        const list = el("ul");
        for (const route of routes) list.append(el("li", (taken.has(route.id) ? "Taken · " : "") + route.label));
        items.push(el("h3", "Outgoing paths"), list);
      }
      for (const result of outcomes)
        if (!step.value || result.node === step.value) items.push(outputCard(result, board.name));
      const active = current.active.filter(id => !step.value || id === step.value);
      for (const id of active) {
        const review = current.reviews.find(wait => wait.node === id);
        const signal = current.signals.find(wait => wait.node === id);
        let note;
        if (review) note = "Awaiting human review. Use the Review button above the diagram to record a decision.";
        else if (signal) note = "Awaiting a message. Use the Resume button above the diagram to deliver it.";
        else if (current.status === "Running") note = "In progress. Output will appear here when this step finishes.";
        if (note) items.push(el("p", board.name(id) + " · " + note, {className: "worker-note"}));
      }
      if (!items.length) {
        const entered = current.events.some(e => e.node === step.value);
        items.push(el("p", step.value && !entered ? "This step has not run." :
          "No output recorded" + (step.value ? " for this step." : " for this execution.")));
      }
    } else if (view === "Variables") {
      items.push(Object.keys(current.variables).length ? valueView(current.variables) : el("p", "No process variables."));
    } else {
      const list = el("ol", null, {className: "timeline"});
      if (view === "Activity") {
        for (const e of current.events) {
          const row = el("li");
          row.append(el("time", time(e.timestamp_ms)), el("strong", board.name(e.node)), el("span", e.flow ? e.event + " · " + board.routeName(e.flow) : e.event));
          if (e.outputs?.log) row.append(valueView(e.outputs.log));
          list.append(row);
        }
      } else {
        for (const c of current.worker_calls || []) {
          const row = el("li");
          row.append(el("time", time(c.timestamp_ms)), el("strong", c.service),
            el("span", [c.outcome || c.event, c.elapsed_ms == null ? "" : c.elapsed_ms + " ms"].filter(Boolean).join(" · ")));
          list.append(row);
        }
      }
      items.push(list.children.length ? list : el("p", "No " + view.toLowerCase() + " recorded."));
    }
    const ci = current.worker_calls?.some(call => call.service === "gha-job");
    byId("ci-build").hidden = !ci;
    byId("ci-build").href = "/ci/builds/" + encodeURIComponent(current.id);
    byId("ci-artifacts").hidden = !(ci && outcomes.some(e =>
      JSON.stringify(e.outputs).includes("/build-artifacts/" + current.id + "/")));
    byId("ci-artifacts").href = "/build-artifacts/" + encodeURIComponent(current.id) + "/";
    content.replaceChildren(...items);
  }
  function show(key) {
    view = key;
    render();
    byId("result-body").scrollTop = 0;
  }
  for (const key of ["Output", "Activity", "Worker calls", "Variables"])
    buttons.set(key, btn(byId("result-views"), key, () => show(key)));
  function updateSteps(selected) {
    const first = new Map();
    for (const result of outcomes)
      if (!first.has(result.node)) first.set(result.node, result.sequence);
    const choices = [new Option("All steps", "")];
    for (const [id, sequence] of first)
      choices.push(new Option(sequence + " · " + board.name(id), id));
    if (selected && !first.has(selected)) choices.push(new Option(board.name(selected), selected));
    step.replaceChildren(...choices);
    step.value = selected;
  }
  step.onchange = () => show("Output");
  byId("export-log").href = "/api/runs/" + run.id + "/log";
  byId("export-output").onclick = () => download(run.id + "-outputs.json",
    JSON.stringify(outcomes, null, 2), "application/json");
  return {
    update(next) {
      current = next;
      // Niro history retains commit order, including events sharing the same clock time.
      outcomes = current.events
        .filter(e => e.failure || Object.keys(e.outputs || {}).length)
        .map(({node, timestamp_ms, outputs, failure}, index) => ({
          sequence: index + 1, node, timestamp_ms, outputs, ...(failure ? {failure} : {}),
        }));
      updateSteps(step.value);
      byId("export-output").disabled = !outcomes.length;
      render();
    },
    inspect(id) {
      updateSteps(id);
      show("Output");
    }
  };
}
