import type { AuthMode, ProviderInput, ProviderProtocol } from "../stores/provider-types";

export interface ParsedCurlAuth {
  baseUrl: string;
  cookie: string;
  bearerToken: string;
  apiUser: string;
}

export interface CurlAuthApplySummary {
  appliedFields: string[];
  mode: AuthMode | null;
}

const API_USER_HEADER_NAMES = new Set([
  "new-api-user",
  "rix-api-user",
  "veloera-user",
  "one-api-user",
  "x-user-id",
]);

function normalizeLineContinuations(raw: string): string {
  // 处理 bash `\` 续行与 Windows cmd `^` 续行
  return raw
    .replace(/\^\r?\n/g, " ")
    .replace(/\\\r?\n/g, " ")
    .trim();
}

function unescapeCmdCaret(value: string): string {
  return value.replace(/\^(.)/g, "$1");
}

function tokenizeCurl(command: string): string[] {
  const tokens: string[] = [];
  let i = 0;
  const len = command.length;

  while (i < len) {
    while (i < len && /\s/.test(command[i])) i++;
    if (i >= len) break;

    let token = "";
    while (i < len && !/\s/.test(command[i])) {
      const ch = command[i];
      // ANSI-C quoting: $'...'
      if (ch === "$" && command[i + 1] === "'") {
        i += 2;
        while (i < len && command[i] !== "'") {
          if (command[i] === "\\" && i + 1 < len) {
            const next = command[i + 1];
            if (next === "n") token += "\n";
            else if (next === "r") token += "\r";
            else if (next === "t") token += "\t";
            else token += next;
            i += 2;
          } else {
            token += command[i++];
          }
        }
        if (i < len && command[i] === "'") i++;
        continue;
      }
      if (ch === "'") {
        i++;
        while (i < len && command[i] !== "'") {
          token += command[i++];
        }
        if (i < len && command[i] === "'") i++;
        continue;
      }
      if (ch === '"') {
        i++;
        while (i < len && command[i] !== '"') {
          if (command[i] === "\\" && i + 1 < len) {
            const next = command[i + 1];
            if (next === '"' || next === "\\" || next === "$") {
              token += next;
              i += 2;
              continue;
            }
          }
          token += command[i++];
        }
        if (i < len && command[i] === '"') i++;
        continue;
      }
      if (ch === "^" && i + 1 < len && command[i + 1] === '"') {
        // Windows cmd Copy as cURL: ^"...^"
        i += 2;
        while (i < len) {
          if (command[i] === "^" && command[i + 1] === '"') {
            i += 2;
            break;
          }
          if (command[i] === "^" && i + 1 < len) {
            token += command[i + 1];
            i += 2;
          } else {
            token += command[i++];
          }
        }
        continue;
      }
      if (ch === "\\" && i + 1 < len) {
        token += command[i + 1];
        i += 2;
        continue;
      }
      token += command[i++];
    }
    if (token) tokens.push(token);
  }
  return tokens;
}

function extractOrigin(rawUrl: string): string {
  const cleaned = unescapeCmdCaret(rawUrl).trim();
  try {
    const parsed = new URL(cleaned);
    if (parsed.protocol === "http:" || parsed.protocol === "https:") {
      return parsed.origin;
    }
  } catch {
    // 非法 URL 忽略
  }
  return "";
}

function parseHeaderLine(
  headerLine: string,
  out: { cookie: string; bearerToken: string; apiUser: string },
) {
  const colon = headerLine.indexOf(":");
  if (colon <= 0) return;
  const name = headerLine.slice(0, colon).trim().toLowerCase();
  const value = headerLine.slice(colon + 1).trim();
  if (!value) return;

  if (name === "cookie") {
    out.cookie = out.cookie ? `${out.cookie}; ${value}` : value;
    return;
  }
  if (name === "authorization") {
    const match = value.match(/^Bearer\s+(.+)$/i);
    if (match?.[1]?.trim()) {
      out.bearerToken = match[1].trim();
    }
    return;
  }
  if (API_USER_HEADER_NAMES.has(name) && !out.apiUser) {
    out.apiUser = value;
  }
}

function parseFetchSnippet(raw: string): ParsedCurlAuth | null {
  const urlMatch = raw.match(/\bfetch\s*\(\s*(["'`])(https?:\/\/[^"'`]+)\1/i);
  if (!urlMatch) return null;
  const baseUrl = extractOrigin(urlMatch[2]);
  const out = { cookie: "", bearerToken: "", apiUser: "" };
  const headersMatch = raw.match(/["']?headers["']?\s*:\s*\{([\s\S]*?)\}/i);
  if (headersMatch) {
    const body = headersMatch[1];
    const pairPattern = /["']([^"']+)["']\s*:\s*["']([^"']*)["']/g;
    let match: RegExpExecArray | null;
    while ((match = pairPattern.exec(body)) !== null) {
      parseHeaderLine(`${match[1]}: ${match[2]}`, out);
    }
  }
  if (!baseUrl && !out.cookie && !out.bearerToken && !out.apiUser) {
    return null;
  }
  return { baseUrl, ...out };
}

/**
 * 解析从浏览器开发者工具复制的 cURL（bash / Windows cmd）或 fetch 片段，
 * 仅提取站点地址与认证相关字段（Cookie / Bearer Token / 用户 ID），忽略其余浏览器头。
 */
export function parseCurlAuthImport(raw: string): ParsedCurlAuth | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;

  if (/^fetch\s*\(/i.test(trimmed)) {
    return parseFetchSnippet(trimmed);
  }

  const normalized = normalizeLineContinuations(trimmed);
  const tokens = tokenizeCurl(normalized);
  if (!tokens.length) return null;

  const isCurl = tokens[0].toLowerCase().replace(/\.exe$/, "") === "curl";
  if (!isCurl && !tokens.some((token) => /^https?:\/\//i.test(token))) {
    return null;
  }

  let baseUrl = "";
  const out = { cookie: "", bearerToken: "", apiUser: "" };

  for (let i = isCurl ? 1 : 0; i < tokens.length; i++) {
    const token = tokens[i];
    if ((token === "-H" || token === "--header") && i + 1 < tokens.length) {
      parseHeaderLine(tokens[++i], out);
      continue;
    }
    if (token.startsWith("--header=")) {
      parseHeaderLine(token.slice("--header=".length), out);
      continue;
    }
    if ((token === "-b" || token === "--cookie") && i + 1 < tokens.length) {
      const value = tokens[++i].trim();
      if (value && value.includes("=")) {
        out.cookie = out.cookie ? `${out.cookie}; ${value}` : value;
      }
      continue;
    }
    if (token.startsWith("--cookie=")) {
      const value = token.slice("--cookie=".length).trim();
      if (value && value.includes("=")) {
        out.cookie = out.cookie ? `${out.cookie}; ${value}` : value;
      }
      continue;
    }
    if (token === "--url" && i + 1 < tokens.length) {
      const origin = extractOrigin(tokens[++i]);
      if (origin && !baseUrl) baseUrl = origin;
      continue;
    }
    if (!token.startsWith("-") && !baseUrl && /^https?:\/\//i.test(token)) {
      baseUrl = extractOrigin(token);
    }
  }

  if (!out.cookie && !out.bearerToken && !out.apiUser) {
    return null;
  }
  return { baseUrl, ...out };
}

export function inferAuthModeFromCurl(
  protocol: ProviderProtocol,
  parsed: ParsedCurlAuth,
  supportedModes: readonly AuthMode[],
): AuthMode | null {
  const supports = (mode: AuthMode) => supportedModes.includes(mode);
  if (protocol === "api") {
    return parsed.bearerToken && supports("apiKey") ? "apiKey" : null;
  }
  if (protocol === "sub2Api") {
    if (parsed.bearerToken) {
      if (parsed.bearerToken.startsWith("sk-") && supports("apiKey")) {
        return "apiKey";
      }
      if (supports("accessToken")) return "accessToken";
      if (supports("apiKey")) return "apiKey";
    }
    return null;
  }
  // NewAPI 优先使用账号态凭据（Cookie / 访问令牌），仅当只有 sk- 时落到 API Key。
  if (parsed.bearerToken && !parsed.bearerToken.startsWith("sk-") && supports("accessToken")) {
    return "accessToken";
  }
  if (parsed.cookie && supports("session")) {
    return "session";
  }
  if (parsed.bearerToken && supports("apiKey")) {
    return "apiKey";
  }
  return null;
}

/** 将解析结果按当前协议能力安全写入编辑草稿，返回写入字段摘要。 */
export function applyCurlAuthToDraft(
  draft: ProviderInput,
  parsed: ParsedCurlAuth,
  supportedModes: readonly AuthMode[],
): CurlAuthApplySummary {
  const appliedFields: string[] = [];
  if (parsed.baseUrl && !draft.identity.baseUrl.trim()) {
    draft.identity.baseUrl = parsed.baseUrl;
    appliedFields.push("站点地址");
  }

  const mode = inferAuthModeFromCurl(draft.identity.protocol, parsed, supportedModes);
  if (mode) {
    draft.auth.mode = mode;
  }

  if (parsed.cookie && supportedModes.includes("session")) {
    draft.auth.sessionCookie = parsed.cookie;
    appliedFields.push("Cookie");
  }

  if (parsed.bearerToken) {
    if (mode === "apiKey" || (draft.identity.protocol === "api" && supportedModes.includes("apiKey"))) {
      draft.auth.apiKey = parsed.bearerToken;
      appliedFields.push("API Key");
    } else if (supportedModes.includes("accessToken")) {
      draft.auth.accessToken = parsed.bearerToken;
      draft.auth.refreshToken = "";
      draft.auth.accessTokenExpiresAt = null;
      appliedFields.push("访问令牌");
    } else if (supportedModes.includes("apiKey")) {
      draft.auth.apiKey = parsed.bearerToken;
      appliedFields.push("API Key");
    }
  }

  if (parsed.apiUser && draft.identity.protocol === "newApi") {
    draft.auth.apiUser = parsed.apiUser;
    appliedFields.push("用户 ID");
  }

  return { appliedFields, mode };
}
