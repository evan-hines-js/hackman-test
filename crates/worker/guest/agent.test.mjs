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
cp.spawnSync = (_, args) => {
  if (step && !args.includes("--session")) throw Error("lost session on correction");
  const events = scenarios[step++];
  if (!events) throw Error("unexpected additional inference");
  return {status:0,stdout:events.map(e=>JSON.stringify({sessionID:"test",...e})).join("\\n")};
};
syncBuiltinESMExports();
`;
const text = answer => ({type:"text",part:{text:answer}});
const read = (tool,output,status="completed") => ({type:"tool_use",part:{tool,id:tool,state:{status,output}}});
function invoke(events, snapshot_refs = []) {
  const guest=fileURLToPath(new URL("./agent.mjs",import.meta.url));
  const run=spawnSync(process.execPath,["--import","data:text/javascript,"+encodeURIComponent(fixture),guest],{
    input:JSON.stringify({prompt:"Find the linked records",snapshot_refs}),encoding:"utf8",
    env:{...process.env,BROKKR_MODEL:"fixture",BROKKR_MODEL_BASE_URL:"http://unused.invalid",
      EVENTS:JSON.stringify(events),HACKMAN_EVIDENCE_FORMAT:"records-v1"}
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
