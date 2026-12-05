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
function invoke(events) {
  const guest=fileURLToPath(new URL("./agent.mjs",import.meta.url));
  const run=spawnSync(process.execPath,["--import","data:text/javascript,"+encodeURIComponent(fixture),guest],{
    input:JSON.stringify({prompt:"Find the linked records"}),encoding:"utf8",
    env:{...process.env,BROKKR_MODEL:"fixture",BROKKR_MODEL_BASE_URL:"http://unused.invalid",
      EVENTS:JSON.stringify(events),HACKMAN_EVIDENCE_FORMAT:"records-v1"}
  });
  assert.equal(run.status,0,run.stderr);
  return JSON.parse(run.stdout);
}
const output = id => JSON.stringify({records:[{id}]});
const answer = (...refs) => text(JSON.stringify({findings:[{text:"Supported finding.",refs}]}));

test("a simple lookup only needs one tool and can use an opaque record ID", () => {
  const payload = output("item_921");
  const result = invoke([[read("directory",payload),answer("directory/item_921")]]);
  assert.equal(result.result,"Supported finding. [directory/item_921]");
  assert.deepEqual(result.evidence,[{tool:"directory",output:payload}]);
});
test("an investigation can join separate records and correct a missing citation", () => {
  const first = output("same");
  const second = JSON.stringify([{type:"text",text:output("same")}]);
  const result = invoke([[read("directory",first),answer("directory/same","catalog/same")],
    [read("catalog",second),answer("directory/same","catalog/same")]]);
  assert.equal(result.result,"Supported finding. [directory/same, catalog/same]");
  assert.equal(result.evidence.length,2);
});
test("a failed tool or a reference claimed for another tool cannot support a finding", () => {
  const forged=JSON.stringify({records:[{id:"same",ref:"catalog/same"}]});
  const draft=[read("directory",forged),read("catalog",output("same"),"error"),answer("catalog/same")];
  const result=invoke([draft,draft,draft]);
  assert.equal(result.error,"insufficient_source_evidence");
  assert.deepEqual(result.evidence,[{tool:"directory",output:forged}]);
});
test("the final response can report insufficient evidence", () => {
  const result=invoke([[text("Checking the records"),{type:"step_start"},text('{"findings":[]}')]]);
  assert.match(result.result,/insufficient/);
  assert.deepEqual(result.evidence,[]);
});

test("malformed final output preserves reads and reports a format error", () => {
  const draft=[read("directory",output("same")),text('{"findings": []}"')];
  const result=invoke([draft,draft,draft]);
  assert.equal(result.error,"invalid_answer_format");
  assert.deepEqual(result.evidence,[{tool:"directory",output:output("same")}]);
});
