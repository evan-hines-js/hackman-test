import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import path from "node:path";

export async function codeRegistryFlows({ page, base, api, until, dir }) {
  const register = source => api("code", "POST", {name:"payroll/check", runtime:"python-script", source});
  const a = await register("print(1)");
  assert.equal(a.handle, "payroll/check@1");
  assert.equal(a.published, false);
  assert.equal((await register(a.source)).id, a.id);
  assert.equal((await api("code/" + a.id)).source, a.source);
  const variables = {amount: 10, execute_input: "untrusted"};
  const sandboxInput = async runId => {
    await until(runId, r => r.status === "Completed");
    return JSON.parse(await readFile(path.join(dir, "input"), "utf8")).input;
  };
  const preview = await api("code/" + a.id + "/tests", "POST", {variables});
  assert.deepEqual(await sandboxInput(preview.id), {handle:a.handle,source:a.source,variables});
  const doc = (await api("runs/" + preview.id)).model;
  const invalid = async (model) => {
    const r = await fetch(base + "/api/validate", {method:"POST",headers:{"Content-Type":"application/json"},body:JSON.stringify(model)});
    assert.equal(r.status,422);
    return (await r.json()).error;
  };
  assert.match(await invalid(doc), /Publish payroll\/check@1/);
  await api("code/" + a.id + "/publish", "POST");
  assert.match(await invalid({...doc,xml:doc.xml.replace(a.handle,"absent@1")}), /Unknown code handle/);
  assert.match(await invalid({...doc,xml:doc.xml.replace('niro:jobType="python-script"','niro:jobType="summarize-text"')}), /requires runtime/);
  const m = await api("models", "POST", {...doc,name:"Payroll code binding"});
  const pub = await api("models/" + m.id + "/publish", "POST", {edit:m.edit, model:m.model});
  const b = await register("print(2)");
  assert.equal(b.version,2);
  await api("code/" + b.id + "/publish", "POST");
  const run = await api("runs","POST",{model_id:m.id,version:pub.version,variables});
  assert.deepEqual(await sandboxInput(run.id), {handle:a.handle,source:a.source,variables});
  assert.deepEqual((await api("code?name=payroll%2Fcheck")).versions.map(v=>v.id),[b.id,a.id]);
  await page.goto(base + "/models/" + m.id);
  await page.locator('[data-element-id="execute"].djs-shape').click();
  const picker = page.getByLabel("Code version",{exact:true});
  assert.equal(await picker.inputValue(),a.handle);
  await picker.selectOption(b.handle);
  const saved = page.waitForResponse(r=>r.url().endsWith("/publish"));
  await page.getByRole("button",{name:"Publish", exact:true}).click();
  const result = await saved;
  assert.ok(result.ok(), await result.text());
  const next = await api("runs","POST",{model_id:m.id,variables});
  assert.deepEqual(await sandboxInput(next.id), {handle:b.handle,source:b.source,variables});
  console.log("API and browser · register, test a candidate, publish, select and republish immutable code versions");
}
