// Moves a pointer over the links of tests/openresty/prefetch.joon like a visitor, for tests/browser.rs.
const playwright = require(process.argv[2]);
const assert = require("assert");
const { execFileSync } = require("child_process");
const fs = require("fs"), http = require("http"), https = require("https"), os = require("os"), path = require("path");
const port = new URL(process.argv[3]).port;
const home = `http://writers.localhost:${port}/`, near = `http://ann.writers.localhost:${port}/`;
const pause = ms => new Promise(done => setTimeout(done, ms));

async function visit(browser, options, address, body) {
  const context = await browser.newContext(options);
  // What the server gets, also from pages that nobody sees yet.
  const seen = [];
  context.on("request", async r => {
    const headers = await r.allHeaders().catch(() => ({}));
    seen.push(`${headers["sec-purpose"] ? "early " : ""}${r.method()} ${new URL(r.url()).pathname}`);
  });
  const page = await context.newPage();
  await page.goto(address);
  await page.waitForLoadState("networkidle");
  const about = async what => (await pause(100), seen.filter(s => s.endsWith(` ${what}`)));
  await body(page, about, context);
  await context.close();
}

const rest = async (page, id) => { await page.mouse.move(600, 5); await page.hover("#" + id); await pause(500); };
const how = page => page.evaluate(() => performance.getEntriesByType("navigation")[0].deliveryType);
const user = page => page.textContent("#user");
const count = async () => Number(await (await fetch(`http://127.0.0.1:${port}/opened`)).text());

async function chromium(browser) {
  await visit(browser, {}, home, async (page, about) => {
    await rest(page, "tea");
    const before = await count();
    assert.deepEqual(await about("/posts/tea"), ["early GET /posts/tea"]);
    await page.click("#tea");
    await page.waitForURL("**/posts/tea");
    assert.equal(await how(page), "navigational-prefetch");
    assert.equal(await page.title(), "tea");
    await page.waitForLoadState("networkidle");
    // It counts as opened only now, and the server wasn't asked for it again.
    assert.equal(await count(), before + 1);
    assert.deepEqual(await about("/posts/tea"), ["early GET /posts/tea"]);
  });
  await visit(browser, {}, home, async (page, about) => {
    for (const [id, path] of [["more", "/posts/tea"], ["seven", "/numbers/7"], ["price", "/prices/1.5"], ["file", "/files/a/b.txt"], ["odd", "/a+b(c)"]]) {
      await rest(page, id);
      assert.deepEqual(await about(path), [`early GET ${path}`]);
    }
    for (const [id, path] of [["new", "/posts/new"], ["plain", "/plain"]]) {
      await rest(page, id);
      assert.deepEqual(await about(path), [], path);
    }
    // The way there may be loaded early, but not where it leads.
    await rest(page, "away");
    await page.click("#away");
    await page.waitForURL("**/plain");
    assert.equal(await page.textContent("body"), "plain");
    assert.notEqual(await how(page), "navigational-prefetch");
  });
  // Moving across links loads nothing.
  await visit(browser, {}, home, async (page, about) => {
    for (const id of ["tea", "seven", "file"]) { await page.hover("#" + id); await pause(20); }
    await page.mouse.move(600, 5);
    await pause(400);
    for (const path of ["/posts/tea", "/numbers/7", "/files/a/b.txt"]) assert.deepEqual(await about(path), []);
  });
  // After logging in on the page itself, in another tab, and in a tab on another subdomain.
  for (const [address, other] of [[home, null], [home, home], [near, home]]) {
    await visit(browser, {}, address, async (page, about, context) => {
      await rest(page, "tea");
      const tab = other ? await context.newPage() : page;
      if (other) await tab.goto(other);
      const done = tab.waitForResponse("**/login");
      await tab.click("#login");
      await done;
      if (other) {
        await tab.close();
        await page.bringToFront();
        // Without a window, nothing tells the page that the visitor is back.
        await page.evaluate(() => dispatchEvent(new Event("focus")));
      }
      await page.click("#tea");
      await page.waitForURL("**/posts/tea");
      assert.equal(await user(page), "ann", `${address} ${other}`);
    });
  }
  // A change forgets it too, and so does time.
  await visit(browser, {}, home, async (page, about) => {
    await page.clock.install();
    await page.reload();
    await rest(page, "tea");
    const saved = page.waitForResponse("**/save");
    await page.click("#save");
    await saved;
    await rest(page, "tea");
    assert.equal((await about("/posts/tea")).length, 2);
    await rest(page, "tea");
    assert.equal((await about("/posts/tea")).length, 2);
    await page.clock.runFor(30200);
    await rest(page, "tea");
    assert.equal((await about("/posts/tea")).length, 3);
  });
  // With a policy it takes the nonce, and otherwise nothing is loaded early.
  for (const [nonce, times] of [["abc", 1], ["wrong", 0]]) {
    await visit(browser, {}, `${home}?policy=abc&nonce=${nonce}`, async (page, about) => {
      await rest(page, "tea");
      assert.equal((await about("/posts/tea")).length, times, nonce);
    });
  }
  // On a phone, links that are merely in sight stay alone.
  await visit(browser, playwright.devices["Pixel 7"], home, async (page, about) => {
    await pause(1500);
    assert.deepEqual(await about("/posts/tea"), []);
    assert.match(await page.textContent("script[type=speculationrules]"), /"eagerness":"conservative"/);
    await page.tap("#tea");
    await page.waitForURL("**/posts/tea");
    assert.equal(await page.title(), "tea");
  });
}

// Without loading early, every link has to work as before.
async function others(browser) {
  await visit(browser, {}, home, async (page, about) => {
    const problems = [];
    // Firefox doesn't know what to forget, and has nothing to. WebKit says that it wants https.
    page.on("console", m => /Unknown value.*prefetchCache|Prefetch request denied: URL must be secure/.test(m.text()) || problems.push(m.text()));
    page.on("pageerror", e => problems.push(e.message));
    await rest(page, "tea");
    const done = page.waitForResponse("**/login");
    await page.click("#login");
    await done;
    await page.click("#tea");
    await page.waitForURL("**/posts/tea");
    assert.equal(await user(page), "ann");
    assert.equal((await about("/posts/tea")).length, 1);
    assert.deepEqual(problems, []);
  });
}

// WebKit loads pages early only over https, even on this computer, and once a link is pressed.
async function webkit(browser) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "luajoon-"));
  const [key, cert] = ["key.pem", "cert.pem"].map(name => path.join(dir, name));
  execFileSync("openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", key, "-out", cert, "-days", "2", "-subj",
    "/CN=writers.localhost", "-addext", "subjectAltName=DNS:writers.localhost,DNS:*.writers.localhost"], { stdio: "ignore" });
  const asked = [];
  const front = https.createServer({ key: fs.readFileSync(key), cert: fs.readFileSync(cert) }, (from, to) => {
    asked.push(`${from.headers["sec-purpose"] ? "early " : ""}${from.method} ${from.url}`);
    const headers = { ...from.headers, "x-forwarded-proto": "https" };
    const next = http.request({ host: "127.0.0.1", port, method: from.method, path: from.url, headers }, answer => {
      to.writeHead(answer.statusCode, answer.headers);
      answer.pipe(to);
    });
    from.pipe(next);
  });
  await new Promise(done => front.listen(0, "127.0.0.1", done));
  const safe = address => address.replace("http:", "https:").replace(`:${port}`, `:${front.address().port}`);
  const tea = () => asked.filter(a => a.endsWith(" /posts/tea"));
  const press = async page => {
    await page.hover("#tea");
    await page.mouse.down();
    await pause(300);
  };
  const leave = async page => { await page.mouse.move(600, 400); await page.mouse.up(); };
  const start = async (address, body) => {
    asked.length = 0;
    await visit(browser, { ignoreHTTPSErrors: true }, safe(address), body);
  };
  await start(home, async page => {
    await rest(page, "tea");
    assert.deepEqual(tea(), []);
    await press(page);
    assert.deepEqual(tea(), ["early GET /posts/tea"]);
    await page.mouse.up();
    await page.waitForURL("**/posts/tea");
    assert.equal(await how(page), "navigational-prefetch");
    assert.deepEqual(tea(), ["early GET /posts/tea"]);
    await page.goto(safe(home));
    await page.click("#new");
    await page.waitForURL("**/posts/new");
    assert.deepEqual(asked.filter(a => a.endsWith("/posts/new")), ["GET /posts/new"]);
  });
  // Pressed without a click, and then logged in on the page itself, or in a tab on another subdomain.
  for (const [address, other] of [[home, null], [near, home]]) {
    await start(address, async (page, about, context) => {
      await press(page);
      await leave(page);
      const tab = other ? await context.newPage() : page;
      if (other) await tab.goto(safe(other));
      const done = tab.waitForResponse("**/login");
      await tab.click("#login");
      await done;
      if (other) {
        await tab.close();
        await page.evaluate(() => dispatchEvent(new Event("focus")));
        await pause(300);
      }
      await page.click("#tea");
      await page.waitForURL("**/posts/tea");
      assert.equal(await user(page), "ann", `${address} ${other}`);
      assert.equal(tea().length, 2);
    });
  }
  front.close();
  fs.rmSync(dir, { recursive: true });
  await others(browser);
}

(async () => {
  let ran = [];
  for (const [name, run] of [["chromium", chromium], ["firefox", others], ["webkit", webkit]]) {
    if (name !== "chromium" && !fs.existsSync(playwright[name].executablePath())) continue;
    const browser = await playwright[name].launch();
    await run(browser).catch(e => { e.message = `${name}: ${e.message}`; throw e; });
    ran.push(`${name} ${browser.version()}`);
    await browser.close();
  }
  console.log(ran.join(", "));
})().catch(e => { console.error(e); process.exit(1); });
