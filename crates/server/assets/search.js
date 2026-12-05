"use strict";

async function searchPage() {
  titled("Search the knowledge base");
  const main = byId("content");
  const prefix = operatorApi("/search");
  const {sources}=await (await request(prefix+"/sources")).json();
  const jobId=query.get("run");
  const archived=query.get("archive")==="true";
  const snapshot=jobId ? await (await request(prefix+"/runs/"+encodeURIComponent(jobId)+"/evidence")).json() : null;
  const canAsk = role !== "viewer";
  const form = el("form", undefined, "claim-search");
  const label = el("label", "Your question");
  const input = el("input");
  input.type = "search"; input.required = true; input.maxLength = 512;
  input.placeholder = "Ask about your knowledge sources";
  label.append(input);
  const submit = el("button", "Queue search", "primary");
  submit.type = "submit";
  const controls = el("div", undefined, "claim-controls");
  controls.append(label, submit); form.append(controls);
  const answer = el("section", undefined, "sheet claim-answer");
  answer.hidden = true;
  const results = el("section", undefined, "claim-records");
  const historyPanel=el("section",undefined,"sheet search-jobs");
  const submitted=el("p");
  submitted.setAttribute("role","status");
  form.append(submitted);
  if(jobId) {
    main.append(link("← Search queue",orgPage("/search")),answer,results);
  } else {
    if(canAsk && sources.length && !archived) main.append(form);
    main.append(historyPanel,results);
  }
  const activeOnly=query.get("active")==="true";
  const before=query.get("before");
  const queueParams=archived?{archive:"true"}:{};
  if(activeOnly) queueParams.active="true";
  const filters=el("nav",undefined,"section-links");
  filters.setAttribute("aria-label","Search job filter");
  const all=link("All searches",orgPage("/search"));
  const active=link("Queued and running",orgPage("/search",{active:"true"}));
  const archive=link("Earlier searches",orgPage("/search",{archive:"true"}));
  (archived?archive:activeOnly?active:all).setAttribute("aria-current","page");
  filters.append(all,active,archive);
  const table=el("table",undefined,"queue-table");
  table.setAttribute("aria-label","Search jobs");
  const headings=table.createTHead().insertRow();
  for(const title of ["Question","Status","Submitted"]) {
    const column=el("th",title);column.scope="col";headings.append(column);
  }
  const jobList=table.createTBody(), pages=el("nav",undefined,"actions"), historyStatus=el("p");
  historyStatus.setAttribute("role","status");
  historyPanel.append(el("h2","Search queue"),filters,table,historyStatus,pages);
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
        const data=await (await request(prefix+(archived?"/archive":"")+"?"+params)).json();
        const serialized=JSON.stringify(data);
        historyStatus.textContent=data.runs.length ? "" : activeOnly ? "No searches are queued or running." : "No searches on this page.";
        if(serialized===lastPage) continue;
        const rows=data.runs.map(run=>{
          const row=el("tr"), when=new Date(run.submitted_ms), time=el("time",date.format(when));
          time.dateTime=when.toISOString();
          const identity=row.insertCell();
          const question=link(run.workflow,orgPage("/search",{run:run.id}));
          const shortId="Job "+run.id.slice(0,8);
          question.setAttribute("aria-label",run.workflow+" · "+shortId);
          identity.append(question,el("small",shortId,"job-id"));
          row.insertCell().append(badge(run.conclusion||run.status));
          row.insertCell().append(time);
          return row;
        });
        table.hidden=!rows.length;
        jobList.replaceChildren(...rows);
        pages.replaceChildren();
        if(before) pages.append(link("Newest searches",orgPage("/search",queueParams)));
        if(data.next) pages.append(link("Older searches",orgPage("/search",{...queueParams,before:data.next})));
        lastPage=serialized;
      }
    }catch(err){historyStatus.textContent=err.message;}
    finally{loading=false;}
  }
  const records=new Map();
  function inspect(id) {
    const entry=records.get(id);
    if(entry){entry.open=true;entry.querySelector("summary").focus();entry.scrollIntoView({block:"center"});}
  }
  if(snapshot) {
    if(Object.keys(snapshot.tool_sources || {}).length) {
      results.append(el("h2","Live data sources"));
      for(const [source,description] of Object.entries(snapshot.tool_sources)) {
        results.append(el("h3",source),el("p",description));
      }
    }
    if(!snapshot.sources || Object.keys(snapshot.sources).length) results.append(el("h2","Evidence"));
    const evidence=snapshot.sources || {[snapshot.label || "Earlier search"]:snapshot.claims.map(c=>({
      id:c.id,title:c.service,text:JSON.stringify(c,null,2)
    }))};
    for(const [source,docs] of Object.entries(evidence)) {
      results.append(el("h3",source));
      for(const doc of docs){
        const ref=snapshot.sources ? source+"/"+doc.id : doc.id;
        const entry=el("details",undefined,"knowledge-record");
        entry.id="record-"+ref;
        entry.append(el("summary",ref+" · "+doc.title),el("p",doc.text));
        records.set(ref,entry);
        results.append(entry);
      }
    }
  } else if(!archived) {
    results.append(el("h2","Connected sources"));
    if(sources.length) {
      const list=el("ul",undefined,"source-tags");
      for(const source of sources) list.append(el("li",source));
      results.append(list);
    } else results.append(el("p","Your platform team can publish a Git catalog to enable search."));
  }
  function citedText(text) {
    const out=el("div",undefined,"claim-narrative");
    const ids=[...records.keys()].sort((a,b)=>b.length-a.length).map(id=>id.replace(/[.*+?^${}()|[\]\\]/g,"\\$&"));
    const citations=new RegExp("(?<![A-Za-z0-9_-])("+ids.join("|")+")(?![A-Za-z0-9_-])","g");
    for(const part of ids.length ? text.split(citations) : [text]) {
      if (records.has(part)) {
        const ref=link(part,"#record-"+part);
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
      if(!job) throw Error("This job has no search task.");
      title.textContent=run.workflow;
      document.title=run.workflow+" · Hackman";
      if(run.conclusion) {
        const result=job.outputs?.result;
        if(run.conclusion==="success" && result) {
          status.replaceWith(citedText(result));
          if(!job.outputs.source_reads && Object.keys(snapshot.tool_sources || {}).length) {
            answer.append(el("p","This earlier answer has no saved source reads. Its citations are unverified."));
          }
        } else {
          const issue = job.issues?.find(i => i.message)?.message;
          if (run.conclusion === "cancelled" || run.conclusion === "canceled") {
            status.textContent = "Search cancelled. Queue the question again to start a new search.";
          } else if (run.conclusion === "timed_out") {
            const limit = job.timeout_ms ? " of " + Math.round(job.timeout_ms / 60000) + " minutes" : "";
            status.textContent = "Search reached its time limit" + limit +
              ". Open Run details to see the last completed stage. Give platform ops run " + id +
              " to check the worker and model latency.";
          } else if (issue && issue !== "OpenShell could not provision the sandbox.") {
            status.textContent = issue;
          } else {
            const reason = issue || "The search ended without a recorded result.";
            const worker = job.runner ? " on worker " + job.runner : "";
            status.textContent = reason + " Give platform ops run " + id +
              " and the Run details link so they can check the logs" + worker + ".";
          }
        }
        if(job.outputs?.source_reads) {
          const reads=JSON.parse(job.outputs.source_reads);
          const section=el("section",undefined,"sheet");
          section.append(el("h2","Records read by the agent"));
          for(const read of reads) {
            const entry=el("details");
            entry.append(el("summary",read.tool),el("pre",read.output));
            section.append(entry);
          }
          if (reads.length) results.prepend(section);
        }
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
    if(submit.disabled) return;
    submit.disabled=true;
    if (pendingQuestion!==question || !pendingKey) {pendingQuestion=question;pendingKey=crypto.randomUUID();}
    submitted.textContent="Submitting search…";
    try{
      const data=await (await request(prefix,jsonPost({question},{"Idempotency-Key":pendingKey}))).json();
      pendingKey=null;
      submitted.replaceChildren(document.createTextNode("Search queued. "),link("Open job",orgPage("/search",{run:data.run_id})));
      if(input.value.trim()===question) input.value="";
      await refreshHistory();
    }catch(error){submitted.textContent=error.message;}
    finally{submit.disabled=false;}
  };
  if(jobId) {
    try{await follow(jobId);}catch(error){failure(error);}
  } else {
    window.setInterval(refreshHistory,5000);
    document.addEventListener("visibilitychange",refreshHistory);
    await refreshHistory();
  }
}
