"use strict";

async function policiesPage(areaName="security") {
  titled(areaName==="platform"?"Agent profiles":"Sandbox policies");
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
  function save(form, label, action) {
    const b=el("button",label,"primary");
    form.append(b);
    form.onsubmit=async e=>{
      e.preventDefault(); b.disabled=true;
      try {await action(); message.textContent="Saved. New sandboxes use this revision."; render();}
      catch(err) {message.textContent=err.message;}
      finally {b.disabled=false;}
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
    const idBox=field(form,"Enrolled agent ID",input("agent_id"));
    idBox.value=id; idBox.required=true; idBox.readOnly=!!id;
    const labels=configControl(form,"Agent labels",profile.labels,mapOf("text"),!admin);
    const source=detail(form,"Image and resources");
    source.open=true;
    const sourceEdit=el("div",undefined,"editor");source.append(sourceEdit);
    const options=profile.sandbox;
    const sourceMode=field(sourceEdit,"Sandbox source",el("select"));
    for (const [value,label] of [["default","Worker image"],["image","Container image"],["rootfs_archive","Installed root filesystem archive"],["template","Gateway template"]])
      sourceMode.add(new Option(label,value));
    sourceMode.value=options.template?"template":options.image?"image":options.rootfs_archive?"rootfs_archive":"default";sourceMode.disabled=!admin;
    const image=field(sourceEdit,"Container image digest",input("image"));
    const archive=field(sourceEdit,"Installed archive filename",input("rootfs_archive"),"For example, agent-rootfs.tar.gz.");
    archive.value=options.rootfs_archive||"";
    const template=field(sourceEdit,"Template name",input("template"));
    image.value=options.image||"";template.value=options.template||"";
    function chooseSource() {
      for(const [mode,node] of [["image",image],["template",template],["rootfs_archive",archive]]) {
        const active=sourceMode.value===mode;
        node.parentElement.hidden=!active;node.required=active;node.disabled=!admin || !active;
      }
    }
    sourceMode.onchange=chooseSource;chooseSource();
    const inputs={};
    const advanced=detail(form,"Process and networking");
    const edit=el("div",undefined,"editor");advanced.append(edit);
    const textKeys=[["cpu","CPU","500m or 2"],["memory","Memory","512Mi or 4Gi"],["gpu","GPU count","1"],["expose","Exposed HTTP port","8080"]];
    for(const [key,label,placeholder] of textKeys) {
      const node=field(key==="expose"?edit:sourceEdit,label,input(key,["gpu","expose"].includes(key)?"number":"text"));
      node.placeholder=placeholder;node.value=options[key]??"";node.disabled=!admin;inputs[key]=node;
      if (node.type==="number") node.min=1;
      if (key==="expose") node.max=65535;
    }
    for(const [key,label,values] of [
      ["approval_mode","Policy proposal approval",["manual","auto"]],
      ["restart_policy","Main process restart policy",["never","on-failure","always"]],
      ["expose_authorization_mode","Exposed service authorization",["strip","bearer-passthrough"]]
    ]) {
      const node=field(edit,label,el("select"));node.add(new Option("Gateway default",""));
      for(const v of values) node.add(new Option(v,v));node.value=options[key]??"";
      node.disabled=!admin;inputs[key]=node;
    }
    const waits=detail(edit,"Provisioning and retries");
    for(const [key,label,min] of [["provision_timeout_seconds","Provisioning inactivity timeout (seconds)",1],["create_retry_seconds","Retry busy gateway for (seconds)",0]]) {
      const node=field(waits,label,input(key,"number"),key==="create_retry_seconds"?"Set to zero to fail immediately if the gateway is busy.":"");
      node.min=min;node.placeholder="Gateway default";node.value=options[key]??"";node.disabled=!admin;inputs[key]=node;
    }
    const tty=field(edit,"Allocate a terminal",input("tty","checkbox"));tty.checked=!!options.tty;tty.disabled=!admin;
    const objects={};
    for(const [key,label,type,fallback] of [
      ["providers","Credential providers",strings,[]],["environment","Non-secret environment",mapOf("text"),{}],
      ["annotations","Annotations",mapOf("text"),{}],["command","Main process arguments",strings,[]],
      ["driver_config","Driver configuration",mapOf("any"),{}]
    ]) objects[key]=configControl(edit,label,options[key]??fallback,type,!admin);
    const policy=configControl(form,"OpenShell policy",options.policy,sandboxPolicyFields,!admin);
    const additional=configControl(form,"Additional agent restrictions",profile.additional||{},mapOf("any"));
    save(form,id?"Save agent":"Register profile",async()=>{
      const local=additional();
      if(!admin) {
        snapshot=await (await request(path+"/agents/"+encodeURIComponent(id),{...jsonPost({revision:snapshot.revision,additional:local}),method:"PUT"})).json();return;
      }
      const agentId=idBox.value.trim();
      if(!id && Object.hasOwn(snapshot.governance.agents,agentId)) throw Error("This agent already has a profile.");
      const sandbox={policy:policy(),tty:tty.checked};
      if(sourceMode.value==="image") sandbox.image=image.value.trim();
      if(sourceMode.value==="rootfs_archive") sandbox.rootfs_archive=archive.value.trim();
      if(sourceMode.value==="template") sandbox.template=template.value.trim();
      for(const [k,n] of Object.entries(inputs)) if(n.value) sandbox[k]=n.type==="number"?n.valueAsNumber:n.value;
      for(const [k,read] of Object.entries(objects)) sandbox[k]=read();
      if(!Object.keys(sandbox.driver_config).length) delete sandbox.driver_config;
      const g=structuredClone(snapshot.governance);
      g.agents={...g.agents,[agentId]:{labels:labels(),sandbox,additional:local}};await write(g);
    });
    if(id) {
      const result=el("section",undefined,"effective-policy");
      result.setAttribute("role","status");
      const preview=button("Check effective policy",async()=>{
        try {
          const data=await (await request(path+"/agents/"+encodeURIComponent(id))).json();
          result.replaceChildren(el("h3","Effective policy"),
            el("p","Required policies · "+(data.required.join(", ")||"None")),
            el("p","Approved exceptions · "+(data.excepted.join(", ")||"None")));
          detail(result,"Resolved OpenShell configuration").append(el("pre",JSON.stringify(data.sandbox,null,2)));
        } catch(err) {result.textContent=err.message;}
      });
      parent.insertBefore(preview,form);parent.insertBefore(result,form);
    }
  }
  function ruleForm(parent,name,rule) {
    const f=editor();parent.append(f);
    const n=field(f,"Policy name",input("policy"));n.value=name;n.readOnly=!!name;n.required=true;
    const selector=configControl(f,"Match agent labels",rule.selector,mapOf("text"),!admin);
    const req=configControl(f,"Required settings (JSON pointers)",rule.requires,mapOf("any"),!admin);
    if(!admin) return;
    save(f,"Save required policy",async()=>{
      const key=n.value.trim(),g=structuredClone(snapshot.governance);
      if(!name && Object.hasOwn(g.policies,key)) throw Error("This policy already exists.");
      g.policies={...g.policies,[key]:{selector:selector(),requires:req()}};await write(g);
    });
  }
  function exceptions(parent,g) {
    for(const [i,x] of g.exceptions.entries()) {
      const row=el("div",undefined,"item");
      row.append(el("span",x.agent+" · "+x.policy+" · "+x.reason),el("time",new Date(x.expires_at*1000).toLocaleString()));
      if(admin) row.append(button("Revoke",async()=>{try{const next=structuredClone(g);next.exceptions.splice(i,1);await write(next);render();}catch(e){message.textContent=e.message;}}));
      parent.append(row);
    }
    if(!g.exceptions.length) parent.append(el("p","No exceptions."));
    if(!admin || !Object.keys(g.agents).length || !Object.keys(g.policies).length) return;
    const f=editor();detail(parent,"Approve an exception").append(f);
    const agents=field(f,"Agent",el("select")),rules=field(f,"Required policy",el("select"));
    for(const id of Object.keys(g.agents)) agents.add(new Option(id,id));
    function matchRules(){rules.replaceChildren();
      for(const [name,rule] of Object.entries(g.policies)) if(Object.entries(rule.selector).every(([k,v])=>g.agents[agents.value].labels[k]===v)) rules.add(new Option(name,name));}
    agents.onchange=matchRules;matchRules();rules.required=true;
    const reason=field(f,"Reason",input("reason")),expiry=field(f,"Expires at (local time)",input("expiry","datetime-local"));reason.required=expiry.required=true;
    save(f,"Approve exception",async()=>{
      const expires=Math.floor(new Date(expiry.value).getTime()/1000);
      if(!(expires>Date.now()/1000))throw Error("Choose an expiry in the future.");
      const next=structuredClone(g);
      next.exceptions.push({agent:agents.value,policy:rules.value,approved_requirement:g.policies[rules.value],reason:reason.value.trim(),expires_at:expires});
      await write(next);
    });
  }
  function render(){
    area.replaceChildren();
    const g=snapshot.governance;
    if (areaName==="platform") {
      const agents=panel("OpenShell agents");
      if(!Object.keys(g.agents).length) agents.append(el("p","Register an enrolled OpenShell agent to configure its sandbox."));
      for(const [id,a] of Object.entries(g.agents)) agentForm(detail(agents,id+" · "+Object.entries(a.labels).map(([k,v])=>k+"="+v).join(", ")),id,a);
      if(admin) agentForm(detail(agents,"Register agent profile"),"",{labels:{},sandbox:{policy:defaultPolicy},additional:{}});
      return;
    }
    const rules=panel("Required policies");
    if(!Object.keys(g.policies).length) rules.append(el("p","No label-based policies configured."));
    for(const [name,rule] of Object.entries(g.policies)) ruleForm(detail(rules,name),name,rule);
    if(admin) ruleForm(detail(rules,"Add required policy"),"",{selector:{env:"production"},requires:{"/approval_mode":"manual"}});
    exceptions(panel("Centrally approved exceptions"),g);
  }
  render();
}
