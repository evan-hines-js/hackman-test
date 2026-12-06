const $=id=>document.getElementById(id);
const pretty=value=>JSON.stringify(value,null,2);
const el=(tag,text)=>{const n=document.createElement(tag); n.textContent=text; return n;};
let revision;
async function api(path,method,body) {
  const response=await fetch("/api/security"+path,{method,cache:"no-store",headers:{"Content-Type":"application/json","X-Hackman-Security-Token":$("credential").value},body:body===undefined?undefined:JSON.stringify(body)});
  const data=await response.json();
  if(!response.ok) throw Error(data.error||response.statusText);
  return data;
}
function display(profiles) {
  $("assignments").replaceChildren(...profiles.map(p=>{
    const item=el("article",""),d=el("details","");
    d.append(el("summary","Effective OpenShell JSON"),el("pre",pretty(p.policy)));
    item.append(el("h3",p.profile),el("p",Object.entries(p.labels).map(([k,v])=>k+"="+v).join(" · ")),
      el("p",[...p.rules.map(r=>r.name),...p.managed].join(", ")),d);
    return item;
  }));
}
async function load(){
  const s=await api("","GET");
  revision=s.revision;
  $("labels").value=pretty(s.catalog.labels);$("policies").value=pretty(s.catalog.policies);
  $("status").textContent="Active revision "+revision; display(s.profiles);
  $("reviews").replaceChildren(...s.requests.map(r=>{
    const item=el("article",""),reason=el("input",""),until=el("input","");
    until.type="datetime-local";until.setAttribute("aria-label","Approval expiry");reason.placeholder="Review reason";reason.setAttribute("aria-label","Review reason");
    const active=r.expires>Date.now()/1000;
    item.append(el("h3",r.policy),el("p",r.scope.model+" v"+r.scope.version+" · "+r.scope.node+(r.scope.step===null?"":" · step "+(r.scope.step+1))+" · "+r.scope.profile),
      el("p",r.reason),el("p",active?"Approved until "+new Date(r.expires*1000).toLocaleString():r.expires===null?"Awaiting review":r.expires===0?"Revoked":"Expired"),el("p",r.review),reason,until);
    for(const [text,grant] of [["Approve",true],["Revoke",false]]) {
      const b=el("button",text);b.onclick=()=>act(async()=>{const expires=grant?Math.floor(new Date(until.value).getTime()/1000):0;if(grant&&!expires)throw Error("Choose an expiry.");await api("/review","POST",{id:r.id,expires,reason:reason.value});await load();},"Review recorded.");item.append(b);
    }
    return item;
  }));
  if(!s.requests.length)$("reviews").append(el("p","No requests awaiting review."));
}
async function act(fn,ok){try{await fn();$("feedback").textContent=ok;}catch(e){$("feedback").textContent=e.message;}}
const change=()=>({revision,catalog:{labels:JSON.parse($("labels").value),policies:JSON.parse($("policies").value)}});
$("preview").onclick=()=>act(async()=>{display((await api("/preview","POST",change())).profiles);$("status").textContent="Preview of unsaved assignments";$("profiles").scrollIntoView();},"Preview ready.");
$("apply").onclick=()=>act(async()=>{await api("","PUT",change());await load();},"Changes applied.");
load().catch(e=>$("status").textContent=e.message);
