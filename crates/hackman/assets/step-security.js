// Workflows reference names from the Security catalog. Grants are managed separately.
let catalog;
export function stepSecurity(initial, changed) {
  const details=document.createElement("details"),summary=document.createElement("summary");
  summary.textContent="Step security";details.append(summary);
  const status=document.createElement("small");details.append(status);
  const request=structuredClone(initial||{});
  details.addEventListener("toggle",async()=>{
    if(!details.open||details.dataset.ready)return;
    details.dataset.ready="true";
    try{
      catalog??=fetch("/api/security").then(r=>{if(!r.ok)throw Error("Policy catalog unavailable");return r.json();});
      const names=Object.keys((await catalog).catalog.policies);
      status.textContent="Label assignments apply automatically. An exemption requires Security approval.";
      for(const [key,title] of [["policies","Request policy"],["exemptions","Request exemption"]]){
        const group=document.createElement("fieldset"),legend=document.createElement("legend");legend.textContent=title;group.append(legend);
        for(const name of new Set([...names,...(request[key]||[])])){
          const label=document.createElement("label"),input=document.createElement("input");
          input.type="checkbox";input.checked=(request[key]||[]).includes(name);
          input.onchange=()=>{const values=new Set(request[key]||[]);if(input.checked)values.add(name);else values.delete(name);request[key]=[...values];changed(request);};
          label.append(input," "+name);group.append(label);
        }
        details.append(group);
      }
      const label=document.createElement("label"),reason=document.createElement("input");
      reason.value=request.reason||"";reason.maxLength=1000;reason.onchange=()=>{request.reason=reason.value;changed(request);};
      label.append("Exemption reason",reason);details.append(label);
    }catch(e){catalog=undefined;delete details.dataset.ready;status.textContent=e.message;}
  });
  return details;
}
