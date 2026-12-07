import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import path from "node:path";
import {imageWaits} from "./image-waits.mjs";

export async function codeRegistryFlows({ page, base, api, until, dir }) {
  const register = source => api("code", "POST", {name:"payroll/check", runtime:"python-script", source});
  const a = await register("print(1)");
  assert.equal(a.handle, "payroll/check@1");
  assert.equal(a.published, false);
  assert.equal((await register("print(1)")).id, a.id);
  assert.equal(JSON.parse((await api("code/" + a.id)).source).command.at(-1), "print(1)");
  const variables = {amount: 10, execute_input: "untrusted"};
  const sandboxInput = async runId => {
    await until(runId, r => r.status === "Completed");
    return JSON.parse(await readFile(path.join(dir, "input"), "utf8")).input;
  };
  function scriptInput(version, source) {
    return { task: {handle: version.handle, image: JSON.parse(version.source).image, program: "/usr/local/bin/python3",
      args: ["-I", "-c", source], env: {}, workdir: "/"}, variables, progress: false };
  }
  const preview = await api("code/" + a.id + "/tests", "POST", {variables});
  assert.deepEqual(await sandboxInput(preview.id), scriptInput(a, "print(1)"));
  const doc = (await api("runs/" + preview.id)).model;
  const invalid = async (model) => {
    const r = await fetch(base + "/api/validate", {method:"POST",headers:{"Content-Type":"application/json"},body:JSON.stringify(model)});
    assert.equal(r.status,422);
    return (await r.json()).error;
  };
  assert.match(await invalid(doc), /Publish payroll\/check@1/);
  await api("code/" + a.id + "/publish", "POST");
  assert.match(await invalid({...doc,xml:doc.xml.replace(a.handle,"absent@1")}), /Unknown code handle/);
  assert.match(await invalid({...doc,xml:doc.xml.replace('niro:jobType="oci-image"','niro:jobType="summarize-text"')}), /requires runtime/);
  const m = await api("models", "POST", {...doc,name:"Payroll code binding"});
  const pub = await api("models/" + m.id + "/publish", "POST", {edit:m.edit, model:m.model});
  const b = await register("print(2)");
  assert.equal(b.version,2);
  await api("code/" + b.id + "/publish", "POST");
  const run = await api("runs","POST",{model_id:m.id,version:pub.version,variables});
  assert.deepEqual(await sandboxInput(run.id), scriptInput(a, "print(1)"));
  assert.deepEqual((await api("code?name=payroll%2Fcheck")).versions.map(v=>v.id),[b.id,a.id]);
  await page.goto(base + "/models/" + m.id);
  await page.locator('[data-element-id="execute"].djs-shape').click();
  const picker = page.getByLabel("Image to run",{exact:true});
  assert.equal(await picker.inputValue(),a.handle);
  await picker.selectOption(b.handle);
  const saved = page.waitForResponse(r=>r.url().endsWith("/publish"));
  await page.getByRole("button",{name:"Publish", exact:true}).click();
  const result = await saved;
  assert.ok(result.ok(), await result.text());
  const next = await api("runs","POST",{model_id:m.id,variables});
  assert.deepEqual(await sandboxInput(next.id), scriptInput(b, "print(2)"));
  const image = await api("images","POST",{name:"image/default",image:"busybox:latest"});
  assert.deepEqual(JSON.parse(image.source).command,["/bin/busybox","cat"]);
  const previewImage = await api("code/"+image.id+"/tests","POST",{variables:{hours:7}});
  const invocation = await sandboxInput(previewImage.id);
  assert.deepEqual(invocation.variables,{hours:7});
  assert.equal(invocation.task.image,"docker.io/library/busybox@sha256:"+"a".repeat(64));
  assert.equal((await readFile(path.join(dir,"exported-image"),"utf8")).trim(),invocation.task.image);
  assert.match(await readFile(path.join(dir,"create-argv"),"utf8"), /--from=.+workload\.tar\.gz/);
  const blocked = await fetch(base+"/api/images",{method:"POST",headers:{"Content-Type":"application/json"},body:JSON.stringify({name:"invalid",image:"https://example.com/file"})});
  assert.equal(blocked.status,422);
  const forged = await fetch(base+"/api/code",{method:"POST",headers:{"Content-Type":"application/json"},body:JSON.stringify({name:"unsafe",runtime:"oci-image",source:"{}"})});
  assert.equal(forged.status,422);
  await page.goto(base + "/models/" + m.id);
  await page.locator('[data-element-id="execute"].djs-shape').click();

  await page.getByRole("button",{name:"Register image"}).click();
  await page.getByLabel("Workload name").fill("image/ui");
  await page.getByLabel("Container image").fill("busybox:latest");
  await page.getByLabel("Command override").fill('["/bin/cat"]');
  await page.getByRole("button",{name:"Publish and select"}).click();
  await page.waitForFunction(() => !document.querySelector("dialog").open);
  assert.equal(await page.getByLabel("Image to run").inputValue(),"image/ui@1");
  const imageModel = page.waitForResponse(r=>r.url().endsWith("/publish"));
  await page.getByRole("button",{name:"Publish",exact:true}).click();
  assert.ok((await imageModel).ok());
  const imageRun = await api("runs","POST",{model_id:m.id,variables:{hours:40}});
  const actual = await sandboxInput(imageRun.id);
  assert.deepEqual([actual.task.program, ...actual.task.args],["/bin/cat"]);
  assert.equal(actual.task.handle,"image/ui@1");
  const waits=await imageWaits({page,base,api,until,handle:"image/ui@1",name:"Review and resume an image"});
  const parkedInput=await sandboxInput(waits.runs[1]);
  assert.equal(parkedInput.variables.review_note,"Approved");
  assert.equal(parkedInput.variables.signal_payload,"Filed");
  console.log("Browser · approve and deliver in either order, reject stale completions, dispatch one image with both inputs");
  console.log("API and browser · resolve the platform digest, run image defaults, register an override and execute the pinned image from BPMN");
  console.log("API and browser · register, test a candidate, publish, select and republish immutable code versions");
}
