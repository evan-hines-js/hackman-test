"use strict";

async function reviewsPage() {
  titled("Pull requests");
  const area = byId("content");
  const message = byId("message");
  const canReview = ["owner","admin"].includes(role);
  const data = await (await request(operatorApi("/connections"))).json();
  const repos = data.connections.filter(c => c.type === "gitea" && c.repository);
  if (!repos.length) {
    const empty = emptyState("Connect a Gitea repository", "Open pull requests and their diffs will appear here.");
    empty.append(link("Repository connections",orgPage("/repositories")));
    area.replaceChildren(empty);
    return;
  }
  const repo = query.has("repo") ? repos.find(c => c.id === query.get("repo")) : repos[0];
  if (!repo) throw Error("This repository connection is unavailable.");
  const selector = el("select");
  selector.setAttribute("aria-label","Gitea repository");
  for (const c of repos) selector.add(new Option(c.repository,c.id,false,c.id===repo.id));
  const reviewPath = params => orgPage("/reviews",{repo:repo.id,...params});
  selector.onchange = () => location.assign(orgPage("/reviews",{repo:selector.value}));
  byId("page-actions").append(selector);
  const prefix = operatorApi("/repositories/"+encodeURIComponent(repo.id)+"/pulls");
  const number = query.get("pull");
  if (!number) {
    const page = Math.max(1,parseInt(query.get("page"),10)||1);
    const pulls = await (await request(prefix+"?page="+page)).json();
    const list = el("section",undefined,"sheet repo-list");
    for (const pull of pulls) {
      const row = el("div",undefined,"item");
      row.append(link(pull.title,reviewPath({pull:pull.number})),el("span","#"+pull.number,"provider"));
      list.append(row);
    }
    area.append(pulls.length ? list : emptyState("No open pull requests on this page",repo.repository));
    const pager = el("nav",undefined,"actions");
    if (page>1) pager.append(link("Previous page",reviewPath({page:page-1})));
    if (pulls.length===25) pager.append(link("Next page",reviewPath({page:page+1})));
    area.append(pager);
    return;
  }
  if (!/^[1-9]\d*$/.test(number)) throw Error("Invalid pull request number.");
  const base = prefix+"/"+number;
  const {pull,diff,truncated} = await (await request(base)).json();
  titled(pull.title);
  byId("back").hidden=false;
  const back=byId("back-link");
  back.href=reviewPath({});back.textContent="← Pull requests";
  const meta=el("div",undefined,"review-meta");
  meta.append(el("strong",repo.repository+" #"+pull.number),badge(pull.state),el("code",pull.head.sha.slice(0,12)));
  if (pull.html_url && URL.canParse(pull.html_url)) {
    const url = new URL(pull.html_url);
    if (url.protocol === "https:" && !url.username && !url.password) {
      const external = link("Open in Gitea", url.href);
      external.target = "_blank";
      external.rel = "noopener noreferrer";
      meta.append(external);
    }
  }
  area.append(meta);
  const change=el("details",undefined,"sheet review-diff");
  change.open=true;
  change.append(el("summary",truncated?"Changed code · first 48 KiB":"Changed code"),el("pre",diff||"No textual changes."));
  area.append(change);
  if (!canReview || pull.state!=="open") return;
  const revision={head:pull.head.sha,base:pull.base.sha};
  const form=el("form",undefined,"sheet review-editor");
  form.append(el("h2","Code review"));
  const draft=field(form,"Review comment",el("textarea"));
  draft.rows=8;draft.required=true;draft.maxLength=65536;
  const actions=el("div",undefined,"actions");
  const status=el("p",undefined,"muted");
  status.setAttribute("role","status");
  const publish=el("button","Publish review","primary");
  publish.type="submit";
  const runKey=["brokkr.review",org,repo.id,number,revision.head,revision.base].join("/");
  let requestId=crypto.randomUUID();
  let finishedId;
  async function track(id) {
    suggest.disabled=true;
    const original=draft.value;
    const runLink=link("View workflow run",runsPath(id));
    const update=document.createTextNode("Waiting for review status. ");
    status.replaceChildren(update,runLink);
    function show(message) {
      if (update.textContent !== message+" ") update.textContent=message+" ";
    }
    try {
      for (;;) {
        let run;
        try {
          run=await (await request(operatorApi("/runs/"+encodeURIComponent(id)))).json();
        } catch (error) {
          if (error.status && error.status !== 429 && error.status < 500) throw error;
          show("Reconnecting to the workflow run.");
          await new Promise(resolve=>setTimeout(resolve,5000));
          continue;
        }
        const job=run.jobs.find(job=>job.service);
        if (run.conclusion) {
          finishedId=id;
          const result=job?.outputs?.result;
          requestId=crypto.randomUUID();
          if (run.conclusion==="success" && typeof result==="string" && result) {
            if (draft.value===original) draft.value=result;
            else status.before(el("pre",result));
            show("Draft ready.");
          } else {
            const failed = run.jobs.find(job => job.conclusion && job.conclusion !== "success");
            const detail = failed?.issues?.find(issue => issue.message)?.message || failed?.log?.trim().split("\n").at(-1);
            show("Review " + run.conclusion.replaceAll("_"," ") + "." + (detail ? " " + detail : ""));
          }
          break;
        }
        const latest=job?.log?.trim().split("\n").at(-1);
        show(latest || (run.status==="queued" ? "Queued for an OpenShell worker." : "Waiting for the worker to report progress."));
        await new Promise(resolve=>setTimeout(resolve,2500));
      }
    } catch(e) {show(e.message);}
    finally {suggest.disabled=truncated;}
  }
  const suggest=button("Draft with agent",async()=>{
    suggest.disabled=true;
    try {
      const saved=sessionStorage.getItem(runKey);
      if(saved && saved!==finishedId && !draft.value) return await track(saved);
      const result=await (await request(base+"/draft",jsonPost(revision,{"Idempotency-Key":requestId}))).json();
      sessionStorage.setItem(runKey,result.run_id);
      await track(result.run_id);
    } catch(e){status.textContent=e.message;suggest.disabled=truncated;}
  });
  suggest.disabled=truncated;
  if(truncated) status.textContent="The diff exceeds the agent review limit.";
  actions.append(suggest,publish);
  form.append(actions,status);
  form.onsubmit=async event=>{
    event.preventDefault();
    publish.disabled=true;
    try {
      const result=await (await request(base+"/reviews",jsonPost({revision,body:draft.value}))).json();
      draft.readOnly=true;suggest.disabled=true;
      message.textContent="Published Gitea review #"+result.id+" on "+revision.head.slice(0,12)+".";
      form.replaceChildren(el("h2","Published review"),el("pre",draft.value));
      sessionStorage.removeItem(runKey);
    } catch(e){status.textContent=e.message;publish.disabled=false;}
  };
  area.append(form);
  const saved=sessionStorage.getItem(runKey);
  if(saved) await track(saved);
}
