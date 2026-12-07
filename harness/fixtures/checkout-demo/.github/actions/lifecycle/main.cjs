const assert = require("node:assert/strict");
const fs = require("node:fs");
assert.equal(process.env.STATE_pre, "ready");
fs.appendFileSync(process.env.GITHUB_STATE, "main=ready\n");
fs.appendFileSync(process.env.GITHUB_OUTPUT, "result=pre-and-main\n");
