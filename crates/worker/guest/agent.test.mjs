// Exercise the guest entry point with recorded OpenCode events and no network.
import {test} from "node:test";
import assert from "node:assert/strict";
import {spawnSync} from "node:child_process";
import {fileURLToPath} from "node:url";

const fixture = `
import cp from "node:child_process";
import {syncBuiltinESMExports} from "node:module";
let step = 0;
const scenarios = JSON.parse(process.env.EVENTS);
import fs from "node:fs";
import path from "node:path";
cp.spawnSync = (_, args, options) => {
  if (step && !args.includes("--session")) throw Error("lost session on correction");
  const events = scenarios[step++];
  if (!events) throw Error("unexpected additional inference");
  if (options.env.HACKMAN_BUDGET_DIRECTORY) {
    const dir = options.env.HACKMAN_BUDGET_DIRECTORY;
    for (const event of events.filter(e => e.type === "tool_use")) {
      fs.writeFileSync(path.join(dir, String(fs.readdirSync(dir).length)), event.part.tool);
    }
  }
  return {status:0,stdout:events.map(e=>JSON.stringify({sessionID:"test",...e})).join("\\n")};
};
syncBuiltinESMExports();
`;
const text = answer => ({type:"text",part:{text:answer}});
const read = (tool,output,status="completed") => ({type:"tool_use",part:{tool,id:tool,state:{status,output}}});
function invoke(events, snapshot_refs = [], budget) {
  const guest=fileURLToPath(new URL("./agent.mjs",import.meta.url));
  const run=spawnSync(process.execPath,["--import","data:text/javascript,"+encodeURIComponent(fixture),guest],{
    input:JSON.stringify({prompt:"Find the linked records",snapshot_refs,search_has_live_sources:budget === undefined ? undefined : true}),encoding:"utf8",
    env:{...process.env,BROKKR_MODEL:"fixture",BROKKR_MODEL_BASE_URL:"http://unused.invalid",
      ...(budget === undefined ? {} : {HACKMAN_SEARCH_TOOL_BUDGET:String(budget)}),EVENTS:JSON.stringify(events),HACKMAN_EVIDENCE_FORMAT:"records-v1"}
  });
  assert.equal(run.status,0,run.stderr);
  return JSON.parse(run.stdout);
}
const output = id => JSON.stringify({records:[{id}]});

test("a lookup can use a single tool and publish plain text", () => {
  const raw = output("item_921");
  const reply = "The contact is listed. [directory/item_921]";
  const result = invoke([[read("directory",raw),text(reply)]]);
  assert.equal(result.result,reply);
  assert.deepEqual(result.evidence,[{tool:"directory",output:raw}]);
  assert.deepEqual(result.limitations,[]);
});
test("the agent can cite snapshots and records from multiple tools", () => {
  const a = output("same");
  const b = JSON.stringify([{type:"text",text:output("same")}]);
  const result = invoke([[read("directory",a),read("catalog",b),
    text("See [directory/same, catalog/same] and [manual/section-2].")]], ["manual/section-2"]);
  assert.deepEqual(result.limitations,[]);
  assert.equal(result.evidence.length,2);
});
test("an unanswered part and an unsupported reference remain visible", () => {
  const raw = output("same");
  const reply = "The directory lists an owner [directory/same]. I’m not sure if they signed. The contract was unavailable [contracts/missing].";
  const result = invoke([[read("directory",raw),read("contracts","unavailable","error"),text(reply)]]);
  assert.equal(result.result,reply);
  assert.match(result.limitations.join(" "),/call to contracts failed/);
  assert.match(result.limitations.join(" "),/does not contain the cited record contracts\/missing/);
  assert.deepEqual(result.evidence,[{tool:"directory",output:raw}]);
});
test("not sure is a completed answer even when no records were found", () => {
  const reply = "I’m not sure who signed. No signature is in the available records.";
  const result = invoke([[text(reply)]]);
  assert.equal(result.result,reply);
  assert.deepEqual(result.evidence,[]);
  assert.equal(result.error,undefined);
});
test("a runtime error after a read keeps the available draft and evidence", () => {
  const raw=output("one");
  const result=invoke([[read("directory",raw),text("I found a directory entry."),{type:"step_start"},{type:"error"}]]);
  assert.equal(result.error,"agent_interrupted");
  assert.equal(result.draft,"I found a directory entry.");
  assert.deepEqual(result.evidence,[{tool:"directory",output:raw}]);
});

test("a completed lookup can return no identifiable records", () => {
  const raw = JSON.stringify({records:[]});
  const reply = "I’m not sure. The lookup returned no signatures.";
  const result = invoke([[read("directory",raw),text(reply)]]);
  assert.equal(result.result,reply);
  assert.deepEqual(result.evidence,[{tool:"directory",output:raw}]);
  assert.match(result.limitations.join(" "),/No identifiable records/);
});

test("budget admission caps parallel calls across resumed plugin instances", async () => {
  const fs = await import("node:fs");
  const os = await import("node:os");
  const path = await import("node:path");
  const plugin = (await import("./search-budget.mjs")).default;
  const dir = fs.mkdtempSync(path.join(os.tmpdir(),"test-allowance-"));
  try {
    process.env.HACKMAN_BUDGET_DIRECTORY = dir;
    process.env.HACKMAN_CALL_LIMIT = "2";
    const hooks = await plugin();
    const results = await Promise.allSettled([1,2,3].map(() => hooks["tool.execute.before"]({tool:"lookup"})));
    assert.equal(results.filter(r => r.status === "fulfilled").length,2);
    await assert.rejects((await plugin())["tool.execute.before"]({tool:"lookup"}),/exhausted/);
  } finally {
    fs.rmSync(dir,{recursive:true,force:true});
    delete process.env.HACKMAN_BUDGET_DIRECTORY;
    delete process.env.HACKMAN_CALL_LIMIT;
  }
});

test("uncertainty with unused calls resumes and can resolve early", () => {
  const reply = invoke([[text("Unknown.\n[unresolved]")],
    [read("lookup",output("one")),text("Found [lookup/one].\n[resolved]")]], [], 3);
  assert.equal(reply.result,"Found [lookup/one].");
  assert.deepEqual(reply.tool_budget,{used:1,limit:3});
});
test("an inconclusive answer can finish after the last actual call", () => {
  const raw = JSON.stringify({records:[]});
  const reply = invoke([[read("lookup",raw),text("No confirmation.\n[unresolved]")],
    [read("archive",raw),text("The acknowledgment is missing.\n[unresolved]")]], [], 2);
  assert.equal(reply.result,"The acknowledgment is missing.");
  assert.equal(reply.evidence.length,2);
  assert.deepEqual(reply.tool_budget,{used:2,limit:2});
});
test("repeated unsupported conclusions preserve a draft and mark unused calls as stalled", () => {
  const reply = invoke([[text("Definitely [lookup/fake].\n[resolved]")],
    [text("The records are unclear.\n[unresolved]")]], [], 3);
  assert.equal(reply.error,"search_stalled");
  assert.equal(reply.draft,"The records are unclear.");
  assert.deepEqual(reply.tool_budget,{used:0,limit:3});
});
