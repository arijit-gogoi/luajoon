// Runs the functions that src/browser.rs made, for tests/browser.rs. Each line of the input is
// what an attribute holds, the signals as JSON, and what Lua says it should show.
const fs = require("fs");
const [code, cases] = process.argv.slice(2).map(f => fs.readFileSync(f, "utf8"));
const $lj = new Function("V", "ue", code + "return $lj");
let wrong = 0, count = 0;
for (const line of cases.split("\n").filter(Boolean)) {
  const [text, signals, expected] = JSON.parse(line);
  const got = String($lj(() => {}, signals).find(text)());
  count++;
  if (got !== expected && wrong++ < 20) {
    console.log(`${text} with ${JSON.stringify(signals)}: ${JSON.stringify(got)}, not ${JSON.stringify(expected)}`);
  }
}
console.log(`${count} cases, ${wrong} wrong`);
process.exit(wrong || !count ? 1 : 0);
