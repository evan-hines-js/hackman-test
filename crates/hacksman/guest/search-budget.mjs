// Each slot reserves one invocation before OpenCode dispatches it. Exclusive
// creation also covers parallel tools and subsequent processes resuming a session.
import fs from "node:fs";
import path from "node:path";

export default async function searchBudget() {
  const directory = process.env.HACKSMAN_BUDGET_DIRECTORY;
  const limit = Number(process.env.HACKSMAN_CALL_LIMIT);
  return {
    "tool.execute.before": async ({tool}) => {
      for (let slot = 0; slot < limit; slot++) {
        try {
          fs.writeFileSync(path.join(directory, String(slot)), tool, {flag:"wx"});
          return;
        } catch (error) {
          if (error.code !== "EEXIST") throw error;
        }
      }
      throw Error("Search tool-call budget exhausted. Finish with the evidence already gathered.");
    },
  };
}
