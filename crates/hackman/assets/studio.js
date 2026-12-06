import { diagram, el, field, btn } from "./diagram.js";
import { executionProgress, resultsPane } from "./results.js";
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
function chooseImage(useVersion) {
  modal("Register a Docker image", p => {
    p.append(el("p","The tag is pinned to a Linux/amd64 image digest. Leave the command blank to use the image’s entrypoint and default arguments. The program reads run variables as JSON on stdin. Find stdout, stderr and its exit code in Output."));
    return {
    name: field(p, "Workload name", el("input", null, { required: true, placeholder: "payroll/check" })),
    image: field(p, "Container image", el("input", null, { required: true, placeholder: "alpine:3.22" })),
    command: field(p, "Command override (JSON array, optional)", el("input", null, {placeholder: '["/bin/cat"]'})),
    };
  }, async f => {
    const override = f.command.value.trim();
    const request = { name: f.name.value.trim(), image: f.image.value.trim() };
    if (override) {
      try { request.command = JSON.parse(override); } catch { throw Error("Enter the command as a JSON array of strings."); }
      if (!Array.isArray(request.command) || !request.command.length || request.command.some(v => typeof v !== "string"))
        throw Error("Enter the command as a nonempty JSON array of strings.");
    }
    const revision = await json("/api/images", "POST", request);
    const published = await json("/api/code/" + revision.id + "/publish", "POST");
    useVersion(published);
  }, "Publish and select");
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
function statusLabel(value,failed=false) {
  const node = el("strong", failed ? "Step failed · Process "+value.toLowerCase() : value, { className: "status" });
  node.dataset.status = failed ? "Failed" : value;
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
  a.append(left, statusLabel(entry.status,entry.failed_steps?.length > 0));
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
function launchFields(parent, schema, registered, demo, modelId) {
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
  if(demo){
    const bar=el("div"), round=el("small","Demo round "+(demo.round+1));
    parent.prepend(bar);
    const picker=field(bar,"Demo scenario",select([["","Custom inputs"],...demo.scenarios.map((s,i)=>[String(i),s.name])]));
    let customValues;
    picker.onchange=()=>{
      const current=raw.hidden?formValues():parseJson();
      if(!customValues)customValues={...current};
      const values=picker.value===""?customValues:{...current,...demo.scenarios[Number(picker.value)].inputs};
      custom.value=JSON.stringify(values,null,2);
      extras={...values};
      for(const {key,input} of controls){input.value=values[key]??"";delete extras[key];}
      if(picker.value==="")customValues=null;
    };
    bar.append(round);
    const reset=btn(bar,"Reset demo",async()=>{
      reset.disabled=true;
      try{const result=await json("/api/demo/"+encodeURIComponent(modelId)+"/reset","POST",{round:demo.round});
        demo.round=result.round;round.textContent="Demo round "+(demo.round+1)+" · Ready for fresh messages";
      }catch(e){$("dialog-error").hidden=false;$("dialog-error").textContent=e.message;}
      finally{reset.disabled=false;}
    });
    bar.append(el("small","Reset starts a new delivery round. Earlier messages and your current inputs are kept."));
  }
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
  const { model, input_schema, demo } = await json(
    `/api/models/${draft.id}/versions/${draft.version}`,
  );
  const registered = library.sandbox;
  const missing = publishedTasks(model)
    .map((t) => t.job)
    .filter((job) => job && !registered.includes(job));
  modal(
    "Run " + model.name,
    (p) => {
      p.append(el("small", "Published version " + draft.version));
      if (model.kind === "cmmn") return () => ({});
      const values = launchFields(p, input_schema, registered,demo,draft.id);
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
  let savedName = model.name, savedXml;
  let generation = 0;
  async function refreshDirty() {
    const at = ++generation;
    const xml = await board.xml();
    if (at === generation) {
      dirty = model.name !== savedName || xml !== savedXml;
      heading();
    }
  }
  const board = await diagram({
    model,
    library,
    chooseImage,
    changed: () => {
      if (savedXml === undefined) return;
      dirty = true;
      heading();
      refreshDirty().catch(failed);
    },
    error: failed,
  });
  savedXml = await board.xml();
  const command = (name, fn, attrs) =>
    btn($("commands"), name, safely(fn), attrs);
  async function save(publish) {
    const xml = await board.xml();
    const snapshot = { ...model, xml };
    const updated = await json(
      "/api/models/" + id + (publish ? "/publish" : ""),
      publish ? "POST" : "PUT",
      { edit: draft.edit, model: snapshot },
    );
    draft.edit = updated.edit;
    draft.version = updated.version;
    savedXml = xml;
    savedName = snapshot.name;
    await refreshDirty();
    run.disabled = !draft.version;
    message(
      publish ? "Published version " + draft.version + "." : "Draft saved.",
    );
  }
  // Save real edits before navigating within the workspace. A stale write keeps
  // the editor open so a second tab cannot silently replace this draft.
  async function saveBeforeLeaving() {
    if (!dirty) return;
    await refreshDirty();
    if (dirty) await save(false);
    if (dirty) throw Error("The draft changed while saving. Try again.");
  }
  document.addEventListener("click", (event) => {
    const link = event.target.closest("a[href]");
    if (!dirty || !link || link.origin !== location.origin || link.target || link.hasAttribute("download") ||
        event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    saveBeforeLeaving().then(() => location.assign(link.href)).catch(failed);
  });
  command("Validate", async () => {
    await json("/api/validate", "POST", { ...model, xml: await board.xml() });
    message("Niro validated this model.");
  });
  command("Save draft", () => save(false));
  command("Publish", () => save(true));
  const run = command("Run", async () => {
    await saveBeforeLeaving();
    await launch(draft, library);
  }, {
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
  $("studio").classList.add("execution-studio");
  $("inspector").hidden = true;
  $("tools").append($("properties"));
  $("results").hidden = false;
  let results;
  $("runs-tab").classList.add("active");
  $("crumb").textContent = "Workspace / Executions";
  const { model, run } = await json("/api/runs/" + id);
  const board = await diagram({
    model,
    library,
    readonly: true,
    inspect: id => results?.inspect(id),
    error: failed,
  });
  results = resultsPane(board, run, download);
  $("heading").textContent = model.name;
  $("diagram-label").textContent = "Execution diagram";
  $("properties-title").textContent = "Execution";
  $("revision").textContent = "Published v" + run.version + " · " + id;
  $("commands").append(
    run.model_id === "_code-test" ? el("a", "View code version", {href:"/api/code/" + run.version}) : el("a", "Open model", { href: "/models/" + run.model_id }),
  );
  async function act(action, task) {
    const human = action === "review", guide = task.guide || {};
    modal(
      guide.reviewer ? guide.reviewer + " · " + board.name(task.node) : human ? "Complete review" : "Deliver message",
      p => {
        p.append(el("p", guide.instructions || (human ? "Completing this review resumes this branch of the workflow." : "Enter the message to resume this waiting branch.")));
        let decision;
        if (guide.approval) {
          decision = field(p, "Decision", select([["", "Choose a decision"], ["approve", "Approve"], ["hold", "Hold"]]));
          decision.required = true;
        }
        return {decision, note: field(p, human ? "Review note" : "Message payload", el("textarea"))};
      },
      async ({note, decision}) => {
        await json("/api/runs/" + id + "/" + action, "POST", {
          task: task.task, note: note.value,
          ...(decision ? {approved: decision.value === "approve"} : {}),
        });
        await refresh();
      },
      guide.approval ? "Record decision" : human ? "Complete" : "Deliver",
    );
  }
  const tasks = publishedTasks(model);
  function paint(r) {
    const p = $("properties");
    p.replaceChildren(statusLabel(r.status,r.failed_steps.length > 0), executionProgress(r, board.name));
    board.mark(r);
    if (r.status === "Incident") {
      for (const task of tasks.filter(
        (t) =>
          r.active.includes(t.id) &&
          t.job &&
          !library.sandbox.includes(t.job),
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
    results.update(r);
    for (const [action, group] of [
      ["review", r.reviews],
      ["signal", r.signals],
    ]) {
      group.forEach((t) => {
        if (t.guide?.reviewer) p.append(el("p", "Waiting for " + t.guide.reviewer + " · " + t.guide.instructions));
        btn(
          p,
          (action === "review" ? "Review · " : "Resume · ") +
            board.name(t.node),
          () => act(action, t),
        );
      });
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
  const [data, code] = await Promise.all([json("/api/library"), json("/api/code")]);
  data.code = code;
  data.sandbox = Object.keys(data.sandbox_programs);
  const [, page, id] = location.pathname.split("/");
  const current = page === "models" ? (id || data.models[0]?.id) : undefined;
  for (const m of data.models) {
    const a = el("a", m.name, {
      href: "/models/" + m.id,
      className: "model-link" + (m.id === current ? " active" : ""),
    });
    a.append(el("small", m.kind.toUpperCase()));
    $("library").append(a);
  }
  if (page === "executions") {
    if (id) await execution(id, data);
    else await historyPage();
  } else if (current) await editPage(current, data);
  else $("heading").textContent = "Create or import a model";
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
