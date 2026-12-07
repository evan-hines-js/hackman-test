"use strict";

function orgPage(path, extra = {}) {
  return path + "?" + new URLSearchParams({org, ...extra});
}
function operatorApi(path) {
  return "/api/orgs/" + encodeURIComponent(org) + path;
}
function titled(text) {
  byId("title").textContent = text;
  document.title = text + " · Hackman";
}
function button(text, handler, style = "") {
  const b = el("button", text, style);
  b.type = "button";
  b.onclick = handler;
  return b;
}
function field(form, title, control, hint) {
  const label = el("label", title);
  label.append(control);
  if (hint) label.append(el("small", hint));
  form.append(label);
  return control;
}
function input(name, type = "text") {
  const node = el("input");
  node.type = type;
  node.name = name;
  return node;
}
function jsonPost(body, headers = {}) {
  return {method:"POST", headers:{"Content-Type":"application/json", ...headers}, body:JSON.stringify(body)};
}
function copyField(area, title, value, secret = false) {
  const row = el("div", undefined, "copy-row");
  const control = input(title, secret ? "password" : "text");
  control.value = value;
  control.readOnly = true;
  const feedback = el("small");
  feedback.setAttribute("role", "status");
  const copy = button("Copy", async () => {
    try { await navigator.clipboard.writeText(value); feedback.textContent = title + " copied."; }
    catch { control.type = "text"; control.select(); feedback.textContent = "Select and copy the value."; }
  });
  copy.setAttribute("aria-label","Copy " + title);
  row.append(copy);
  field(row, title, control);
  area.append(row,feedback);
}
function emptyState(title, detail) {
  const box = el("div",undefined,"empty");
  box.append(el("h2",title),el("p",detail));
  return box;
}
function webhookSetup(area, connection, secret) {
  const panel = el("article",undefined,"sheet");
  panel.append(el("h2","Push webhook"), el("p","In the repository’s webhook settings, add this URL, choose JSON, and enable push events."));
  copyField(panel,"Webhook URL",connection.webhook);
  if (secret) {
    copyField(panel,"Webhook secret",secret,true);
    panel.append(el("small","Save this secret in the forge before leaving this page."));
  }
  area.append(panel);
}
function connectionForm(data) {
  const area = byId("content");
  const form = el("form",undefined,"editor sheet");
  form.append(el("h2","Connect a repository"));
  const origin = field(form,"Git forge",el("select"));
  for (const url of data.origins) origin.add(new Option(url,url));
  if (!origin.length) {
    area.replaceChildren(emptyState("No Git forge configured","Add the forge to git_origins in the Hackman server configuration."));
    return;
  }
  const name = field(form,"Repository name",input("repository"),"Repository owner must be " + org + ".");
  name.placeholder = "repository-name";
  name.required = true;
  const token = field(form,"Forge read token (optional)",input("api_token","password"),"For private repositories. Hackman uses this to read workflow files.");
  token.autocomplete = "off";
  const secret = Array.from(crypto.getRandomValues(new Uint8Array(32)), b => b.toString(16).padStart(2,"0")).join("");
  const submit = el("button","Connect repository","primary");
  const actions = el("div",undefined,"actions");
  actions.append(submit,link("Cancel",orgPage("/repositories")));
  const status = el("p"); status.setAttribute("role","alert");
  form.append(actions,status);
  form.onsubmit = async e => {
    e.preventDefault(); submit.disabled = true; status.textContent = "Checking repository access…";
    const full = name.value.includes("/") ? name.value.trim() : org + "/" + name.value.trim();
    try {
      const conn = await (await request(operatorApi("/repositories"),jsonPost({
        origin:origin.value, repository:full, api_token:token.value || null, webhook_secret:secret
      }))).json();
      token.value = "";
      history.replaceState(null,"",orgPage("/repositories",{repo:conn.id}));
      await repositoryDetail({...conn,repository:full,origin:origin.value},secret);
    } catch(err) { status.textContent = err.message; }
    finally { submit.disabled = false; }
  };
  area.replaceChildren(form); name.focus();
}

function dispatchField(form, name, declaration) {
  const {type, required, description, options, default: initial} = declaration || {};
  let control;
  if (type === "boolean" || type === "choice") {
    control = el("select");
    control.name = name;
    for (const value of type === "boolean" ? ["false", "true"] : options || []) {
      const option = el("option", String(value));
      option.value = String(value);
      control.append(option);
    }
  } else {
    control = input(name, type === "number" ? "number" : "text");
    if (type === "number") control.step = "any";
  }
  if (initial != null) control.value = String(initial);
  control.required = required === true;
  return field(form, name, control, description);
}

function workflowLauncher(prefix, revision, workflow, repository, status) {
  const container = el("div");
  const open = button("Run workflow…", async () => {
    open.disabled = true;
    try {
      const url = prefix + "/workflows/" + encodeURIComponent(workflow) + "?" + new URLSearchParams({sha:revision.sha});
      const schema = await (await request(url)).json();
      const form = el("form", undefined, "sheet");
      const controls = Object.entries(schema.inputs || {}).map(([name, def]) => dispatchField(form, name, def));
      const submit = el("button", "Run workflow", "primary");
      const cancel = button("Cancel", () => { container.replaceChildren(open); open.disabled = false; });
      form.append(submit, cancel);
      let previousInputs, key;
      form.onsubmit = async event => {
        event.preventDefault();
        submit.disabled = cancel.disabled = true;
        try {
          const inputs = Object.fromEntries(controls.filter(c => c.value !== "" || c.type === "text").map(c => [c.name, c.value]));
          const selected = JSON.stringify(inputs);
          if (selected !== previousInputs) { previousInputs = selected; key = crypto.randomUUID(); }
          const payload = {workflow, branch:revision.branch, sha:revision.sha, inputs};
          const result = await (await request(prefix + "/runs", jsonPost(payload, {"Idempotency-Key":key}))).json();
          location.assign(runsPath(result.run_id, "", repository));
        } catch (err) { status.textContent = err.message; submit.disabled = cancel.disabled = false; }
      };
      container.replaceChildren(form);
      (controls[0] || submit).focus();
    } catch (err) { status.textContent = err.message; open.disabled = false; }
  });
  container.append(open);
  return container;
}

async function repositoryDetail(conn, secret) {
  titled(conn.repository);
  const area=byId("content");
  byId("page-actions").replaceChildren(link("Workflow runs", runsPath("", "", conn.repository)));
  byId("back").hidden=false;
  byId("back-link").href=orgPage("/repositories");
  byId("back-link").textContent="← Repositories";
  const panel=el("article",undefined,"sheet");
  panel.append(el("h2","Workflows"));
  const form=el("form",undefined,"branch-form");
  const branch=field(form,"Branch",input("branch"));
  branch.placeholder="Default branch";
  const load=el("button","Load workflows"); form.append(load);
  const files=el("div");
  const status=el("p",undefined,"muted"); status.setAttribute("role","status");
  panel.append(form,status,files);
  area.replaceChildren(panel);
  if (["owner","admin"].includes(role)) {
    webhookSetup(area,conn,secret);
    const remove=button("Disconnect repository",async()=>{
      if (!window.confirm("Disconnect "+conn.repository+" and stop receiving its webhooks?")) return;
      remove.disabled=true;
      try { await request(operatorApi("/connections/"+encodeURIComponent(conn.id)),{method:"DELETE"}); location.assign(orgPage("/repositories")); }
      catch(err){status.textContent=err.message;remove.disabled=false;}
    });
    byId("page-actions").append(remove);
  }
  const prefix=operatorApi("/repositories/"+encodeURIComponent(conn.id));
  async function discover() {
    load.disabled=true; branch.disabled=true; files.replaceChildren(); status.textContent="Reading workflows from the forge…";
    try {
      const data=await (await request(prefix+"/workflows?"+new URLSearchParams({branch:branch.value.trim()}))).json();
      branch.value=data.branch;
      status.textContent=data.workflows.length ? data.branch+" · "+data.sha.slice(0,8) : "No YAML workflows in .github/workflows on this branch.";
      for(const workflow of data.workflows){
        const row=el("div",undefined,"item");
        row.append(el("strong",workflow));
        if(["owner","admin"].includes(role)) {
          row.append(workflowLauncher(prefix, data, workflow, conn.repository, status));
        }
        files.append(row);
      }
    } catch(err){status.textContent=err.message;}
    finally {load.disabled=false; branch.disabled=false;}
  }
  form.onsubmit=e=>{e.preventDefault();discover();};
  await discover();
}

async function repositoriesPage() {
  titled("Repositories");
  const data=await (await request(operatorApi("/connections"))).json();
  const id=query.get("repo");
  if(id){
    const conn=data.connections.find(c=>c.id===id && c.repository);
    if(!conn) throw Error("Repository connection could not be found.");
    await repositoryDetail(conn);
    return;
  }
  const canManage=["owner","admin"].includes(role);
  if (canManage) byId("page-actions").append(button("Connect repository",()=>connectionForm(data),"primary"));
  const area=byId("content");
  const repos=data.connections.filter(c=>c.repository);
  const list=el("div",undefined,"sheet repo-list");
  for(const repo of repos){
    const row=el("div",undefined,"item");
    const name=link(repo.repository,orgPage("/repositories",{repo:repo.id}));
    const identity=el("div");
    identity.append(name,el("small",repo.origin));
    row.append(identity,el("span",repo.type === "github" ? "GitHub" : "Gitea","provider"));
    list.append(row);
  }
  area.replaceChildren(repos.length ? list : emptyState("No repositories connected",canManage ? "Connect a repository to browse its workflows and start a run." : "An organization admin can connect a repository here."));
  const existing=data.connections.filter(c=>!c.repository);
  if(existing.length) {
    const section=el("article",undefined,"sheet"); section.append(el("h2","Organization webhooks"));
    for(const conn of existing) copyField(section,conn.id,conn.webhook);
    area.append(section);
  }
}
function runnersPage() {
  titled("Runner setup");
  const area=byId("content");
  const panel=el("article",undefined,"sheet");
  panel.append(el("h2","Register a self-hosted runner"),el("p","Use a GitHub Actions runner on a machine where your workflows can execute. Jobs wait until a runner with matching labels is online."));
  if(["owner","admin","maintainer"].includes(role)) {
    const details=el("div");
    const group=["owner","admin"].includes(role)
      ? field(panel,"Runner group (optional)",input("runner-group"),"Use org/name or ent/name to select a scope.")
      : null;
    const issue=button("Generate registration token",async()=>{
      issue.disabled=true;
      try {
        const name=group?.value.trim();
        const info=await (await request(operatorApi("/registration-token"),{method:"POST",headers:name ? {"X-Brokkr-Runner-Group":name} : {}})).json();
        details.replaceChildren();
        copyField(details,"Registration token",info.token,true);
        details.append(el("p","In the runner installation directory, run these commands and enter the token when prompted."),el("pre","./config.sh --url "+location.origin+"/"+org+"\n./run.sh"));
      }catch(err){details.textContent=err.message;}
      finally{issue.disabled=false;}
    },"primary");
    panel.append(issue,details);
  } else {panel.append(el("small","Ask a maintainer to register a runner."));}
  area.replaceChildren(panel);
}
