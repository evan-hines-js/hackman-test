import { diagram, el, field, btn } from "./diagram.js";
const $ = (id) => document.getElementById(id);
const json = async (url, method = "GET", body) => {
  const r = await fetch(url, {
    method,
    headers: body ? { "Content-Type": "application/json" } : {},
    body: body ? JSON.stringify(body) : undefined,
  });
  if (!r.ok && !r.headers.get("content-type")?.includes("json"))
    throw Error((await r.text()) || r.statusText);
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
function statusLabel(value) {
  const node = el("strong", value, { className: "status" });
  node.dataset.status = value;
  return node;
}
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
  a.append(left, statusLabel(entry.status));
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
// The published JSON Schema drives both this form and the server's launch validation.
function launchFields(parent, schema, registered) {
  const form = el("div"),
    raw = el("div");
  const props = Object.entries(schema?.properties || {});
  const controls = [];
  const defaults = Object.fromEntries(
    props
      .filter(([, spec]) => spec && Object.hasOwn(spec, "default"))
      .map(([key, spec]) => [key, spec.default]),
  );
  const custom = field(
    raw,
    "Input variables (JSON)",
    el("textarea", null, { value: JSON.stringify(defaults, null, 2) }),
  );
  const canRender =
    props.length > 0 &&
    props.every(
      ([, s]) =>
        s && ["string", "number", "integer", "boolean"].includes(s.type),
    );
  raw.hidden = canRender;
  parent.append(form, raw);
  if (canRender) {
    for (const [key, spec] of props) {
      const options = spec.oneOf?.every((o) => typeof o.const === "string")
        ? spec.oneOf
        : spec.enum?.every((v) => typeof v === "string")
          ? spec.enum.map((v) => ({ const: v }))
          : null;
      const required = schema.required?.includes(key);
      const choices = options?.map((o) => [
        o.const,
        (o.title || o.const) +
          (o["x-worker"] && !registered.includes(o["x-worker"])
            ? " · Worker unavailable"
            : ""),
      ]);
      let input;
      if (choices || spec.type === "boolean") {
        input = select([
          ["", "Choose a value"],
          ...(choices || [
            ["true", "True"],
            ["false", "False"],
          ]),
        ]);
        for (const o of options || [])
          if (o["x-worker"] && !registered.includes(o["x-worker"])) {
            [...input.options].find((item) => item.value === o.const).disabled =
              true;
          }
      } else {
        input = el("input", null, {
          type: spec.type === "string" ? "text" : "number",
        });
        if (input.type === "number")
          input.step = spec.type === "integer" ? "1" : "any";
      }
      const label = spec.title || key;
      field(form, label, input);
      if (required) {
        input.setAttribute("aria-required", "true");
        input.labels[0].classList.add("required-field");
      }
      if (spec.description) form.append(el("small", spec.description));
      controls.push({ key, spec, input, options });
      input.value = spec.default == null ? "" : String(spec.default);
      if (input.selectedOptions?.[0]?.disabled) input.value = "";
    }
    const toggle = btn(parent, "Edit as JSON", () => {
      if (raw.hidden) {
        custom.value = JSON.stringify(formValues(), null, 2);
        for (const { input } of controls) input.disabled = true;
        form.hidden = true;
        raw.hidden = false;
        toggle.textContent = "Use form";
        custom.focus();
      } else {
        try {
          const values = parseJson();
          for (const { key, input } of controls) {
            input.disabled = false;
            input.value = values[key] == null ? "" : String(values[key]);
          }
          extras = { ...values };
          for (const { key } of controls) delete extras[key];
          form.hidden = false;
          raw.hidden = true;
          toggle.textContent = "Edit as JSON";
        } catch (error) {
          $("dialog-error").hidden = false;
          $("dialog-error").textContent = error.message;
        }
      }
    });
  }
  let extras = {};
  function formValues() {
    const result = Object.assign(Object.create(null), extras);
    for (const { key, spec, input } of controls) {
      if (input.value === "") continue;
      result[key] =
        spec.type === "boolean"
          ? input.value === "true"
          : ["integer", "number"].includes(spec.type)
            ? Number(input.value)
            : input.value;
    }
    return result;
  }
  function parseJson() {
    const vars = JSON.parse(custom.value);
    if (!vars || Array.isArray(vars) || typeof vars !== "object")
      throw Error("Enter a JSON object for the input variables.");
    return vars;
  }
  return () => {
    const vars = raw.hidden ? formValues() : parseJson();
    for (const { key, options } of controls) {
      const choice = options?.find((o) => o.const === vars[key]);
      const worker = choice?.["x-worker"];
      if (worker && !registered.includes(worker))
        throw Error(
          unavailable(worker) +
            " Choose an available path or configure its worker.",
        );
    }
    return vars;
  };
}
async function launch(draft, library) {
  const { model, input_schema } = await json(
    `/api/models/${draft.id}/versions/${draft.version}`,
  );
  const registered = [...library.native, ...library.sandbox];
  const missing = publishedTasks(model)
    .map((t) => t.job)
    .filter((job) => job && !registered.includes(job));
  modal(
    "Run " + model.name,
    (p) => {
      p.append(el("small", "Published version " + draft.version));
      if (model.kind === "cmmn") return () => ({});
      const values = launchFields(p, input_schema, registered);
      for (const job of new Set(missing))
        p.append(
          el(
            "p",
            unavailable(job) + " A path reaching this task needs that worker.",
            { className: "worker-note" },
          ),
        );
      return values;
    },
    async (values) => {
      const r = await json("/api/runs", "POST", {
        model_id: draft.id,
        version: draft.version,
        variables: values(),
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
    p.replaceChildren(statusLabel(r.status));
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
      for (const e of r.events) {
        const time = e.timestamp_ms ? new Date(e.timestamp_ms).toLocaleTimeString() + " · " : "";
        const item = el("li", time + e.event + " · " + board.name(e.node));
        if (Array.isArray(e.outputs?.log)) {
          const log = el("ul");
          for (const message of e.outputs.log) {
            if (typeof message === "string") log.append(el("li", message));
          }
          item.append(log);
        }
        list.append(item);
      }
      p.append(el("h3", "Activity"), list);
      if (r.worker_calls?.length) {
        const calls = el("ul", null, {className:"timeline"});
        for (const c of r.worker_calls) {
          const duration = c.elapsed_ms == null ? "" : " · " + c.elapsed_ms + " ms";
          calls.append(el("li", new Date(c.timestamp_ms).toLocaleTimeString() + " · " + c.service + " · " + c.task + " · " + (c.outcome || "started") + duration));
        }
        p.append(el("h3", "Worker calls"), calls);
      }
      btn(p, "Download execution log", () => { location.href = "/api/runs/" + id + "/log"; });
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
  const current = page === "models" ? id : page ? "" : "months-end";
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
