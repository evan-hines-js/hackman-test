"use strict";

async function policiesPage(areaName="security") {
  titled(areaName==="platform"?"Agent profiles":"Sandbox policies");
  const yaml = await import("/assets/js-yaml-4.3.2.mjs");
  const path = operatorApi("/sandbox-policies");
  let snapshot = await (await request(path)).json();
  const admin = ["owner","admin"].includes(role);
  const area = byId("content");
  const message = byId("message");
  const defaultPolicy = {version:1, filesystem_policy:{include_workdir:true,read_only:["/bin","/usr","/lib","/etc","/opt/brokkr","/proc/self","/dev/urandom"],read_write:["/sandbox","/tmp","/dev/null"]},landlock:{compatibility:"hard_requirement"},network_policies:{}};

  function panel(title) {
    const p=el("section",undefined,"sheet policy-panel");
    p.append(el("h2",title));
    area.append(p);
    return p;
  }
  function editor() { return el("form",undefined,"editor"); }
  function save(form, label, action, rebuild=false) {
    const submit=el("button",label,"primary");
    const feedback=el("p",undefined,"editor-feedback");
    feedback.setAttribute("role","status");
    form.append(submit,feedback);
    form.onsubmit=async event=>{
      event.preventDefault();
      submit.disabled=true;
      feedback.setAttribute("role","status");
      feedback.textContent="";
      try {
        await action();
        if(rebuild) render();
        (rebuild ? message : feedback).textContent="Saved. New sandboxes use this revision.";
      } catch(error) {
        feedback.setAttribute("role","alert");
        feedback.textContent=error.message;
      } finally {submit.disabled=false;}
    };
  }
  function asYaml(value) {
    return yaml.dump(value,{schema:yaml.JSON_SCHEMA,lineWidth:-1,noRefs:true});
  }
  function documentEditor(form, title, value, readOnly=false) {
    const control=field(form,title,el("textarea",undefined,"yaml-editor"));
    control.value=asYaml(value);
    control.rows=Math.min(25,Math.max(5,control.value.trimEnd().split("\n").length));
    control.spellcheck=false;
    control.wrap="off";
    control.readOnly=readOnly;
    control.setAttribute("autocapitalize","off");
    return () => {
      try {
        const document=yaml.load(control.value,{schema:yaml.JSON_SCHEMA});
        if(!document || typeof document!=="object" || Array.isArray(document)) throw Error("Expected a YAML mapping.");
        return document;
      } catch(error) {
        control.focus();
        if(error.mark) control.setSelectionRange(error.mark.position,error.mark.position+1);
        throw error;
      }
    };
  }
  async function write(governance) {
    snapshot=await (await request(path,{...jsonPost({revision:snapshot.revision,governance}),method:"PUT"})).json();
  }
  function detail(parent,title) {
    const d=el("details");d.append(el("summary",title));parent.append(d);return d;
  }
  function agentForm(parent, id, profile) {
    const form=editor();
    parent.append(form);
    let idBox;
    if(!id) {
      idBox=field(form,"Enrolled agent ID",input("agent_id"));
      idBox.required=true;
    }
    if(admin) {
      const read=documentEditor(form,"Agent profile YAML",profile);
      save(form,id ? "Save agent" : "Register profile",async()=>{
        const key=id || idBox.value.trim();
        const g=structuredClone(snapshot.governance);
        if(!id && Object.hasOwn(g.workers,key)) throw Error("This agent already has a profile.");
        g.workers={...g.workers,[key]:read()};
        await write(g);
      },true);
    } else {
      const {additional,...managed}=profile;
      documentEditor(form,"Platform-managed profile YAML",managed,true);
      const read=documentEditor(form,"Additional restrictions YAML",additional || {});
      save(form,"Save additional restrictions",async()=>{
        const update={revision:snapshot.revision,additional:read()};
        snapshot=await (await request(path+"/agents/"+encodeURIComponent(id),{...jsonPost(update),method:"PUT"})).json();
      });
    }
    if(id) {
      const result=el("section",undefined,"effective-policy");
      result.setAttribute("role","status");
      const preview=button("Check effective policy",async()=>{
        try {
          const data=await (await request(path+"/agents/"+encodeURIComponent(id))).json();
          result.replaceChildren(el("h3","Effective policy"),
            el("p","Required policies · "+(Object.keys(data.decisions).filter(k=>data.decisions[k]==="enforced").join(", ")||"None")),
            el("p","Approved exceptions · "+(Object.keys(data.decisions).filter(k=>data.decisions[k]==="excepted").join(", ")||"None")));
          detail(result,"Resolved OpenShell configuration").append(el("pre",asYaml(data.sandbox)));
        } catch(err) {result.textContent=err.message;}
      });
      parent.insertBefore(preview,form);parent.insertBefore(result,form);
    }
  }
  function ruleForm(parent,name,rule) {
    const f=editor();parent.append(f);
    let nameBox;
    if(!name) {
      nameBox=field(f,"Policy name",input("policy"));
      nameBox.required=true;
    }
    const read=documentEditor(f,"Required policy YAML",rule,!admin);
    if(!admin) return;
    save(f,"Save required policy",async()=>{
      const key=name || nameBox.value.trim();
      const g=structuredClone(snapshot.governance);
      if(!name && Object.hasOwn(g.policies,key)) throw Error("This policy already exists.");
      g.policies={...g.policies,[key]:read()};
      await write(g);
      if(name) refreshExceptions();
    },!name);
  }
  function exceptions(parent,g) {
    for(const [i,x] of g.exceptions.entries()) {
      const row=el("div",undefined,"item");
      row.append(el("span",x.worker+" · "+x.policy+" · "+x.reason),el("time",new Date(x.expires_at*1000).toLocaleString()));
      if(admin) row.append(button("Revoke",async()=>{try{const next=structuredClone(g);next.exceptions.splice(i,1);await write(next);render();}catch(e){message.textContent=e.message;}}));
      parent.append(row);
    }
    if(!g.exceptions.length) parent.append(el("p","No exceptions."));
    if(!admin || !Object.keys(g.workers).length || !Object.keys(g.policies).length) return;
    const f=editor();detail(parent,"Approve an exception").append(f);
    const agents=field(f,"Agent",el("select")),rules=field(f,"Required policy",el("select"));
    for(const id of Object.keys(g.workers)) agents.add(new Option(id,id));
    function matchRules(){rules.replaceChildren();
      for(const [name,rule] of Object.entries(g.policies)) if(Object.entries(rule.selector).every(([k,v])=>g.workers[agents.value].labels[k]===v)) rules.add(new Option(name,name));}
    agents.onchange=matchRules;matchRules();rules.required=true;
    const reason=field(f,"Reason",input("reason")),expiry=field(f,"Expires at (local time)",input("expiry","datetime-local"));reason.required=expiry.required=true;
    save(f,"Approve exception",async()=>{
      const expires=Math.floor(new Date(expiry.value).getTime()/1000);
      if(!(expires>Date.now()/1000))throw Error("Choose an expiry in the future.");
      const next=structuredClone(g);
      next.exceptions.push({worker:agents.value,policy:rules.value,approved_requirement:g.policies[rules.value],reason:reason.value.trim(),expires_at:expires});
      await write(next);
    },true);
  }
  let exceptionPanel;
  function refreshExceptions() {
    exceptionPanel.replaceChildren(el("h2","Centrally approved exceptions"));
    exceptions(exceptionPanel,snapshot.governance);
  }
  function render(){
    area.replaceChildren();
    const g=snapshot.governance;
    if (areaName==="platform") {
      const agents=panel("OpenShell agents");
      if(!Object.keys(g.workers).length) agents.append(el("p","Register an enrolled OpenShell agent to configure its sandbox."));
      const profiles=Object.entries(g.workers).sort(([id,a],[other,b])=>
        (a.labels?.name || a.labels?.role || id).localeCompare(b.labels?.name || b.labels?.role || other,undefined,{numeric:true}));
      for(const [id,profile] of profiles) {
        const labels=profile.labels || {};
        const entry=detail(agents,"");
        entry.className="profile-entry";
        const summary=entry.querySelector("summary"), identity=el("span",undefined,"profile-identity");
        const title=labels.name || labels.role || "OpenShell agent";
        identity.append(el("strong",title),el("code",id.slice(0,8)));
        const tags=el("span",undefined,"profile-tags");
        for(const [key,value] of Object.entries(labels)) {
          if(key==="name" || (key==="role" && !labels.name)) continue;
          tags.append(el("span",key+"="+value));
        }
        summary.append(identity,tags);
        entry.append(el("p","Enrolled ID · "+id,"enrolled-id"));
        agentForm(entry,id,profile);
      }
      if(admin) agentForm(detail(agents,"Register agent profile"),"",{labels:{},sandbox:{policy:defaultPolicy},additional:{}});
      return;
    }
    const rules=panel("Required policies");
    if(!Object.keys(g.policies).length) rules.append(el("p","No label-based policies configured."));
    for(const [name,rule] of Object.entries(g.policies)) ruleForm(detail(rules,name),name,rule);
    if(admin) ruleForm(detail(rules,"Add required policy"),"",{selector:{env:"production"},requires:{"/approval_mode":"manual"}});
    exceptionPanel=panel("Centrally approved exceptions");
    refreshExceptions();
  }
  render();
}

async function knowledgePage() {
  titled("Knowledge catalog");
  const main=byId("content"), path=operatorApi("/knowledge");
  const [{catalog,endpoints,revision},forge,yaml]=await Promise.all([
    request(path).then(r=>r.json()),request(operatorApi("/connections")).then(r=>r.json()),
    import("/assets/js-yaml-4.3.2.mjs")
  ]);
  const admin=["owner","admin"].includes(role);
  const section=el("section",undefined,"sheet");
  section.append(el("h2","Published catalog"));
  if(catalog.publication){
    const {connection,commit}=catalog.publication;
    const repo=forge.connections.find(r=>r.id===connection);
    section.append(el("p",(repo?.repository || connection)+" · "+commit));
    section.append(el("h3","Sources"),el("p",Object.keys(catalog.sources).join(", ") || "None"));
    section.append(el("h3","Skill groups"));
    for(const [name,group] of Object.entries(catalog.skills.groups)){
      const details=el("details");
      const selector=Object.entries(group.selector).map(([key,value])=>key+"="+value).join(", ") || "All agents";
      details.append(el("summary",name+" · "+selector));
      for(const [file,body] of Object.entries(group.files)) details.append(el("h4",file),el("pre",body));
      section.append(details);
    }
    const manifest=el("details");manifest.append(el("summary","Published sources and platform labels"),
      el("pre",yaml.dump({labels:catalog.skills.platform,sources:catalog.sources},{lineWidth:-1})));
    section.append(manifest);
  } else section.append(el("p","No catalog has been published."));
  main.append(section);
  if(!admin) return;
  const form=el("form",undefined,"editor sheet");
  form.append(el("h2","Publish from Git"));
  const repo=field(form,"Repository",el("select"));
  for(const c of forge.connections.filter(c=>c.repository)) repo.add(new Option(c.repository,c.id));
  if(catalog.publication) repo.value=catalog.publication.connection;
  const commit=field(form,"Commit SHA",input("commit"),"Hackman reads hackman.yaml and the Markdown files selected by its skill groups.");
  commit.required=true;commit.pattern="[0-9a-fA-F]{40}";commit.value=catalog.publication?.commit || "";
  const publish=el("button","Publish revision","primary"), feedback=el("p");
  feedback.setAttribute("role","status");publish.disabled=!repo.options.length;
  form.append(publish,feedback);
  form.onsubmit=async event=>{
    event.preventDefault();publish.disabled=true;
    try{
      await request(path,{...jsonPost({revision,repository:{connection:repo.value,commit:commit.value.trim()}}),method:"PUT"});
      location.reload();
    }catch(e){feedback.textContent=e.message;publish.disabled=false;}
  };
  main.append(form);
  const secrets=el("form",undefined,"editor sheet");
  secrets.append(el("h2","Endpoint credentials"));
  const choices=Object.keys(endpoints).filter(k=>endpoints[k]==="https");
  if(!choices.length) {secrets.append(el("p","No HTTPS endpoints configured for this workspace."));main.append(secrets);return;}
  const target=field(secrets,"Endpoint",el("select"));
  for(const key of choices) target.add(new Option(key,key));
  const name=field(secrets,"Secret bundle name",input("bundle"));name.required=true;
  const token=field(secrets,"Bearer token",input("token","password"));token.required=true;token.autocomplete="new-password";
  const save=el("button","Save credential","primary"),status=el("p");status.setAttribute("role","status");
  secrets.append(save,status);main.append(secrets);
  secrets.onsubmit=async event=>{
    event.preventDefault();save.disabled=true;
    try {
      await request(path+"/bundles/"+encodeURIComponent(target.value)+"/"+encodeURIComponent(name.value.trim()),
        {...jsonPost({token:token.value}),method:"PUT"});
      token.value="";status.textContent="Credential saved.";
    }catch(e){status.textContent=e.message;}finally{save.disabled=false;}
  };
}
