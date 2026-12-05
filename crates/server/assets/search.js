"use strict";

async function searchPage() {
  titled("Search claims");
  const main = byId("content");
  const prefix = operatorApi("/search");
  const {sources}=await (await request(prefix+"/sources")).json();
  const jobId=query.get("run");
  let source=query.get("source") || "synthetic";
  const queueUrl=orgPage("/search", {source});
  const dataPath=jobId
    ? prefix+"/runs/"+encodeURIComponent(jobId)+"/evidence"
    : prefix+"/claims?"+new URLSearchParams({source});
  const snapshot=await (await request(dataPath)).json();
  if(jobId) source=snapshot.captured_at ? "pledge_soak" : "synthetic";
  const claims=snapshot.claims;
  if(!jobId && sources.length>1){
    const choose=el("select");choose.setAttribute("aria-label","Data source");
    for(const value of sources) choose.add(new Option(value==="synthetic"?"Synthetic claims":"Pledge soak",value));
    choose.value=source;choose.onchange=()=>location.assign(orgPage("/search",{source:choose.value}));
    byId("page-actions").append(choose);
  }
  const canAsk = role !== "viewer";
  const form = el("form", undefined, "claim-search");
  const label = el("label", "Question or claim lookup");
  const input = el("input");
  input.type = "search"; input.required = true; input.maxLength = 512;
  input.placeholder = "Ask a question, or enter a claim ID or provider";
  label.append(input);
  const submit = el("button", canAsk ? "Queue search" : "Find claims", "primary");
  submit.type = "submit";
  const controls = el("div", undefined, "claim-controls");
  controls.append(label, submit); form.append(controls);
  const examples = el("div", undefined, "claim-examples");
  for (const question of source==="synthetic" ? ["Which denials were overturned?", "Which claims are waiting on a provider?"] : ["Which claims need attention?", "Which claim has been waiting longest?"]) {
    if (canAsk) examples.append(button(question, () => {input.value=question; form.requestSubmit();}));
  }
  form.append(examples);
  const answer = el("section", undefined, "sheet claim-answer");
  answer.hidden = true;
  const results = el("section", undefined, "claim-records");
  const historyPanel=el("section",undefined,"sheet search-jobs");
  const submitted=el("p");
  submitted.setAttribute("role","status");
  form.append(submitted);
  if(jobId) {
    main.append(link("← Search queue",queueUrl),answer,results);
  } else {
    main.append(form,historyPanel,results);
  }
  const activeOnly=query.get("active")==="true";
  const before=query.get("before");
  const queueParams={source};
  if(activeOnly) queueParams.active="true";
  const filters=el("nav",undefined,"section-links");
  filters.setAttribute("aria-label","Search job filter");
  const all=link("All searches",orgPage("/search",{source}));
  const active=link("Queued and running",orgPage("/search",{source,active:"true"}));
  (activeOnly?active:all).setAttribute("aria-current","page");
  filters.append(all,active);
  const jobList=el("ul"), pages=el("nav",undefined,"actions"), historyStatus=el("p");
  historyStatus.setAttribute("role","status");
  historyPanel.append(el("h2","Search queue"),filters,jobList,historyStatus,pages);
  let loading=false, dirty=false, lastPage;
  async function refreshHistory(){
    dirty=true;
    if (loading || document.hidden) return;
    loading=true;
    try {
      while(dirty) {
        dirty=false;
        const params=new URLSearchParams({limit:"20",active:String(activeOnly)});
        if(before) params.set("before",before);
        const data=await (await request(prefix+"?"+params)).json();
        const serialized=JSON.stringify(data);
        historyStatus.textContent=data.runs.length ? "" : activeOnly ? "No searches are queued or running." : "No searches on this page.";
        if(serialized===lastPage) continue;
        const rows=data.runs.map(run=>{
          const row=el("li"), when=new Date(run.submitted_ms), time=el("time",date.format(when));
          time.dateTime=when.toISOString();
          row.append(link(run.workflow,orgPage("/search",{run:run.id})),badge(run.conclusion||run.status),time);
          return row;
        });
        jobList.replaceChildren(...rows);
        pages.replaceChildren();
        if(before) pages.append(link("Newest searches",orgPage("/search",queueParams)));
        if(data.next) pages.append(link("Older searches",orgPage("/search",{...queueParams,before:data.next})));
        lastPage=serialized;
      }
    }catch(err){historyStatus.textContent=err.message;}
    finally{loading=false;}
  }
  if(!jobId) {
    await refreshHistory();
    window.setInterval(refreshHistory,5000);
    document.addEventListener("visibilitychange",refreshHistory);
  }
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
    summary.append(el("code",c.id),el("strong",c.service),el("span",c.provider||""),badge(c.status));
    const body=el("div",undefined,"claim-evidence");
    const amounts=[c.member,c.billed==null?null:"Billed "+currency.format(c.billed),c.paid==null?null:"Paid "+currency.format(c.paid)].filter(Boolean);
    if(amounts.length) body.append(el("p",amounts.join(" · ")));
    const history=el("ol");
    for(const [date,note] of c.history) {
      const item=el("li"); item.append(el("time",date),document.createTextNode(note));history.append(item);
    }
    body.append(history);box.append(summary,body);
    return box;
  }
  const count=el("h2"), catalog=el("div",undefined,"claim-catalog");
  const provenance=el("p",undefined,"muted");
  results.append(count,provenance,catalog);
  catalog.replaceChildren(...claims.map(record));
  provenance.textContent=snapshot.captured_at ? snapshot.label+" · Captured "+snapshot.captured_at : "";
  function filter(text) {
    const terms=text.trim().toLowerCase().split(/\s+/).filter(Boolean);
    let found=0;
    for(const [i,claim] of claims.entries()) {
      const contents=[claim.id,claim.provider,claim.member,claim.status,claim.service,...claim.history.flat(),claim.paid,claim.billed].join(" ").toLowerCase();
      const matched=terms.every(term=>contents.includes(term));
      catalog.children[i].hidden=!matched;
      if(matched) found++;
    }
    const kind=snapshot.captured_at?"soak":"synthetic";
    count.textContent=found+(terms.length?" matching ":" ")+kind+" "+(found===1?"claim":"claims");
  }
  filter("");
  input.oninput = () => filter(input.value);
  function citedText(text) {
    const out=el("div",undefined,"claim-narrative");
    const ids=[...records.keys()].sort((a,b)=>b.length-a.length).map(id=>id.replace(/[.*+?^${}()|[\]\\]/g,"\\$&"));
    const citations=new RegExp("(?<![A-Za-z0-9_-])("+ids.join("|")+")(?![A-Za-z0-9_-])","g");
    for(const part of ids.length ? text.split(citations) : [text]) {
      if (records.has(part)) {
        const ref=link(part,"#claim-"+part);
        ref.onclick=e=>{e.preventDefault();inspect(part);};
        out.append(ref);
      } else out.append(document.createTextNode(part));
    }
    return out;
  }
  let pendingKey, pendingQuestion;
  async function follow(id) {
    const status=el("p","Waiting for an OpenShell worker.");
    status.setAttribute("role","status");
    const title=el("h2","Agent search");
    answer.hidden=false;answer.replaceChildren(title,status,link("Run details",runsPath(id)));
    while (true) {
      let run;
      try {run=await (await request(operatorApi("/runs/"+encodeURIComponent(id)))).json();}
      catch(error) {
        if (error.status && error.status!==429 && error.status<500) throw error;
        status.textContent="Reconnecting to search.";
        await new Promise(resolve=>setTimeout(resolve,3500)); continue;
      }
      const job=run.jobs.find(j=>j.agent && j.name==="search");
      if(!job) throw Error("This run is not a claims search.");
      title.textContent=run.workflow;
      document.title=run.workflow+" · Hackman";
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
    const exact=claims.find(c=>c.id.toLowerCase()===question.toLowerCase());
    if(exact) {filter(question);inspect(exact.id);return;}
    if(submit.disabled) return;
    submit.disabled=true;
    if (pendingQuestion!==question || !pendingKey) {pendingQuestion=question;pendingKey=crypto.randomUUID();}
    submitted.textContent="Submitting search…";
    try{
      const data=await (await request(prefix,jsonPost({question,source},{"Idempotency-Key":pendingKey}))).json();
      pendingKey=null;
      submitted.replaceChildren(document.createTextNode("Search queued. "),link("Open job",orgPage("/search",{run:data.run_id})));
      if(input.value.trim()===question) {input.value="";filter("");}
      await refreshHistory();
    }catch(error){submitted.textContent=error.message;}
    finally{submit.disabled=false;}
  };
  if(jobId) {
    try{await follow(jobId);}catch(error){failure(error);}
  }
}
