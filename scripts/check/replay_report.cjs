// Opt-in public-page smoke test. Uses a disposable Chrome profile and HOME.
// The OS-level browser receipts are replayed, not synthesized as a GUI session.
const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const os = require("node:os");
const path = require("node:path");
const exec = require("node:util").promisify(require("node:child_process").execFile);
const { chromium } = require("playwright");

const cwd = path.resolve(__dirname, "../..");
const fixtures = [
  ["https://docs.volcengine.com/docs/ark/model-release-announcement?lang=zh", "新发布"],
  ["https://help.aliyun.com/zh/model-studio/newly-released-models", "模型上架与更新"],
  ["https://cloud.tencent.com/document/product/1823/130675", "新增支持模型"],
];

async function binary() {
  const { stdout } = await exec("cargo", [
    "test", "--locked", "-p", "doudive-agent", "--lib", "--no-run", "--message-format=json",
  ], { cwd, maxBuffer: 16 * 1024 * 1024 });
  const test = stdout.trim().split("\n").map(line => JSON.parse(line)).find(
    item => item.target?.name === "doudive_agent" && item.profile?.test && item.executable,
  );
  assert.ok(test, "doudive-agent test binary missing");
  return test.executable;
}

async function pages() {
  const browser = await chromium.launch({ headless: true, channel: "chrome" });
  try {
    const context = await browser.newContext({
      locale: "zh-CN", serviceWorkers: "block", acceptDownloads: false,
    });
    await context.route("**/*", route =>
      ["image", "font", "media"].includes(route.request().resourceType())
        ? route.abort() : route.continue());
    return await Promise.all(fixtures.map(async ([url, marker]) => {
      const page = await context.newPage();
      const response = await page.goto(url, { waitUntil: "domcontentloaded", timeout: 25000 });
      assert.equal(response?.status(), 200, url);
      await page.getByText(marker).first().waitFor({ state: "attached", timeout: 15000 });
      assert.equal(page.url(), url);
      const body = (await page.locator("body").innerText()).slice(0, 20000);
      assert.ok(body.includes(marker), url);
      return { url: page.url(), status: response.status(), body };
    }));
  } finally {
    await browser.close();
  }
}

async function main() {
  const [runner, rows] = await Promise.all([binary(), pages()]);
  const temp = await fs.mkdtemp(path.join(os.tmpdir(), "doudive-report-"));
  try {
    const home = path.join(temp, "doudive-report-home");
    const downloads = path.join(home, "Downloads");
    await fs.mkdir(downloads, { recursive: true });
    await fs.writeFile(path.join(home, "browser.json"), JSON.stringify(rows));
    const { stderr } = await exec(runner, ["browser_report_replay", "--ignored", "--nocapture"], {
      cwd, env: { ...process.env, HOME: home },
    });
    assert.match(stderr, /8\/8 /);
    const files = await fs.readdir(downloads);
    assert.equal(files.length, 1);
    assert.ok(files[0].endsWith(".md"));
    const markdown = await fs.readFile(path.join(downloads, files[0]), "utf8");
    for (const { url } of rows) assert.ok(markdown.includes(url), url);
    process.stderr.write("3 public pages, 8/8 checks, 1 Markdown file verified\n");
    process.stdout.write(markdown);
  } finally {
    await fs.rm(temp, { recursive: true, force: true });
  }
}

main().catch(error => {
  console.error(error);
  process.exitCode = 1;
});
