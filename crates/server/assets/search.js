"use strict";

async function searchPage() {
  titled("Search claims");
  const main = byId("content");
  const prefix = operatorApi("/search");
  const claims = await (await request(prefix+"/claims")).json();
  const canAsk = role !== "viewer";
  const form = el("form", undefined, "claim-search");
  const label = el("label", "Question or claim lookup");
  const input = el("input");
  input.type = "search"; input.required = true; input.maxLength = 512;
  input.placeholder = "Ask a question, or enter a claim ID or provider";
  label.append(input);
  const submit = el("button", canAsk ? "Search with agent" : "Find claims", "primary");
  submit.type = "submit";
  const controls = el("div", undefined, "claim-controls");
  controls.append(label, submit); form.append(controls);
  const examples = el("div", undefined, "claim-examples");
  for (const question of ["Which denials were overturned?", "Which claims are waiting on a provider?"]) {
    if (canAsk) examples.append(button(question, () => {input.value=question; form.requestSubmit();}));
  }
  form.append(examples);
  const answer = el("section", undefined, "sheet claim-answer");
  answer.hidden = true;
  const results = el("section", undefined, "claim-records");
  main.append(form, answer, results);
  const currency = new Intl.NumberFormat("en-US",{style:"currency",currency:"USD",maximumFractionDigits:2});
  const records = new Map(claims.map(c=>[c.id,c]));
  function inspect(id) {
    const entry = document.getElementById("claim-"+id);
    if (!entry) return;
    entry.hidden = false; entry.open = true; entry.scrollIntoView({block:"center"}); entry.querySelector("summary").focus();
  }
  function record(c) {
    const box=el("details",undefined,"claim-record");
    box.id="claim-"+c.id;
    const summary=el("summary");
    summary.append(el("code",c.id),el("strong",c.service),el("span",c.provider),badge(c.status));
    const body=el("div",undefined,"claim-evidence");
    body.append(el("p",c.member+" · Billed "+currency.format(c.billed)+" · Paid "+currency.format(c.paid)));
    const history=el("ol");
    for(const [date,note] of c.history) {
      const item=el("li"); item.append(el("time",date),document.createTextNode(note));history.append(item);
    }
    body.append(history);box.append(summary,body);
    return box;
  }
  const count=el("h2"), catalog=el("div",undefined,"claim-catalog");
  for(const c of claims) catalog.append(record(c));
  results.append(count,catalog);
  function filter(text) {
    const terms=text.trim().toLowerCase().split(/\s+/).filter(Boolean);
    let found=0;
    for(const [i,claim] of claims.entries()) {
      const contents=[claim.id,claim.provider,claim.member,claim.status,claim.service,...claim.history.flat(),claim.paid,claim.billed].join(" ").toLowerCase();
      const matched=terms.every(term=>contents.includes(term));
      catalog.children[i].hidden=!matched;
      if(matched) found++;
    }
    count.textContent=terms.length ? found+" matching synthetic "+(found===1?"claim":"claims") : claims.length+" synthetic claims";
  }
  filter("");
  input.oninput = () => filter(input.value);
  function citedText(text) {
    const out=el("div",undefined,"claim-narrative");
    for(const part of text.split(/\b(CLM-\d+)\b/)) {
      if (records.has(part)) {
        const ref=link(part,"#claim-"+part);
        ref.onclick=e=>{e.preventDefault();inspect(part);};
        out.append(ref);
      } else out.append(document.createTextNode(part));
    }
    return out;
  }
  let generation=0, pendingKey, pendingQuestion;
  async function follow(id, ticket) {
    const status=el("p","Waiting for an OpenShell worker.");
    status.setAttribute("role","status");
    const title=el("h2","Agent search");
    answer.hidden=false;answer.replaceChildren(title,status,link("Run details",runsPath(id)));
    while (ticket===generation) {
      let run;
      try {run=await (await request(operatorApi("/runs/"+encodeURIComponent(id)))).json();}
      catch(error) {
        if (error.status && error.status!==429 && error.status<500) throw error;
        if(ticket!==generation) return;
        status.textContent="Reconnecting to search.";
        await new Promise(resolve=>setTimeout(resolve,3500)); continue;
      }
      if(ticket!==generation) return;
      const job=run.jobs.find(j=>j.agent && j.name==="search");
      if(!job || run.repository!==org+"/demo-claims") throw Error("This run is not a claims search.");
      title.textContent=run.workflow;
      if(run.conclusion) {
        const result=job.outputs?.result;
        if(run.conclusion==="success" && result) {
          status.replaceWith(citedText(result));
        } else status.textContent=job.issues?.find(i=>i.message)?.message || job.log?.trim().split("\n").at(-1) || "Search ended: "+run.conclusion;
        return;
      }
      status.textContent=job.log?.trim().split("\n").at(-1) || "Waiting for an OpenShell worker.";
      await new Promise(resolve=>setTimeout(resolve,2200));
    }
  }
  function failure(err) { answer.hidden=false;answer.replaceChildren(el("p",err.message)); }
  form.onsubmit=async event=>{
    event.preventDefault();
    const question=input.value.trim();
    if(!question) return;
    if(!canAsk) {filter(question);return;}
    if(records.has(question.toUpperCase())) {filter(question);inspect(question.toUpperCase());return;}
    const ticket=++generation;
    submit.disabled=true;
    if (pendingQuestion!==question || !pendingKey) {pendingQuestion=question;pendingKey=crypto.randomUUID();}
    answer.hidden=false;answer.replaceChildren(el("p","Starting search…"));
    try{
      const data=await (await request(prefix,jsonPost({question},{"Idempotency-Key":pendingKey}))).json();
      history.replaceState(null,"",orgPage("/search",{run:data.run_id}));
      pendingKey=null;filter("");submit.disabled=false;
      await follow(data.run_id,ticket);
    }catch(error){if(ticket===generation) failure(error);}
    finally{submit.disabled=false;}
  };
  const restored=query.get("run");
  if(restored) try{await follow(restored,++generation);}catch(error){failure(error);}
}
