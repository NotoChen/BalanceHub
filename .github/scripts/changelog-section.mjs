import fs from "node:fs";

export function readChangelog(file = "CHANGELOG.md") {
  return fs.readFileSync(file, "utf8");
}

/**
 * 取出指定版本的完整章节（含标题），供发布说明生成与发布预检共用。
 * 版本不存在时返回 null。
 */
export function releaseSection(changelog, version) {
  const headingPattern = new RegExp(`^##\\s+${escapeRegExp(version)}(?:\\s+-.*)?$`, "m");
  const match = changelog.match(headingPattern);

  if (!match || match.index === undefined) {
    return null;
  }

  const start = match.index;
  const nextHeading = changelog.slice(start + match[0].length).search(/^##\s+/m);
  return nextHeading === -1
    ? changelog.slice(start).trim()
    : changelog.slice(start, start + match[0].length + nextHeading).trim();
}

/**
 * 为自动更新清单 `latest.json` 解析更新说明：
 * 1. 显式传入的非空 `envBody`；
 * 2. GitHub Release API 返回的 `releaseBody`（避免跨 job output 触发 Actions secret 误判被置空）；
 * 3. 仓库内 `CHANGELOG.md` 对应版本章节。
 */
export function resolveUpdaterNotes({ envBody = "", releaseBody = "", changelog = "", version }) {
  for (const candidate of [envBody, releaseBody]) {
    if (typeof candidate === "string" && candidate.trim()) {
      return candidate.trim();
    }
  }
  if (typeof changelog === "string" && changelog.trim() && version) {
    return releaseSection(changelog, version);
  }
  return null;
}

function escapeRegExp(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}
