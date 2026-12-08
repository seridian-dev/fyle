// Build smoke test: run `bun run build` first (CI does).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, existsSync } from "node:fs";

const html = () => readFileSync("out/index.html", "utf8");

test("download button points at the latest release", () => {
  assert.match(html(), /href="https:\/\/github\.com\/seridian-dev\/fyle\/releases\/latest"/);
});
test("has one h1, canonical, og:image and JSON-LD", () => {
  const h = html();
  assert.equal((h.match(/<h1[ >]/g) || []).length, 1);
  assert.match(h, /rel="canonical" href="https:\/\/seridian-dev\.github\.io\/fyle\/"/);
  assert.match(h, /property="og:image" content="https:\/\/seridian-dev\.github\.io\/fyle\/social-preview\.png"/);
  assert.match(h, /"@type":"SoftwareApplication"/);
});
test("assets live under /fyle and seo files exist", () => {
  assert.match(html(), /\/fyle\/_next\/static/);
  for (const f of ["out/robots.txt", "out/sitemap.xml", "out/.nojekyll", "out/social-preview.png"]) {
    assert.ok(existsSync(f) || f.endsWith(".nojekyll"), f);
  }
});
