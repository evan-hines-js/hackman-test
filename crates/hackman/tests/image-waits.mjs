import assert from "node:assert/strict";

// Exercise the release, both waiting branches and the downstream worker through
// the same endpoints and form controls used by the deployed modeler.
export async function imageWaits({page, base, api, until, handle, name}) {
  const parent = (await api("models/parallel-review/versions/1")).model;
  const xml = parent.xml.replace('id="parallel_review"', 'id="review_image"')
    .replace('<bpmn:endEvent id="end"', '<bpmn:serviceTask id="receipt" name="Record review" niro:jobType="oci-image"><bpmn:documentation textFormat="application/vnd.playlet.code-ref">'+handle+'</bpmn:documentation></bpmn:serviceTask><bpmn:endEvent id="end"')
    .replace('sourceRef="join" targetRef="end"', 'sourceRef="join" targetRef="receipt"')
    .replace('</bpmn:process>', '<bpmn:sequenceFlow id="recorded" sourceRef="receipt" targetRef="end"/></bpmn:process>');
  assert.ok(xml.includes('id="receipt"'));
  const model={kind:"bpmn",name,xml};
  const existing=(await api("library")).models.find(m=>m.name===name);
  const draft=existing ? await api("models/"+existing.id) : await api("models","POST",model);
  if (!draft.version || draft.model.xml!==xml)
    await api("models/"+draft.id+"/publish","POST",{edit:draft.edit,model});
  const runs=[];
  for (const order of [["review","signal"],["signal","review"]]) {
    const id=(await api("runs","POST",{model_id:draft.id,variables:{reference:"week-42"}})).id;
    const waiting=await until(id,r=>r.reviews.length===1 && r.signals.length===1);
    assert.ok(!waiting.events.some(e=>e.node==="receipt"));
    await page.goto(base+"/executions/"+id);
    for (const [i,action] of order.entries()) {
      const human=action==="review";
      await page.getByRole("button",{name:human?/Review ·/:/Resume ·/}).click();
      await page.getByLabel(human?"Review note":"Message payload").fill(human?"Approved":"Filed");
      await page.getByRole("button",{name:human?"Complete":"Deliver",exact:true}).click();
      await page.locator("#dialog").waitFor({state:"hidden"});
      if(i===0){
        const remaining=await until(id,r=>!r[human?"reviews":"signals"].length && r[human?"signals":"reviews"].length===1);
        assert.ok(!remaining.events.some(e=>e.node==="receipt"));
        // A duplicate action for the closed task must leave the other wait intact.
        await assert.rejects(api("runs/"+id+"/"+action,"POST",{task:waiting[human?"reviews":"signals"][0].task,note:"duplicate"}));
      }
    }
    const result=await until(id,r=>r.status==="Completed");
    assert.equal(result.events.filter(e=>e.node==="receipt" && e.event==="Completed").length,1);
    runs.push(id);
  }
  return {model:draft.id,runs};
}
