import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

export async function browserFlows({ page, base, api }) {
  const button = (name) => page.getByRole("button", { name, exact: true });
  const field = (name) => page.getByLabel(name, { exact: true });
  const status = async (text) =>
    page.locator("#feedback").filter({ hasText: text }).waitFor();
  const model = () => new URL(page.url()).pathname.split("/").pop();
  async function open(id) {
    await page.goto(base + "/models/" + id);
    await button("Validate").waitFor();
  }
  async function save() {
    const response = page.waitForResponse(
      (r) => r.request().method() === "PUT",
    );
    await button("Save draft").click();
    assert.equal((await response).status(), 200);
    await status("Draft saved.");
  }
  async function publish() {
    const response = page.waitForResponse((r) => r.url().endsWith("/publish"));
    await button("Publish").click();
    const r = await response;
    assert.equal(r.status(), 200, await r.text());
  }
  async function create(kind, name) {
    await button("Create model").click();
    const d = page.getByRole("dialog");
    await d.getByLabel("Name", { exact: true }).fill(name);
    await d.getByLabel("Notation").selectOption(kind);
    await button("Create").click();
    await page.getByRole("heading", { name, exact: true }).waitFor();
    await button("Validate").waitFor();
    return model();
  }
  const canvas = page.locator("#canvas");
  async function drag(name, x, y) {
    await page
      .getByTitle("Place " + name)
      .dragTo(canvas, { targetPosition: { x, y } });
  }
  async function launch(id, variables) {
    await open(id);
    await button("Run").click();
    await page.getByRole("dialog").waitFor();
    if (variables !== undefined) {
      if (await button("Edit as JSON").count())
        await button("Edit as JSON").click();
      await field("Input variables (JSON)").fill(JSON.stringify(variables));
    }
    await button("Start execution").click();
    await page.waitForURL("**/executions/*");
    return model();
  }
  async function state(text) {
    await page
      .locator("#properties .status")
      .filter({ hasText: text })
      .waitFor();
  }
  async function dropFile(name, text) {
    const data = await page.evaluateHandle(
      ({ name, text }) => {
        const dt = new DataTransfer();
        dt.items.add(new File([text], name, { type: "text/plain" }));
        return dt;
      },
      { name, text },
    );
    await page.dispatchEvent("#canvas", "drop", { dataTransfer: data });
    await data.dispose();
  }
  const shape = (id) =>
    page.locator('.djs-element[data-element-id="' + id + '"]').first();
  const clickShape = async (s) => {
    const box = await s.boundingBox();
    assert.ok(box);
    await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  };
  console.log(
    "Browser · create, primitive palette, delete/undo/redo, zoom, connect, rename, validate and publish",
  );
  await open("triage");
  await button("Create model").click();
  await button("Cancel").click();
  assert.equal(await page.getByRole("dialog").count(), 0);
  const id = await create("bpmn", "Browser process");
  assert.ok(await button("Run").isDisabled());
  const start = shape("start");
  const before = await page.locator(".djs-shape").count();
  for (const name of [
    "Start",
    "Service task",
    "Human review",
    "Park for message",
    "Decision",
    "Parallel fork",
    "Parallel join",
    "Subprocess",
  ]) {
    await drag(name, 230, 110);
    assert.ok((await page.locator(".djs-shape").count()) > before, name);
    if (name === "Service task") {
      assert.equal(await field("Image to run").inputValue(),"");
      await button("Register image").waitFor();
      await field("Image to run").selectOption("studio/opencode@1");
      await field("Prompt").fill("Read the inputs");
      await field("Prompt").press("Tab");
    }
    if (name === "Park for message") {
      await field("Message name").fill("intake-ready");
      await field("Message name").press("Tab");
    }
    await button("Remove element").click();
    assert.equal(
      await page.locator(".djs-shape").count(),
      before,
      name + " remove",
    );
  }
  await drag("End", 560, 180);
  const end = page.locator('.djs-shape[data-element-id^="Event_"]').first();
  const endbox = await end.boundingBox();
  assert.ok(endbox);
  await button("Undo").click();
  await button("Redo").click();
  assert.equal(await end.count(), 1);
  const viewport = page.locator("#canvas g.viewport").first();
  const matrix = await viewport.getAttribute("transform");
  await button("Zoom in").click();
  assert.notEqual(await viewport.getAttribute("transform"), matrix);
  await button("Zoom out").click();
  await button("Fit").click();
  await button("Connect").click();
  await clickShape(start);
  await clickShape(end);
  await page.locator(".djs-connection").first().waitFor();
  await page.keyboard.press("Escape");
  await button("Model properties").click();
  await field("Model name").fill("Published flow");
  await field("Model name").press("Tab");
  await save();
  await button("Validate").click();
  await status("Niro validated");
  await publish();
  await button("Model properties").click();
  const schema = field("Process inputs (YAML)");
  await schema.fill("type: [");
  await schema.press("Tab");
  await button("Validate").click();
  await page.locator("#feedback.error").waitFor();
  await schema.fill(
    "type: object\nrequired: [count]\nproperties:\n  count: {type: integer, minimum: 2, title: Item count}",
  );
  await schema.press("Tab");
  await publish();
  await button("Run").click();
  await field("Item count").fill("1");
  await button("Start execution").click();
  await page
    .locator("#dialog-error")
    .getByText(/less than|minimum/)
    .waitFor();
  await field("Item count").fill("3");
  await button("Edit as JSON").click();
  assert.deepEqual(
    JSON.parse(await field("Input variables (JSON)").inputValue()),
    { count: 3 },
  );
  await button("Use form").click();
  await button("Start execution").click();
  await state("Completed");
  await open(id);
  const known = (await api("models/" + id)).model.xml.match(
    /<bpmn:process id="([^"]+)"/,
  )[1];
  console.log(
    "Browser · export and re-import BPMN, reject malformed files, recover a stale draft",
  );
  const [download] = await Promise.all([
    page.waitForEvent("download"),
    button("Export").click(),
  ]);
  assert.match(download.suggestedFilename(), /\.bpmn$/);
  const xml = await readFile(await download.path(), "utf8");
  assert.match(xml, /sourceRef="start"/);
  assert.match(xml, /application\/schema\+yaml/);
  await dropFile("junk.yaml", "jobs: [bad]");
  await status("GitHub Actions");
  await dropFile("junk.xml", "<other/>");
  await status("Choose a GitHub");
  await dropFile("Restored.bpmn", xml);
  await page.getByRole("heading", { name: "Restored" }).waitFor();
  await button("Validate").waitFor();
  const other = await page.context().newPage();
  await other.goto(page.url());
  await other
    .getByRole("button", { name: "Save draft", exact: true })
    .waitFor();
  await save();
  await other.getByRole("button", { name: "Save draft", exact: true }).click();
  await other
    .locator("#feedback")
    .filter({ hasText: "another window" })
    .waitFor();
  await other.reload();
  await other.getByRole("button", { name: "Save draft", exact: true }).click();
  await other.locator("#feedback").filter({ hasText: "Draft saved" }).waitFor();
  await other.close();
  console.log(
    "Browser · edit decision conditions, change the default path, move nodes, preserve edits on navigation",
  );
  const triage = (await api("models/triage")).model.xml;
  await dropFile("Route editor.bpmn", triage);
  await page.getByRole("heading", { name: "Route editor" }).waitFor();
  await button("Validate").waitFor();
  const routeId = model();
  await clickShape(shape("native"));
  assert.equal(await field("Image to run").inputValue(),"studio/summarize-text@1");
  await field("Image to run").selectOption("studio/opencode@1");
  await button("Undo").click();
  assert.equal(await field("Image to run").inputValue(),"studio/summarize-text@1");
  const line = page
    .locator('.djs-connection[data-element-id="to_human"] .djs-hit')
    .last();
  async function clickLine(l) {
    const point = await l.evaluate((p) => {
      const pt = p
        .getPointAtLength(p.getTotalLength() / 2)
        .matrixTransform(p.getScreenCTM());
      return { x: pt.x, y: pt.y };
    });
    await page.mouse.click(point.x, point.y);
  }
  await clickLine(line);
  await field("Condition (FEEL)").fill('route = "staff"');
  await field("Condition (FEEL)").press("Tab");
  await button("Use as default path").click();
  await clickLine(
    page.locator('.djs-connection[data-element-id="straight"] .djs-hit').last(),
  );
  await field("Condition (FEEL)").fill('route = "native"');
  await field("Condition (FEEL)").press("Tab");
  const node = shape("native");
  const oldPos = await node.getAttribute("transform");
  const bounds = await node.boundingBox();
  await page.mouse.move(
    bounds.x + bounds.width / 2,
    bounds.y + bounds.height / 2,
  );
  await page.mouse.down();
  await page.mouse.move(
    bounds.x + bounds.width / 2 + 45,
    bounds.y + bounds.height / 2 - 15,
    { steps: 9 },
  );
  await page.mouse.up();
  const nodePositionAfterMove = await node.getAttribute("transform");
  assert.notEqual(nodePositionAfterMove, oldPos);
  await page.getByTitle("Place Human review").click();
  await canvas.click({ position: { x: 100, y: 120 } });
  await button("Undo").click();
  const savedOnLeave = page.waitForResponse(r => r.request().method() === "PUT");
  await page.getByRole("link", { name: "Executions", exact: true }).click();
  assert.equal((await savedOnLeave).status(), 200);
  await page.waitForURL("**/executions");
  await open(routeId);
  assert.equal(await shape("native").getAttribute("transform"), nodePositionAfterMove);
  await publish();
  await launch(routeId, { route: "human" });
  await state("Awaiting review");
  console.log(
    "Browser · CMMN stages, milestones, process task, human task, case export/import and review",
  );
  const cid = await create("cmmn", "Browser case");
  const plan = shape("plan");
  const bb = await plan.boundingBox(),
    cv = await canvas.boundingBox();
  const pos = {
    x: Math.round(bb.x + bb.width / 2 - cv.x),
    y: Math.round(bb.y + bb.height / 2 - cv.y),
  };
  for (const item of ["Stage", "Milestone", "Process task", "Human task"]) {
    await drag(item, pos.x, pos.y);
    if (item === "Process task") {
      await field("BPMN process").selectOption(known);
      await publish();
      const task = page
        .locator('.djs-shape[data-element-id^="PlanItem_"]')
        .first();
      const taskId = await task.getAttribute("data-element-id");
      await launch(cid);
      await state("Completed");
      await open(cid);
      await clickShape(shape(taskId));
    }
    if (item === "Human task") {
      await field("Name").fill("Verify packet");
      await field("Name").press("Tab");
      await publish();
    } else await button("Remove element").click();
  }
  const [caseExport] = await Promise.all([
    page.waitForEvent("download"),
    button("Export").click(),
  ]);
  const caseXml = await readFile(await caseExport.path(), "utf8");
  assert.match(caseXml, /Verify packet/);
  await dropFile("Copied.cmmn", caseXml);
  await page.getByRole("heading", { name: "Copied" }).waitFor();
  await button("Validate").waitFor();
  await publish();
  await launch(cid);
  await state("Awaiting review");
  await page.getByRole("button", { name: /Review · Verify packet/ }).click();
  await button("Complete").click();
  await state("Completed");
  await open("triage");
  await button("Run").click();
  await button("Edit as JSON").click();
  await field("Input variables (JSON)").fill("{");
  await button("Start execution").click();
  await page.locator("#dialog-error").waitFor();
  await button("Cancel").click();
  console.log("Browser · validation refusal and correction");
  await open(routeId);
  await clickShape(shape("native"));
  await field("Image to run").selectOption("");
  await button("Validate").click();
  await page.locator("#feedback.error").waitFor();
  await field("Image to run").selectOption("studio/opencode@1");
  await button("Validate").click();
  await status("Niro validated");
  await save();
  console.log(
    "Browser · summary and agent launches, incident, parked execution and history navigation",
  );
  await launch("triage", { text: "hello modeler", route: "native" });
  await state("Completed");
  assert.match(await page.locator("#result-content").innerText(), /2 words/);
  await open("triage");
  await button("Run").click();
  await field("Execution path").selectOption("agent");
  await field("Request text").fill("analyze");
  await button("Start execution").click();
  await page.waitForURL("**/executions/*");
  await state("Completed");
  await shape("agent").waitFor();
  assert.match(await page.locator(".task-output").innerText(), /Test reply/);
  const [output] = await Promise.all([
    page.waitForEvent("download"),
    button("Download outputs").click(),
  ]);
  const records = JSON.parse(await readFile(await output.path(), "utf8"));
  assert.equal(records[0].outputs.stdout,"Test reply");
  await open("triage");
  await button("Run").click();
  await field("Request text").fill("");
  await button("Start execution").click();
  await page
    .locator("#dialog-error")
    .getByText(/text.*required|required.*text/)
    .waitFor();
  await button("Cancel").click();
  const parallel = await launch("parallel-review", {});
  await state("Awaiting review");
  await page.getByRole("button", { name: /Review ·/ }).click();
  await field("Review note").fill("Checked");
  await button("Complete").click();
  await state("Parked");
  await page.getByRole("button", { name: /Resume ·/ }).click();
  await field("Message payload").fill("Received");
  await button("Deliver").click();
  await state("Completed");
  assert.match(await page.locator("#result-content").innerText(), /Received/);
  await page.getByRole("link", { name: "Executions", exact: true }).click();
  await page.locator('a[href="/executions/' + parallel + '"]').click();
  await state("Completed");
  await page.getByRole("link", { name: "Open model" }).click();
  await page.waitForURL("**/models/parallel-review");
  await page.getByRole("link", { name: "BPMN studio", exact: true }).click();
  await page.getByRole("link", { name: /Month's End/ }).click();
  await page.getByRole("heading", { name: "Month's End" }).waitFor();
  const payrollModel = (await api("models/months-end")).model;
  const imported = await api("models", "POST", {
    ...payrollModel, name: "Imported payroll diagram",
    xml: payrollModel.xml.replace(/<bpmndi:BPMNDiagram[\s\S]*?<\/bpmndi:BPMNDiagram>/, ""),
  });
  await open(imported.id);
  await page.waitForFunction(() => document.querySelectorAll(".djs-connection").length === 22);
  console.log("Browser · Month's End weekly and month-close reminders, escalation, duplicate suppression and logs");
  for (const [date, key, names] of [
    ["2026-12-25", null, []],
    ["2026-12-28", "member_messages", ["Morgan Lee", "Sam Rivera"]],
    ["2026-12-27", "member_messages", ["Morgan Lee"]],
    ["2026-12-29", "hr_messages", ["Casey Park (HR)"]],
    ["2026-12-29", "hr_messages", ["Casey Park (HR)"]],
    ["2026-12-30", null, []],
    ["2027-01-01", null, []],
    ["2027-01-02", "accountant_messages", ["Accountant"]],
    ["2027-01-03", "accountant_messages", ["Accountant"]],
    ["2027-01-04", null, []],
  ]) {
    await open("months-end");
    assert.equal(await page.locator(".djs-connection").count(), 22);
    await button("Run").click();
    await field("Reporting date").fill(date);
    await button("Start execution").click();
    if (date.startsWith("2027-")) {
      await state("Awaiting review");
      const open=(await api("runs/"+page.url().split("/").pop())).run;
      assert.equal(open.reviews.length,1);
      assert.ok(!open.events.some(e=>e.node==="payroll"));
      const manual=page.getByRole("button",{name:/Review ·/});
      await manual.click();
      if(date!=="2027-01-01") {
        assert.ok(await field("Decision").evaluate(n=>!n.checkValidity()));
        await field("Decision").selectOption(date==="2027-01-04"?"hold":"approve");
      }
      await field("Review note").fill("Checked reconciliation");
      await button(date==="2027-01-01"?"Complete":"Record decision").click();
    }
    await state("Completed");
    const id = page.url().split("/").pop();
    const run = (await api("runs/" + id)).run;
    assert.equal(await page.locator(".djs-connection").count(), 22);
    if (date==="2027-01-01") assert.equal(run.variables.reconciled_clean,false);
    if (date==="2027-01-04") assert.ok(!run.events.some(e=>e.node==="payroll"));
    if (date==="2027-01-03") assert.equal(run.variables.accountant_messages[0].delivery,"Already recorded");
    if (date === "2026-12-28") {
      const cards = page.locator(".output-heading");
      assert.deepEqual(await cards.locator("h3").allTextContents(),
        ["Check Kimai timesheets", "Draft member reminders", "DM overdue members in Mattermost"]);
      assert.deepEqual(await cards.locator("small").allTextContents(), ["Result 1", "Result 2", "Result 3"]);
      assert.deepEqual(await field("Task output").locator("option").allTextContents(),
        ["All steps", "1 · Check Kimai timesheets", "2 · Draft member reminders", "3 · DM overdue members in Mattermost"]);
      const [download] = await Promise.all([page.waitForEvent("download"), button("Download outputs").click()]);
      const output = JSON.parse(await readFile(await download.path(), "utf8"));
      assert.deepEqual(output.map(r => [r.sequence, r.node]), [[1, "timesheets"], [2, "draft_member"], [3, "remind"]]);
      await clickShape(shape("remind"));
      assert.deepEqual(await cards.locator("small").allTextContents(), ["Result 3"]);
      assert.equal(await field("Task output").inputValue(), "remind");
      assert.equal(await page.locator(".task-output").count(), 1);
      await page.locator(".task-output").getByText("Morgan Lee", {exact: true}).waitFor();
      await clickShape(shape("payroll"));
      await page.getByText("This step has not run.").waitFor();
      await field("Task output").selectOption("");
      assert.equal(await page.locator(".task-output").count(), 3);
      await button("Activity").click();
      await page.locator(".timeline").getByText(/Avery Chen.*filed.*skipped/).waitFor();
      await button("Worker calls").click();
      await page.locator(".timeline").getByText("timesheets-remind").first().waitFor();
      await button("Variables").click();
      await page.locator("#result-content").getByText("Payroll month", {exact:true}).waitFor();
    }
    if (key) {
      assert.deepEqual(run.variables[key].map(m => m.recipient), names);
      if (key === "hr_messages") {
        assert.match(run.variables[key][0].message, /Morgan Lee/);
        assert.doesNotMatch(run.variables[key][0].message, /Sam Rivera/);
      }
    } else {
      assert.ok(!run.variables.hr_messages && !run.variables.member_messages);
    }
    const [log] = await Promise.all([page.waitForEvent("download"), page.getByRole("link", {name:"Download execution log"}).click()]);
    const lines = (await (await import("node:fs/promises")).readFile(await log.path(), "utf8")).trim().split("\n").map(JSON.parse);
    assert.ok(lines.every(e => e.run_id === id && Number.isInteger(e.timestamp_ms)));
    assert.ok(lines.some(e => e.event === "Completed" && e.node === "timesheets"));
    assert.ok(lines.some(e => e.event === "Worker finished" && e.service === "timesheets-check" && e.outcome === "completed"));
  }
  const hrRuns = (await api("runs")).filter(r => r.name === "Month's End");
  const outcomes = await Promise.all(hrRuns.map(async r => (await api("runs/" + r.id)).run.variables.hr_messages));
  assert.equal(outcomes.filter(ms => ms?.[0].delivery === "Already recorded").length, 1);
  await page.setViewportSize({ width: 390, height: 844 });
  await open("case-review");
  await page.getByTitle("Place Human task").scrollIntoViewIfNeeded();
  assert.ok(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth,
    ),
    "mobile page overflows horizontally",
  );
  await page.getByRole("link", { name: "Executions", exact: true }).click();
  await page.getByRole("heading", { name: "Execution history" }).waitFor();
}
