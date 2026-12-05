"use strict";

function agentPath(run, index, phase = "", before = "") {
  const q = {};
  if (run) Object.assign(q, { run, job: index });
  if (phase) q.phase = phase;
  if (before) q.before = before;
  return orgPage("/agents", q);
}

function assignmentDialog(onStarted) {
  const dialog = el("dialog", undefined, "agent-dialog");
  const form = el("form", undefined, "agent-form");
  const header = el("div", undefined, "agent-toolbar");
  const close = button("Close", () => dialog.close());
  header.append(el("h2", "New assignment"), close);
  form.append(header);
  const title = field(form, "Assignment", input("title"));
  title.required = true;
  title.maxLength = 256;
  title.placeholder = "What needs doing?";
  const stages = el("div", undefined, "stage-editor");
  const note = el("p", "Each stage receives the previous agent’s result.");
  form.append(note, stages);
  const add = button("Add stage", () => addStage());
  function addStage() {
    const box = el("fieldset");
    const name = field(box, "Stage name", input("name"));
    name.required = true;
    name.maxLength = 128;
    const prompt = field(box, "Instructions", el("textarea"));
    prompt.name = "instruction";
    prompt.required = true;
    prompt.rows = 3;
    const remove = button("Remove stage", () => {
      box.remove();
      add.disabled = false;
    });
    if (stages.childElementCount) box.append(remove);
    stages.append(box);
    add.disabled = stages.childElementCount === 32;
    if (dialog.open) name.focus();
  }
  addStage();
  const message = el("p");
  message.setAttribute("role", "status");
  const submit = el("button", "Start agents", "primary");
  submit.type = "submit";
  const footer = el("div", undefined, "agent-toolbar");
  footer.append(add, submit);
  form.append(footer, message);
  dialog.append(form);
  document.body.append(dialog);
  let id = crypto.randomUUID(),
    pending = false;
  form.oninput = () => {
    id = crypto.randomUUID();
  };
  dialog.addEventListener("cancel", (e) => {
    if (pending) e.preventDefault();
  });
  form.onsubmit = async (e) => {
    e.preventDefault();
    if (pending) return;
    const body = {
      title: title.value,
      stages: Array.from(stages.children, (box) => ({
        name: box.querySelector("input").value,
        instruction: box.querySelector("textarea").value,
      })),
    };
    pending = true;
    const fields = Array.from(form.elements, (control) => [
      control,
      control.disabled,
    ]);
    fields.forEach(([c]) => {
      c.disabled = true;
    });
    try {
      const r = await (
        await request(
          operatorApi("/agents"),
          jsonPost(body, { "Idempotency-Key": id }),
        )
      ).json();
      onStarted(r.run_id);
    } catch (err) {
      message.textContent = err.message;
    } finally {
      pending = false;
      fields.forEach(([c, disabled]) => {
        c.disabled = disabled;
      });
    }
  };
  return dialog;
}

function agentInspector(run, index, phase, before, refresh) {
  const job = run.jobs[index];
  if (!job?.agent)
    return emptyState("Agent unavailable", "Select an agent from the list.");
  const area = el("div", undefined, "agent-inspector");
  const heading = el("div", undefined, "agent-focus");
  const meta = el("div", undefined, "agent-meta");
  meta.append(badge(job.conclusion || job.phase));
  if (run.repository) meta.append(el("span", run.repository));
  meta.append(link("Workflow run ↗", runsPath(run.id)));
  heading.append(
    meta,
    el("h2", run.workflow),
    el("p", job.name, "agent-stage-title"),
  );
  area.append(heading);
  const stages = el("nav", undefined, "agent-stages");
  stages.setAttribute("aria-label", "Assignment stages");
  run.jobs.forEach((j, i) => {
    const stage = j.agent
      ? link(j.name, agentPath(run.id, i, phase, before))
      : link(j.name, runsPath(run.id));
    if (i === index) stage.setAttribute("aria-current", "step");
    stage.append(badge(j.conclusion || j.phase));
    stages.append(stage);
  });
  if (run.jobs.length > 1) area.append(el("h3", "Stages"), stages);
  const facts = el("dl", undefined, "agent-facts");
  function fact(k, v) {
    const row = el("div");
    row.append(el("dt", k), el("dd", v));
    facts.append(row);
  }
  fact("Worker", job.runner || "Unassigned");
  fact("Worker pool", run.pool || "Default");
  if (job.started_ms)
    fact("Lease started", date.format(new Date(job.started_ms)));
  if (job.needs?.length)
    fact(
      "Depends on",
      job.needs
        .map((i) => run.jobs[i]?.name)
        .filter(Boolean)
        .join(", "),
    );
  area.append(facts);
  if (job.instruction) {
    const instructions = el("details");
    instructions.append(
      el("summary", "Agent instructions"),
      el("p", job.instruction, "agent-output"),
    );
    area.append(instructions);
  }
  area.append(el("h3", "Activity"));
  const lines = (job.log || "").split(/\r?\n/).filter(Boolean);
  const stream = el("ol", undefined, "agent-activity");
  for (const line of lines) stream.append(el("li", line));
  for (const issue of job.issues || [])
    if (issue.message) stream.append(el("li", issue.message, "agent-issue"));
  const fallback = {
    waiting: "Waiting for the preceding stages.",
    queued: "Ready for a matching worker.",
    running: "Waiting for the worker’s next update.",
    completed: "No worker activity was recorded.",
  };
  if (!stream.childElementCount)
    stream.append(el("li", fallback[job.phase] || "No activity recorded."));
  area.append(stream);
  if (job.outputs?.result) {
    area.append(
      el("h3", "Agent response"),
      el("p", job.outputs.result, "agent-output"),
    );
  }
  searchArtifacts(job.outputs, area);
  if (!run.conclusion && ["admin", "owner", "maintainer"].includes(role)) {
    const cancel = button("Cancel workflow", async () => {
      if (
        !confirm("Cancel the entire workflow, including its remaining agents?")
      )
        return;
      cancel.disabled = true;
      try {
        await request(
          operatorApi("/runs/" + encodeURIComponent(run.id) + "/cancel"),
          { method: "POST" },
        );
        await refresh();
      } catch (err) {
        byId("message").textContent = err.message;
      } finally {
        cancel.disabled = false;
      }
    });
    area.append(cancel);
  }
  return area;
}

function assignmentList(sessions, selected, index, phase, before) {
  const groups = new Map();
  for (const session of sessions) {
    if (!groups.has(session.run)) groups.set(session.run, []);
    groups.get(session.run).push(session);
  }
  return Array.from(groups.values(), (stages) => {
    stages.sort((a, b) => a.index - b.index);
    const first = stages[0];
    const group = el("section");
    const heading = el("h3", first.workflow);
    const submitted = new Date(first.submitted_ms);
    const time = el("time", date.format(submitted));
    time.dateTime = submitted.toISOString();
    group.append(heading, time);
    for (const stage of stages) {
      const row = link("", agentPath(stage.run, stage.index, phase, before));
      if (stage.run === selected && stage.index === index)
        row.setAttribute("aria-current", "true");
      row.append(
        el("span", stage.name),
        badge(stage.conclusion || stage.phase),
      );
      group.append(row);
    }
    return group;
  });
}

async function agentsPage() {
  document.body.classList.add("agent-workspace");
  titled("Agent workspace");
  const phase = query.get("phase") || "",
    before = query.get("before") || "";
  const filter = el("select");
  filter.setAttribute("aria-label", "Filter agents by state");
  for (const [key, label] of [
    ["", "All agents"],
    ["running", "Running"],
    ["queued", "Queued"],
    ["waiting", "Waiting on a stage"],
    ["completed", "Completed"],
  ]) {
    filter.add(new Option(label, key, false, phase === key));
  }
  filter.onchange = () => location.assign(agentPath(null, 0, filter.value));
  const actions = byId("page-actions");
  actions.append(link("Knowledge search", orgPage("/search")));
  if (["admin", "owner"].includes(role)) {
    const dialog = assignmentDialog((id) => location.assign(agentPath(id, 0)));
    actions.append(
      button("New assignment", () => dialog.showModal(), "primary"),
    );
  }
  const shell = el("div", undefined, "agent-desk"),
    rail = el("aside", undefined, "agent-rail");
  const toolbar = el("div", undefined, "agent-toolbar");
  toolbar.append(el("h2", "Agents"), filter);
  const list = el("div", undefined, "agent-list"),
    pager = el("nav", undefined, "agent-paging");
  rail.append(toolbar, list, pager);
  const detail = el("section", undefined, "agent-detail");
  detail.setAttribute("aria-label", "Selected agent");
  shell.append(rail, detail);
  byId("content").append(shell);
  let listVersion,
    detailVersion,
    busy = false;
  let selected = query.get("run"),
    index = Number(query.get("job") || 0);
  async function refresh() {
    if (busy || document.hidden) return;
    busy = true;
    try {
      const params = new URLSearchParams();
      if (phase) params.set("phase", phase);
      if (before) params.set("before", before);
      const page = await (
        await request(operatorApi("/agents") + "?" + params)
      ).json();
      if (!selected && page.sessions.length) {
        selected = page.sessions[0].run;
        const stages = page.sessions.filter((stage) => stage.run === selected);
        index = (
          stages.find((stage) => stage.phase === "running") ||
          stages.find((stage) => stage.phase === "queued") ||
          stages.at(-1)
        ).index;
        history.replaceState(
          null,
          "",
          agentPath(selected, index, phase, before),
        );
      }
      const serialized = JSON.stringify(page);
      if (serialized !== listVersion) {
        const rows = assignmentList(
          page.sessions,
          selected,
          index,
          phase,
          before,
        );
        list.replaceChildren(
          ...(rows.length
            ? rows
            : [el("p", "No agents match this view.", "agent-empty")]),
        );
        pager.replaceChildren();
        if (before) pager.append(link("Latest", agentPath(null, 0, phase)));
        if (page.next)
          pager.append(
            link("Older agents →", agentPath(null, 0, phase, page.next)),
          );
        listVersion = serialized;
      }
      if (selected) {
        const run = await (
          await request(operatorApi("/runs/" + encodeURIComponent(selected)))
        ).json();
        const version = JSON.stringify([run, index]);
        if (version !== detailVersion) {
          const open = new Set(
            Array.from(
              detail.querySelectorAll("details[open]"),
              (d) => d.querySelector("summary")?.textContent,
            ),
          );
          detail.replaceChildren(
            agentInspector(run, index, phase, before, refresh),
          );
          for (const d of detail.querySelectorAll("details"))
            d.open = open.has(d.querySelector("summary")?.textContent);
          detailVersion = version;
        }
      } else {
        detailVersion = null;
        detail.replaceChildren(
          emptyState(
            "No agent selected",
            "Start an assignment or open an agent from another state.",
          ),
        );
      }
      byId("message").textContent = "";
    } catch (err) {
      byId("message").textContent = err.message;
    } finally {
      busy = false;
    }
  }
  const stream = new EventSource(operatorApi("/events"));
  stream.onmessage = refresh;
  const timer = setInterval(refresh, 5000);
  document.addEventListener("visibilitychange", refresh);
  window.addEventListener(
    "pagehide",
    (e) => {
      if (!e.persisted) {
        clearInterval(timer);
        stream.close();
      }
    },
    { once: true },
  );
  await refresh();
}
