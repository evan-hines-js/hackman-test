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
function launch(draft) {
  modal(
    "Run " + draft.model.name,
    (p) => {
      if (draft.model.kind === "cmmn") {
        p.append(
          el("p", "Open a case on published version " + draft.version + "."),
        );
        return {};
      }
      return {
        vars: field(
          p,
          "Input variables (JSON)",
          el("textarea", null, {
            value: JSON.stringify(
              draft.id === "triage"
                ? { route: "human", text: "Review the submitted request." }
                : {},
              null,
              2,
            ),
          }),
        ),
      };
    },
    async (f) => {
      const variables = f.vars ? JSON.parse(f.vars.value) : {};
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
  const run = command("Run", () => launch(draft), {
    className: "primary",
    disabled: !draft.version,
  });
  btn(
    $("tools"),
    "Export",
    safely(async () => {
      const xml = await board.xml();
      const url = URL.createObjectURL(
        new Blob([xml], { type: "application/xml" }),
      );
      const a = el("a", null, {
        download: model.name + "." + model.kind,
        href: url,
      });
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 5000);
    }),
  );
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
  function paint(r) {
    const p = $("properties");
    p.replaceChildren(el("strong", r.status, { className: "status" }));
    board.mark(r);
    if (r.detail) p.append(el("p", r.detail));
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
    if (Object.keys(r.outputs).length)
      p.append(
        el("h3", "Process variables"),
        el("pre", JSON.stringify(r.outputs, null, 2)),
      );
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

async function importFile(file) {
  if (!file) return;
  const text = await file.text();
  let draft;
  if (/\.ya?ml$/i.test(file.name))
    draft = await json("/api/import/gha", "POST", { yaml: text });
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
$("import").onclick = () => $("source-file").click();
$("source-file").onchange = safely((e) => importFile(e.target.files[0]));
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
