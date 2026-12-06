import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";
import { Lexer, Parser, Evaluator, data } from "@actions/expressions";
import { kindStr } from "@actions/expressions/data/expressiondata";
import { replacer } from "@actions/expressions/data/replacer";

const reference = new URL("../../../harness/reference/expressions.json", import.meta.url);
const groups = JSON.parse(fs.readFileSync(reference, "utf8"));
for (const [file, cases] of Object.entries(groups)) {
  for (const [name, variants] of Object.entries(cases)) {
    for (const [index, item] of variants.entries()) {
      test(file + " / " + name + " / " + index,
        { skip: item.options?.skip?.includes("typescript") && "upstream excludes TypeScript" }, () => {
          const context = JSON.parse(JSON.stringify(item.contexts ?? {}), data.reviver);
          let phase = "lexing";
          let result;
          try {
            const tokens = new Lexer(item.expr).lex().tokens;
            phase = "parsing";
            const tree = new Parser(tokens, context.pairs().map(pair => pair.key), []).parse();
            phase = "evaluation";
            result = tree ? new Evaluator(tree, context).evaluate() : new data.Null();
          } catch (error) {
            assert.equal(phase, item.err?.kind, error.message);
            const location = error.pos ? " at position " + (error.pos.column + 1) : "";
            const message = error.message + ". Located" + location + " within expression: " + item.expr;
            assert.ok(message.includes(item.err.value), message);
            return;
          }
          assert.equal(item.err, undefined, "expected an expression error");
          assert.equal(kindStr(result.kind), item.result.kind);
          assert.equal(JSON.stringify(result, replacer), JSON.stringify(item.result.value));
        });
    }
  }
}
