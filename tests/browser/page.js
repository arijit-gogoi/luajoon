// Uses the page of main.joon like a visitor, for tests/browser.rs.
const { chromium } = require(process.argv[2]);
const assert = require("assert");

(async () => {
  const browser = await chromium.launch();
  const page = await browser.newPage();
  const problems = [];
  page.on("console", m => problems.push(m.text()));
  page.on("pageerror", e => problems.push(e.message));
  await page.goto(process.argv[3]);
  const text = id => page.textContent("#" + id);
  const wait = (id, expected) =>
    page.waitForFunction(([id, expected]) => document.getElementById(id).textContent === expected, [id, expected], { timeout: 5000 })
      .catch(async () => assert.equal(await text(id), expected));

  await wait("count", "0 of 5");
  assert.equal(await text("zero"), "zero is true");
  assert.equal(await text("start"), "7");
  assert.equal(await text("left"), "17 left");
  assert.equal(await page.inputValue("#name"), "Ari");
  assert.equal(await page.inputValue("#size"), "1.5");
  assert.equal(await page.isVisible("#open"), false);
  assert.equal(await page.getAttribute("#open", "title"), null);

  await page.click("#add");
  await wait("count", "2 of 5");
  assert.equal(await page.isVisible("#open"), true);
  assert.equal(await page.isChecked("#check"), true);
  assert.equal(await page.getAttribute("#open", "title"), 'is "nobody"');
  assert.equal(await page.getAttribute("#open", "class"), null);
  await page.uncheck("#check");
  assert.equal(await page.isVisible("#open"), false);
  await page.click("#add");
  await wait("count", "4 of 5");
  assert.equal(await page.getAttribute("#open", "class"), "big");

  await page.click("#blue");
  assert.equal(await page.isDisabled("#blue"), true);
  assert.equal(await page.evaluate(() => document.getElementById("open").style.color), "blue");
  // Lengths are in bytes, as in Lua.
  await page.fill("#name", "Zoé");
  await wait("left", "16 left");
  await page.fill("#size", "0.1");
  await wait("size-text", "0.2");

  // Requests: what is in an address stays one part of it, and signals go along.
  assert.equal(await text("gone"), "started");
  const sent = page.waitForRequest(r => r.url().includes("/said/"));
  await page.click("#ask");
  assert.match((await sent).url(), /\/said\/a%2Fb%3F%C3%A9\/4\?name=x$/);
  await page.waitForFunction(() => document.getElementById("gone").textContent.startsWith("a/b?é 4 x {"));
  assert.match(await text("gone"), /"name":"x"/);
  await page.click("#send");
  await wait("gone", "A title");
  await page.click("#find");
  await wait("gone", "found tea");
  await page.click("#look");
  await page.waitForFunction(() => /^seen {.*"name":"x"/.test(document.getElementById("gone").textContent));
  await page.click("#delete");
  await wait("deleted", "Deleted");

  // HTML that comes later works too, and code that the page doesn't have does nothing else.
  const attribute = await page.getAttribute("#count", "data-text");
  await page.evaluate(a => {
    document.getElementById("slot").innerHTML = "<p id=later></p><p id=unknown></p>";
    document.getElementById("later").setAttribute("data-text", a);
  }, attribute);
  await wait("later", "4 of 5");
  assert.deepEqual(problems, []);
  await page.evaluate(() => document.getElementById("unknown").setAttribute("data-text", "lj:0123"));
  await page.waitForTimeout(200);
  assert.match(problems.join("\n"), /newer code than this page/);

  // The policy does forbid code in texts, so all of the above ran without it.
  problems.length = 0;
  // The policy doesn't count for what `evaluate` does itself.
  await page.evaluate(() => {
    setTimeout(() => document.getElementById("slot").innerHTML = "<p id=text data-text='$count + 1'></p>");
  });
  await page.waitForTimeout(200);
  assert.match(problems.join("\n"), /unsafe-eval|Content Security Policy/);
  assert.equal(await text("text"), "");
  await browser.close();
})().catch(e => { console.error(e); process.exit(1); });
