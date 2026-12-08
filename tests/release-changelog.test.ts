import assert from "node:assert/strict";
import test from "node:test";

import { releaseSection, resolveUpdaterNotes } from "../.github/scripts/changelog-section.mjs";

const changelog = [
  "# 更新记录",
  "",
  "## 0.6.12",
  "",
  "### 新增",
  "",
  "- 新功能",
  "",
  "## 0.6.11",
  "",
  "- 旧功能",
].join("\n");

test("提取指定版本的完整章节", () => {
  const section = releaseSection(changelog, "0.6.12");

  assert.ok(section);
  assert.match(section, /^## 0\.6\.12/m);
  assert.match(section, /新功能/);
  assert.doesNotMatch(section, /旧功能/);
});

test("缺少版本时返回 null", () => {
  assert.equal(releaseSection(changelog, "0.6.10"), null);
});

test("跨 job output 被置空时优先回退 Release 正文与 CHANGELOG 章节", () => {
  const fromRelease = resolveUpdaterNotes({
    envBody: "   ",
    releaseBody: "## 0.6.12\n\n- 来自 Release API",
    changelog,
    version: "0.6.12",
  });
  assert.equal(fromRelease, "## 0.6.12\n\n- 来自 Release API");

  const fromChangelog = resolveUpdaterNotes({
    envBody: "",
    releaseBody: "",
    changelog,
    version: "0.6.12",
  });
  assert.ok(fromChangelog);
  assert.match(fromChangelog, /新功能/);

  assert.equal(
    resolveUpdaterNotes({
      envBody: "",
      releaseBody: "",
      changelog,
      version: "0.6.10",
    }),
    null,
  );
});
