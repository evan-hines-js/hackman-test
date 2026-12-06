import { diagram, el, field, btn } from "./diagram.js";
const $ = (id) => document.getElementById(id);
const json = async (url, method = "GET", body) => {
  const r = await fetch(url, {
    method,
    headers: body ? { "Content-Type": "application/json" } : {},
    body: body ? JSON.stringify(body) : undefined,
  });
  const data = await r.json();
  if (!r.ok) throw Error(data.error || r.statusText);
  return data;
};
function message(text, error = false) {
  $("feedback").textContent = text;
  $("feedback").className = error ? "error" : "";
  $("feedback").hidden = !text;
}
const failed = (e) => message(e.message || String(e), true);
const safely = (fn) => async (e) => {
  try {
    await fn(e);
  } catch (error) {
    failed(error);
  }
};
let dirty = false;
window.addEventListener("beforeunload", (e) => {
  if (dirty) {
    e.preventDefault();
    e.returnValue = "";
  }
});
function modal(title, build, submit, action) {
  $("dialog-error").hidden = true;
  const fields = $("fields");
  fields.replaceChildren();
  $("dialog-title").textContent = title;
  $("confirm").textContent = action;
  const values = build(fields);
  $("form").onsubmit = async (e) => {
    e.preventDefault();
    $("confirm").disabled = true;
    try {
      await submit(values);
      $("dialog").close();
    } catch (err) {
      $("dialog-error").hidden = false;
      $("dialog-error").textContent = err.message || String(err);
    } finally {
      $("confirm").disabled = false;
    }
  };
  $("dialog").showModal();
}
$("close").onclick = () => $("dialog").close();
function select(values) {
  const node = el("select");
  values.forEach(([value, label]) =>
    node.append(el("option", label, { value })),
  );
  return node;
}
function create() {
  modal(
    "Create model",
    (p) => ({
      name: field(
        p,
        "Name",
        el("input", null, { required: true, placeholder: "Model name" }),
      ),
      kind: field(
        p,
        "Notation",
        select([
          ["bpmn", "BPMN process"],
          ["cmmn", "CMMN case"],
        ]),
      ),
    }),
    async (f) => {
      const r = await json("/api/models", "POST", {
        name: f.name.value,
        kind: f.kind.value,
      });
      location.href = "/models/" + r.id;
    },
    "Create",
  );
}
$("new").onclick = create;
const linkRow = (entry) => {
  const a = el("a", null, {
    href: "/executions/" + entry.id,
    className: "run-row",
  });
  const left = el("span", entry.name);
  left.append(
    el(
      "small",
      "v" + entry.version + " · " + new Date(entry.started).toLocaleString(),
    ),
  );
  a.append(left, el("span", entry.status, { className: "status" }));
  return a;
};
async function historyPage() {
  $("studio").hidden = true;
  $("runs").hidden = false;
  $("heading").textContent = "Executions";
  $("runs-tab").classList.add("active");
  const refresh = async () => {
    const runs = await json("/api/runs");
    $("run-list").replaceChildren(
      ...(runs.length
        ? runs.map(linkRow)
        : [el("p", "Start a published model to see its executions here.")]),
    );
  };
  await refresh();
  setInterval(safely(refresh), 3000);
}
function publishedTasks(model) {
  const xml = new DOMParser().parseFromString(model.xml, "application/xml");
  return [
    ...xml.getElementsByTagNameNS(
      "http://www.omg.org/spec/BPMN/20100524/MODEL",
      "serviceTask",
    ),
  ].map((task) => ({
    id: task.getAttribute("id"),
    name: task.getAttribute("name") || task.getAttribute("id"),
    job: task.getAttributeNS("urn:niro:bpmn:1", "jobType"),
  }));
}
const unavailable = (job) =>
  `No worker is registered for “${job}” in this workspace.`;
async function launch(draft, library) {
  const { model, triage_example } = await json(
    `/api/models/${draft.id}/versions/${draft.version}`,
  );
  const jobs = publishedTasks(model);
  const missing = jobs.filter(
    (t) => t.job && ![...library.native, ...library.sandbox].includes(t.job),
  );
  const agentAvailable = library.sandbox.includes(library.agent_type);
  modal(
    "Run " + model.name,
    (p) => {
      p.append(el("small", "Published version " + draft.version));
      if (model.kind === "cmmn") return {};
      let path;
      if (triage_example) {
        path = field(
          p,
          "Execution path",
          select([
            ["native", "Run native task · Summarize text"],
            ["human", "Send to human review"],
            [
              "agent",
              agentAvailable
                ? "Run sandboxed agent"
                : "Run sandboxed agent · Worker unavailable",
            ],
            ["custom", "Custom variables"],
          ]),
        );
      }
      const request = path
        ? field(
            p,
            "Request text",
            el("textarea", null, { value: "Review the submitted request." }),
          )
        : null;
      const advanced = el("div");
      p.append(advanced);
      const vars = field(
        advanced,
        "Input variables (JSON)",
        el("textarea", null, { value: "{}" }),
      );
      if (path) {
        let previous = path.value;
        advanced.hidden = true;
        path.onchange = () => {
          if (previous !== "custom")
            vars.value = JSON.stringify(
              { route: previous, text: request.value },
              null,
              2,
            );
          if (previous === "custom" && path.value !== "custom") {
            try {
              const data = JSON.parse(vars.value);
              if (typeof data?.text === "string") request.value = data.text;
            } catch {}
          }
          previous = path.value;
          advanced.hidden = path.value !== "custom";
          request.hidden = !advanced.hidden;
          request.labels[0].hidden = request.hidden;
        };
        path.querySelector('option[value="agent"]').disabled = !agentAvailable;
      }
      for (const job of new Set(missing.map((t) => t.job))) {
        p.append(
          el(
            "p",
            unavailable(job) +
              (triage_example
                ? " Native execution and human review are available."
                : " A path reaching this task needs that worker."),
            { className: "worker-note" },
          ),
        );
      }
      return { vars, path, request };
    },
    async (f) => {
      const variables =
        f.path && f.path.value !== "custom"
          ? { route: f.path.value, text: f.request.value }
          : f.vars
            ? JSON.parse(f.vars.value)
            : {};
      if (
        !variables ||
        Array.isArray(variables) ||
        typeof variables !== "object"
      )
        throw Error("Enter a JSON object for the input variables.");
      if (triage_example && variables.route === "agent" && !agentAvailable)
        throw Error(
          unavailable(library.agent_type) +
            " Choose native execution or human review.",
        );
      const r = await json("/api/runs", "POST", {
        model_id: draft.id,
        version: draft.version,
        variables,
      });
      location.href = "/executions/" + r.id;
    },
    "Start execution",
  );
}
async function editPage(id, library) {
  const draft = await json("/api/models/" + id);
  const model = draft.model;
  const heading = () => {
    $("heading").textContent = model.name;
    document.title = model.name + " · Hackman";
    $("revision").textContent =
      (draft.version ? "Published v" + draft.version : "Unpublished") +
      "  ·  " +
      (dirty ? "Unsaved changes" : "Draft saved");
  };
  $("models-tab").classList.add("active");
  $("diagram-label").textContent = model.kind.toUpperCase() + " diagram";
  heading();
  const board = await diagram({
    model,
    library,
    changed: () => {
      dirty = true;
      heading();
    },
    error: failed,
  });
  const command = (name, fn, attrs) =>
    btn($("commands"), name, safely(fn), attrs);
  async function save(publish) {
    const xml = await board.xml();
    const updated = await json(
      "/api/models/" + id + (publish ? "/publish" : ""),
      publish ? "POST" : "PUT",
      { edit: draft.edit, model: { ...model, xml } },
    );
    draft.edit = updated.edit;
    draft.version = updated.version;
    dirty = false;
    heading();
    run.disabled = !draft.version;
    message(
      publish ? "Published version " + draft.version + "." : "Draft saved.",
    );
  }
  command("Validate", async () => {
    await json("/api/validate", "POST", { ...model, xml: await board.xml() });
    message("Niro validated this model.");
  });
  command("Save draft", () => save(false));
  command("Publish", () => save(true));
  const run = command("Run", () => launch(draft, library), {
    className: "primary",
    disabled: !draft.version,
  });
  btn(
    $("tools"),
    "Export",
    safely(async () => {
      const xml = await board.xml();
      download(model.name + "." + model.kind, xml, "application/xml");
    }),
  );
}
function download(name, content, type) {
  const url = URL.createObjectURL(new Blob([content], { type }));
  el("a", null, { download: name, href: url }).click();
  setTimeout(() => URL.revokeObjectURL(url), 5000);
}
async function execution(id, library) {
  $("elements").hidden = true;
  $("runs-tab").classList.add("active");
  $("crumb").textContent = "Workspace / Executions";
  const { model, run } = await json("/api/runs/" + id);
  const board = await diagram({
    model,
    library,
    readonly: true,
    error: failed,
  });
  $("heading").textContent = model.name;
  $("diagram-label").textContent = "Execution diagram";
  $("properties-title").textContent = "Execution";
  $("revision").textContent = "Published v" + run.version + " · " + id;
  $("commands").append(
    el("a", "Open model", { href: "/models/" + run.model_id }),
  );
  async function act(action, task) {
    modal(
      action === "review" ? "Complete review" : "Deliver message",
      (p) =>
        field(
          p,
          action === "review" ? "Review note" : "Message payload",
          el("textarea"),
        ),
      async (note) => {
        await json("/api/runs/" + id + "/" + action, "POST", {
          task,
          note: note.value,
        });
        await refresh();
      },
      action === "review" ? "Complete" : "Deliver",
    );
  }
  const tasks = publishedTasks(model);
  function paint(r) {
    const p = $("properties");
    p.replaceChildren(el("strong", r.status, { className: "status" }));
    board.mark(r);
    if (r.status === "Incident") {
      for (const task of tasks.filter(
        (t) =>
          r.active.includes(t.id) &&
          t.job &&
          ![...library.native, ...library.sandbox].includes(t.job),
      )) {
        p.append(
          el(
            "p",
            task.name +
              ": " +
              unavailable(task.job) +
              " Configure its worker profile before starting this path again.",
            { className: "worker-note" },
          ),
        );
      }
    }
    if (r.detail) p.append(el("p", r.detail));
    const outcomes = r.events.filter(
      (e) => e.outputs && (Object.keys(e.outputs).length || e.failure),
    );
    if (outcomes.length) {
      p.append(el("h3", "Task output"));
      for (const e of outcomes) {
        const block = el("section", null, { className: "task-output" });
        block.append(el("strong", board.name(e.node)));
        if (e.failure) block.append(el("p", e.failure));
        for (const [key, val] of Object.entries(e.outputs)) {
          block.append(
            el("small", key),
            el(
              "pre",
              typeof val === "string" ? val : JSON.stringify(val, null, 2),
            ),
          );
        }
        p.append(block);
      }
      btn(p, "Download outputs", () =>
        download(
          r.id + "-outputs.json",
          JSON.stringify(
            outcomes.map(({ node, outputs, failure }) => ({
              node,
              outputs,
              ...(failure ? { failure } : {}),
            })),
            null,
            2,
          ),
          "application/json",
        ),
      );
    } else if (
      ["Completed", "Incident", "Failed", "Ended"].includes(r.status)
    ) {
      p.append(
        el("h3", "Task output"),
        el("p", "No task returned output for this execution."),
      );
    }
    for (const [action, group] of [
      ["review", r.reviews],
      ["signal", r.signals],
    ]) {
      group.forEach((t) =>
        btn(
          p,
          (action === "review" ? "Review · " : "Resume · ") +
            board.name(t.node),
          () => act(action, t.task),
        ),
      );
    }
    if (Object.keys(r.variables).length) {
      const vars = el("details");
      vars.append(
        el("summary", "Process variables"),
        el("pre", JSON.stringify(r.variables, null, 2)),
      );
      p.append(vars);
    }
    if (r.events.length) {
      const list = el("ol", null, { className: "timeline" });
      r.events.forEach((e) =>
        list.append(el("li", e.event + " · " + board.name(e.node))),
      );
      p.append(el("h3", "Activity"), list);
    }
    return !["Completed", "Failed", "Ended", "Incident"].includes(r.status);
  }
  async function refresh() {
    return paint((await json("/api/runs/" + id)).run);
  }
  if (paint(run)) {
    const poll = async () => {
      try {
        if (!(await refresh())) return;
      } catch (e) {
        failed(e);
      }
      setTimeout(poll, 1800);
    };
    setTimeout(poll, 1800);
  }
}
async function main() {
  const data = await json("/api/library");
  const [, page, id] = location.pathname.split("/");
  const current = page === "models" ? id : page ? "" : "triage";
  for (const m of data.models) {
    const a = el("a", m.name, {
      href: "/models/" + m.id,
      className: "model-link" + (m.id === current ? " active" : ""),
    });
    a.append(el("small", m.kind.toUpperCase()));
    $("library").append(a);
  }
  if (new URLSearchParams(location.search).get("view") === "runs")
    await historyPage();
  else if (page === "executions") await execution(id, data);
  else await editPage(current, data);
}
main().catch(failed);

async function importActions(yaml) {
  return json("/api/import/gha", "POST", { yaml });
}
$("import").onclick = () =>
  modal(
    "Import workflow",
    (p) => {
      const file = field(
        p,
        "Workflow file",
        el("input", null, {
          type: "file",
          accept: ".yml,.yaml,.bpmn,.cmmn,.xml",
        }),
      );
      const yaml = field(
        p,
        "GitHub Actions YAML",
        el("textarea", null, {
          required: true,
          placeholder: "Paste a GitHub Actions workflow or choose a file.",
        }),
      );
      file.onchange = safely(async () => {
        if (!file.files[0]) return;
        if (/\.ya?ml$/i.test(file.files[0].name))
          yaml.value = await file.files[0].text();
        else {
          try {
            await importFile(file.files[0]);
          } catch (err) {
            $("dialog-error").hidden = false;
            $("dialog-error").textContent = err.message;
          }
        }
      });
      p.append(
        el(
          "p",
          "Jobs and dependencies become an editable BPMN draft. Publish the model to run it.",
        ),
      );
      return yaml;
    },
    async (yaml) => {
      const draft = await importActions(yaml.value);
      location.href = "/models/" + draft.id;
    },
    "Import as BPMN",
  );
async function importFile(file) {
  if (!file) return;
  const text = await file.text();
  let draft;
  if (/\.ya?ml$/i.test(file.name)) draft = await importActions(text);
  else {
    const xml = new DOMParser().parseFromString(text, "application/xml");
    const ns = xml.documentElement.namespaceURI;
    const kind =
      ns === "http://www.omg.org/spec/BPMN/20100524/MODEL"
        ? "bpmn"
        : ns === "http://www.omg.org/spec/CMMN/20151109/MODEL"
          ? "cmmn"
          : null;
    if (!kind) throw Error("Choose a GitHub Actions YAML, BPMN, or CMMN file.");
    draft = await json("/api/models", "POST", {
      kind,
      name: file.name.replace(/\.[^.]+$/, ""),
      xml: text,
    });
  }
  location.href = "/models/" + draft.id;
}
document.addEventListener("dragover", (e) => {
  if (e.dataTransfer.types.includes("Files")) e.preventDefault();
});
document.addEventListener(
  "drop",
  safely(async (e) => {
    if (e.dataTransfer.files.length) {
      e.preventDefault();
      await importFile(e.dataTransfer.files[0]);
    }
  }),
);
