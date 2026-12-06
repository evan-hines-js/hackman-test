// Run against a CI deployment with the published-JavaScript conformance fixture.
import assert from "node:assert/strict";
import { chromium } from "playwright-core";

const [base, fixture] = process.argv.slice(2);
if (!base || !fixture) throw Error("Usage: node tests/ci-actions-conformance.mjs URL 00047_published_javascript.yaml");
const origin = new URL(base).origin;
const browser = await chromium.launch({ executablePath: process.env.CHROME });
try {
  const context = await browser.newContext({ storageState: process.env.HACKMAN_STORAGE_STATE });
  const page = await context.newPage();
  const button = name => page.getByRole("button", { name, exact: true });
  await page.goto(origin + "/ci/workflows");
  await button("Upload workflow").click();
  await page.getByLabel("GitHub Actions YAML").setInputFiles(fixture);
  await button("Import draft").click();
  await page.waitForURL(origin + "/ci/workflows/*");
  const model = new URL(page.url()).pathname.split("/").pop();
  try {
    await button("Publish draft").click();
    await page.getByText("Published v1", { exact: true }).waitFor();
    await page.locator("summary").filter({ hasText: "Workflow inputs (JSON)" }).click();
    await page.getByLabel("Workflow inputs (JSON)").fill(JSON.stringify({
      ref: "refs/heads/main", repo: "octo/demo", name: "push",
      repository: { full_name: "octo/demo", name: "demo", owner: { login: "octo" } }
    }));
    await button("Run published workflow").click();
    await page.waitForURL(origin + "/ci/builds/*");
    console.log("CI conformance run", page.url());
    async function checkResult() {
      const state = page.locator(".ci-run-meta .ci-state");
      await state.filter({ hasText: /^(Succeeded|Failed|Incident|Cancelled|Ended)$/ }).waitFor({ timeout: 360_000 });
      assert.equal(await state.textContent(), "Succeeded");
      const expected = [
        ["Read repository with GitHub Script v7", "GitHub Script read the event repository"],
        ["Consume the action output with GitHub Script v8", null],
        ["Check both action outputs", "Verified published JavaScript actions for octo/demo"]
      ];
      for (const [label, marker] of expected) {
        const row = page.locator("details.ci-step").filter({ has: page.getByText(label, { exact: true }) });
        const summary = row.locator("summary");
        await summary.locator(".ci-state").filter({ hasText: /^Succeeded$/ }).waitFor({ state: "attached" });
        if (marker) await row.locator("pre").filter({ hasText: marker }).waitFor({ state: "attached" });
      }
    }
    await checkResult();
    await page.reload();
    await checkResult();
  } finally {
    const response = await context.request.delete(origin + "/api/models/" + encodeURIComponent(model));
    assert.ok(response.ok(), "Could not archive the conformance model: " + response.status());
  }
} finally {
  await browser.close();
}
