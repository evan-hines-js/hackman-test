const assert = require("node:assert/strict");
const fs = require("node:fs");
assert.equal(process.env.STATE_pre, "ready");
assert.equal(process.env.STATE_main, "ready");
assert.equal(fs.readFileSync("after-action", "utf8"), "pre-and-main");
console.log("Published action completed pre, main and post in order");
