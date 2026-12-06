const bindings = {
  name: "Niro",
  uri: "urn:niro:bpmn:1",
  prefix: "niro",
  xml: { tagAlias: "lowerCase" },
  types: [
    {
      name: "ServiceBinding",
      extends: ["bpmn:ServiceTask"],
      properties: [{ name: "jobType", isAttr: true, type: "String" }],
    },
  ],
};
const bpmn = [
  ["Start", "○", "StartEvent"],
  ["End", "◉", "EndEvent"],
  ["Native task", "⚙", "ServiceTask", "native"],
  ["Sandbox task", null, "ServiceTask", "sandbox"],
  ["Human review", "♙", "UserTask"],
  ["Park for message", "✉", "ReceiveTask"],
  ["Decision", "◇", "ExclusiveGateway"],
  ["Parallel fork", "⑂", "ParallelGateway"],
  ["Parallel join", "⑃", "ParallelGateway"],
  ["Subprocess", "⊞", "SubProcess"],
];
const cmmn = [
  ["Human task", "♙", "HumanTask"],
  ["Stage", "▱", "Stage"],
  ["Milestone", "◇", "Milestone"],
  ["Process task", "⊞", "ProcessTask"],
];
export function el(tag, text, attrs = {}) {
  const node = document.createElement(tag);
  if (text != null) node.textContent = text;
  Object.assign(node, attrs);
  return node;
}
export function field(parent, label, control) {
  control.id = "field-" + crypto.randomUUID();
  parent.append(el("label", label, { htmlFor: control.id }), control);
  return control;
}
export function btn(parent, name, handler, attrs) {
  const button = el("button", name, { type: "button", ...attrs });
  button.addEventListener("click", handler);
  parent.append(button);
  return button;
}
const viewers = {};
async function viewer(kind) {
  if (!viewers[kind]) {
    const global = kind === "bpmn" ? "BpmnJS" : "CmmnJS";
    const original = window[global];
    await new Promise((resolve, reject) => {
      const script = el("script", null, {
        src:
          "/vendor/" +
          kind +
          "/" +
          kind +
          "-navigated-viewer.production.min.js",
        onload: resolve,
        onerror: reject,
      });
      document.head.append(script);
    });
    viewers[kind] = window[global];
    window[global] = original;
  }
  return viewers[kind];
}
const svg = (tag, attrs) => {
  const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [key, value] of Object.entries(attrs))
    node.setAttribute(key, value);
  return node;
};
function sandboxIcon(size) {
  const icon = svg("svg", {
    width: size,
    height: size,
    viewBox: "0 0 20 20",
    "aria-hidden": "true",
  });
  icon.append(
    svg("path", {
      d: "M10 2 17 5v5c0 4-3 6.5-7 8-4-1.5-7-4-7-8V5Z M7 8l2 2-2 2m4 0h2",
      fill: "none",
      stroke: "currentColor",
      "stroke-width": 1.6,
      "stroke-linejoin": "round",
      "stroke-linecap": "round",
    }),
  );
  return icon;
}
function renderSandboxTasks(editor, jobTypes) {
  const renderer = editor.get("bpmnRenderer");
  editor.on("render.shape", 1500, ({ element, gfx, attrs }) => {
    if (
      element.type !== "bpmn:ServiceTask" ||
      !jobTypes.includes(element.businessObject.get("niro:jobType"))
    )
      return;
    // Keep BPMN task geometry, labels and activity markers. Supply the worker-specific icon.
    const task = Object.create(element, { type: { value: "bpmn:Task" } });
    const body = renderer.drawShape(gfx, task, {
      ...attrs,
      fill: "#f4efff",
      stroke: "#64458e",
    });
    const badge = svg("g", {
      class: "sandbox-badge",
      transform: "translate(5,-9)",
      "pointer-events": "none",
    });
    const icon = sandboxIcon(13);
    icon.setAttribute("x", 4);
    icon.setAttribute("y", 2);
    const label = svg("text", { x: 20, y: 12 });
    label.textContent = "Sandbox";
    badge.append(svg("rect", { width: 64, height: 17, rx: 5 }), icon, label);
    gfx.append(badge);
    return body;
  });
}
export async function diagram({ model, library, readonly, changed, error, inspect, chooseImage }) {
  const kind = model.kind,
    process = kind === "bpmn";
  const Modeler = readonly
    ? await viewer(kind)
    : process
      ? window.BpmnJS
      : window.CmmnJS;
  document.querySelector("#diagram-style").href =
    "/vendor/" + kind + "/assets/diagram-js.css";
  const editor = new Modeler({
    container: "#canvas",
    moddleExtensions: process ? { niro: bindings } : {},
  });
  const invoke = (method, ...args) =>
    process
      ? editor[method](...args)
      : new Promise((resolve, reject) =>
          editor[method](...args, (err, result) =>
            err ? reject(err) : resolve(result),
          ),
        );
  if (process) renderSandboxTasks(editor, library.sandbox_types);
  let xml = model.xml;
  if (process) {
    const doc = new DOMParser().parseFromString(xml, "application/xml");
    const bpmn = "http://www.omg.org/spec/BPMN/20100524/MODEL";
    const di = "http://www.omg.org/spec/BPMN/20100524/DI";
    const nodes = new Map(Array.from(doc.querySelectorAll("[id]"), n => [n.id || n.getAttribute("id"), n]));
    const flows = [...doc.getElementsByTagNameNS(bpmn, "sequenceFlow")];
    const needsLayout = !doc.getElementsByTagNameNS(di, "BPMNDiagram").length ||
      (flows.length && !doc.getElementsByTagNameNS(di, "BPMNEdge").length);
    if (needsLayout) {
      // The layout engine walks node references. Executable BPMN may express
      // the same graph using only sourceRef and targetRef on the flows.
      for (const flow of flows) {
        for (const [ref, direction] of [["sourceRef","outgoing"],["targetRef","incoming"]]) {
          const node = nodes.get(flow.getAttribute(ref));
          const id = flow.getAttribute("id");
          if (node && !Array.from(node.children).some(child => child.localName === direction && child.textContent.trim() === id)) {
            const edge = doc.createElementNS(bpmn, direction);
            edge.textContent = id;
            node.append(edge);
          }
        }
      }
      for (const plane of [...doc.getElementsByTagNameNS(di, "BPMNDiagram")]) plane.remove();
      const { layoutProcess } = await import("/vendor/layout.js");
      xml = await layoutProcess(new XMLSerializer().serializeToString(doc));
    }
  }
  await invoke("importXML", xml);
  const get = (key) => editor.get(key),
    canvas = get("canvas"),
    registry = get("elementRegistry");
  const fit = () => canvas.zoom("fit-viewport", "auto");
  fit();
  document.querySelector("#fit").onclick = fit;
  document.querySelector("#plus").onclick = () =>
    canvas.zoom(canvas.zoom() * 1.2);
  document.querySelector("#minus").onclick = () =>
    canvas.zoom(canvas.zoom() / 1.2);
  const api = {
    async xml() {
      const result = await invoke("saveXML", { format: true });
      return process ? result.xml : result;
    },
    mark(run) {
      for (const node of registry.getAll()) {
        const id = node.businessObject?.cmmnElementRef?.id || node.id;
        canvas.removeMarker(node.id, "was-entered");
        canvas.removeMarker(node.id, "is-active");
        if (run.active.includes(id) || run.reviews.some((r) => r.node === id))
          canvas.addMarker(node.id, "is-active");
        else if (run.events.some((e) => e.node === id || e.flow === id))
          canvas.addMarker(node.id, "was-entered");
      }
    },
    name(id) {
      const s =
        registry.get(id) ||
        registry
          .getAll()
          .find((n) => n.businessObject?.cmmnElementRef?.id === id);
      return (
        s?.businessObject?.name || s?.businessObject?.definitionRef?.name || id
      );
    },
  };
  if (readonly) {
    document.querySelector("#canvas").addEventListener("click", (event) => {
      const id = event.target.closest("[data-element-id]")?.dataset.elementId;
      const shape = registry.get(id);
      const node = shape?.labelTarget || shape;
      if (node?.parent && !node.waypoints)
        inspect?.(node.businessObject?.cmmnElementRef?.id || node.id);
    });
    return api;
  }
  const modeling = get("modeling"),
    factory = get("elementFactory");
  function shape([name, , type, worker]) {
    if (!process) return factory.createPlanItemShape("cmmn:" + type);
    const bo = get("bpmnFactory").create("bpmn:" + type, { name });
    if (worker)
      bo.set(
        "niro:jobType",
        worker === "native"
          ? library.native[0]
          : (library.sandbox.includes("oci-image") ? "oci-image" : library.sandbox[0] || library.agent_type),
      );
    return factory.createShape({
      type: bo.$type,
      businessObject: bo,
      ...(type === "SubProcess" ? { isExpanded: true } : {}),
    });
  }
  const defs = () => editor.getDefinitions();
  editor.on("commandStack.shape.create.postExecuted", (e) => {
    const s = e.context.shape,
      bo = s.businessObject;
    if (process && bo?.$type === "bpmn:ReceiveTask" && !bo.messageRef) {
      const msg = get("bpmnFactory").create("bpmn:Message", {
        name: s.id + "_message",
      });
      msg.$parent = defs();
      modeling.updateModdleProperties(s, defs(), {
        rootElements: [...defs().rootElements, msg],
      });
      modeling.updateProperties(s, { messageRef: msg });
    }
  });
  const palette = document.querySelector("#palette");
  const specs = process ? bpmn : cmmn;
  const transfer = "application/x-niro-element";
  const surface = document.querySelector("#canvas");
  surface.addEventListener("dragover", (e) => {
    if (e.dataTransfer.types.includes(transfer)) {
      e.preventDefault();
      e.dataTransfer.dropEffect = "copy";
    }
  });
  surface.addEventListener("drop", (e) => {
    if (!e.dataTransfer.types.includes(transfer)) return;
    e.preventDefault();
    try {
      const spec = specs.find(
        ([name]) => name === e.dataTransfer.getData(transfer),
      );
      if (!spec) return;
      const point = new DOMPoint(e.clientX, e.clientY).matrixTransform(
        surface.querySelector("g.viewport").getScreenCTM().inverse(),
      );
      const s = shape(spec),
        rules = get("rules");
      const hit = e.target.closest("[data-element-id]");
      let parent = hit
        ? registry.get(hit.getAttribute("data-element-id"))
        : canvas.getRootElement();
      while (
        parent &&
        !rules.allowed("shape.create", {
          shape: s,
          target: parent,
          position: point,
        })
      )
        parent = parent.parent;
      if (!parent)
        throw Error(
          "Drop this element inside a compatible process or case stage.",
        );
      modeling.createShape(s, { x: point.x, y: point.y }, parent);
      get("selection").select(s);
    } catch (err) {
      error(err);
    }
  });
  for (const spec of specs) {
    const button = el("button", null, {
      type: "button",
      draggable: true,
      title: "Place " + spec[0],
    });
    if (spec[3] === "sandbox") button.classList.add("sandbox-tool");
    button.append(
      spec[3] === "sandbox"
        ? sandboxIcon(19)
        : el("span", spec[1], { ariaHidden: "true" }),
      document.createTextNode(spec[0]),
    );
    const begin = (e) => {
      try {
        get("create").start(e, shape(spec));
      } catch (err) {
        error(err);
      }
    };
    button.addEventListener("dragstart", (e) => {
      e.dataTransfer.setData(transfer, spec[0]);
      e.dataTransfer.effectAllowed = "copy";
    });
    button.addEventListener("click", begin);
    palette.append(button);
  }
  const tools = document.querySelector("#tools");
  btn(tools, "Undo", () => get("commandStack").undo());
  btn(tools, "Redo", () => get("commandStack").redo());
  btn(tools, "Connect", (e) => get("globalConnect").toggle(e));
  const panel = document.querySelector("#properties");
  const codeRef = bo => bo.documentation?.find(d => d.textFormat === library.code.binding_format)?.text || "";
  const withoutCodeRef = bo => (bo.documentation || []).filter(d => d.textFormat !== library.code.binding_format);
  function properties(element) {
    panel.replaceChildren();
    document.querySelector("#inspector").classList.toggle("editing-step", Boolean(element?.parent));
    if (!element || !element.parent) {
      const input = field(
        panel,
        "Model name",
        el("input", null, { value: model.name }),
      );
      input.onchange = () => {
        model.name = input.value;
        changed();
      };
      if (process) {
        const root = canvas.getRootElement(),
          bo = root.businessObject;
        const oldDoc = () =>
          bo.documentation?.find((d) => d.textFormat === library.input_format);
        const schema = field(
          panel,
          "Process inputs (YAML)",
          el("textarea", null, {
            value: oldDoc()?.text || "",
            placeholder:
              "type: object\nrequired: [request]\nproperties:\n  request: {type: string}",
          }),
        );
        schema.rows = 7;
        schema.onchange = () => {
          const keep = (bo.documentation || []).filter((d) => d !== oldDoc());
          if (schema.value.trim())
            keep.push(
              get("moddle").create("bpmn:Documentation", {
                text: schema.value,
                textFormat: library.input_format,
              }),
            );
          modeling.updateProperties(root, { documentation: keep });
        };
        panel.append(
          el(
            "small",
            "Declare launch variables with JSON Schema. Publish to apply them to new runs.",
          ),
        );
        const jobs = new Set(
          registry
            .getAll()
            .filter((e) => e.type === "bpmn:ServiceTask")
            .map((e) => e.businessObject.get("niro:jobType"))
            .filter(Boolean),
        );
        if (jobs.size) {
          panel.append(el("h3", "Worker requirements"));
          const list = el("ul");
          for (const job of jobs)
            list.append(
              el(
                "li",
                job +
                  ([...library.native, ...library.sandbox].includes(job)
                    ? " · Registered"
                    : " · Unavailable"),
              ),
            );
          panel.append(list);
        }
      }
      return;
    }
    const s = element.labelTarget || element,
      bo = s.businessObject,
      semantic = bo;
    if (!semantic) return;
    const item = process ? bo : semantic.definitionRef || semantic;
    panel.append(
      el("small", item.$type.split(":").pop() + " · " + semantic.id, {
        className: "muted",
      }),
    );
    const name = field(
      panel,
      "Name",
      el("input", null, { value: item.name || "" }),
    );
    name.onchange = () =>
      process
        ? modeling.updateProperties(s, { name: name.value })
        : modeling.updateProperties(item, { name: name.value }, s);
    if (!process && item.$type === "cmmn:ProcessTask") {
      const defs = editor.getDefinitions(),
        select = el("select");
      select.append(el("option", "Select a published process", { value: "" }));
      const existing = defs.processes?.find((p) => p.id === item.processRef);
      for (const id of library.processes)
        select.append(el("option", id, { value: id }));
      select.value = existing?.externalRef || "";
      field(panel, "BPMN process", select);
      select.onchange = () => {
        let ref = defs.processes?.find((p) => p.externalRef === select.value);
        if (!ref && select.value) {
          ref = get("moddle").create("cmmn:Process", {
            id: "ref_" + select.value,
            externalRef: select.value,
            implementationType:
              "http://www.omg.org/spec/CMMN/ProcessType/BPMN20",
          });
          ref.$parent = defs;
          modeling.updateProperties(
            defs,
            { processes: [...(defs.processes || []), ref] },
            s,
          );
        }
        modeling.updateProperties(item, { processRef: ref?.id }, s);
      };
    }
    if (process && bo.$type === "bpmn:ServiceTask") {
      const current = bo.get("niro:jobType") || "";
      panel.dataset.binding = current;
      panel.dataset.codeRef = codeRef(bo);
      const binding = field(panel, "Worker to run", el("select"));
      binding.append(el("option", "Choose a worker", { value: "" }));
      const registered = [...library.native, ...library.sandbox];
      for (const [label, jobs] of [
        ["Native workers", library.native],
        ["Sandbox workers", library.sandbox],
        ["Unavailable workers", [...new Set([...library.sandbox_types, current])].filter(job => job && !registered.includes(job))],
      ]) {
        if (!jobs.length) continue;
        const group = el("optgroup", null, { label });
        for (const job of jobs) group.append(el("option", job, { value: job }));
        binding.append(group);
      }
      const custom = el("option", "Enter a job type…");
      binding.append(custom);
      binding.value = current;
      const setJob = (job) => {
        modeling.updateProperties(s, { "niro:jobType": job, documentation: withoutCodeRef(bo) });
      };
      binding.onchange = () => {
        if (binding.selectedOptions[0] !== custom) return setJob(binding.value);
        const input = field(panel, "Custom job type", el("input", null, { value: current }));
        binding.after(input.labels[0], input);
        input.focus();
        input.select();
        input.onchange = () => setJob(input.value.trim());
      };
      if (current) panel.append(el("p",
        library.native.includes(current) ? "Runs the registered native handler." :
        current === "oci-image" ? "Runs the selected image in an OpenShell VM." :
        library.sandbox.includes(current) ? "Sandbox executable · " + library.sandbox_programs[current] :
        "This job type has no registered worker in this workspace."));
      const isCode = Object.hasOwn(library.code.runtimes, current);
      if (isCode) {
        const imageTask = current === "oci-image";
        const versions = field(panel,imageTask ? "Image version" : "Code version",el("select"));
        versions.append(new Option("Choose a published version",""));
        const pinned = codeRef(bo);
        for (const version of library.code.versions.filter(v => v.published && v.runtime === current))
          versions.add(new Option(version.handle,version.handle));
        if (pinned && !Array.from(versions.options).some(o => o.value === pinned))
          versions.add(new Option(pinned + " · unavailable",pinned));
        versions.value = pinned;
        const bindVersion = handle => {
          const documentation = withoutCodeRef(bo);
          if (handle) documentation.push(get("moddle").create("bpmn:Documentation", {textFormat:library.code.binding_format,text:handle}));
          modeling.updateProperties(s,{documentation});
        };
        versions.onchange = () => bindVersion(versions.value);
        if (imageTask) btn(panel, "Register image", () => chooseImage(version => {
          if (!library.code.versions.some(v => v.id === version.id)) library.code.versions.push(version);
          bindVersion(version.handle);
        }));
      }
      const isActions = bo.get("niro:jobType") === library.gha_type;
      const instructions = bo.documentation?.[0]?.text || "";
      let docParent = panel;
      if (isActions) {
        try {
          const job = JSON.parse(instructions);
          if (Array.isArray(job.steps)) {
            panel.append(el("h3", "Job steps"));
            const steps = el("ol");
            for (const step of job.steps)
              steps.append(el("li", step.name || step.run || step.uses));
            panel.append(steps);
          }
        } catch {}
        docParent = el("details");
        docParent.append(el("summary", "Job configuration"));
        panel.append(docParent);
      }
      if (!isCode && !library.native.includes(current)) {
        const docs = field(
          docParent,
          isActions ? "Job plan (JSON)" : "Task instructions",
          el("textarea", null, { value: instructions }),
        );
        docs.onchange = () =>
          modeling.updateProperties(s, {
            documentation: [
              get("moddle").create("bpmn:Documentation", { text: docs.value }),
            ],
          });
      }
    }
    if (process && bo.$type === "bpmn:UserTask") {
      const format = "application/vnd.hackman.review+json";
      const docs = bo.documentation || [];
      const guide = JSON.parse(docs.find(d => d.textFormat === format)?.text || "{}");
      const role = field(panel, "Reviewer role", el("input", null, {value:guide.reviewer || ""}));
      const prompt = field(panel, "Review instructions", el("textarea", null, {value:guide.instructions || ""}));
      const approval = field(panel, "Require an Approve or Hold decision", el("input", null, {type:"checkbox"}));
      approval.checked = !!guide.approval;
      panel.append(el("p", "Execution waits for a person to complete this task. With approval enabled, a gateway can route on review_approved."));
      const update = () => {
        const text=JSON.stringify({reviewer:role.value,instructions:prompt.value,approval:approval.checked});
        modeling.updateProperties(s,{documentation:[...docs.filter(d=>d.textFormat!==format),get("moddle").create("bpmn:Documentation",{textFormat:format,text})]});
      };
      role.onchange=prompt.onchange=approval.onchange=update;
    }
    if (process && bo.$type === "bpmn:ReceiveTask" && bo.messageRef) {
      panel.append(el("p", "Execution pauses here until a matching message arrives. Deliver it from the execution view or the signal API."));
      const message = field(
        panel,
        "Message name",
        el("input", null, { value: bo.messageRef.name }),
      );
      message.onchange = () =>
        modeling.updateModdleProperties(s, bo.messageRef, {
          name: message.value,
        });
    }
    if (
      process &&
      bo.$type === "bpmn:SequenceFlow" &&
      bo.sourceRef.$type === "bpmn:ExclusiveGateway"
    ) {
      const condition = field(
        panel,
        "Condition (FEEL)",
        el("input", null, { value: bo.conditionExpression?.body || "" }),
      );
      condition.onchange = () =>
        modeling.updateProperties(s, {
          conditionExpression: condition.value
            ? get("moddle").create("bpmn:FormalExpression", {
                body: condition.value,
              })
            : undefined,
        });
      btn(panel, "Use as default path", () => {
        modeling.updateProperties(s, { conditionExpression: undefined });
        modeling.updateProperties(s.source, { default: bo });
        properties(s);
      });
    }
    btn(panel, "Remove element", () => modeling.removeElements([s]));
  }
  btn(tools, "Model properties", () => {
    get("selection").select(null);
    properties(null);
  });
  properties(null);
  editor.on("selection.changed", (e) => {
    properties(e.newSelection[0]);
    if (e.newSelection.length) document.querySelector("#inspector").scrollTop = 0;
  });
  editor.on("commandStack.changed", () => {
    const selected = get("selection").get()[0];
    if (selected?.type === "bpmn:ServiceTask" && (panel.dataset.binding !== (selected.businessObject.get("niro:jobType") || "") || panel.dataset.codeRef !== codeRef(selected.businessObject))) properties(selected);
  });
  editor.on("commandStack.changed", changed);
  return api;
}
